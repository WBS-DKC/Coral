//! FIFO streams, events and kernel launch.

use std::ffi::c_void;

use coralc_device::{NoSuitableDevice, RequirementSet};

use crate::buffer::Buffer;
use crate::device::Device;
use crate::error::{GpuError, is_trap_status};
use crate::error_slot::ErrorSlot;
use crate::module::Kernel;
use crate::sys::{CREATE_DEFAULT, CUdevice, CUevent, CUstream};

/// Geometry of one kernel launch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchConfig {
    /// Grid dimensions (blocks) in x, y, z order.
    pub grid: [u32; 3],
    /// Workgroup dimensions (threads per block) in x, y, z order.
    pub block: [u32; 3],
    /// Dynamic workgroup-shared memory in bytes.
    pub shared_bytes: u32,
}

impl LaunchConfig {
    /// A launch without dynamic shared memory.
    #[must_use]
    pub fn new(grid: [u32; 3], block: [u32; 3]) -> Self {
        Self {
            grid,
            block,
            shared_bytes: 0,
        }
    }
}

/// One kernel argument.
///
/// Arguments marshal as little-endian cells of eight bytes — the
/// execution-model ABI the device entry points and the host-side launcher
/// share. [`Arg::Buffer`] passes the buffer's device address, matching
/// pointer parameters of device PTX; scalars fill the cell from byte zero.
#[derive(Clone, Copy)]
pub enum Arg<'a> {
    /// Device address of a buffer allocated by this runtime.
    Buffer(&'a Buffer),
    /// Device address of an error slot's status cell.
    ErrorSlot(&'a ErrorSlot),
    /// A raw device address, for views into a buffer.
    Address(u64),
    /// Unsigned 8-bit scalar.
    U8(u8),
    /// Unsigned 16-bit scalar.
    U16(u16),
    /// Unsigned 32-bit scalar.
    U32(u32),
    /// Unsigned 64-bit scalar.
    U64(u64),
    /// Signed 8-bit scalar.
    I8(i8),
    /// Signed 16-bit scalar.
    I16(i16),
    /// Signed 32-bit scalar.
    I32(i32),
    /// Signed 64-bit scalar.
    I64(i64),
    /// 32-bit float.
    F32(f32),
    /// 64-bit float.
    F64(f64),
}

impl Arg<'_> {
    fn cell(&self) -> [u8; 8] {
        let mut cell = [0u8; 8];
        match self {
            Arg::Buffer(buffer) => cell = buffer.device_address().to_le_bytes(),
            Arg::ErrorSlot(slot) => cell = slot.device_address().to_le_bytes(),
            Arg::Address(address) => cell = address.to_le_bytes(),
            Arg::U64(value) => cell = value.to_le_bytes(),
            Arg::I64(value) => cell = value.to_le_bytes(),
            Arg::F64(value) => cell = value.to_le_bytes(),
            Arg::U32(value) => cell[..4].copy_from_slice(&value.to_le_bytes()),
            Arg::I32(value) => cell[..4].copy_from_slice(&value.to_le_bytes()),
            Arg::F32(value) => cell[..4].copy_from_slice(&value.to_le_bytes()),
            Arg::U16(value) => cell[..2].copy_from_slice(&value.to_le_bytes()),
            Arg::I16(value) => cell[..2].copy_from_slice(&value.to_le_bytes()),
            Arg::U8(value) => cell[0] = *value,
            Arg::I8(value) => cell[0] = *value as u8,
        }
        cell
    }
}

