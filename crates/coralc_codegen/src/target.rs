//! Compilation target description shared by every backend.

use crate::CodegenError;
use crate::backend::ObjectFormat;

/// Byte order of scalar storage on a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Endianness {
    /// Least significant byte first.
    Little,
    /// Most significant byte first.
    Big,
}

/// Target a backend must honor (design §11.8, §13.1).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Target {
    /// Target triple such as `x86_64-pc-windows-msvc`.
    pub triple: String,
    /// Pointer width in bits.
    pub pointer_width: u32,
    /// Byte order of the target.
    pub endianness: Endianness,
}

impl Target {
    /// Derives pointer width and byte order from a triple.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::UnsupportedTarget`] when the architecture is
    /// outside the known set.
    pub fn new(triple: impl Into<String>) -> Result<Self, CodegenError> {
        let triple = triple.into();
        let (pointer_width, endianness) = architecture(&triple)?;
        Ok(Self {
            triple,
            pointer_width,
            endianness,
        })
    }

    /// Pointer size in bytes.
    #[must_use]
    pub fn pointer_bytes(&self) -> u64 {
        u64::from(self.pointer_width / 8)
    }

    /// Object file format the linker expects for this target.
    #[must_use]
    pub fn object_format(&self) -> ObjectFormat {
        let triple = self.triple.as_str();
        if triple.contains("windows") {
            ObjectFormat::Coff
        } else if triple.contains("apple") || triple.contains("darwin") || triple.contains("ios") {
            ObjectFormat::MachO
        } else if triple.starts_with("wasm") {
            ObjectFormat::Wasm
        } else {
            ObjectFormat::Elf
        }
    }
}

fn architecture(triple: &str) -> Result<(u32, Endianness), CodegenError> {
    let unsupported = || CodegenError::UnsupportedTarget {
        triple: triple.to_owned(),
    };
    let arch = triple.split('-').next().ok_or_else(unsupported)?;
    let shape = match arch {
        // `arm64` is Apple's spelling of `aarch64`; LLVM reports it (with the
        // OS version suffix) as the default triple on macOS hosts.
        "x86_64" | "amd64" | "aarch64" | "arm64" | "riscv64" | "riscv64gc" | "powerpc64le" => {
            (64, Endianness::Little)
        }
        "aarch64_be" | "powerpc64" | "s390x" => (64, Endianness::Big),
        "i386" | "i586" | "i686" | "x86" | "arm" | "armv7" | "thumbv7" | "riscv32" | "wasm32" => {
            (32, Endianness::Little)
        }
        "mips" | "powerpc" => (32, Endianness::Big),
        _ => return Err(unsupported()),
    };
    Ok(shape)
}

#[cfg(test)]
mod tests {
    use super::{Endianness, Target};
    use crate::CodegenError;
    use crate::backend::ObjectFormat;

    #[test]
    fn derives_pointer_width_and_byte_order() {
        let target = Target::new("x86_64-pc-windows-msvc").expect("known triple");
        assert_eq!(target.pointer_width, 64);
        assert_eq!(target.pointer_bytes(), 8);
        assert_eq!(target.endianness, Endianness::Little);
        assert_eq!(target.object_format(), ObjectFormat::Coff);
    }

    #[test]
    fn derives_big_endian_and_other_formats() {
        let target = Target::new("s390x-ibm-linux-gnu").expect("known triple");
        assert_eq!(target.endianness, Endianness::Big);
        assert_eq!(target.object_format(), ObjectFormat::Elf);
        let apple = Target::new("aarch64-apple-darwin").expect("known triple");
        assert_eq!(apple.object_format(), ObjectFormat::MachO);
        // LLVM's default triple on an Apple silicon host.
        let host = Target::new("arm64-apple-darwin27.2.0").expect("known triple");
        assert_eq!(host.pointer_width, 64);
        assert_eq!(host.object_format(), ObjectFormat::MachO);
        let wasm = Target::new("wasm32-unknown-unknown").expect("known triple");
        assert_eq!(wasm.pointer_width, 32);
        assert_eq!(wasm.object_format(), ObjectFormat::Wasm);
    }

    #[test]
    fn rejects_unknown_architecture() {
        let error = Target::new("mips64el-unknown-linux-gnuabi64").unwrap_err();
        assert_eq!(
            error,
            CodegenError::UnsupportedTarget {
                triple: "mips64el-unknown-linux-gnuabi64".to_owned()
            }
        );
    }
}
