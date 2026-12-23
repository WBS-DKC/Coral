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
    /// The image was built for another object format, instruction set or byte
    /// order, so executing it here would fault instead of missing the cache.
    #[error("the cached object image does not match this host: {0}")]
    IncompatibleHost(String),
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

/// One loadable section of the parsed object, placed inside the mapping.
struct Slot {
    index: SectionIndex,
    offset: usize,
    /// Bytes reserved for the section; every symbol address and relocation
    /// place of the section must lie inside `offset .. offset + len`.
    len: usize,
    text: bool,
}

/// Largest section alignment the loader honours: real objects align a section
/// to at most a few pages, larger values only inflate the mapping.
const MAX_SECTION_ALIGN: usize = 1 << 20;

/// `value` rounded up to a multiple of the non-zero power-of-two `align`, or
/// `None` when the rounded value would not fit the address space.
fn align_up(value: usize, align: usize) -> Option<usize> {
    debug_assert!(align != 0 && align.is_power_of_two());
    value
        .checked_add(align - 1)
        .map(|padded| padded & !(align - 1))
}

/// The alignment a section slot may use, rejecting shapes that would let a
/// crafted image demand an unmapable span.
fn section_align(align: u64) -> Result<usize, ImageError> {
    if align <= 1 {
        return Ok(1);
    }
    let aligned = usize::try_from(align).map_err(|_| alignment_error(align))?;
    if aligned > MAX_SECTION_ALIGN || !aligned.is_power_of_two() {
        return Err(alignment_error(align));
    }
    Ok(aligned)
}

fn alignment_error(align: u64) -> ImageError {
    ImageError::Layout(format!("section alignment {align:#x} is not usable here"))
}

/// The span one section reserves: its declared size, but never less than the
/// bytes it carries (nobits sections report an empty slice).
fn section_span<'data>(section: &impl ObjectSection<'data>) -> Result<usize, ImageError> {
    let declared = usize::try_from(section.size()).map_err(|_| {
        ImageError::Layout(format!(
            "section `{}` size {:#x} does not fit this host",
            section.name().unwrap_or("<unnamed>"),
            section.size()
        ))
    })?;
    Ok(declared.max(section.data()?.len()))
}

fn layout_error() -> ImageError {
    ImageError::Layout("relocation write exceeds the mapping".to_owned())
}

/// Reports a relocation whose place leaves the section that carries it.
fn outside_section<'data>(
    section: &impl ObjectSection<'data>,
    offset: u64,
    width: usize,
) -> ImageError {
    ImageError::Layout(format!(
        "relocation of {width} bytes at {offset:#x} leaves section `{}` ({} bytes)",
        section.name().unwrap_or("<unnamed>"),
        section.size()
    ))
}

/// GOT slot of the symbol `index`, synthesized on first use: the slot offset
/// is recorded and the resolved address `target` written into the mapping.
fn got_slot(
    got: &mut BTreeMap<usize, usize>,
    mapping: &mut ExeMapping,
    got_base: usize,
    index: usize,
    target: usize,
) -> Result<usize, ImageError> {
    if let Some(slot_offset) = got.get(&index) {
        return Ok(*slot_offset);
    }
    let slot_offset =
        got_base
            .checked_add(got.len().checked_mul(8).ok_or_else(|| {
                ImageError::Layout("the GOT grows past the address space".to_owned())
            })?)
            .ok_or_else(|| ImageError::Layout("the GOT grows past the address space".to_owned()))?;
    got.insert(index, slot_offset);
    if !mapping.write(slot_offset, &(target as u64).to_le_bytes()) {
        return Err(layout_error());
    }
    Ok(slot_offset)
}

/// Loads `bytes` into executable memory and resolves `entry_symbol`.
///
/// `resolve` provides the addresses of symbols the image imports (`coral_write`
/// and friends); it is called only for undefined symbols. Any parse,
/// relocation, symbol or mapping problem is an error — the caller must fall
/// back to a fresh compilation rather than run the image (§12.7 safety).
///
/// The image may describe any target the loader understands; a cache reader
/// that wants the host gate uses [`load_object_for_host`] instead.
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
    load(bytes, Some(entry_symbol), resolve, None)
}

