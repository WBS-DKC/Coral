//! Binding build-time JIT images inside AOT executables (compiler design
//! §12.5).
//!
//! An executable whose program mixes `#[aot]`/`#[auto]` code with `#[jit]`
//! instances carries the JIT instances as one embedded Cranelift object. The
//! AOT object emits a stub per JIT instance whose body loads a function
//! pointer cell and forwards the call with the instance's own signature.
//! [`coral_jit_boot`] runs at the top of the generated `coral_main` wrapper,
//! loads the embedded image through the same relocating loader as the JIT
//! cache (§12.7) and writes every resolved export into its stub cell. Cells
//! start out pointing at [`coral_jit_unbound`], so a call ahead of a failed
//! boot aborts instead of executing garbage.
//!
//! The resolver order mirrors link-time behavior: program symbols defined by
//! the AOT object (passed as the import table) come first, then the `coral_*`
//! runtime symbols of [`crate::host::host_symbols`].

use crate::host::host_symbols;
use crate::image::load_object_exports;

/// One row of either boot table: a mangled symbol name plus its payload.
///
/// Import rows set `value` to the address of the AOT definition (the object
/// carries a relocation, so the linker fills it). Stub rows set `value` to
/// the address of the stub's function pointer cell; the boot overwrites the
/// cell, never the table.
#[repr(C)]
pub struct BootEntry {
    /// First byte of the symbol name (ASCII, not NUL-terminated).
    pub name: *const u8,
    /// Length of the symbol name in bytes.
    pub name_len: usize,
    /// Import rows: the AOT definition's address. Stub rows: the address of
    /// a pointer-sized cell that receives the image address.
    pub value: usize,
}

fn name_of(entry: &BootEntry) -> Result<&str, ()> {
    if entry.name.is_null() {
        return Err(());
    }
    // SAFETY: the compiler-generated tables point at compile-time byte
    // strings of the executable that live for the process lifetime.
    let bytes = unsafe { std::slice::from_raw_parts(entry.name, entry.name_len) };
    std::str::from_utf8(bytes).map_err(|_| ())
}

fn fail(message: &str) -> ! {
    eprintln!("coral: booting the embedded JIT image failed: {message}");
    std::process::abort()
}

/// Resolves every stub against the embedded image and fills its cell.
///
/// Aborts the process on any failure: an executable that cannot bind its
/// `#[jit]` instances must not run with stale or unbound stubs (§12.5).
///
/// # Safety
///
/// All pointers must reference data embedded in the calling executable:
/// `image`/`image_len` the JIT image bytes, `imports`/`import_count` and
/// `stubs`/`stub_count` the boot tables. The stub cells must be uniquely
/// owned pointer-sized writable cells that stay addressable for the process
/// lifetime; they are written exactly once per row here.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn coral_jit_boot(
    image: *const u8,
    image_len: usize,
    imports: *const BootEntry,
    import_count: usize,
    stubs: *const BootEntry,
    stub_count: usize,
) {
    if image.is_null() {
        fail("the embedded image is missing");
    }
    // SAFETY: guaranteed by the caller contract documented above.
    let image_bytes = unsafe { std::slice::from_raw_parts(image, image_len) };
    let imports: &[BootEntry] = if import_count == 0 {
        &[]
    } else {
        if imports.is_null() {
            fail("the import table is missing");
        }
        // SAFETY: same contract; tables are compile-time data.
        unsafe { std::slice::from_raw_parts(imports, import_count) }
    };
    let stubs: &[BootEntry] = if stub_count == 0 {
        &[]
    } else {
        if stubs.is_null() {
            fail("the stub table is missing");
        }
        // SAFETY: same contract; tables are compile-time data.
        unsafe { std::slice::from_raw_parts(stubs, stub_count) }
    };

    let mut import_map: Vec<(&str, usize)> = Vec::with_capacity(imports.len());
    for entry in imports {
        match name_of(entry) {
            Ok(name) => import_map.push((name, entry.value)),
            Err(()) => fail("an import name is not valid UTF-8"),
        }
    }
    let hosts = host_symbols();
    let loaded = match load_object_exports(image_bytes, |name| {
        import_map
            .iter()
            .find(|(symbol, _)| *symbol == name)
            .map(|(_, address)| *address)
            .or_else(|| {
                hosts
                    .iter()
                    .find(|(symbol, _)| *symbol == name)
                    .map(|(_, address)| *address)
            })
    }) {
        Ok(loaded) => loaded,
        Err(error) => fail(&error.to_string()),
    };

    for stub in stubs {
        let Ok(name) = name_of(stub) else {
            fail("a stub name is not valid UTF-8");
        };
        let Some((_, address)) = loaded.symbols().iter().find(|(symbol, _)| symbol == name) else {
            fail(&format!("the embedded image does not define `{name}`"));
        };
        if stub.value == 0 {
            fail(&format!("the stub cell of `{name}` is missing"));
        }
        // SAFETY: the caller guarantees a unique writable cell per stub row;
        // it receives the image address and is only read afterwards by the
        // stub's indirect call.
        unsafe { *(stub.value as *mut usize) = *address };
    }
    // The image's executable mapping must outlive every later call through a
    // stub cell; the process itself owns it now.
    std::mem::forget(loaded);
}

