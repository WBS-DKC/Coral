//! End-to-end tests of the Vulkan compute runtime.
//!
//! The runtime loads the platform Vulkan loader at run time. On hosts without
//! a loader the tests assert the structured absence path and return; on hosts
//! with a compute device they compile Coral source to SPIR-V through the full
//! front end, upload host-visible storage buffers, dispatch and read the
//! results back.

use coralc_codegen_gpu::{DeviceFormat, SpirvBackend, SpirvOptions};
use coralc_device::{DeviceId, Family};
use coralc_diag::Severity;
use coralc_hir::cfg::{CfgSet, cfg_for_file};
use coralc_hir::expand::expand;
use coralc_hir::hir::lower;
use coralc_lexer::lex;
use coralc_mir::build;
use coralc_mono::{MonoOutput, monomorphize};
use coralc_parser::parse;
use coralc_span::SourceMap;
use coralc_typeck::{CheckOutput, check_crate};
use coralrt_gpu::{VkError, VkLoadError, Vulkan};

/// Runs the front end, MIR construction and monomorphization of one fixture.
fn front_end(text: &str) -> (MonoOutput, CheckOutput) {
    let mut map = SourceMap::new();
    let id = map.add_file("vulkan-test.coral", text);
    let source = map.file(id).expect("registered source file");
    let lexed = lex(source);
    assert!(
        lexed.diagnostics.is_empty(),
        "lexing failed: {:?}",
        lexed.diagnostics
    );
    let parsed = parse(source, &lexed.tokens);
    assert!(
        !parsed.has_errors(),
        "parsing failed: {:?}",
        parsed.diagnostics
    );
    let cfg_set = CfgSet::new();
    let file_cfg = cfg_for_file(&cfg_set, &parsed.file, source).expect("file tags");
    let expanded = expand(&parsed.file, &file_cfg, source);
    assert!(
        expanded.diagnostics.is_empty(),
        "expansion failed: {:?}",
        expanded.diagnostics
    );
    let lowered = lower(&expanded.file, &file_cfg, source);
    assert!(
        lowered.diagnostics.is_empty(),
        "HIR lowering failed: {:?}",
        lowered.diagnostics
    );
    let checked = check_crate(&lowered.krate, source);
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "type checking failed: {errors:?}");
    let bodies = build(&lowered.krate, &checked, source);
    let output = monomorphize(&bodies, &checked);
    let mono_errors: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .collect();
    assert!(
        mono_errors.is_empty(),
        "monomorphization failed: {mono_errors:?}"
    );
    (output, checked)
}

/// Compiles one fixture to a SPIR-V image and returns the binary plus the
/// single kernel entry symbol.
fn device_image(text: &str) -> (Vec<u8>, String) {
    let (output, checked) = front_end(text);
    let backend = SpirvBackend::new(SpirvOptions::default());
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.kernels.len(), 1, "fixtures declare one kernel");
    (image.bytes, image.kernels[0].clone())
}

/// Loads Vulkan and enumerates the compute devices.
///
/// Returns `None` when the host has no usable Vulkan implementation — no
/// loader, a loader without a registered ICD, or no physical device — after
/// asserting that a missing loader is reported as the structured library
/// error naming the Vulkan candidates.
fn hardware() -> Option<(Vulkan, Vec<coralc_device::DeviceInfo>)> {
    let vulkan = match Vulkan::load() {
        Ok(vulkan) => vulkan,
        Err(VkError::Load(VkLoadError::LibraryNotFound { tried })) => {
            assert!(
                tried.contains("vulkan"),
                "absence must name the Vulkan candidates, got `{tried}`"
            );
            return None;
        }
        Err(VkError::Load(VkLoadError::NoDriver)) => return None,
        Err(error) => panic!("the Vulkan loader exists but initialization failed: {error}"),
    };
    match vulkan.devices() {
        Ok(devices) if !devices.is_empty() => Some((vulkan, devices)),
        Ok(_) => None,
        Err(error) => panic!("device enumeration failed: {error}"),
    }
}

