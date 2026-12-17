//! End-to-end tests for the CUDA driver layer.
//!
//! The driver library is probed at runtime, so these tests run in one of two
//! documented modes. On hosts without the driver they assert the structured
//! [`LoadError::LibraryNotFound`] report (so the CI Linux VM verifies the
//! absence path explicitly). On hosts with a usable driver they run
//! discovery, buffer upload/download, a handwritten PTX kernel launch,
//! event timing, error slots, unified/prefetch and pinned async copies
//! against the real driver. The PTX fixtures need no CUDA toolkit: the
//! driver's PTX JIT consumes them directly.

// `unsafe` is registered for this crate and its tests (engineering standard
// §5.2): the async-copy entry points carry the caller-side lifetime contract.
#![allow(unsafe_code)]

use coralc_device::{Capability, DeviceId, Family};
use coralrt_gpu::{Arg, ErrorSlot, Gpu, GpuError, LaunchConfig, LoadError};

/// Adds two `u32` parameters and stores the sum through a pointer parameter.
const ADD_KERNEL: &str = r#"
.version 8.0
.target sm_80
.address_size 64

.visible .entry _coral_add(
    .param .u64 out_ptr,
    .param .u32 a,
    .param .u32 b
)
{
    .reg .b32 %r<4>;
    .reg .b64 %rd<2>;
    ld.param.u64 %rd1, [out_ptr];
    ld.param.u32 %r1, [a];
    ld.param.u32 %r2, [b];
    add.u32 %r3, %r1, %r2;
    st.global.u32 [%rd1], %r3;
    ret;
}
"#;

/// Loads the driver or reports that this host cannot run GPU tests.
///
/// A missing library is expected on hosts without an NVIDIA driver and is
/// asserted here, so every test still verifies something meaningful; any
/// other failure means the library is present but unusable and panics.
fn hardware() -> Option<Gpu> {
    match Gpu::load() {
        Ok(gpu) => Some(gpu),
        Err(LoadError::LibraryNotFound { tried }) => {
            assert!(
                tried.contains("libcuda") || tried.contains("nvcuda"),
                "unexpected library candidates: {tried}"
            );
            None
        }
        Err(other) => panic!("the driver library is present but unusable: {other}"),
    }
}

/// Reports the first error through a compare-and-swap from zero, so a later
/// writer cannot overwrite it.
const FAIL_KERNEL: &str = r#"
.version 8.0
.target sm_80
.address_size 64

.visible .entry _coral_fail(
    .param .u64 slot_ptr,
    .param .u32 first,
    .param .u32 second
)
{
    .reg .b32 %r<4>;
    .reg .b64 %rd<2>;
    ld.param.u64 %rd1, [slot_ptr];
    ld.param.u32 %r1, [first];
    atom.global.cas.b32 %r2, [%rd1], 0, %r1;
    ld.param.u32 %r2, [second];
    atom.global.cas.b32 %r3, [%rd1], 0, %r2;
    ret;
}
"#;

#[test]
fn discovery_reports_portable_devices_or_the_missing_driver() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    for (index, device) in devices.iter().enumerate() {
        assert_eq!(device.id(), DeviceId(index as u32));
        assert_eq!(device.family(), Family::Cuda);
        assert!(!device.name().is_empty(), "device {index} has no name");
        let limits = device.capabilities();
        assert!(limits.max_workgroup()[0] > 0);
        assert!(limits.max_grid()[0] > 0);
    }
}

#[test]
fn hand_written_ptx_kernel_launches_and_computes() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    let buffer = device.allocate(4).expect("device allocation");

    buffer.copy_from_host(&7u32.to_le_bytes()).expect("upload");
    let mut before = [0u8; 4];
    buffer.copy_to_host(&mut before).expect("download");
    assert_eq!(u32::from_le_bytes(before), 7, "host round trip");

    let module = device.load_module(ADD_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_add").expect("resolve kernel");
    assert_eq!(kernel.name(), "_coral_add");

    let stream = device.stream().expect("create stream");
    let start = stream.record_event().expect("record start event");
    stream
        .launch(
            &kernel,
            LaunchConfig::new([1, 1, 1], [1, 1, 1]),
            &[Arg::Buffer(&buffer), Arg::U32(20), Arg::U32(22)],
        )
        .expect("launch kernel");
    let end = stream.record_event().expect("record end event");
    stream.synchronize().expect("stream synchronisation");

    let millis = start.elapsed_millis(&end).expect("event timing");
    assert!(millis >= 0.0, "negative elapsed time: {millis}");

    let mut result = [0u8; 4];
    buffer.copy_to_host(&mut result).expect("download result");
    assert_eq!(u32::from_le_bytes(result), 42);
}

#[test]
fn oversized_launch_geometry_is_rejected() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    let module = device.load_module(ADD_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_add").expect("resolve kernel");
    let stream = device.stream().expect("create stream");

    let empty_block = stream
        .launch(&kernel, LaunchConfig::new([1, 1, 1], [0, 1, 1]), &[])
        .expect_err("a zero-size workgroup must be rejected");
    assert!(matches!(empty_block, GpuError::NoSuitable(_)));

    let oversized_block = stream
        .launch(&kernel, LaunchConfig::new([1, 1, 1], [u32::MAX, 1, 1]), &[])
        .expect_err("an oversized workgroup must be rejected");
    assert!(matches!(oversized_block, GpuError::NoSuitable(_)));
}

