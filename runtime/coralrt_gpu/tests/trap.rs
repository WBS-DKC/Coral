//! Trap mapping against the real driver.
//!
//! A device trap leaves the primary context in a sticky error state, so this
//! test runs in its own integration-test process: sharing a context with the
//! other suites would poison them nondeterministically.

use coralrt_gpu::{Gpu, GpuError, LaunchConfig, LoadError};

/// Executes PTX `trap`, the device-side form of a panicking kernel.
const TRAP_KERNEL: &str = r#"
.version 8.0
.target sm_80
.address_size 64

.visible .entry _coral_trap()
{
    trap;
}
"#;

#[test]
fn device_trap_surfaces_as_a_trap_error() {
    let gpu = match Gpu::load() {
        Ok(gpu) => gpu,
        Err(LoadError::LibraryNotFound { .. }) => return,
        Err(other) => panic!("the driver library is present but unusable: {other}"),
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(first) = devices.first() else {
        return;
    };
    let device = gpu.open(first.id()).expect("open device");
    let module = device.load_module(TRAP_KERNEL).expect("load PTX module");
    let kernel = module.kernel("_coral_trap").expect("resolve kernel");
    let stream = device.stream().expect("create stream");

    stream
        .launch(&kernel, LaunchConfig::new([1, 1, 1], [1, 1, 1]), &[])
        .expect("launch trapping kernel");
    let error = stream
        .synchronize()
        .expect_err("a trapped kernel must fail the stream");
    assert!(
        matches!(error, GpuError::Trap(_)),
        "expected a trap error, got: {error}"
    );
}
