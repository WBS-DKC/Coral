//! Coral GPU runtime: CUDA driver discovery, buffers, FIFO streams, events
//! and kernel launch (compiler design §13.5; engineering standard §5.2 — this
//! crate is the registered exception for GPU driver FFI).
//!
//! The CUDA driver library (`nvcuda.dll` on Windows, `libcuda.so.1` /
//! `libcuda.so` on Linux) is loaded at runtime with `LoadLibraryW`/`dlopen`,
//! so the workspace builds and tests on hosts without any CUDA installation;
//! when the library is absent, loading reports a structured [`LoadError`].
//! Devices are described with the `coralc_device` vocabulary — backend
//! families stay deployment details — and every resource type ([`Buffer`],
//! [`PinnedBuffer`], [`ErrorSlot`], [`Stream`], [`Event`], [`Module`],
//! [`Kernel`]) owns its driver handle for a full lifetime. Contexts are
//! released only after the resources that use them: the device handle is
//! reference-counted and each resource holds one.
//!
//! # Thread affinity
//!
//! CUDA driver calls act on the calling thread's current context. The handle
//! types contain raw driver handles and are therefore neither [`Send`] nor
//! [`Sync`]; every public operation re-elects its device's primary context on
//! the calling thread, so multi-device code may interleave devices on one
//! thread, but handles must not move across threads until the asynchronous
//! layer adds per-worker context binding.
//!
//! # Scope
//!
//! This slice covers discovery, buffer upload/download, unified and pinned
//! memory, asynchronous copies, FIFO streams, events, device-side error
//! slots, PTX module loading and kernel launch with the scalar/pointer
//! argument packer. The cross-family interoperability layer belongs to a
//! later D9 slice.

#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

mod buffer;
mod device;
mod driver;
mod error;
mod error_slot;
mod loader;
mod module;
mod pinned;
mod stream;
mod sys;

pub use buffer::Buffer;
pub use device::Device;
pub use driver::Gpu;
pub use error::{CudaError, GpuError, KernelAbort, LoadError};
pub use error_slot::ErrorSlot;
pub use module::{Kernel, Module};
pub use pinned::PinnedBuffer;
pub use stream::{Arg, Event, LaunchConfig, Stream};
