//! Type layout and calling convention mapping (design §13.1, §13.2).
//!
//! The mapping is backend-agnostic: a backend only reads [`TypeLayout`] and
//! [`Abi`] so every backend agrees on sizes, alignment and the register/memory
//! split of arguments. Aggregates gain field layouts in the slice that lowers
//! them; until then [`layout_of`] rejects them explicitly.

use coralc_typeck::{FloatTy, IntTy, Ty, UintTy};

use crate::CodegenError;
use crate::target::Target;

/// Storage class of a scalar Coral type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScalarKind {
    /// `bool`, one byte, values `0` and `1`.
    Bool,
    /// `char`, a 32-bit code point.
    Char,
    /// Integer of the given width and signedness.
    Int {
        /// Width in bits.
        bits: u32,
        /// Whether the value is signed.
        signed: bool,
    },
    /// IEEE 754 float of the given width.
    Float {
        /// Width in bits.
        bits: u32,
    },
}

/// How a Coral type occupies memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutKind {
    /// Zero-sized value such as `()`.
    Unit,
    /// One value of a scalar register class.
    Scalar(ScalarKind),
    /// Machine pointer: reference, raw pointer or function pointer.
    Pointer,
    /// Fields in declaration order with computed offsets.
    Record(Vec<FieldLayout>),
}

/// One field inside a record layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldLayout {
    /// Byte offset of the field from the record start.
    pub offset: u64,
    /// Layout of the field.
    pub layout: TypeLayout,
}

/// Size, alignment and shape of one Coral type on a target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeLayout {
    /// Size in bytes; zero for [`LayoutKind::Unit`].
    pub size: u64,
    /// Alignment in bytes; at least one.
    pub align: u32,
    /// Shape of the value.
    pub kind: LayoutKind,
}

impl TypeLayout {
    /// Returns whether the value travels in a scalar register.
    #[must_use]
    pub fn is_scalar(&self) -> bool {
        matches!(self.kind, LayoutKind::Scalar(_) | LayoutKind::Pointer)
    }

    /// Returns whether the value occupies no storage.
    #[must_use]
    pub fn is_zero_sized(&self) -> bool {
        self.size == 0
    }
}

/// Calling convention of one lowered callable (design §13.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Abi {
    /// Argument layouts in declaration order.
    pub params: Vec<TypeLayout>,
    /// Return layout; `None` for unit and never returns.
    pub ret: Option<TypeLayout>,
}

/// Computes the layout of a type on a target.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedType`] for aggregates and for types that
/// must not survive monomorphization (`Ty::Param`, `Ty::Infer`, `Ty::Error`).
pub fn layout_of(ty: &Ty, target: &Target) -> Result<TypeLayout, CodegenError> {
    let kind = match ty {
        Ty::Unit | Ty::Never => LayoutKind::Unit,
        Ty::Bool => LayoutKind::Scalar(ScalarKind::Bool),
        Ty::Char => LayoutKind::Scalar(ScalarKind::Char),
        Ty::Int(int) => LayoutKind::Scalar(ScalarKind::Int {
            bits: int_bits(*int, target)?,
            signed: true,
        }),
        Ty::Uint(uint) => LayoutKind::Scalar(ScalarKind::Int {
            bits: uint_bits(*uint, target)?,
            signed: false,
        }),
        Ty::Float(float) => LayoutKind::Scalar(ScalarKind::Float {
            bits: float_bits(*float)?,
        }),
        Ty::Ref { .. } | Ty::Ptr { .. } | Ty::Fn { .. } => LayoutKind::Pointer,
        other => {
            return Err(CodegenError::UnsupportedType {
                ty: format!("{other:?}"),
            });
        }
    };
    Ok(with_size_align(kind, target))
}