/// Loads a cache image only if it was built for this host.
///
/// The JIT cache is keyed by a non-cryptographic hash of the program text, the
/// target and the toolchain, so an entry dropped into the cache directory by
/// another machine can carry a foreign object format, instruction set or byte
/// order ([`HostTarget`]). Those must not execute: the run reports a load
/// failure and the driver recompiles, which is a clean cache miss (§12.7).
///
/// # Errors
///
/// Returns [`ImageError::IncompatibleHost`] for a foreign image and the
/// [`load_object`] errors otherwise.
pub fn load_object_for_host(
    bytes: &[u8],
    entry_symbol: &str,
    resolve: impl FnMut(&str) -> Option<usize>,
) -> Result<CachedImage, ImageError> {
    load(
        bytes,
        Some(entry_symbol),
        resolve,
        Some(&HostTarget::local()),
    )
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
    load(bytes, None, resolve, Some(&HostTarget::local()))
}

/// The object shape a file must have to run on this machine (§12.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostTarget {
    /// Object format native to the host.
    pub format: object::BinaryFormat,
    /// Instruction set of the host.
    pub architecture: object::Architecture,
    /// Byte order of the host.
    pub endianness: object::Endianness,
}

impl HostTarget {
    /// The shape of a native object file of the compiled host.
    #[must_use]
    pub const fn local() -> Self {
        let format = if cfg!(target_os = "windows") {
            object::BinaryFormat::Coff
        } else if cfg!(target_vendor = "apple") {
            object::BinaryFormat::MachO
        } else {
            object::BinaryFormat::Elf
        };
        let architecture = if cfg!(target_arch = "x86_64") {
            object::Architecture::X86_64
        } else if cfg!(target_arch = "aarch64") {
            object::Architecture::Aarch64
        } else {
            object::Architecture::Unknown
        };
        let endianness = if cfg!(target_endian = "big") {
            object::Endianness::Big
        } else {
            object::Endianness::Little
        };
        Self {
            format,
            architecture,
            endianness,
        }
    }

