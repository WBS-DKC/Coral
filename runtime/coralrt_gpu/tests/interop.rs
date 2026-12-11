//! Cross-family interoperability tests (CUDA compute → Vulkan consume).
//!
//! The pipeline under test is the one the compiler design (§10.5) promises:
//! CUDA computes into an exportable allocation, Vulkan imports the same
//! memory as a storage buffer, and an exported timeline semaphore orders the
//! hand-off. The NT-handle path exists only on Windows; the registry itself
//! and the structured absence reports are covered on every host by
//! `tests/family.rs`.

#![cfg(windows)]
// The crate and its tests are the registered `unsafe` exception (engineering
// standard §5.2); this file closes an exported NT handle.
#![allow(unsafe_code)]

use std::ffi::c_void;

use windows_sys::Win32::Foundation::CloseHandle;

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
use coralrt_gpu::{Arg, DeviceSet, GpuError, LaunchConfig, OpenError, OpenedDevice, VkError};

/// Doubles every element in place; launched with one thread per element.
const DOUBLE_KERNEL: &str = r#"
.version 8.0
.target sm_80
.address_size 64

.visible .entry _coral_double(
    .param .u64 values
)
{
    .reg .b32 %r<5>;
    .reg .b64 %rd<4>;
    .reg .f32 %f<3>;
    ld.param.u64 %rd1, [values];
    mov.u32 %r1, %tid.x;
    mov.u32 %r2, %ctaid.x;
    mov.u32 %r3, %ntid.x;
    mad.lo.u32 %r1, %r2, %r3, %r1;
    mul.wide.u32 %rd2, %r1, 4;
    add.u64 %rd3, %rd1, %rd2;
    ld.global.f32 %f1, [%rd3];
    add.f32 %f2, %f1, %f1;
    st.global.f32 [%rd3], %f2;
    ret;
}
"#;

const ADD_BIAS_SOURCE: &str = r#"
#[kernel]
fn add_bias(input: &gpu::DeviceSlice<f32>, out: &gpu::DeviceSlice<f32>, bias: f32) {
    let i = thread::global_id(0);
    if i < 64 {
        out[i] = input[i] + bias;
    }
}
"#;

