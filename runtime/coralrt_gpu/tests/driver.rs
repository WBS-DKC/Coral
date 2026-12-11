//! End-to-end tests for the CUDA driver layer.
//!
//! The driver library is probed at runtime, so these tests run in one of two
//! documented modes. On hosts without the driver they assert the structured
//! [`LoadError::LibraryNotFound`] report (so the CI Linux VM verifies the
//! absence path explicitly). On hosts with a usable driver they run
//! discovery, buffer upload/download, a hand-written PTX kernel launch and
//! event timing against the real driver. The PTX fixture needs no CUDA
//! toolkit: the driver's PTX JIT consumes it directly.

use coralc_device::{DeviceId, Family};
use coralrt_gpu::{Arg, Gpu, GpuError, LaunchConfig, LoadError};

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