    /// Reports how `file` differs from the host, or `None` when it matches.
    #[must_use]
    pub fn difference(&self, file: &object::File<'_>) -> Option<String> {
        let mut parts = Vec::new();
        if file.format() != self.format {
            parts.push(format!(
                "format {:?} instead of {:?}",
                file.format(),
                self.format
            ));
        }
        if file.architecture() != self.architecture {
            parts.push(format!(
                "architecture {:?} instead of {:?}",
                file.architecture(),
                self.architecture
            ));
        }
        if file.endianness() != self.endianness {
            parts.push(format!(
                "{:?} bytes instead of {:?}",
                file.endianness(),
                self.endianness
            ));
        }
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

fn load(
    bytes: &[u8],
    entry_symbol: Option<&str>,
    mut resolve: impl FnMut(&str) -> Option<usize>,
    host: Option<&HostTarget>,
) -> Result<CachedImage, ImageError> {
    let file = object::File::parse(bytes)?;
    if let Some(host) = host
        && let Some(difference) = host.difference(&file)
    {
        return Err(ImageError::IncompatibleHost(difference));
    }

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
        let slot = (
            section.index(),
            section_align(section.align())?,
            section_span(&section)?,
        );
        match section.kind() {
            SectionKind::Text => text_sections.push(slot),
            SectionKind::Data
            | SectionKind::ReadOnlyData
            | SectionKind::ReadOnlyString
            | SectionKind::UninitializedData => data_sections.push(slot),
            _ => {}
        }
    }

    // Every offset is checked arithmetic: a crafted section size or alignment
    // must fail the load instead of wrapping into the mapping (§12.7 safety).
    let overflow =
        || ImageError::Layout("the section layout overflows the address space".to_owned());
    let place = |cursor: &mut usize, align: usize, len: usize| -> Result<usize, ImageError> {
        let offset = align_up(*cursor, align).ok_or_else(overflow)?;
        *cursor = offset.checked_add(len).ok_or_else(overflow)?;
        Ok(offset)
    };

    let mut slots: Vec<Slot> = Vec::new();
    let mut cursor = 0usize;
    for (index, align, len) in text_sections {
        let offset = place(&mut cursor, align, len)?;
        slots.push(Slot {
            index,
            offset,
            len,
            text: true,
        });
    }
    let text_len = cursor;

    // Read-only data starts on a fresh page so sealing can keep it out of the
    // executable pages (W^X, §12.7).
    let page = page_size_bytes()?;
    cursor = align_up(text_len.max(1), page).ok_or_else(overflow)?;
    for (index, align, len) in data_sections {
        let offset = place(&mut cursor, align, len)?;
        slots.push(Slot {
            index,
            offset,
            len,
            text: false,
        });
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
    let got_base = align_up(data_end, 8).ok_or_else(overflow)?;
    let got_len = got_symbols
        .len()
        .checked_mul(8)
        .ok_or_else(|| ImageError::Layout("the GOT grows past the address space".to_owned()))?;
    let total = got_base.checked_add(got_len).ok_or_else(overflow)?;

    let mut mapping = ExeMapping::new(total)?;
    let base = mapping.as_ptr() as usize;

    let slot_of: BTreeMap<usize, &Slot> = slots.iter().map(|slot| (slot.index.0, slot)).collect();
    for slot in &slots {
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
                let Some(slot) = slot_of.get(&index.0) else {
                    continue;
                };
                // ELF/COFF symbol values are section-relative; Mach-O values
                // include the section's own address, so subtract it to get the
                // offset inside the section. A value outside the section's span
                // describes a symbol this image does not contain.
                let section_base = file.section_by_index(index)?.address();
                let located = symbol.address();
                let name = || symbol.name().unwrap_or("<unnamed>").to_owned();
                if located < section_base {
                    return Err(ImageError::Layout(format!(
                        "symbol `{}` at {located:#x} precedes its section base {section_base:#x}",
                        name()
                    )));
                }
                let value = usize::try_from(located - section_base).map_err(|_| {
                    ImageError::Layout(format!("symbol `{}` is out of range", name()))
                })?;
                // A symbol must address a byte the section really carries: an
                // offset at or past its end has nothing behind it to run or read.
                let outside = if slot.len == 0 {
                    value > 0
                } else {
                    value >= slot.len
                };
                if outside {
                    return Err(ImageError::Layout(format!(
                        "symbol `{}` at offset {value:#x} leaves its {}-byte section",
                        name(),
                        slot.len
                    )));
                }
                let address = base
                    .checked_add(slot.offset)
                    .and_then(|placed| placed.checked_add(value))
                    .ok_or_else(overflow)?;
                defined.insert(symbol.index().0, address);
                if slot.text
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
                let value = usize::try_from(symbol.address()).map_err(|_| {
                    ImageError::Layout(format!(
                        "absolute symbol `{}` does not fit this host",
                        symbol.name().unwrap_or("<unnamed>")
                    ))
                })?;
                defined.insert(symbol.index().0, value);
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
                RelocationTarget::Section(index) => match slot_of.get(&index.0) {
                    Some(section_slot) => {
                        base.checked_add(section_slot.offset).ok_or_else(overflow)?
                    }
                    None => return Err(ImageError::MissingSymbol(symbol_name)),
                },
                _ => return Err(ImageError::MissingSymbol(symbol_name)),
            };
            let addend = relocation.addend();
            let size = relocation.size();
            let width = match size {
                64 => 8,
                32 => 4,
                _ => {
                    return Err(ImageError::UnsupportedRelocation {
                        kind: relocation.kind(),
                        size,
                        symbol: symbol_name,
                    });
                }
            };
            // The relocated operand has to sit wholly inside the section that
            // carries the relocation, so a crafted offset cannot address bytes
            // the mapping never reserved for it (§12.7 safety).
            let Some(from) = usize::try_from(offset).ok() else {
                return Err(outside_section(&section, offset, width));
            };
            let Some(end) = from.checked_add(width) else {
                return Err(outside_section(&section, offset, width));
            };
            if end > slot.len {
                return Err(outside_section(&section, offset, width));
            }
            let where_ = slot.offset.checked_add(from).ok_or_else(overflow)?;
            let place = base.checked_add(where_).ok_or_else(overflow)?;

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
                        let slot_offset =
                            got_slot(&mut got, &mut mapping, got_base, index.0, target)?;
                        base.checked_add(slot_offset).ok_or_else(overflow)?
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
                if !mapping.write(where_, &patched.to_le_bytes()) {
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
                    let slot_offset = got_slot(&mut got, &mut mapping, got_base, index.0, target)?;
                    relative(base.saturating_add(slot_offset))
                }
                kind => {
                    return Err(ImageError::UnsupportedRelocation {
                        kind,
                        size,
                        symbol: symbol_name,
                    });
                }
            };
            let range_error =
                || ImageError::Overflow(format!("{symbol_name}+{addend} at {place:#x}"));
            // `width` already matched an implemented operand size above.
            let mut operand = [0u8; 8];
            match width {
                8 => operand.copy_from_slice(
                    &i64::try_from(value)
                        .map_err(|_| range_error())?
                        .to_le_bytes(),
                ),
                _ => operand[..4].copy_from_slice(
                    &i32::try_from(value)
                        .map_err(|_| range_error())?
                        .to_le_bytes(),
                ),
            }
            if !mapping.write(where_, &operand[..width]) {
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

    /// Adds `symbols` to the writer's `section` and records their ids.
    fn add_fixture_symbols(
        object: &mut object::write::Object<'_>,
        section: object::write::SymbolSection,
        kind: object::SymbolKind,
        symbols: &[(&'static str, u64)],
        ids: &mut BTreeMap<&'static str, object::write::SymbolId>,
    ) {
        use object::write::Symbol;
        use object::{SymbolFlags, SymbolScope};
        for (name, value) in symbols {
            let id = object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: *value,
                size: 0,
                kind,
                scope: SymbolScope::Dynamic,
                weak: false,
                section,
                flags: SymbolFlags::None,
            });
            ids.insert(*name, id);
        }
    }

    /// Id of the symbol `name`, added as an undefined external on first use.
    fn fixture_symbol_id(
        object: &mut object::write::Object<'_>,
        ids: &mut BTreeMap<&'static str, object::write::SymbolId>,
        name: &'static str,
    ) -> object::write::SymbolId {
        use object::write::{Symbol, SymbolSection};
        use object::{SymbolFlags, SymbolKind, SymbolScope};
        *ids.entry(name).or_insert_with(|| {
            object.add_symbol(Symbol {
                name: name.as_bytes().to_vec(),
                value: 0,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            })
        })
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
        use object::write::{Object, Relocation as WriteReloc, SymbolSection};
        use object::{Architecture, Endianness, RelocationEncoding, SymbolKind};

        let mut object = Object::new(format, Architecture::X86_64, Endianness::Little);
        // Mach-O readers classify sections by segment/name, not header flags.
        let ((text_seg, text_name), (data_seg, data_name)) = if format == BinaryFormat::MachO {
            (
                (b"__TEXT".to_vec(), b"__text".to_vec()),
                (b"__TEXT".to_vec(), b"__const".to_vec()),
            )
        } else {
            (
                (Vec::new(), b".text".to_vec()),
                (Vec::new(), b".rodata".to_vec()),
            )
        };
        let text_id = object.add_section(text_seg, text_name, SectionKind::Text);
        object.append_section_data(text_id, text, 16);
        let data_id = object.add_section(data_seg, data_name, SectionKind::ReadOnlyData);
        object.append_section_data(data_id, rodata, 1);
        let mut symbol_ids = BTreeMap::new();
        add_fixture_symbols(
            &mut object,
            SymbolSection::Section(text_id),
            SymbolKind::Text,
            text_symbols,
            &mut symbol_ids,
        );
        add_fixture_symbols(
            &mut object,
            SymbolSection::Section(data_id),
            SymbolKind::Data,
            data_symbols,
            &mut symbol_ids,
        );
        for reloc in relocs {
            let symbol = fixture_symbol_id(&mut object, &mut symbol_ids, reloc.symbol);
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
    fn loading_an_image_barriers_the_executable_region() {
        // The loader writes code and relocations into the mapping, then seals
        // it; the seal is a publication point, so it must apply the coherence
        // barrier before any caller can execute the entry.
        let bytes = helper_and_entry(HostTarget::local().format);
        let before = crate::mem::icache_barriers();
        let image = load_object(&bytes, "coral_main", |name| {
            panic!("unexpected import `{name}`")
        })
        .expect("object loads");
        assert!(
            crate::mem::icache_barriers() > before,
            "sealing the loaded image applied the coherence barrier"
        );
        assert!(image.mapping_len() > 0, "the image is mapped and sealed");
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
        use object::write::{Object, Relocation as WriteReloc, SymbolSection};
        use object::{Architecture, Endianness, RelocationFlags, SymbolKind};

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
        add_fixture_symbols(
            &mut object,
            SymbolSection::Section(text_id),
            SymbolKind::Text,
            text_symbols,
            &mut symbol_ids,
        );
        add_fixture_symbols(
            &mut object,
            SymbolSection::Section(data_id),
            SymbolKind::Data,
            data_symbols,
            &mut symbol_ids,
        );
        for reloc in relocs {
            let symbol = fixture_symbol_id(&mut object, &mut symbol_ids, reloc.symbol);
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
        // Each case relocates a two-instruction `coral_main` whose first word
        // and relocation type form the combination under test.
        let fixture_with = |word: u32, r_type: u8| {
            let mut text = Vec::new();
            text.extend_from_slice(&word.to_le_bytes());
            text.extend_from_slice(&0xD65F_03C0u32.to_le_bytes());
            aarch64_fixture(
                &text,
                &[("coral_main", 0), ("helper", 4)],
                &[],
                &[],
                &[ArmReloc {
                    offset: 0,
                    r_type,
                    addend: 0,
                    symbol: "helper",
                }],
            )
        };

        // PAGEOFF12 against a BL instruction: not an ADD or load/store.
        let bytes = fixture_with(0x9400_0000, object::macho::ARM64_RELOC_PAGEOFF12);
        let error = load_object(&bytes, "coral_main", |_| None).expect_err("bad encoding");
        assert!(matches!(error, ImageError::UnsupportedRelocation { .. }));

        // BRANCH26 whose instruction already spells the largest positive
        // imm26 addend: helper + 0x01FF_FFFF << 2 folds past the ±128 MiB
        // range.
        let bytes = fixture_with(0x95FF_FFFF, object::macho::ARM64_RELOC_BRANCH26);
        let error = load_object(&bytes, "coral_main", |_| None).expect_err("range");
        assert!(matches!(error, ImageError::Overflow(_)));
    }

    /// Builds a single-section object with a caller-chosen alignment, symbol
    /// value and (optionally) one 64-bit absolute relocation at a
    /// caller-chosen offset — the shapes a crafted cache entry can carry.
    fn crafted(
        format: BinaryFormat,
        architecture: object::Architecture,
        endianness: object::Endianness,
        text: &[u8],
        align: u64,
        symbol_value: u64,
        reloc: Option<u64>,
    ) -> Vec<u8> {
        use object::write::{Object, Relocation, Symbol, SymbolSection};
        use object::{RelocationEncoding, RelocationFlags, SymbolKind, SymbolScope};

        let macho = format == BinaryFormat::MachO;
        let mut object = Object::new(format, architecture, endianness);
        let (segment, name) = if macho {
            (b"__TEXT".to_vec(), b"__text".to_vec())
        } else {
            (Vec::new(), b".text".to_vec())
        };
        let section = object.add_section(segment, name, SectionKind::Text);
        object.append_section_data(section, text, align);
        let symbol = object.add_symbol(Symbol {
            name: b"coral_main".to_vec(),
            value: symbol_value,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Dynamic,
            weak: false,
            section: SymbolSection::Section(section),
            flags: object::SymbolFlags::None,
        });
        if let Some(offset) = reloc {
            object
                .add_relocation(
                    section,
                    Relocation {
                        offset,
                        symbol,
                        addend: 0,
                        flags: RelocationFlags::Generic {
                            kind: RelocationKind::Absolute,
                            encoding: RelocationEncoding::Generic,
                            size: 64,
                        },
                    },
                )
                .expect("crafted relocation");
        }
        object.write().expect("crafted object writes")
    }

    #[test]
    fn alignment_arithmetic_stays_inside_the_address_space() {
        assert_eq!(align_up(0, 1), Some(0));
        assert_eq!(align_up(3, 4), Some(4));
        assert_eq!(align_up(usize::MAX - 1, 2), Some(usize::MAX - 1));
        assert_eq!(align_up(usize::MAX, 2), None);
        assert_eq!(align_up(usize::MAX - 3, 8), None);
    }

    #[test]
    fn unusable_section_alignments_are_rejected() {
        // Helper level: anything not a sane power of two cannot be a slot.
        for align in [3u64, 5, u64::MAX, 1 << 40, 1 << 62, 1 << 63] {
            assert!(
                matches!(section_align(align), Err(ImageError::Layout(_))),
                "align {align:#x}"
            );
        }
        assert_eq!(section_align(0).expect("zero means one"), 1);
        assert_eq!(section_align(1).expect("byte aligned"), 1);
        assert_eq!(section_align(16).expect("native align"), 16);
        assert_eq!(
            section_align(MAX_SECTION_ALIGN as u64).expect("largest honoured"),
            MAX_SECTION_ALIGN
        );
    }

    #[test]
    fn crafted_section_alignments_are_rejected() {
        // Anything past the largest honoured alignment must be refused before the
        // slot arithmetic; the object writer pads to the alignment it is given, so
        // the fixtures use values just above the limit instead of `1 << 62`.
        for align in [1u64 << 21, 1 << 22] {
            let bytes = crafted(
                BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
                &[0xC3],
                align,
                0,
                None,
            );
            let error = load_object(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            })
            .expect_err("alignment must be rejected");
            assert!(
                matches!(&error, ImageError::Layout(message) if message.contains("alignment")),
                "align {align:#x}: {error:?}"
            );
        }
    }

    #[test]
    fn relocation_writes_outside_their_section_are_rejected() {
        // Four-byte `text`, so any operand place at or past offset 8 leaves it.
        for offset in [8u64, 12, 0xFFF, 0x7fff_ffff_ffff_fff8] {
            let bytes = crafted(
                BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
                &[0xC3u8; 4],
                16,
                0,
                Some(offset),
            );
            let error = load_object(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            })
            .expect_err("relocation offset must be bounded");
            assert!(
                matches!(error, ImageError::Layout(_)),
                "offset {offset:#x}: {error:?}"
            );
        }
    }

    #[test]
    fn symbol_values_beyond_their_section_are_rejected() {
        for value in [4u64, 0x1000, u64::MAX] {
            let bytes = crafted(
                BinaryFormat::Elf,
                object::Architecture::X86_64,
                object::Endianness::Little,
                &[0xC3u8; 4],
                16,
                value,
                None,
            );
            let error = load_object(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            })
            .expect_err("symbol value {value} is outside the section");
            assert!(
                matches!(error, ImageError::Layout(_)),
                "value {value:#x}: {error:?}"
            );
        }
    }

    #[test]
    fn images_of_another_host_never_reach_memory() {
        let host = HostTarget::local();
        let formats = [BinaryFormat::Elf, BinaryFormat::Coff, BinaryFormat::MachO];
        for format in formats {
            let bytes = crafted(
                format,
                host.architecture,
                host.endianness,
                &[0xC3],
                16,
                0,
                None,
            );
            let outcome = load_object_for_host(&bytes, "coral_main", |name| {
                panic!("unexpected import `{name}`")
            });
            if format == host.format {
                assert!(outcome.is_ok(), "native {format:?}: {:?}", outcome.err());
            } else {
                assert!(
                    matches!(&outcome, Err(ImageError::IncompatibleHost(message)) if message.contains("format")),
                    "{format:?} must be refused: {outcome:?}"
                );
            }
        }

        // The host's own format with a foreign instruction set is refused too.
        let foreign_arch = if host.architecture == object::Architecture::X86_64 {
            object::Architecture::Aarch64
        } else {
            object::Architecture::X86_64
        };
        let bytes = crafted(
            host.format,
            foreign_arch,
            host.endianness,
            &[0xC3],
            16,
            0,
            None,
        );
        let error = load_object_for_host(&bytes, "coral_main", |name| {
            panic!("unexpected import `{name}`")
        })
        .expect_err("foreign architecture");
        assert!(
            matches!(&error, ImageError::IncompatibleHost(message) if message.contains("architecture")),
            "{error:?}"
        );
    }

    #[test]
    fn host_differences_name_format_architecture_and_byte_order() {
        let host = HostTarget::local();
        let bytes = crafted(
            host.format,
            host.architecture,
            host.endianness,
            &[0xC3],
            16,
            0,
            None,
        );
        let native = object::File::parse(bytes.as_slice()).expect("native fixture parses");
        assert_eq!(host.difference(&native), None);

        let foreign_endian = if host.endianness == object::Endianness::Little {
            object::Endianness::Big
        } else {
            object::Endianness::Little
        };
        let wrong = HostTarget {
            endianness: foreign_endian,
            ..host
        };
        let message = wrong.difference(&native).expect("endianness differs");
        assert!(message.contains("bytes"), "{message}");
        let wrong = HostTarget {
            format: object::BinaryFormat::Xcoff,
            ..host
        };
        let message = wrong.difference(&native).expect("format differs");
        assert!(message.contains("format"), "{message}");
    }
}