/// Target of a stub cell before [`coral_jit_boot`] fills it.
///
/// Reaching this function means a `#[jit]` instance was called although the
/// embedded image was never bound — a compiler or linker defect that must
/// abort rather than execute an invalid pointer.
#[unsafe(no_mangle)]
pub extern "C" fn coral_jit_unbound() -> ! {
    eprintln!("coral: a `#[jit]` function was called before its embedded image was bound");
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::HostTarget;
    use object::write::{Object, Relocation, Symbol, SymbolSection};
    use object::{
        BinaryFormat, RelocationEncoding, RelocationFlags, RelocationKind, SectionKind,
        SymbolFlags, SymbolKind, SymbolScope,
    };

    /// Mach-O spells C symbols with a leading underscore, which the loader strips.
    fn spelled(name: &[u8], macho: bool) -> Vec<u8> {
        if macho {
            let mut with_underscore = b"_".to_vec();
            with_underscore.extend_from_slice(name);
            with_underscore
        } else {
            name.to_vec()
        }
    }

    /// Builds a host-shaped one-section object exporting `coral_probe` at
    /// offset 0 of `text`; `import` optionally becomes an undefined symbol
    /// referenced by a 64-bit absolute relocation at offset 0. The embedded
    /// image of a real boot is the host's own object, so the fixture has to be
    /// one too for the loader's host gate.
    fn fixture(text: &[u8], import: Option<&[u8]>) -> Vec<u8> {
        let host = HostTarget::local();
        let macho = host.format == BinaryFormat::MachO;
        let mut object = Object::new(host.format, host.architecture, host.endianness);
        let (segment, name) = if macho {
            (b"__TEXT".to_vec(), b"__text".to_vec())
        } else {
            (Vec::new(), b".text".to_vec())
        };
        let section = object.add_section(segment, name, SectionKind::Text);
        object.append_section_data(section, text, 16);
        object.add_symbol(Symbol {
            name: spelled(b"coral_probe", macho),
            value: 0,
            size: 0,
            kind: SymbolKind::Text,
            scope: SymbolScope::Dynamic,
            weak: false,
            section: SymbolSection::Section(section),
            flags: SymbolFlags::None,
        });
        if let Some(name) = import {
            let symbol = object.add_symbol(Symbol {
                name: spelled(name, macho),
                value: 0,
                size: 0,
                kind: SymbolKind::Text,
                scope: SymbolScope::Dynamic,
                weak: false,
                section: SymbolSection::Undefined,
                flags: SymbolFlags::None,
            });
            object
                .add_relocation(
                    section,
                    Relocation {
                        offset: 0,
                        symbol,
                        addend: 0,
                        flags: RelocationFlags::Generic {
                            kind: RelocationKind::Absolute,
                            encoding: RelocationEncoding::Generic,
                            size: 64,
                        },
                    },
                )
                .expect("fixture relocation");
        }
        object.write().expect("fixture object writes")
    }

    fn boot(image: &[u8], cell: &mut usize) {
        let name = b"coral_probe";
        let stubs = [BootEntry {
            name: name.as_ptr(),
            name_len: name.len(),
            value: std::ptr::addr_of_mut!(*cell) as usize,
        }];
        // SAFETY: the fixture bytes and table outlive the call; the cell is
        // a unique writable pointer-sized object, written exactly once.
        unsafe {
            coral_jit_boot(
                image.as_ptr(),
                image.len(),
                std::ptr::null(),
                0,
                stubs.as_ptr(),
                stubs.len(),
            );
        }
    }

    #[test]
    fn boot_fills_stub_cells_with_image_exports() {
        let image = fixture(&[0xC3], None);
        let mut cell: usize = coral_jit_unbound as *const () as usize;
        boot(&image, &mut cell);
        assert_ne!(
            cell, coral_jit_unbound as *const () as usize,
            "the boot must rebind the cell"
        );
        assert_ne!(cell, 0);
    }

    #[test]
    fn host_runtime_symbols_satisfy_image_imports() {
        // The image imports `coral_write` (a runtime symbol, not an AOT
        // definition); the boot must resolve it through `host_symbols` and
        // still bind the stub cell.
        let image = fixture(&[0, 0, 0, 0, 0, 0, 0, 0, 0xC3], Some(b"coral_write"));
        let mut cell: usize = 0;
        boot(&image, &mut cell);
        assert_ne!(cell, 0);
    }

    #[test]
    fn unbound_trap_is_distinct_from_zero() {
        assert_ne!(coral_jit_unbound as *const () as usize, 0);
    }
}