/// Runs the front end, MIR construction and monomorphization of one fixture.
fn front_end(text: &str) -> (MonoOutput, CheckOutput) {
    let mut map = SourceMap::new();
    let id = map.add_file("interop-test.coral", text);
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

/// Opens the first CUDA/Vulkan pair that reports the same physical device.
fn matched_pair(set: &DeviceSet) -> Option<(OpenedDevice, OpenedDevice)> {
    let devices = set.devices();
    for cuda_info in devices.iter().filter(|info| info.family() == Family::Cuda) {
        for vulkan_info in devices
            .iter()
            .filter(|info| info.family() == Family::Vulkan)
        {
            if vulkan_info.name() == cuda_info.name() {
                let cuda = set.open(cuda_info.id()).ok()?;
                let vulkan = set.open(vulkan_info.id()).ok()?;
                return Some((cuda, vulkan));
            }
        }
    }
    None
}

#[test]
fn cuda_compute_vulkan_consume_pipeline() {
    let set = DeviceSet::discover().expect("absent families are skipped, not reported");
    let Some((cuda, vulkan)) = matched_pair(&set) else {
        return;
    };
    let (OpenedDevice::Cuda(cuda), OpenedDevice::Vulkan(vulkan)) = (cuda, vulkan) else {
        unreachable!("matched_pair opens one device per family");
    };
    if !vulkan.supports_external_memory()
        || !vulkan.supports_external_semaphore()
        || !vulkan.supports_timeline_semaphore()
    {
        return;
    }

    const LEN: usize = 64;
    let shared = match cuda.allocate_shared(LEN * 4) {
        Ok(shared) => shared,
        Err(GpuError::Unsupported { .. }) => return,
        Err(error) => panic!("exportable allocation failed: {error}"),
    };
    assert!(
        shared.len() >= LEN * 4,
        "the allocation rounds up to the driver granularity"
    );
    let mut initial = Vec::with_capacity(LEN * 4);
    for index in 0..LEN {
        initial.extend_from_slice(&(index as f32).to_le_bytes());
    }
    shared
        .copy_from_host(&initial)
        .expect("upload initial values");

    let external = shared.export().expect("export the allocation");
    assert_eq!(external.len(), shared.len(), "exports keep the size");

    let error = vulkan
        .import_external_buffer(&external, external.len() + 4)
        .expect_err("an import beyond the allocation is rejected");
    assert!(matches!(error, VkError::Invalid { .. }), "got {error}");

    let imported = vulkan
        .import_external_buffer(&external, LEN * 4)
        .expect("the allocation imports as a storage buffer");
    assert_eq!(imported.len(), LEN * 4);
    drop(external);

    let semaphore = vulkan
        .export_timeline_semaphore()
        .expect("exportable timeline semaphore");
    let handle = semaphore.win32_handle().expect("semaphore NT handle");
    let cuda_sem = cuda
        .import_timeline_semaphore(handle)
        .expect("CUDA imports the timeline semaphore");
    // SAFETY: the handle was exported once and the import duplicated it, so
    // this copy is closed exactly once.
    unsafe { CloseHandle(handle as usize as *mut c_void) };

    let out = vulkan.allocate(LEN * 4).expect("output buffer");
    out.upload(&vec![0u8; LEN * 4]).expect("clear output");

    let (bytes, entry) = device_image(ADD_BIAS_SOURCE);
    assert_eq!(entry, "_coral_add_bias");
    let kernel = vulkan
        .create_kernel(&bytes, &entry, 2, 4)
        .expect("pipeline creation");

    let module = cuda.load_module(DOUBLE_KERNEL).expect("load PTX module");
    let doubler = module.kernel("_coral_double").expect("resolve kernel");
    let stream = cuda.stream().expect("create stream");
    let block = u32::try_from(LEN).unwrap();
    stream
        .launch(
            &doubler,
            LaunchConfig::new([1, 1, 1], [block, 1, 1]),
            &[Arg::Address(shared.device_address())],
        )
        .expect("launch doubling kernel");
    cuda_sem
        .signal(&stream, 1)
        .expect("signal after the doubling kernel");

    // The dispatch waits for the signalled value, so it reads the doubled
    // values; without the wait it would read the initial ones.
    kernel
        .launch_waiting(
            [1, 1, 1],
            &[&imported, &out],
            &100.0f32.to_le_bytes(),
            &semaphore,
            1,
        )
        .expect("waiting dispatch");

    let mut result = vec![0u8; LEN * 4];
    out.readback(&mut result).expect("readback the output");
    for index in 0..LEN {
        let start = index * 4;
        let value = f32::from_le_bytes(result[start..start + 4].try_into().unwrap());
        assert_eq!(
            value,
            2.0 * index as f32 + 100.0,
            "out[{index}] mismatch on `{}` + `{}`",
            cuda.info().name(),
            vulkan.name()
        );
    }
}

#[test]
fn interop_gates_report_absence_structurally() {
    let set = DeviceSet::discover().expect("absent families are skipped, not reported");
    if set.devices().is_empty() {
        let error = set
            .open(DeviceId(0))
            .expect_err("an empty set opens nothing");
        assert!(
            matches!(error, OpenError::Unknown(id) if id == 0),
            "got {error}"
        );
        return;
    }
    // On hosts with devices the pipeline test covers the positive path; here
    // it is enough that every registered device still opens or fails
    // structurally (a driver error, never a panic).
    for info in set.devices() {
        match set.open(info.id()) {
            Ok(opened) => assert_eq!(opened.family(), info.family()),
            Err(OpenError::Cuda(_) | OpenError::Vulkan(_)) => {}
            Err(error) => panic!("unexpected open error: {error}"),
        }
    }
}
