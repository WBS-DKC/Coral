//! Backend-agnostic code generation interface for Coral.
//!
//! This crate fixes the contract every backend implements (compiler design
//! §7.5, §11.4, §13.1, §13.2): the compilation [`Target`], the type layout and
//! calling convention mapping in [`abi`], and the [`Backend`] trait that turns
//! monomorphized MIR into one object image for the linker.
//!
//! Backends consume MonoMIR only. Trait solving, borrow checking and tag
//! analysis finished upstream, so this crate never calls an analysis query; the
//! dependency on `coralc_typeck` is limited to the read-only [`Ty`]
//! representation that MonoMIR carries (engineering standard §7 dependency
//! direction).
//!
//! [`Ty`]: coralc_typeck::Ty

pub mod abi;
mod backend;
pub mod body;
mod error;
pub mod literals;
pub mod lower_helpers;
pub mod symbols;
mod target;

pub use backend::{Backend, Linkage, ObjectFormat, ObjectImage, Symbol, SymbolKind};
pub use body::{BodyLocals, parameter_types};
pub use coralc_mono::{CodegenUnit, Instance, MonoOutput};
pub use error::{CodegenError, unsupported_mir, unsupported_type};
pub use lower_helpers::{
    BlockSink, StatementAction, binary_operand_ty, block_ref, classify_statement,
    lower_body_blocks, no_register_storage, opaque_argument_constant, reject_projections,
    resolve_instance, untyped_constant,
};
pub use target::{Endianness, Target};
