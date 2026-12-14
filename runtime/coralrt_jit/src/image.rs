//! Loading a cached object image into executable memory (compiler design
//! §12.7).
//!
//! The JIT cache stores the Cranelift object file of a program keyed by its
//! [`crate::CacheKey`]. Loading parses the object, lays its sections out in one
//! [`ExeMapping`] (code first, read-only data on a clean page boundary), applies
//! every relocation — internal definitions, host symbols resolved by the
//! caller, and GOT slots synthesized on the fly — and seals the mapping W^X.
//! A malformed or unsupported image is rejected with an error so the caller
//! recompiles instead of executing unverified cache contents (§12.7 safety).

use std::collections::BTreeMap;

use object::{
    Object, ObjectSection, ObjectSymbol, RelocationKind, RelocationTarget, SectionIndex,
    SectionKind, SymbolSection,
};

use crate::loader::CodeKeeper;
use crate::mem::{ExeMapping, MemoryError, page_size_bytes};

/// Failure to load a cached object image.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The bytes are not a parseable object file.
    #[error("parsing the cached object image failed: {0}")]
    Parse(#[from] object::Error),
    /// A relocation kind or width the loader does not implement.
    #[error(
        "the cached object image uses the unsupported relocation {kind:?}/{size} bits against `{symbol}`"
    )]
    UnsupportedRelocation {
        /// Relocation kind as reported by the object parser.
        kind: RelocationKind,
        /// Operand width in bits.
        size: u8,
        /// Name of the referenced symbol.
        symbol: String,
    },
    /// The image references a symbol neither defined inside it nor provided by
    /// the resolver.
    #[error("the cached object image references the unknown symbol `{0}`")]
    MissingSymbol(String),
    /// The requested entry symbol is not defined by the image.
    #[error("the cache entry does not define `{0}`")]
    MissingEntry(String),
    /// A relocation value does not fit its operand.
    #[error("relocating `{0}` overflows its operand")]
    Overflow(String),
    /// The image layout is internally inconsistent.
    #[error("the cached object image is inconsistent: {0}")]
    Layout(String),
    /// The operating system refused to map or protect executable memory.
    #[error(transparent)]
    Memory(#[from] MemoryError),
}

/// One loaded code image: executable memory, exported addresses and the
/// [`CodeKeeper`] token that ties them together.
#[derive(Debug)]
pub struct CachedImage {
    mapping: ExeMapping,
    entry: usize,
    token: u64,
    symbols: Vec<(String, usize)>,
}

impl CachedImage {
    /// Address of the image's entry symbol.
    #[must_use]
    pub fn entry(&self) -> usize {
        self.entry
    }

    /// Token identifying this image in an [`crate::Artifact`].
    #[must_use]
    pub fn token(&self) -> u64 {
        self.token
    }

    /// Every exported function symbol with its address.
    #[must_use]
    pub fn symbols(&self) -> &[(String, usize)] {
        &self.symbols
    }

    /// Total size of the sealed mapping in bytes.
    #[must_use]
    pub fn mapping_len(&self) -> usize {
        self.mapping.len()
    }

    /// Address the image was loaded at.
    #[must_use]
    pub fn base(&self) -> usize {
        self.mapping.as_ptr() as usize
    }

    /// Copies `len` bytes out of the sealed mapping (tests only).
    #[cfg(test)]
    fn bytes_at(&self, offset: usize, len: usize) -> Vec<u8> {
        assert!(
            offset.saturating_add(len) <= self.mapping.len(),
            "read outside the mapping"
        );
        let mut raw = vec![0u8; len];
        // SAFETY: `offset .. offset + len` lies inside the live sealed mapping
        // that `self` keeps alive; tests only read bytes the loader wrote.
        unsafe {
            std::ptr::copy_nonoverlapping(self.mapping.as_ptr().add(offset), raw.as_mut_ptr(), len);
        }
        raw
    }

    /// Reads one little-endian instruction word (tests only).
    #[cfg(test)]
    fn word_at(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.bytes_at(offset, 4).try_into().expect("four bytes"))
    }
}

impl CodeKeeper for CachedImage {
    fn code_token(&self) -> u64 {
        self.token
    }
}

/// One loadable section of the parsed object.
struct Slot {
    index: SectionIndex,
    offset: usize,
    text: bool,
}

