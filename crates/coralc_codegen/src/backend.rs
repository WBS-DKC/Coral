//! Backend trait and object image contract (design §7.5, §11.4, §11.8).

use coralc_mono::MonoOutput;

use crate::CodegenError;
use crate::target::Target;

/// Object file format of an emitted image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectFormat {
    /// Windows COFF.
    Coff,
    /// ELF for Unix-like targets.
    Elf,
    /// Mach-O for Apple targets.
    MachO,
    /// WebAssembly object.
    Wasm,
}

/// Linkage of one emitted symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Linkage {
    /// Visible to the linker and to other objects.
    Export,
    /// Visible inside the object only.
    Local,
    /// Defined elsewhere; the linker must resolve it.
    Import,
}

/// Kind of one emitted symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SymbolKind {
    /// Executable code.
    Function,
    /// Writable data.
    Data,
    /// Read-only data such as constants.
    ReadOnly,
}

/// One symbol in an object image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// Linker-visible name.
    pub name: String,
    /// Kind of the symbol.
    pub kind: SymbolKind,
    /// Linkage of the symbol.
    pub linkage: Linkage,
}

/// Compiled object image handed to the linker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectImage {
    /// Format of [`ObjectImage::bytes`].
    pub format: ObjectFormat,
    /// Object file content.
    pub bytes: Vec<u8>,
    /// Symbols the linker consumes, in emission order.
    pub symbols: Vec<Symbol>,
}

/// Code generator contract (design §11.4).
///
/// A backend consumes [`MonoOutput`] and produces one [`ObjectImage`]. It must
/// be deterministic: the same input and target produce byte-identical output so
/// caches and cross-backend differential tests stay meaningful (design §11.2).
pub trait Backend {
    /// Stable backend identifier used in caches, metadata and link checks.
    fn name(&self) -> &'static str;

    /// Compiles every codegen unit into one object image.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError`] when a unit cannot be lowered or the backend
    /// itself fails; both are internal compiler errors (design C11).
    fn compile(
        &mut self,
        output: &MonoOutput,
        target: &Target,
    ) -> Result<ObjectImage, CodegenError>;

    /// Compiles the selected instances into one object image.
    ///
    /// `selection` holds indices into `output.instances`, normally one
    /// [`CodegenUnit`](coralc_mono::CodegenUnit). Callees outside the
    /// selection still resolve against the whole output, so calls to other
    /// units import the same mangled symbols the defining unit exports
    /// (design §11.4). The default implementation accepts only the full
    /// selection and delegates to [`Backend::compile`].
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError`] when an instance cannot be lowered, the
    /// selection is only whole-program, or the backend itself fails.
    fn compile_selected(
        &mut self,
        output: &MonoOutput,
        target: &Target,
        selection: &[usize],
    ) -> Result<ObjectImage, CodegenError> {
        let whole = selection.len() == output.instances.len()
            && selection.iter().copied().eq(0..output.instances.len());
        if whole {
            return self.compile(output, target);
        }
        Err(CodegenError::Backend {
            backend: self.name(),
            instance: "<selection>".to_owned(),
            detail: "this backend only compiles whole programs".to_owned(),
        })
    }
}