/// Whether a value of this type is copied by copying its bytes.
///
/// Backends use this to skip destructor and `Clone::clone` work: a
/// bitwise-copyable value never needs drop glue, and cloning it is a register
/// copy (design §7.3).
///
/// Monomorphization substitutes type parameters but keeps the drop kinds of
/// the generic body, so the backend asks the substituted type instead. Types
/// whose copy behavior a backend cannot see — declared types, external types
/// and trait objects — are conservatively treated as needing a destructor.
#[must_use]
pub fn bitwise_copyable(ty: &Ty) -> bool {
    match ty {
        Ty::Unit
        | Ty::Never
        | Ty::Bool
        | Ty::Char
        | Ty::Int(_)
        | Ty::Uint(_)
        | Ty::Float(_)
        | Ty::Ref { .. }
        | Ty::Ptr { .. }
        | Ty::Fn { .. } => true,
        Ty::Array(inner, _) => bitwise_copyable(inner),
        Ty::Tuple(items) => items.iter().all(bitwise_copyable),
        Ty::Str
        | Ty::String
        | Ty::Vec(_)
        | Ty::Slice(_)
        | Ty::Dyn(_)
        | Ty::ImplTrait(_)
        | Ty::Param { .. }
        | Ty::SelfType
        | Ty::Adt { .. }
        | Ty::External { .. }
        | Ty::Projection { .. }
        | Ty::Infer(_)
        | Ty::Error => false,
    }
}

/// Computes the calling convention of a callable from its signature types.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedType`] when any parameter or the return
/// type has no layout.
pub fn abi_of(params: &[Ty], ret: &Ty, target: &Target) -> Result<Abi, CodegenError> {
    let mut layouts = Vec::with_capacity(params.len());
    for param in params {
        let layout = layout_of(param, target)?;
        if !layout.is_zero_sized() {
            layouts.push(layout);
        }
    }
    let ret = layout_of(ret, target)?;
    Ok(Abi {
        params: layouts,
        ret: (!ret.is_zero_sized()).then_some(ret),
    })
}

/// Lays out record fields with natural alignment and trailing padding.
///
/// # Errors
///
/// Returns [`CodegenError::UnsupportedType`] when a field type has no layout.
pub fn record_of(fields: &[Ty], target: &Target) -> Result<TypeLayout, CodegenError> {
    let mut laid_out = Vec::with_capacity(fields.len());
    let mut offset = 0u64;
    let mut align = 1u32;
    for field in fields {
        let layout = layout_of(field, target)?;
        let field_align = u64::from(layout.align.max(1));
        offset = offset.next_multiple_of(field_align);
        laid_out.push(FieldLayout { offset, layout });
        align = align.max(u32::try_from(field_align).unwrap_or(u32::MAX));
        offset = offset.saturating_add(laid_out.last().map_or(0, |f| f.layout.size));
    }
    let size = offset.next_multiple_of(u64::from(align));
    Ok(TypeLayout {
        size,
        align,
        kind: LayoutKind::Record(laid_out),
    })
}

fn with_size_align(kind: LayoutKind, target: &Target) -> TypeLayout {
    let (size, align) = match &kind {
        LayoutKind::Unit => (0, 1),
        LayoutKind::Pointer => (
            target.pointer_bytes(),
            u32::try_from(target.pointer_bytes()).unwrap_or(u32::MAX),
        ),
        LayoutKind::Scalar(ScalarKind::Bool) => (1, 1),
        LayoutKind::Scalar(ScalarKind::Char) => (4, 4),
        LayoutKind::Scalar(ScalarKind::Int { bits, .. })
        | LayoutKind::Scalar(ScalarKind::Float { bits }) => {
            let bytes = u64::from(bits / 8);
            (bytes, (bits / 8).max(1))
        }
        LayoutKind::Record(fields) => {
            let align = fields
                .iter()
                .map(|field| field.layout.align)
                .max()
                .unwrap_or(1);
            let end = fields
                .iter()
                .map(|field| field.offset.saturating_add(field.layout.size))
                .max()
                .unwrap_or(0);
            (end.next_multiple_of(u64::from(align.max(1))), align)
        }
    };
    TypeLayout { size, align, kind }
}

fn int_bits(int: IntTy, target: &Target) -> Result<u32, CodegenError> {
    let bits = match int {
        IntTy::I8 => 8,
        IntTy::I16 => 16,
        IntTy::I32 => 32,
        IntTy::I64 => 64,
        IntTy::Isize => target.pointer_width,
        IntTy::I128 => {
            return Err(CodegenError::UnsupportedType {
                ty: "i128".to_owned(),
            });
        }
    };
    Ok(bits)
}