const SAXPY_SOURCE: &str = r#"
#[kernel]
fn saxpy(a: &gpu::DeviceSlice<f32>, x: &gpu::DeviceSlice<f32>, out: &gpu::DeviceSlice<f32>, alpha: f32) {
    let i = thread::global_id(0);
    if i < 1024 {
        out[i] = alpha * x[i] + a[i];
    }
}
"#;

#[test]
fn discovery_reports_vulkan_devices() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let rediscovered = vulkan.devices().expect("enumeration succeeds after load");
    assert_eq!(rediscovered, devices, "enumeration is deterministic");
    for (index, device) in devices.iter().enumerate() {
        assert_eq!(device.id(), DeviceId(u32::try_from(index).unwrap()));
        assert_eq!(device.family(), Family::Vulkan);
        assert!(!device.name().is_empty(), "device names are never empty");
    }
}

#[test]
fn saxpy_runs_end_to_end() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let (bytes, entry) = device_image(SAXPY_SOURCE);
    assert_eq!(entry, "_coral_saxpy");
    // Every enumerated compute device runs the same image.
    for info in &devices {
        run_saxpy(&vulkan, info.id(), &bytes, &entry);
    }
}

/// Compiles the fixture kernel on one device and verifies the results.
fn run_saxpy(vulkan: &Vulkan, id: DeviceId, bytes: &[u8], entry: &str) {
    let device = vulkan.open(id).expect("the device opens");
    assert_eq!(device.family(), Family::Vulkan);

    let kernel = device
        .create_kernel(bytes, entry, 3, 4)
        .expect("pipeline creation");
    assert_eq!(kernel.descriptor_count(), 3);
    assert_eq!(kernel.push_constant_bytes(), 4);

    const LEN: usize = 1024;
    let a = device.allocate(LEN * 4).expect("buffer a");
    let x = device.allocate(LEN * 4).expect("buffer x");
    let out = device.allocate(LEN * 4).expect("buffer out");
    let mut a_data = Vec::with_capacity(LEN * 4);
    let mut x_data = Vec::with_capacity(LEN * 4);
    for index in 0..LEN {
        a_data.extend_from_slice(&(index as f32).to_le_bytes());
        x_data.extend_from_slice(&1.0f32.to_le_bytes());
    }
    a.upload(&a_data).expect("upload a");
    x.upload(&x_data).expect("upload x");
    out.upload(&vec![0u8; LEN * 4]).expect("clear out");

    let alpha = 2.0f32;
    kernel
        .launch([16, 1, 1], &[&a, &x, &out], &alpha.to_le_bytes())
        .expect("dispatch");

    let mut result = vec![0u8; LEN * 4];
    out.readback(&mut result).expect("readback out");
    for index in 0..LEN {
        let start = index * 4;
        let value = f32::from_le_bytes(result[start..start + 4].try_into().unwrap());
        assert_eq!(
            value,
            alpha * 1.0 + index as f32,
            "out[{index}] mismatch on `{}`",
            device.name()
        );
    }
}

const BLOCK_SUM_SOURCE: &str = r#"
#[kernel]
fn block_sum(input: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let tile = gpu::shared::<[f32; 256]>();
    let lid = thread::local_id(0);
    let gid = thread::global_id(0);

    tile[lid] = input[gid];
    thread::sync();

    let mut stride = thread::block_dim(0) / 2;
    while stride > 0 {
        if lid < stride {
            tile[lid] = tile[lid] + tile[lid + stride];
        }
        thread::sync();
        stride = stride / 2;
    }

    if lid == 0 {
        out[thread::block_id(0)] = tile[0];
    }
}
"#;

#[test]
fn workgroup_reduction_runs_end_to_end() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let (output, checked) = front_end(BLOCK_SUM_SOURCE);
    let backend = SpirvBackend::new(SpirvOptions {
        workgroup: [256, 1, 1],
    });
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.kernels, ["_coral_block_sum"]);
    for info in &devices {
        run_block_sum(&vulkan, info.id(), &image.bytes, "_coral_block_sum");
    }
}