/// Loads `bytes` into executable memory and resolves `entry_symbol`.
///
/// `resolve` provides the addresses of symbols the image imports (`coral_write`
/// and friends); it is called only for undefined symbols. Any parse,
/// relocation, symbol or mapping problem is an error — the caller must fall
/// back to a fresh compilation rather than run the image (§12.7 safety).
///
/// # Errors
///
/// Returns [`ImageError`] when the image cannot be parsed, references unknown
/// symbols, uses unimplemented relocations or cannot be mapped/sealed.
pub fn load_object(
    bytes: &[u8],
    entry_symbol: &str,
    resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<CachedImage, ImageError> {
    load_object_with_entry(bytes, Some(entry_symbol), resolve)
}

/// Loads `bytes` into executable memory without requiring an entry symbol.
///
/// Build-time JIT images embedded into AOT executables carry only the
/// `#[jit]`/`#[hot_reload]` instances and no `coral_main`; the boot code
/// ([`crate::boot::coral_jit_boot`]) resolves their exports by name instead
/// of entering through one (§12.5).
///
/// # Errors
///
/// Returns [`ImageError`] when the image cannot be parsed, references unknown
/// symbols, uses unimplemented relocations or cannot be mapped/sealed.
pub fn load_object_exports(
    bytes: &[u8],
    resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<CachedImage, ImageError> {
    load_object_with_entry(bytes, None, resolve)
}

fn load_object_with_entry(
    bytes: &[u8],
    entry_symbol: Option<&str>,
    mut resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<CachedImage, ImageError> {
    let file = object::File::parse(bytes)?;

    // Mach-O arm64 references code and data through instruction-level
    // relocations (ADR(P)/BL/GOT loads) instead of operand-sized ones, so the
    // loader patches instruction words for those objects (§12.7).
    let aarch64_macho = file.format() == object::BinaryFormat::MachO
        && matches!(
            file.architecture(),
            object::Architecture::Aarch64 | object::Architecture::Aarch64_Ilp32
        );

    let mut text_sections = Vec::new();
    let mut data_sections = Vec::new();
    for section in file.sections() {
        let slot = (section.index(), section.align().max(1), section.size());
        match section.kind() {
            SectionKind::Text => text_sections.push(slot),
            SectionKind::Data
            | SectionKind::ReadOnlyData
            | SectionKind::ReadOnlyString
            | SectionKind::UninitializedData => data_sections.push(slot),
            _ => {}
        }
    }

    let align_up = |value: usize, align: usize| value.div_ceil(align) * align;

    let mut slots: Vec<Slot> = Vec::new();
    let mut cursor = 0usize;
    for (index, align, size) in text_sections {
        let align = usize::try_from(align).unwrap_or(1).max(1);
        cursor = align_up(cursor, align);
        slots.push(Slot {
            index,
            offset: cursor,
            text: true,
        });
        cursor = cursor.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
    }
    let text_len = cursor;

    // Read-only data starts on a fresh page so sealing can keep it out of the
    // executable pages (W^X, §12.7).
    let page = page_size_bytes()?;
    cursor = align_up(text_len.max(1), page);
    for (index, align, size) in data_sections {
        let align = usize::try_from(align).unwrap_or(1).max(1);
        cursor = align_up(cursor, align);
        slots.push(Slot {
            index,
            offset: cursor,
            text: false,
        });
        cursor = cursor.saturating_add(usize::try_from(size).unwrap_or(usize::MAX));
    }
    let data_end = cursor;

    // One GOT slot per distinct referenced symbol, like a system linker's GOT.
    let mut got_symbols: Vec<usize> = Vec::new();
    for slot in &slots {
        let section = file.section_by_index(slot.index)?;
        for (_, relocation) in section.relocations() {
            let wants_got = relocation.kind() == RelocationKind::GotRelative
                || (aarch64_macho
                    && matches!(
                        relocation.flags(),
                        object::RelocationFlags::MachO { r_type, .. }
                            if r_type == object::macho::ARM64_RELOC_GOT_LOAD_PAGE21
                    ));
            if wants_got
                && let RelocationTarget::Symbol(symbol) = relocation.target()
                && !got_symbols.contains(&symbol.0)
            {
                got_symbols.push(symbol.0);
            }
        }
    }
    let got_base = align_up(data_end, 8);
    let total = got_base.saturating_add(got_symbols.len() * 8);

    let mut mapping = ExeMapping::new(total)?;
    let base = mapping.as_ptr() as usize;
    fn layout_error() -> ImageError {
        ImageError::Layout("relocation write exceeds the mapping".to_owned())
    }

    let mut offsets = BTreeMap::new();
    for slot in &slots {
        offsets.insert(slot.index.0, slot.offset);
        let section = file.section_by_index(slot.index)?;
        let data = section.data()?;
        if !data.is_empty() && !mapping.write(slot.offset, data) {
            return Err(ImageError::Layout(format!(
                "section `{}` exceeds the mapping",
                section.name().unwrap_or("<unnamed>")
            )));
        }
    }

    // Mach-O spells C symbols with a leading underscore (`_coral_main`);
    // the loader and its resolvers speak the unmangled language names.
    let macho = file.format() == object::BinaryFormat::MachO;

    // Defined symbols resolve to addresses inside this image; absolute symbols
    // keep their constant value. Text symbols also form the export list the
    // session binds through the registry.
    let mut defined: BTreeMap<usize, usize> = BTreeMap::new();
    let mut exports: Vec<(String, usize)> = Vec::new();
    for symbol in file.symbols() {
        match symbol.section() {
            SymbolSection::Section(index) => {
                let Some(offset) = offsets.get(&index.0) else {
                    continue;
                };
                // ELF/COFF symbol values are section-relative; Mach-O values
                // include the section's own address, so subtract it to get the
                // offset inside the section.
                let section_base = file.section_by_index(index)?.address();
                let value = symbol.address().saturating_sub(section_base);
                let address = base + offset + usize::try_from(value).unwrap_or(0);
                defined.insert(symbol.index().0, address);
                let in_text = slots.iter().any(|slot| slot.text && slot.index == index);
                if in_text
                    && !symbol.is_undefined()
                    && matches!(
                        symbol.kind(),
                        object::SymbolKind::Text
                            | object::SymbolKind::Label
                            | object::SymbolKind::Unknown
                    )
                    && let Ok(name) = symbol.name()
                    && !name.is_empty()
                {
                    let name = if macho {
                        name.strip_prefix('_').unwrap_or(name)
                    } else {
                        name
                    };
                    exports.push((name.to_owned(), address));
                }
            }
            SymbolSection::Absolute => {
                defined.insert(
                    symbol.index().0,
                    usize::try_from(symbol.address()).unwrap_or(usize::MAX),
                );
            }
            _ => {}
        }
    }

    let mut got: BTreeMap<usize, usize> = BTreeMap::new();
    for slot in &slots {
        let section = file.section_by_index(slot.index)?;
        let section_data = section.data()?;
        for (offset, relocation) in section.relocations() {
            let symbol_name = match relocation.target() {
                RelocationTarget::Symbol(index) => file
                    .symbol_by_index(index)?
                    .name()
                    .map(|name| {
                        let name = if macho {
                            name.strip_prefix('_').unwrap_or(name)
                        } else {
                            name
                        };
                        name.to_owned()
                    })
                    .unwrap_or_else(|_| format!("<symbol {}>", index.0)),
                RelocationTarget::Section(index) => format!("<section {}>", index.0),
                other => format!("<{other:?}>"),
            };
            let target = match relocation.target() {
                RelocationTarget::Symbol(index) => match defined.get(&index.0) {
                    Some(address) => *address,
                    None => resolve(&symbol_name)
                        .ok_or_else(|| ImageError::MissingSymbol(symbol_name.clone()))?,
                },
                RelocationTarget::Section(index) => match offsets.get(&index.0) {
                    Some(offset) => base + offset,
                    None => return Err(ImageError::MissingSymbol(symbol_name)),
                },
                _ => return Err(ImageError::MissingSymbol(symbol_name)),
            };
            let place = base + slot.offset + usize::try_from(offset).unwrap_or(usize::MAX);
            let addend = relocation.addend();
            let size = relocation.size();

            // Mach-O arm64 instruction relocations patch the immediate field
            // of the instruction at the place; GOT-load pairs target a
            // synthesized GOT slot holding the resolved address. Anything the
            // decoder does not understand is rejected so the caller falls
            // back to a fresh compilation instead of running a bad image.
            if aarch64_macho
                && let object::RelocationFlags::MachO { r_type, .. } = relocation.flags()
                && matches!(
                    r_type,
                    object::macho::ARM64_RELOC_BRANCH26
                        | object::macho::ARM64_RELOC_PAGE21
                        | object::macho::ARM64_RELOC_PAGEOFF12
                        | object::macho::ARM64_RELOC_GOT_LOAD_PAGE21
                        | object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12
                )
            {
                let instruction = usize::try_from(offset).unwrap_or(usize::MAX);
                let raw = section_data
                    .get(instruction..instruction.saturating_add(4))
                    .ok_or_else(layout_error)?;
                let word = u32::from_le_bytes(raw.try_into().map_err(|_| layout_error())?);
                let target = match r_type {
                    object::macho::ARM64_RELOC_GOT_LOAD_PAGE21
                    | object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12 => {
                        let RelocationTarget::Symbol(index) = relocation.target() else {
                            return Err(ImageError::UnsupportedRelocation {
                                kind: relocation.kind(),
                                size,
                                symbol: symbol_name,
                            });
                        };
                        let slot_offset = match got.get(&index.0) {
                            Some(slot_offset) => *slot_offset,
                            None => {
                                let slot_offset = got_base + 8 * got.len();
                                got.insert(index.0, slot_offset);
                                if !mapping.write(slot_offset, &(target as u64).to_le_bytes()) {
                                    return Err(layout_error());
                                }
                                slot_offset
                            }
                        };
                        base + slot_offset
                    }
                    _ => target,
                };
                let patched = patch_aarch64_relocation(
                    word,
                    r_type,
                    target,
                    addend,
                    relocation.has_implicit_addend(),
                    place,
                )
                .map_err(|error| match error {
                    Aarch64PatchError::Range => {
                        ImageError::Overflow(format!("{symbol_name}+{addend} at {place:#x}"))
                    }
                    Aarch64PatchError::Instruction => ImageError::UnsupportedRelocation {
                        kind: relocation.kind(),
                        size,
                        symbol: symbol_name.clone(),
                    },
                })?;
                if !mapping.write(place - base, &patched.to_le_bytes()) {
                    return Err(layout_error());
                }
                continue;
            }

            let relative = |target_address: usize| -> i128 {
                let target_signed = i64::try_from(target_address).unwrap_or(i64::MAX);
                i128::from(target_signed.wrapping_add(addend))
                    - i128::try_from(place).unwrap_or(i128::MAX)
            };
            let value = match relocation.kind() {
                RelocationKind::Absolute => {
                    i128::try_from(target).unwrap_or(i128::MAX) + i128::from(addend)
                }
                RelocationKind::Relative | RelocationKind::PltRelative => relative(target),
                RelocationKind::GotRelative => {
                    let RelocationTarget::Symbol(index) = relocation.target() else {
                        return Err(ImageError::UnsupportedRelocation {
                            kind: relocation.kind(),
                            size,
                            symbol: symbol_name,
                        });
                    };
                    let slot_offset = match got.get(&index.0) {
                        Some(slot_offset) => *slot_offset,
                        None => {
                            let slot_offset = got_base + 8 * got.len();
                            got.insert(index.0, slot_offset);
                            if !mapping.write(slot_offset, &(target as u64).to_le_bytes()) {
                                return Err(layout_error());
                            }
                            slot_offset
                        }
                    };
                    relative(slot_offset.saturating_add(base))
                }
                kind => {
                    return Err(ImageError::UnsupportedRelocation {
                        kind,
                        size,
                        symbol: symbol_name,
                    });
                }
            };
            let overflow = || ImageError::Overflow(format!("{symbol_name}+{addend} at {place:#x}"));
            let wrote = match size {
                64 => i64::try_from(value)
                    .map_err(|_| overflow())
                    .map(|fitted| mapping.write(place - base, &fitted.to_le_bytes())),
                32 => i32::try_from(value)
                    .map_err(|_| overflow())
                    .map(|fitted| mapping.write(place - base, &fitted.to_le_bytes())),
                _ => {
                    return Err(ImageError::UnsupportedRelocation {
                        kind: relocation.kind(),
                        size,
                        symbol: symbol_name,
                    });
                }
            }?;
            if !wrote {
                return Err(layout_error());
            }
        }
    }

    let entry = match entry_symbol {
        Some(name) => exports
            .iter()
            .find(|(symbol, _)| symbol == name)
            .map(|(_, address)| *address)
            .ok_or_else(|| ImageError::MissingEntry(name.to_owned()))?,
        None => base,
    };
    mapping.seal(text_len)?;
    let token = u64::try_from(entry).unwrap_or(u64::MAX);
    Ok(CachedImage {
        mapping,
        entry,
        token,
        symbols: exports,
    })
}

/// Why an arm64 instruction relocation cannot be applied.
enum Aarch64PatchError {
    /// The relocated value does not fit the instruction's immediate field.
    Range,
    /// The instruction at the place is not one of the supported encodings.
    Instruction,
}

/// Sign-extends the low `bits` of `value`.
fn sign_extend(value: u64, bits: u32) -> i64 {
    let shift = 64 - bits;
    (i64::try_from(value).unwrap_or(i64::MAX) << shift) >> shift
}

/// The page addend (in bytes) an ADRP immediate encodes.
fn adrp_page_addend(word: u32) -> i64 {
    let immlo = i64::from((word >> 29) & 3);
    let immhi = i64::from((word >> 5) & 0x7FFFF);
    sign_extend(u64::try_from((immhi << 2) | immlo).unwrap_or(0), 21) << 12
}

/// Applies one Mach-O arm64 instruction relocation (§12.7): `BRANCH26`
/// (BL/B), `PAGE21` (ADRP), `PAGEOFF12` (ADD immediate or scaled load/store
/// offset) and their GOT-load variants patch the immediate field of the
/// instruction at `place` instead of writing an operand-sized value. The
/// operand's current immediate is the addend unless the object supplied a
/// paired `ARM64_RELOC_ADDEND` (`implicit_addend` false).
fn patch_aarch64_relocation(
    word: u32,
    r_type: u8,
    target: usize,
    addend: i64,
    implicit_addend: bool,
    place: usize,
) -> Result<u32, Aarch64PatchError> {
    let target = i128::try_from(target).map_err(|_| Aarch64PatchError::Range)? + i128::from(addend);
    let place = i128::try_from(place).map_err(|_| Aarch64PatchError::Range)?;
    match r_type {
        object::macho::ARM64_RELOC_BRANCH26 => {
            let implicit = if implicit_addend {
                i128::from(sign_extend(u64::from(word & 0x03FF_FFFF), 26) << 2)
            } else {
                0
            };
            let delta = target + implicit - place;
            if delta % 4 != 0 {
                return Err(Aarch64PatchError::Range);
            }
            let imm = delta >> 2;
            if !(-(1 << 25)..(1 << 25)).contains(&imm) {
                return Err(Aarch64PatchError::Range);
            }
            Ok((word & !0x03FF_FFFF) | ((imm as u32) & 0x03FF_FFFF))
        }
        object::macho::ARM64_RELOC_PAGE21 | object::macho::ARM64_RELOC_GOT_LOAD_PAGE21 => {
            let implicit = if implicit_addend {
                i128::from(adrp_page_addend(word))
            } else {
                0
            };
            let delta = ((target + implicit) >> 12) - (place >> 12);
            if !(-(1 << 20)..(1 << 20)).contains(&delta) {
                return Err(Aarch64PatchError::Range);
            }
            let imm = (delta as u32) & 0x1F_FFFF;
            let immlo = (imm & 3) << 29;
            let immhi = ((imm >> 2) & 0x7FFFF) << 5;
            Ok((word & !((3 << 29) | (0x7FFFF << 5))) | immlo | immhi)
        }
        object::macho::ARM64_RELOC_PAGEOFF12 | object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12 => {
            // ADD (immediate) keeps the offset unscaled; the load/store
            // unsigned-offset family scales imm12 by the access size.
            let (existing, shift) = if (word & 0x7F80_0000) == 0x1100_0000 {
                (i128::from((word >> 10) & 0xFFF), 0u32)
            } else if (word & 0x3B00_0000) == 0x3900_0000 {
                let shift = (word >> 30) & 3;
                (i128::from(((word >> 10) & 0xFFF) << shift), shift)
            } else {
                return Err(Aarch64PatchError::Instruction);
            };
            let offset = (target + if implicit_addend { existing } else { 0 }) & 0xFFF;
            if offset & ((1i128 << shift) - 1) != 0 {
                return Err(Aarch64PatchError::Range);
            }
            let imm = ((offset >> shift) as u32) & 0xFFF;
            Ok((word & !(0xFFF << 10)) | (imm << 10))
        }
        _ => Err(Aarch64PatchError::Instruction),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use object::BinaryFormat;

    /// One relocation the test fixture writes into the object.
    struct Reloc {
        offset: u64,
        kind: RelocationKind,
        bits: u8,
        addend: i64,
        symbol: &'static str,
    }

    /// Builds a two-section object: `text` (with the named text symbols) and
    /// `rodata` (with the named byte-offset data symbols).
    fn fixture(
        format: BinaryFormat,
        text: &[u8],
        text_symbols: &[(&'static str, u64)],
        rodata: &[u8],
        data_symbols: &[(&'static str, u64)],
        relocs: &[Reloc],
    ) -> Vec<u8> {
        use object::write::{Object, Relocation as WriteReloc, Symbol, SymbolSection};
        use object::{
            Architecture, Endianness, RelocationEncoding, SymbolFlags, SymbolKind, SymbolScope,
        };

        let mut object = Object::new(format, Architecture::X86_64, Endianness::Little);
        let text_id = object.add_section(Vec::new(), b".text".to_vec(), SectionKind::Text);
        object.append_section_data(text_id, text, 16);
        let data_id =
            object.add_section(Vec::new(), b".rodata".to_vec(), SectionKind::ReadOnlyData);
        object.append_section_data(data_id, rodata, 1);
        let mut symbol_ids = BTreeMap::new();
        for (name, value) in text_symbols {
            let id = object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: *value,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Section(text_id),
                flags: SymbolFlags::None,
            });
            symbol_ids.insert(*name, id);
        }
        for (name, value) in data_symbols {
            let id = object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: *value,
                size: 0,
                kind: SymbolKind::Data,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Section(data_id),
                flags: SymbolFlags::None,
            });
            symbol_ids.insert(*name, id);
        }
        for reloc in relocs {
            let symbol = *symbol_ids.entry(reloc.symbol).or_insert_with(|| {
                object.add_symbol(Symbol {
                    name: reloc.symbol.as_bytes().to_vec(),
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Text,
                    scope: SymbolScope::Dynamic,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                })
            });
            object
                .add_relocation(
                    text_id,
                    WriteReloc {
                        offset: reloc.offset,
                        symbol,
                        addend: reloc.addend,
                        flags: object::RelocationFlags::Generic {
                            kind: reloc.kind,
                            encoding: RelocationEncoding::Generic,
                            size: reloc.bits,
                        },
                    },
                )
                .expect("fixture relocation");
        }
        object.write().expect("fixture object writes")
    }

    #[cfg(target_arch = "x86_64")]
    extern "C" fn host_answer() -> i32 {
        9
    }

    /// PC-relative addend each format's own object writer produces for a
    /// call: ELF spells `-4` in the RELA addend, COFF stores it implicitly.
    fn call_addend(format: BinaryFormat) -> i64 {
        if format == BinaryFormat::Elf { -4 } else { 0 }
    }

    const HELPER: [u8; 6] = [0xB8, 42, 0, 0, 0, 0xC3]; // mov eax, 42; ret
    const ENTRY: [u8; 6] = [0xE8, 0, 0, 0, 0, 0xC3]; // call rel32; ret

    fn helper_and_entry(format: BinaryFormat) -> Vec<u8> {
        let mut text = Vec::new();
        text.extend_from_slice(&HELPER);
        text.extend_from_slice(&[0x90, 0x90]); // pad so the entry starts at 8
        text.extend_from_slice(&ENTRY);
        fixture(
            format,
            &text,
            &[("helper", 0), ("coral_main", 8)],
            &[],
            &[],
            &[Reloc {
                offset: 9,
                kind: RelocationKind::Relative,
                bits: 32,
                addend: call_addend(format),
                symbol: "helper",
            }],
        )
    }

    /// The fixtures encode x86-64 machine code, so only an x86-64 host may
    /// execute a loaded image; on other hosts the parse, layout and error
    /// paths below still run (executing arm64 fixtures awaits arm64
    /// relocation support in the loader, mirroring the Mach-O arm64 gate in
    /// the driver's JIT-cache tests).
    #[cfg(target_arch = "x86_64")]
    fn call_entry(image: &CachedImage) -> i32 {
        // SAFETY: the fixture entry is a `coral_main` ABI function (no
        // arguments, i32 return) in the sealed mapping kept alive by `image`.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(image.entry()) };
        function()
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn loads_an_internal_relative_call() {
        for format in [BinaryFormat::Elf, BinaryFormat::Coff] {
            let bytes = helper_and_entry(format);
            let image = load_object(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            })
            .expect("object loads");
            assert_eq!(call_entry(&image), 42, "format {format:?}");
            let names: Vec<&str> = image
                .symbols()
                .iter()
                .map(|(name, _)| name.as_str())
                .collect();
            assert!(names.contains(&"helper"));
            assert!(names.contains(&"coral_main"));
            assert!(image.mapping_len() >= 12);
            assert_eq!(image.token(), u64::try_from(image.entry()).unwrap());
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn resolves_external_symbols_through_the_resolver() {
        // movabs rax, imm64; call rax; ret — the external address is patched
        // as an absolute operand, like Cranelift's ADDR64 for host symbols.
        let text = [0x48, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xD0, 0xC3];
        let bytes = fixture(
            BinaryFormat::Elf,
            &text,
            &[("coral_main", 0)],
            &[],
            &[],
            &[Reloc {
                offset: 2,
                kind: RelocationKind::Absolute,
                bits: 64,
                addend: 0,
                symbol: "host_answer",
            }],
        );
        let image = load_object(&bytes, "coral_main", |name| {
            (name == "host_answer").then_some(host_answer as *const () as usize)
        })
        .expect("object loads");
        assert_eq!(call_entry(&image), 9);
    }

    #[test]
    fn unresolved_imports_are_rejected() {
        let format = BinaryFormat::Elf;
        let bytes = fixture(
            format,
            &ENTRY,
            &[("coral_main", 0)],
            &[],
            &[],
            &[Reloc {
                offset: 1,
                kind: RelocationKind::Relative,
                bits: 32,
                addend: call_addend(format),
                symbol: "missing_host",
            }],
        );
        let error = load_object(&bytes, "coral_main", |_| None).expect_err("import fails");
        assert!(matches!(error, ImageError::MissingSymbol(name) if name == "missing_host"));
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn relative_data_references_work_in_both_formats() {
        // lea rax, [rip+disp32]; mov eax, [rax]; ret
        let text = [0x48, 0x8D, 0x05, 0, 0, 0, 0, 0x8B, 0x00, 0xC3];
        let rodata = 77i32.to_le_bytes();
        for format in [BinaryFormat::Elf, BinaryFormat::Coff] {
            let bytes = fixture(
                format,
                &text,
                &[("coral_main", 0)],
                &rodata,
                &[("blob", 0)],
                &[Reloc {
                    offset: 3,
                    kind: RelocationKind::Relative,
                    bits: 32,
                    addend: call_addend(format),
                    symbol: "blob",
                }],
            );
            let image = load_object(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            })
            .expect("object loads");
            assert_eq!(call_entry(&image), 77, "format {format:?}");
        }
    }

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn got_references_load_through_a_synthesized_got() {
        // mov rax, [rip+disp32]; mov eax, [rax]; ret — the addend arrives as
        // the ELF RELA `-4`, exactly like the Cranelift ELF writer emits.
        let text = [0x48, 0x8B, 0x05, 0, 0, 0, 0, 0x8B, 0x00, 0xC3];
        let rodata = 77i32.to_le_bytes();
        let bytes = fixture(
            BinaryFormat::Elf,
            &text,
            &[("coral_main", 0)],
            &rodata,
            &[("blob", 0)],
            &[Reloc {
                offset: 3,
                kind: RelocationKind::GotRelative,
                bits: 32,
                addend: -4,
                symbol: "blob",
            }],
        );
        let image = load_object(&bytes, "coral_main", |name| {
            panic!("unexpected import `{name}`")
        })
        .expect("object loads");
        assert_eq!(call_entry(&image), 77);
    }

    #[test]
    fn missing_entry_and_garbage_are_rejected() {
        let bytes = helper_and_entry(BinaryFormat::Elf);
        let error = load_object(&bytes, "not_there", |_| None).expect_err("no entry");
        assert!(matches!(error, ImageError::MissingEntry(name) if name == "not_there"));
        let error = load_object(b"not an object", "coral_main", |_| None).expect_err("garbage");
        assert!(matches!(error, ImageError::Parse(_)));
    }

    /// One Mach-O arm64 instruction relocation the fixture writes.
    struct ArmReloc {
        offset: u64,
        r_type: u8,
        addend: i64,
        symbol: &'static str,
    }

    /// Builds a Mach-O arm64 object with a `__text` and a `__data` section
    /// and raw instruction relocations (`r_pcrel`, 32-bit place), the shape
    /// Cranelift's Aarch64 writer emits.
    fn aarch64_fixture(
        text: &[u8],
        text_symbols: &[(&'static str, u64)],
        data: &[u8],
        data_symbols: &[(&'static str, u64)],
        relocs: &[ArmReloc],
    ) -> Vec<u8> {
        use object::write::{Object, Relocation as WriteReloc, Symbol, SymbolSection};
        use object::{
            Architecture, Endianness, RelocationFlags, SymbolFlags, SymbolKind, SymbolScope,
        };

        let mut object = Object::new(
            BinaryFormat::MachO,
            Architecture::Aarch64,
            Endianness::Little,
        );
        let text_id = object.add_section(b"__TEXT".to_vec(), b"__text".to_vec(), SectionKind::Text);
        object.append_section_data(text_id, text, 4);
        let data_id = object.add_section(b"__DATA".to_vec(), b"__data".to_vec(), SectionKind::Data);
        object.append_section_data(data_id, data, 8);
        let mut symbol_ids = BTreeMap::new();
        for (name, value) in text_symbols {
            let id = object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: *value,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Section(text_id),
                flags: SymbolFlags::None,
            });
            symbol_ids.insert(*name, id);
        }
        for (name, value) in data_symbols {
            let id = object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: *value,
                size: 0,
                kind: SymbolKind::Data,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Section(data_id),
                flags: SymbolFlags::None,
            });
            symbol_ids.insert(*name, id);
        }
        for reloc in relocs {
            let symbol = *symbol_ids.entry(reloc.symbol).or_insert_with(|| {
                object.add_symbol(Symbol {
                    name: reloc.symbol.as_bytes().to_vec(),
                    value: 0,
                    size: 0,
                    kind: SymbolKind::Text,
                    scope: SymbolScope::Dynamic,
                    weak: false,
                    section: SymbolSection::Undefined,
                    flags: SymbolFlags::None,
                })
            });
            object
                .add_relocation(
                    text_id,
                    WriteReloc {
                        offset: reloc.offset,
                        symbol,
                        addend: reloc.addend,
                        flags: RelocationFlags::MachO {
                            r_type: reloc.r_type,
                            r_pcrel: true,
                            r_length: 2,
                        },
                    },
                )
                .expect("fixture relocation");
        }
        object.write().expect("fixture object writes")
    }

    /// Decodes the byte address an (already patched) ADRP immediate selects.
    fn adrp_address(image: &CachedImage, offset: usize) -> i64 {
        let word = image.word_at(offset);
        let immlo = i64::from((word >> 29) & 3);
        let immhi = i64::from((word >> 5) & 0x7FFFF);
        let raw = ((immhi << 2) | immlo) << 43 >> 43;
        let page = i64::try_from((image.base() + offset) & !0xFFF).expect("page fits");
        page + (raw << 12)
    }

    #[test]
    fn aarch64_instruction_relocations_patch_in_place() {
        // coral_main: bl helper; adrp x1, blob@PAGE; add x1, x1, blob@PAGEOFF
        // helper:     mov w0, #42; ret
        let mut text = Vec::new();
        text.extend_from_slice(&0x9400_0000u32.to_le_bytes());
        text.extend_from_slice(&0x9000_0001u32.to_le_bytes());
        text.extend_from_slice(&0x9100_0021u32.to_le_bytes());
        text.extend_from_slice(&0x5280_0540u32.to_le_bytes());
        text.extend_from_slice(&0xD65F_03C0u32.to_le_bytes());
        let bytes = aarch64_fixture(
            &text,
            &[("coral_main", 0), ("helper", 12)],
            &[0u8; 16],
            &[("blob", 8)],
            &[
                ArmReloc {
                    offset: 0,
                    r_type: object::macho::ARM64_RELOC_BRANCH26,
                    addend: 0,
                    symbol: "helper",
                },
                ArmReloc {
                    offset: 4,
                    r_type: object::macho::ARM64_RELOC_PAGE21,
                    addend: 0x120,
                    symbol: "blob",
                },
                ArmReloc {
                    offset: 8,
                    r_type: object::macho::ARM64_RELOC_PAGEOFF12,
                    addend: 0x120,
                    symbol: "blob",
                },
            ],
        );
        let image = load_object(&bytes, "coral_main", |name| {
            panic!("unexpected import `{name}`")
        })
        .expect("arm64 object loads");
        assert_eq!(image.entry(), image.base());
        let helpers: Vec<usize> = image
            .symbols()
            .iter()
            .filter(|(name, _)| name == "helper")
            .map(|(_, address)| *address)
            .collect();
        assert_eq!(helpers, vec![image.base() + 12]);

        // bl helper: delta 12 bytes → imm26 = 3.
        assert_eq!(image.word_at(0) & 0xFC00_0000, 0x9400_0000);
        assert_eq!(image.word_at(0) & 0x03FF_FFFF, 3);

        // adrp + add must reconstruct the data symbol address (blob at data
        // offset 8 plus the paired addend 0x120).
        let page = crate::mem::page_size_bytes().expect("page size");
        let blob = image.base() + page + 8 + 0x120;
        assert_eq!(
            adrp_address(&image, 4),
            i64::try_from(blob & !0xFFF).unwrap()
        );
        let add = image.word_at(8);
        assert_eq!((add >> 10) & 0xFFF, 0x128);
        assert_eq!(add & 0xFFC0_0000, 0x9100_0000);
        let reconstructed = u64::try_from(adrp_address(&image, 4)).unwrap() | 0x128;
        assert_eq!(reconstructed, u64::try_from(blob).unwrap());
    }

    #[test]
    fn aarch64_got_pairs_route_through_synthesized_slots() {
        // coral_main: adrp x2, ext@GOTPAGE; ldr x2, [x2, ext@GOTPAGEOFF]; ret
        let mut text = Vec::new();
        text.extend_from_slice(&0x9000_0002u32.to_le_bytes());
        text.extend_from_slice(&0xF940_0042u32.to_le_bytes());
        text.extend_from_slice(&0xD65F_03C0u32.to_le_bytes());
        let bytes = aarch64_fixture(
            &text,
            &[("coral_main", 0)],
            &[0u8; 8],
            &[("filler", 0)],
            &[
                ArmReloc {
                    offset: 0,
                    r_type: object::macho::ARM64_RELOC_GOT_LOAD_PAGE21,
                    addend: 0,
                    symbol: "external",
                },
                ArmReloc {
                    offset: 4,
                    r_type: object::macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
                    addend: 0,
                    symbol: "external",
                },
            ],
        );
        static EXTERNAL: u64 = 7;
        let external = &raw const EXTERNAL as usize;
        let image = load_object(&bytes, "coral_main", |name| {
            (name == "external").then_some(external)
        })
        .expect("arm64 object loads");
        // The GOT slot directly follows the page-aligned data section and
        // holds the resolved absolute address.
        let page = crate::mem::page_size_bytes().expect("page size");
        let slot_offset = page + 8;
        let slot = image.bytes_at(slot_offset, 8);
        assert_eq!(
            u64::from_le_bytes(slot.try_into().expect("eight bytes")),
            u64::try_from(external).unwrap()
        );
        // adrp page + scaled ldr offset reconstruct the slot address.
        let ldr = image.word_at(4);
        let slot_address =
            u64::try_from(adrp_address(&image, 0)).unwrap() + u64::from(((ldr >> 10) & 0xFFF) << 3);
        assert_eq!(
            slot_address,
            u64::try_from(image.base() + slot_offset).unwrap()
        );
    }

    #[test]
    fn aarch64_rejects_unknown_encodings_and_out_of_range_values() {
        // PAGEOFF12 against a BL instruction: not an ADD or load/store.
        let mut text = Vec::new();
        text.extend_from_slice(&0x9400_0000u32.to_le_bytes());
        text.extend_from_slice(&0xD65F_03C0u32.to_le_bytes());
        let bytes = aarch64_fixture(
            &text,
            &[("coral_main", 0), ("helper", 4)],
            &[],
            &[],
            &[ArmReloc {
                offset: 0,
                r_type: object::macho::ARM64_RELOC_PAGEOFF12,
                addend: 0,
                symbol: "helper",
            }],
        );
        let error = load_object(&bytes, "coral_main", |_| None).expect_err("bad encoding");
        assert!(matches!(error, ImageError::UnsupportedRelocation { .. }));

        // BRANCH26 whose instruction already spells the largest positive
        // imm26 addend: helper + 0x01FF_FFFF << 2 folds past the ±128 MiB
        // range.
        let mut text = Vec::new();
        text.extend_from_slice(&0x95FF_FFFFu32.to_le_bytes());
        text.extend_from_slice(&0xD65F_03C0u32.to_le_bytes());
        let bytes = aarch64_fixture(
            &text,
            &[("coral_main", 0), ("helper", 4)],
            &[],
            &[],
            &[ArmReloc {
                offset: 0,
                r_type: object::macho::ARM64_RELOC_BRANCH26,
                addend: 0,
                symbol: "helper",
            }],
        );
        let error = load_object(&bytes, "coral_main", |_| None).expect_err("range");
        assert!(matches!(error, ImageError::Overflow(_)));
    }
}