fn uint_bits(uint: UintTy, target: &Target) -> Result<u32, CodegenError> {
    let bits = match uint {
        UintTy::U8 => 8,
        UintTy::U16 => 16,
        UintTy::U32 => 32,
        UintTy::U64 => 64,
        UintTy::Usize => target.pointer_width,
        UintTy::U128 => {
            return Err(CodegenError::UnsupportedType {
                ty: "u128".to_owned(),
            });
        }
    };
    Ok(bits)
}

fn float_bits(float: FloatTy) -> Result<u32, CodegenError> {
    let bits = match float {
        FloatTy::F32 => 32,
        FloatTy::F64 => 64,
        FloatTy::F16 => {
            return Err(CodegenError::UnsupportedType {
                ty: "f16".to_owned(),
            });
        }
    };
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use coralc_typeck::{FloatTy, IntTy, Ty, UintTy};

    use super::{LayoutKind, ScalarKind, abi_of, layout_of, record_of};
    use crate::CodegenError;
    use crate::target::Target;

    fn target() -> Target {
        Target::new("x86_64-pc-windows-msvc").expect("known triple")
    }

    #[test]
    fn lays_out_scalars() {
        let target = target();
        let int = layout_of(&Ty::Int(IntTy::I32), &target).expect("i32 layout");
        assert_eq!((int.size, int.align), (4, 4));
        assert_eq!(
            int.kind,
            LayoutKind::Scalar(ScalarKind::Int {
                bits: 32,
                signed: true
            })
        );
        let uint = layout_of(&Ty::Uint(UintTy::Usize), &target).expect("usize layout");
        assert_eq!((uint.size, uint.align), (8, 8));
        let float = layout_of(&Ty::Float(FloatTy::F64), &target).expect("f64 layout");
        assert_eq!(
            float.kind,
            LayoutKind::Scalar(ScalarKind::Float { bits: 64 })
        );
        let boolean = layout_of(&Ty::Bool, &target).expect("bool layout");
        assert_eq!((boolean.size, boolean.align), (1, 1));
        assert!(
            layout_of(&Ty::Unit, &target)
                .expect("unit layout")
                .is_zero_sized()
        );
    }

    #[test]
    fn lays_out_pointers_at_pointer_width() {
        let target = target();
        let reference = Ty::Ref {
            region: coralc_typeck::Region::Static,
            mutable: false,
            inner: Box::new(Ty::Int(IntTy::I32)),
        };
        let layout = layout_of(&reference, &target).expect("reference layout");
        assert_eq!(layout.kind, LayoutKind::Pointer);
        assert_eq!(layout.size, target.pointer_bytes());
    }

    #[test]
    fn rejects_types_without_layout() {
        let target = target();
        let error = layout_of(&Ty::Vec(Box::new(Ty::Int(IntTy::I8))), &target).unwrap_err();
        assert!(matches!(error, CodegenError::UnsupportedType { .. }));
        let wide = layout_of(&Ty::Int(IntTy::I128), &target).unwrap_err();
        assert!(matches!(wide, CodegenError::UnsupportedType { .. }));
    }

    #[test]
    fn computes_record_offsets_and_padding() {
        let target = target();
        let fields = [
            Ty::Uint(UintTy::U8),
            Ty::Int(IntTy::I64),
            Ty::Int(IntTy::I32),
        ];
        let layout = record_of(&fields, &target).expect("record layout");
        assert_eq!((layout.size, layout.align), (24, 8));
        let LayoutKind::Record(fields) = &layout.kind else {
            panic!("expected a record");
        };
        let offsets: Vec<u64> = fields.iter().map(|field| field.offset).collect();
        assert_eq!(offsets, vec![0, 8, 16]);
    }

    #[test]
    fn drops_zero_sized_signature_slots() {
        let target = target();
        let abi = abi_of(
            &[Ty::Unit, Ty::Int(IntTy::I32), Ty::Unit],
            &Ty::Unit,
            &target,
        )
        .expect("abi");
        assert_eq!(abi.params.len(), 1);
        assert_eq!(abi.ret, None);
    }
}