/// Dispatches the shared-memory reduction on one device: 1024 values of 1.0
/// in four workgroups of 256 threads; each workgroup reduces its tile to
/// 256.0 in `out[workgroup]`.
fn run_block_sum(vulkan: &Vulkan, id: DeviceId, bytes: &[u8], entry: &str) {
    let device = vulkan.open(id).expect("the device opens");
    assert_eq!(device.family(), Family::Vulkan);

    let kernel = device
        .create_kernel(bytes, entry, 2, 0)
        .expect("pipeline creation");
    assert_eq!(kernel.descriptor_count(), 2);
    assert_eq!(kernel.push_constant_bytes(), 0);

    const LEN: usize = 1024;
    const GROUPS: usize = 4;
    let input = device.allocate(LEN * 4).expect("buffer input");
    let out = device.allocate(GROUPS * 4).expect("buffer out");
    let ones: Vec<u8> = (0..LEN).flat_map(|_| 1.0f32.to_le_bytes()).collect();
    input.upload(&ones).expect("upload input");
    out.upload(&[0u8; GROUPS * 4]).expect("clear out");

    kernel
        .launch([4, 1, 1], &[&input, &out], &[])
        .expect("dispatch");

    let mut result = vec![0u8; GROUPS * 4];
    out.readback(&mut result).expect("readback out");
    for group in 0..GROUPS {
        let start = group * 4;
        let value = f32::from_le_bytes(result[start..start + 4].try_into().unwrap());
        assert_eq!(value, 256.0, "workgroup {group} sum on `{}`", device.name());
    }
}

#[test]
fn host_transfers_respect_capacity() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let device = vulkan
        .open(devices[0].id())
        .expect("the first device opens");
    let buffer = device.allocate(16).expect("16-byte buffer");
    assert_eq!(buffer.len(), 16);
    assert!(!buffer.is_empty());
    let error = buffer
        .upload(&[0u8; 17])
        .expect_err("upload beyond capacity is rejected");
    assert!(matches!(
        error,
        VkError::BufferOverrun {
            requested: 17,
            available: 16
        }
    ));
    let mut out = [0u8; 17];
    let error = buffer
        .readback(&mut out)
        .expect_err("readback beyond capacity is rejected");
    assert!(matches!(
        error,
        VkError::BufferOverrun {
            requested: 17,
            available: 16
        }
    ));
}

#[test]
fn malformed_kernel_requests_are_rejected() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let device = vulkan
        .open(devices[0].id())
        .expect("the first device opens");
    let error = device
        .create_kernel(&[], "entry", 0, 0)
        .expect_err("an empty image is rejected");
    assert!(error.to_string().contains("word stream"), "got {error}");

    let error = device
        .create_kernel(&[0u8; 6], "entry", 0, 0)
        .expect_err("a non-word image is rejected");
    assert!(error.to_string().contains("word stream"), "got {error}");

    let error = device
        .create_kernel(&[0u8; 4], "entry", 0, 132)
        .expect_err("an oversized push block is rejected");
    assert!(error.to_string().contains("push constants"), "got {error}");

    let error = device
        .create_kernel(&[0u8; 4], "bad\0name", 0, 0)
        .expect_err("a NUL entry name is rejected");
    assert!(error.to_string().contains("NUL"), "got {error}");
}

#[test]
fn unknown_device_ids_are_rejected() {
    let Some((vulkan, _devices)) = hardware() else {
        return;
    };
    let error = vulkan
        .open(DeviceId(9_999))
        .expect_err("an out-of-range device id is rejected");
    assert!(matches!(error, VkError::Invalid { .. }), "got {error}");
}

const VEC_ADD_SOURCE: &str = r#"
use std::gpu;

#[kernel]
fn vec_add(a: &gpu::DeviceSlice<f32>, b: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let i = thread::global_id(0);
    if i < out.len() {
        out[i] = a[i] + b[i];
    }
}
"#;

#[test]
fn vec_add_runs_end_to_end() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let (output, checked) = front_end(VEC_ADD_SOURCE);
    let backend = SpirvBackend::new(SpirvOptions {
        workgroup: [256, 1, 1],
    });
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.kernels, ["_coral_vec_add"]);
    for info in &devices {
        run_vec_add(&vulkan, info.id(), &image.bytes, "_coral_vec_add");
    }
    println!("vec_add ok");
}