#[test]
fn error_slots_keep_the_first_report_and_sync_joins_them() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    let module = device.load_module(FAIL_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_fail").expect("resolve kernel");
    let stream = device.stream().expect("create stream");
    let slot = ErrorSlot::allocate(&device).expect("allocate slot");

    stream
        .launch(
            &kernel,
            LaunchConfig::new([1, 1, 1], [1, 1, 1]),
            &[Arg::ErrorSlot(&slot), Arg::U32(7), Arg::U32(9)],
        )
        .expect("launch failing kernel");
    let error = stream
        .synchronize_with(&[&slot])
        .expect_err("the kernel reported an error");
    assert!(
        matches!(error, GpuError::Aborted(abort) if abort.code == 7 && abort.payload == 0),
        "expected the first error, got: {error}"
    );

    slot.clear().expect("clear slot");
    assert_eq!(slot.read().expect("read slot"), None, "slot cleared");

    stream
        .launch(
            &kernel,
            LaunchConfig::new([1, 1, 1], [1, 1, 1]),
            &[Arg::ErrorSlot(&slot), Arg::U32(0), Arg::U32(0)],
        )
        .expect("launch non-failing kernel");
    stream
        .synchronize_with(&[&slot])
        .expect("a zero code is not an error");
}

#[test]
fn unified_memory_accepts_kernel_writes_and_prefetch() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    if !device
        .info()
        .capabilities()
        .contains(Capability::UnifiedMemory)
    {
        return;
    }
    let buffer = device.allocate_unified(4).expect("managed allocation");
    assert!(buffer.is_unified(), "managed buffers report unified");

    let module = device.load_module(ADD_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_add").expect("resolve kernel");
    let stream = device.stream().expect("create stream");

    // Prefetch is an optimisation hint: hosts without concurrent managed
    // access (CU_DEVICE_ATTRIBUTE_CONCURRENT_MANAGED_ACCESS = 0, e.g. Windows
    // WDDM) reject device prefetch with CUDA_ERROR_INVALID_DEVICE while
    // managed memory itself stays fully usable.
    match stream.prefetch(&buffer) {
        Ok(()) => {}
        Err(GpuError::Driver(error)) if error.code() == 101 => {}
        Err(other) => panic!("unexpected prefetch failure: {other}"),
    }
    stream
        .launch(
            &kernel,
            LaunchConfig::new([1, 1, 1], [1, 1, 1]),
            &[Arg::Buffer(&buffer), Arg::U32(20), Arg::U32(22)],
        )
        .expect("launch kernel");
    stream.synchronize().expect("stream synchronisation");

    let mut result = [0u8; 4];
    buffer.copy_to_host(&mut result).expect("download result");
    assert_eq!(u32::from_le_bytes(result), 42);

    let plain = device.allocate(4).expect("device allocation");
    let error = stream
        .prefetch(&plain)
        .expect_err("prefetch requires unified memory");
    assert!(matches!(error, GpuError::NotUnified));
}

#[test]
fn pinned_memory_feeds_asynchronous_copies_and_kernels() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    let mut source = device.allocate_pinned(4).expect("pinned source");
    source.as_mut_slice().copy_from_slice(&7u32.to_le_bytes());
    let buffer = device.allocate(4).expect("device allocation");
    let stream = device.stream().expect("create stream");

    // SAFETY: `source` stays alive and unmodified until the synchronisation
    // below; nothing reads the destination before it.
    unsafe {
        stream
            .copy_to_device_async(&buffer, source.as_slice())
            .expect("queue upload");
    }
    stream.synchronize().expect("stream synchronisation");

    let mut sink = device.allocate_pinned(4).expect("pinned sink");
    // SAFETY: `sink` is not read before the synchronisation below.
    unsafe {
        stream
            .copy_to_host_async(&buffer, sink.as_mut_slice())
            .expect("queue download");
    }
    stream.synchronize().expect("stream synchronisation");
    assert_eq!(u32::from_le_bytes(sink.as_slice().try_into().unwrap()), 7);

    // SAFETY: the oversized transfer is rejected before either side is touched.
    let overflow = unsafe { stream.copy_to_device_async(&buffer, &[0u8; 8]) }
        .expect_err("an oversized copy must be rejected");
    assert!(matches!(overflow, GpuError::BufferOverrun { .. }));

    let module = device.load_module(ADD_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_add").expect("resolve kernel");
    stream
        .launch(
            &kernel,
            LaunchConfig::new([1, 1, 1], [1, 1, 1]),
            &[
                Arg::Address(source.device_address()),
                Arg::U32(20),
                Arg::U32(22),
            ],
        )
        .expect("launch kernel into pinned memory");
    stream.synchronize().expect("stream synchronisation");
    assert_eq!(
        u32::from_le_bytes(source.as_slice().try_into().unwrap()),
        42
    );
}