/// Packs argument cells and returns pointers into them.
///
/// The cells must outlive the launch call: the driver reads the values while
/// `cuLaunchKernel` executes, not after it returns.
fn pack(args: &[Arg<'_>]) -> (Vec<[u8; 8]>, Vec<*mut c_void>) {
    let mut cells: Vec<[u8; 8]> = args.iter().map(Arg::cell).collect();
    let pointers = cells
        .iter_mut()
        .map(|cell| cell.as_mut_ptr().cast::<c_void>())
        .collect();
    (cells, pointers)
}

/// FIFO stream: queued operations complete in issue order.
///
/// Dropping the stream waits for its queued work and destroys it; explicit
/// synchronisation points stay visible in the program instead of hiding in
/// the destructor.
pub struct Stream {
    device: Device,
    handle: CUstream,
}

impl Stream {
    pub(crate) fn new(device: Device, handle: CUstream) -> Self {
        Self { device, handle }
    }

    /// Raw `CUstream` handle for `gpu::raw` interop.
    ///
    /// The handle belongs to this stream: callers must not destroy it and
    /// must not use it after the stream is dropped.
    #[must_use]
    pub fn raw_stream(&self) -> *mut std::ffi::c_void {
        self.handle
    }

    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    /// Records `event` at the current tail of this stream.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for an event of another device
    /// and the driver error when the record fails.
    pub fn record(&self, event: &Event) -> Result<(), GpuError> {
        self.check_device(event.device())?;
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: both handles are live and belong to the current context.
        driver.check(unsafe { (driver.api.cu_event_record)(event.handle(), self.handle) })?;
        Ok(())
    }

    /// Creates an event and records it at the current tail of this stream.
    ///
    /// # Errors
    ///
    /// Returns the driver error when the event cannot be created or recorded.
    pub fn record_event(&self) -> Result<Event, GpuError> {
        let event = Event::create(self.device.clone())?;
        self.record(&event)?;
        Ok(event)
    }

    /// Makes every subsequent operation on this stream wait for `event`.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for an event of another device
    /// and the driver error when the wait cannot be queued.
    pub fn wait(&self, event: &Event) -> Result<(), GpuError> {
        self.check_device(event.device())?;
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: both handles are live and belong to the current context.
        driver
            .check(unsafe { (driver.api.cu_stream_wait_event)(self.handle, event.handle(), 0) })?;
        Ok(())
    }

    /// Blocks until all work queued on this stream completes.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::Trap`] when the driver reports a device-side
    /// execution failure (kernel trap, illegal address or instruction), the
    /// first driver error among the completed operations otherwise.
    pub fn synchronize(&self) -> Result<(), GpuError> {
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: the handle is live and belongs to the current context.
        let status = unsafe { (driver.api.cu_stream_synchronize)(self.handle) };
        match driver.check(status) {
            Ok(()) => Ok(()),
            Err(error) if is_trap_status(error.code()) => Err(GpuError::Trap(error)),
            Err(error) => Err(error.into()),
        }
    }

    /// Synchronises and joins the errors of every slot.
    ///
    /// Device-side errors win over host-side reads: after the stream drains,
    /// the first non-empty slot surfaces as [`GpuError::Aborted`]. Clear the
    /// slots before queueing the next batch of launches.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for slots of another device,
    /// [`GpuError::Trap`] or a driver error from the synchronisation, and
    /// [`GpuError::Aborted`] for the first reported kernel error.
    pub fn synchronize_with(&self, slots: &[&ErrorSlot]) -> Result<(), GpuError> {
        for slot in slots {
            self.check_device(slot.buffer().device())?;
        }
        self.synchronize()?;
        for slot in slots {
            if let Some(abort) = slot.read()? {
                return Err(GpuError::Aborted(abort));
            }
        }
        Ok(())
    }

    /// Queues an asynchronous host-to-device copy of `src` into `buffer`.
    ///
    /// # Safety
    ///
    /// `src` must stay alive and unmodified until this stream is
    /// synchronised, and no device work may read the destination before the
    /// copy completes. Safe code reaches this contract through
    /// [`PinnedBuffer`](crate::PinnedBuffer) and the language's copy lowering.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for a buffer of another device,
    /// [`GpuError::BufferOverrun`] when `src` exceeds the buffer, and the
    /// driver error when the copy cannot be queued.
    pub unsafe fn copy_to_device_async(&self, buffer: &Buffer, src: &[u8]) -> Result<(), GpuError> {
        self.check_device(buffer.device())?;
        if src.len() > buffer.len() {
            return Err(GpuError::BufferOverrun {
                requested: src.len(),
                available: buffer.len(),
            });
        }
        if src.is_empty() {
            return Ok(());
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: the destination holds `buffer.len()` bytes, which the bound
        // above keeps at least `src.len()`; the caller guarantees `src` and
        // the destination stay untouched until synchronisation.
        driver.check(unsafe {
            (driver.api.cu_memcpy_h_to_d_async)(
                buffer.device_address(),
                src.as_ptr().cast(),
                src.len(),
                self.handle,
            )
        })?;
        Ok(())
    }

    /// Queues an asynchronous device-to-host copy into `dst`.
    ///
    /// # Safety
    ///
    /// `dst` must stay unmodified and unread until this stream is
    /// synchronised.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for a buffer of another device,
    /// [`GpuError::BufferOverrun`] when `dst` exceeds the buffer, and the
    /// driver error when the copy cannot be queued.
    pub unsafe fn copy_to_host_async(
        &self,
        buffer: &Buffer,
        dst: &mut [u8],
    ) -> Result<(), GpuError> {
        self.check_device(buffer.device())?;
        if dst.len() > buffer.len() {
            return Err(GpuError::BufferOverrun {
                requested: dst.len(),
                available: buffer.len(),
            });
        }
        if dst.is_empty() {
            return Ok(());
        }
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: `dst` is writable for `dst.len()` bytes and the source holds
        // `buffer.len()` bytes, which the bound above keeps at least as large;
        // the caller guarantees `dst` stays untouched until synchronisation.
        driver.check(unsafe {
            (driver.api.cu_memcpy_d_to_h_async)(
                dst.as_mut_ptr().cast(),
                buffer.device_address(),
                dst.len(),
                self.handle,
            )
        })?;
        Ok(())
    }

    /// Asks the driver to migrate a unified buffer to this device.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for a buffer of another device,
    /// [`GpuError::NotUnified`] for device-only buffers, and the driver error
    /// when the prefetch cannot be queued.
    pub fn prefetch(&self, buffer: &Buffer) -> Result<(), GpuError> {
        self.check_device(buffer.device())?;
        if !buffer.is_unified() {
            return Err(GpuError::NotUnified);
        }
        self.device.make_current()?;
        let ordinal = CUdevice::try_from(self.device.ordinal()).unwrap_or(CUdevice::MAX);
        let driver = self.device.driver();
        // SAFETY: the buffer spans `len` managed bytes and the stream handle
        // is live; the driver accepts the device ordinal of this context.
        driver.check(unsafe {
            (driver.api.cu_mem_prefetch)(
                buffer.device_address(),
                buffer.len(),
                ordinal,
                self.handle,
            )
        })?;
        Ok(())
    }

    /// Queues `kernel` with `config` and `args` on this stream.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::NoSuitable`] when the launch geometry exceeds the
    /// device limits, [`GpuError::DeviceMismatch`] for kernels or buffers of
    /// another device, and the driver error when the driver rejects the launch.
    pub fn launch(
        &self,
        kernel: &Kernel,
        config: LaunchConfig,
        args: &[Arg<'_>],
    ) -> Result<(), GpuError> {
        if !self.device.same(kernel.device()) {
            return Err(GpuError::DeviceMismatch {
                expected: self.device.ordinal(),
                found: kernel.device().ordinal(),
            });
        }
        for arg in args {
            let found = match arg {
                Arg::Buffer(buffer) => Some(buffer.device()),
                Arg::ErrorSlot(slot) => Some(slot.buffer().device()),
                _ => None,
            };
            if let Some(other) = found
                && !self.device.same(other)
            {
                return Err(GpuError::DeviceMismatch {
                    expected: self.device.ordinal(),
                    found: other.ordinal(),
                });
            }
        }
        self.check_config(config)?;
        self.device.make_current()?;
        let (_cells, mut pointers) = pack(args);
        let parameters = if pointers.is_empty() {
            std::ptr::null_mut()
        } else {
            pointers.as_mut_ptr()
        };
        let driver = self.device.driver();
        // SAFETY: the function handle came from this module, the stream and
        // context are current, and `parameters` points into cells that live
        // until after the call returns; the driver copies argument values
        // during the call.
        driver.check(unsafe {
            (driver.api.cu_launch_kernel)(
                kernel.handle(),
                config.grid[0],
                config.grid[1],
                config.grid[2],
                config.block[0],
                config.block[1],
                config.block[2],
                config.shared_bytes,
                self.handle,
                parameters,
                std::ptr::null_mut(),
            )
        })?;
        Ok(())
    }

    /// Validates a launch geometry against the device limits.
    fn check_config(&self, config: LaunchConfig) -> Result<(), GpuError> {
        let limits = self.device.limits();
        let mut requirement = RequirementSet::new();
        requirement.set_workgroup(config.block);
        requirement.set_grid(config.grid);
        let threads =
            u64::from(config.block[0]) * u64::from(config.block[1]) * u64::from(config.block[2]);
        let fits = requirement.is_satisfied_by(self.device.info())
            && threads > 0
            && threads <= u64::from(limits.max_threads)
            && config.shared_bytes <= limits.shared_memory;
        if fits {
            return Ok(());
        }
        Err(NoSuitableDevice::new(requirement, None).into())
    }

    fn check_device(&self, other: &Device) -> Result<(), GpuError> {
        if self.device.same(other) {
            return Ok(());
        }
        Err(GpuError::DeviceMismatch {
            expected: self.device.ordinal(),
            found: other.ordinal(),
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Best effort: wait for queued work, then destroy the handle.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the handle is owned exclusively and released once.
        unsafe {
            (driver.api.cu_stream_synchronize)(self.handle);
            (driver.api.cu_stream_destroy)(self.handle);
        }
    }
}

/// Driver event for stream ordering and elapsed-time measurement.
pub struct Event {
    device: Device,
    handle: CUevent,
}

impl Event {
    pub(crate) fn create(device: Device) -> Result<Self, GpuError> {
        device.make_current()?;
        let mut handle = std::ptr::null_mut();
        let driver = device.driver();
        // SAFETY: `handle` is a valid out-pointer; the event is destroyed on
        // drop.
        driver.check(unsafe { (driver.api.cu_event_create)(&mut handle, CREATE_DEFAULT) })?;
        Ok(Self { device, handle })
    }

    /// Raw `CUevent` handle for `gpu::raw` interop.
    ///
    /// The handle belongs to this event: callers must not destroy it and
    /// must not use it after the event is dropped.
    #[must_use]
    pub fn raw_event(&self) -> *mut std::ffi::c_void {
        self.handle
    }

    /// Blocks until this event completes.
    ///
    /// # Errors
    ///
    /// Returns the driver error when the wait fails.
    pub fn synchronize(&self) -> Result<(), GpuError> {
        self.device.make_current()?;
        let driver = self.device.driver();
        // SAFETY: the handle is live and belongs to the current context.
        driver.check(unsafe { (driver.api.cu_event_synchronize)(self.handle) })?;
        Ok(())
    }

    /// Milliseconds between this event and a later `end` event.
    ///
    /// # Errors
    ///
    /// Returns [`GpuError::DeviceMismatch`] for an event of another device
    /// and the driver error when the interval cannot be read.
    pub fn elapsed_millis(&self, end: &Event) -> Result<f32, GpuError> {
        self.check_device(end)?;
        self.device.make_current()?;
        let mut millis: f32 = 0.0;
        let driver = self.device.driver();
        // SAFETY: both handles are live and completed; `millis` is a valid
        // out-pointer.
        driver.check(unsafe {
            (driver.api.cu_event_elapsed_time)(&mut millis, self.handle, end.handle())
        })?;
        Ok(millis)
    }

    fn check_device(&self, other: &Event) -> Result<(), GpuError> {
        if self.device.same(&other.device) {
            return Ok(());
        }
        Err(GpuError::DeviceMismatch {
            expected: self.device.ordinal(),
            found: other.device.ordinal(),
        })
    }

    pub(crate) fn device(&self) -> &Device {
        &self.device
    }

    pub(crate) fn handle(&self) -> CUevent {
        self.handle
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // Best effort: destroying a recorded event is allowed regardless of
        // pending work; the driver releases the resources.
        let _ = self.device.make_current();
        let driver = self.device.driver();
        // SAFETY: the handle is owned exclusively and released once.
        unsafe {
            (driver.api.cu_event_destroy)(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arg, pack};

    #[test]
    fn arguments_pack_as_little_endian_cells() {
        let args = [
            Arg::U8(0x11),
            Arg::U16(0x2233),
            Arg::U32(0x4455_6677),
            Arg::U64(0x8899_AABB_CCDD_EEFF),
            Arg::I32(-2),
            Arg::F32(1.0),
            Arg::Address(0x1234),
        ];
        let (cells, pointers) = pack(&args);
        assert_eq!(cells.len(), 7);
        assert_eq!(pointers.len(), 7);
        assert_eq!(cells[0][0], 0x11);
        assert_eq!(&cells[1][..2], &0x2233u16.to_le_bytes());
        assert_eq!(&cells[2][..4], &0x4455_6677u32.to_le_bytes());
        assert_eq!(cells[3], 0x8899_AABB_CCDD_EEFFu64.to_le_bytes());
        assert_eq!(&cells[4][..4], &(-2i32).to_le_bytes());
        assert_eq!(&cells[5][..4], &1.0f32.to_le_bytes());
        assert_eq!(cells[6], 0x1234u64.to_le_bytes());
        for (index, pointer) in pointers.iter().enumerate() {
            assert_eq!(
                *pointer,
                cells.as_ptr().wrapping_add(index).cast_mut().cast()
            );
        }
    }

    #[test]
    fn an_empty_argument_list_packs_nothing() {
        let (cells, pointers) = pack(&[]);
        assert!(cells.is_empty());
        assert!(pointers.is_empty());
    }
}