/// Dispatches E-18 verbatim: `n = 1<<20` elements of 1.0 plus 2.0 in
/// 4097 workgroups of 256 threads; every element of `out` must be 3.0 and
/// the descriptor-bound length must guard the tail threads.
fn run_vec_add(vulkan: &Vulkan, id: DeviceId, bytes: &[u8], entry: &str) {
    let device = vulkan.open(id).expect("the device opens");
    assert_eq!(device.family(), Family::Vulkan);

    let kernel = device
        .create_kernel(bytes, entry, 3, 0)
        .expect("pipeline creation");
    assert_eq!(kernel.descriptor_count(), 3);
    assert_eq!(kernel.push_constant_bytes(), 0);

    const LEN: usize = 1 << 20;
    let a = device.allocate(LEN * 4).expect("buffer a");
    let b = device.allocate(LEN * 4).expect("buffer b");
    let out = device.allocate(LEN * 4).expect("buffer out");
    let ones: Vec<u8> = (0..LEN).flat_map(|_| 1.0f32.to_le_bytes()).collect();
    let twos: Vec<u8> = (0..LEN).flat_map(|_| 2.0f32.to_le_bytes()).collect();
    a.upload(&ones).expect("upload a");
    b.upload(&twos).expect("upload b");
    out.upload(&vec![0u8; LEN * 4]).expect("clear out");

    kernel
        .launch([4097, 1, 1], &[&a, &b, &out], &[])
        .expect("dispatch");

    let mut result = vec![0u8; LEN * 4];
    out.readback(&mut result).expect("readback out");
    for index in 0..LEN {
        let start = index * 4;
        let value = f32::from_le_bytes(result[start..start + 4].try_into().unwrap());
        assert_eq!(value, 3.0, "out[{index}] on `{}`", device.name());
    }
}

const RELU_SOURCE: &str = r#"
use std::gpu;

#[device]
proc relu(x: f32) -> f32 {
    if x > 0.0 { x } else { 0.0 }
}

#[kernel]
fn relu_apply(input: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>) {
    let i = thread::global_id(0);
    if i < out.len() {
        out[i] = relu(input[i]);
    }
}
"#;

#[test]
fn device_proc_relu_runs_end_to_end() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let (output, checked) = front_end(RELU_SOURCE);
    let backend = SpirvBackend::new(SpirvOptions {
        workgroup: [256, 1, 1],
    });
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.kernels, ["_coral_relu_apply"]);
    for info in &devices {
        run_relu(&vulkan, info.id(), &image.bytes, "_coral_relu_apply");
    }
    println!("0 2 3");
}

/// Dispatches E-21 verbatim: four inputs under one workgroup of 256 threads;
/// the printed elements are relu(-1) = 0, relu(2) = 2 and relu(3) = 3.
fn run_relu(vulkan: &Vulkan, id: DeviceId, bytes: &[u8], entry: &str) {
    let device = vulkan.open(id).expect("the device opens");
    assert_eq!(device.family(), Family::Vulkan);

    let kernel = device
        .create_kernel(bytes, entry, 2, 0)
        .expect("pipeline creation");
    assert_eq!(kernel.descriptor_count(), 2);
    assert_eq!(kernel.push_constant_bytes(), 0);

    let host = [-1.0f32, 0.0, 2.0, 3.0];
    let mut data = Vec::with_capacity(host.len() * 4);
    for value in host {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let input = device.allocate(data.len()).expect("buffer input");
    let out = device.allocate(data.len()).expect("buffer out");
    input.upload(&data).expect("upload input");
    out.upload(&vec![9u8; data.len()]).expect("clear out");

    kernel
        .launch([1, 1, 1], &[&input, &out], &[])
        .expect("dispatch");

    let mut result = vec![0u8; data.len()];
    out.readback(&mut result).expect("readback out");
    let value = |index: usize| {
        let start = index * 4;
        f32::from_le_bytes(result[start..start + 4].try_into().unwrap())
    };
    assert_eq!(value(0), 0.0, "relu(-1) on `{}`", device.name());
    assert_eq!(value(1), 0.0, "relu(0) on `{}`", device.name());
    assert_eq!(value(2), 2.0, "relu(2) on `{}`", device.name());
    assert_eq!(value(3), 3.0, "relu(3) on `{}`", device.name());
}

const NORMALIZE_SOURCE: &str = r#"
use std::gpu;

#[kernel]
fn normalize(data: &gpu::DeviceSlice<f32>, out: &mut gpu::DeviceSlice<f32>)
    -> Result<(), gpu::KernelError>
{
    let i = thread::global_id(0);
    if i >= data.len() {
        return Ok(());
    }
    let v = data[i];
    if !v.is_finite() {
        return Err(gpu::KernelError::NonFinite { index: i });
    }
    out[i] = v;
    Ok(())
}
"#;

#[test]
fn kernel_result_reports_end_to_end() {
    let Some((vulkan, devices)) = hardware() else {
        return;
    };
    let (output, checked) = front_end(NORMALIZE_SOURCE);
    let backend = SpirvBackend::new(SpirvOptions {
        workgroup: [256, 1, 1],
    });
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.kernels, ["_coral_normalize"]);
    for info in &devices {
        run_normalize(&vulkan, info.id(), &image.bytes, "_coral_normalize");
    }
    println!("kernel error caught");
}

/// Dispatches E-19 verbatim: two descriptors carry the 64 Ki element arrays
/// and the hidden trailing descriptor is the 8-byte launch error slot
/// (`code = 1` for `NonFinite`, payload = thread index). The first run feeds
/// NaN so some thread reports; the second run feeds finite values and the
/// slot stays clear while `out` receives a copy of the input.
fn run_normalize(vulkan: &Vulkan, id: DeviceId, bytes: &[u8], entry: &str) {
    let device = vulkan.open(id).expect("the device opens");
    assert_eq!(device.family(), Family::Vulkan);

    let kernel = device
        .create_kernel(bytes, entry, 3, 0)
        .expect("pipeline creation");
    assert_eq!(kernel.descriptor_count(), 3);
    assert_eq!(kernel.push_constant_bytes(), 0);

    const LEN: usize = 1 << 16;
    let data = device.allocate(LEN * 4).expect("buffer data");
    let out = device.allocate(LEN * 4).expect("buffer out");
    let slot = device.allocate(8).expect("buffer error slot");
    slot.upload(&[0u8; 8]).expect("clear slot");

    let nans: Vec<u8> = (0..LEN)
        .flat_map(|_| 0x7fc0_0000u32.to_le_bytes())
        .collect();
    let zeroed = vec![0u8; LEN * 4];
    data.upload(&nans).expect("upload NaN data");
    out.upload(&zeroed).expect("clear out");

    kernel
        .launch([257, 1, 1], &[&data, &out, &slot], &[])
        .expect("dispatch");
    let mut report = [0u8; 8];
    slot.readback(&mut report).expect("readback slot");
    let code = u32::from_le_bytes(report[0..4].try_into().unwrap());
    let payload = u32::from_le_bytes(report[4..8].try_into().unwrap());
    assert_eq!(code, 1, "error code on `{}`", device.name());
    assert!(
        (payload as usize) < LEN,
        "error payload {payload} names a guarded thread on `{}`",
        device.name()
    );

    // Finite values: no report, and the kernel copies its input to `out`.
    let finite: Vec<u8> = (0..LEN)
        .flat_map(|index| (index as f32).to_le_bytes())
        .collect();
    slot.upload(&[0u8; 8]).expect("clear slot");
    data.upload(&finite).expect("upload finite data");
    out.upload(&zeroed).expect("clear out");
    kernel
        .launch([257, 1, 1], &[&data, &out, &slot], &[])
        .expect("dispatch");
    let mut report = [0u8; 8];
    slot.readback(&mut report).expect("readback slot");
    assert_eq!(report, [0u8; 8], "no error on `{}`", device.name());
    let mut result = vec![0u8; LEN * 4];
    out.readback(&mut result).expect("readback out");
    for index in 0..LEN {
        let start = index * 4;
        let value = f32::from_le_bytes(result[start..start + 4].try_into().unwrap());
        assert_eq!(value, index as f32, "out[{index}] on `{}`", device.name());
    }
}
