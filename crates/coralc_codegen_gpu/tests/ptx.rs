//! End-to-end tests for the NVPTX device backend.
//!
//! Each test runs the full front end over a fixture, monomorphizes the result
//! and compiles the device instances to PTX, then inspects the assembly text.
//! Executing the image needs the GPU runtime, which lands in a later slice;
//! these tests pin the structure and determinism of the emitted module.

use coralc_codegen_gpu::{DeviceFormat, PtxBackend, PtxOptions};
use coralc_device::Family;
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

/// Runs the front end, MIR construction and monomorphization.
///
/// # Panics
///
/// Panics with the collected diagnostics when any stage reports an error, so a
/// fixture regression names the failing stage instead of returning `None`.
fn front_end(text: &str) -> (MonoOutput, CheckOutput) {
    let mut map = SourceMap::new();
    let id = map.add_file("ptx-test.coral", text);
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

fn compile(text: &str) -> coralc_codegen_gpu::DeviceImage {
    let (output, checked) = front_end(text);
    let backend = PtxBackend::new(PtxOptions::default());
    backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"))
}

fn ptx(image: &coralc_codegen_gpu::DeviceImage) -> String {
    assert_eq!(image.format, DeviceFormat::Ptx);
    String::from_utf8(image.bytes.clone()).expect("PTX is UTF-8")
}

const SCALAR_KERNEL: &str = r#"
#[device]
fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[kernel]
fn fill(n: i32) {
    let mut acc = 0;
    let mut i = 0;
    while i < n {
        acc = add(acc, i);
        i = i + 1;
    }
    let _ = acc;
}
"#;

#[test]
fn kernels_and_helpers_land_in_one_ptx_module() {
    let image = compile(SCALAR_KERNEL);
    assert_eq!(image.kernels, ["_coral_fill"]);
    assert_eq!(image.device_functions, ["_coral_add"]);
    let text = ptx(&image);
    assert!(text.contains(".version"), "missing version: {text}");
    assert!(text.contains(".target sm_80"), "missing target: {text}");
    assert!(
        text.contains(".address_size 64"),
        "missing address size: {text}"
    );
    assert!(
        text.contains(".visible .entry _coral_fill("),
        "missing kernel entry: {text}"
    );
    assert!(
        text.contains("_coral_add("),
        "missing device helper: {text}"
    );
    assert!(
        !text.contains("coral_main"),
        "host entry wrapper leaked into PTX: {text}"
    );
}

#[test]
fn ptx_emission_is_deterministic() {
    let (output, checked) = front_end(SCALAR_KERNEL);
    let backend = PtxBackend::new(PtxOptions::default());
    let first = backend.compile(&output, &checked).expect("first image");
    let second = backend.compile(&output, &checked).expect("second image");
    assert_eq!(first, second, "PTX emission is not byte-stable");
}

#[test]
fn kernels_for_other_families_are_omitted() {
    let (output, checked) = front_end(
        r#"
#[kernel(family = vulkan)]
fn only_vulkan() {
}
"#,
    );
    let backend = PtxBackend::new(PtxOptions::default());
    let error = backend
        .compile(&output, &checked)
        .expect_err("no CUDA kernel must fail selection");
    assert!(
        error.to_string().contains("`cuda` family"),
        "unexpected error: {error}"
    );
}

#[test]
fn non_cuda_families_are_rejected() {
    let (output, checked) = front_end(SCALAR_KERNEL);
    let backend = PtxBackend::new(PtxOptions::default());
    let error = backend
        .compile_for_family(&output, &checked, Family::Vulkan)
        .expect_err("PTX does not emit the Vulkan family");
    assert!(
        error.to_string().contains("`cuda` family only"),
        "unexpected error: {error}"
    );
}

#[test]
fn kernels_must_return_unit() {
    let (output, checked) = front_end(
        r#"
#[kernel]
fn bad() -> i32 {
    1
}
"#,
    );
    let backend = PtxBackend::new(PtxOptions::default());
    let error = backend
        .compile(&output, &checked)
        .expect_err("a value-returning kernel has no `.entry` spelling");
    assert!(
        error.to_string().contains("must return `()`"),
        "unexpected error: {error}"
    );
}

const EXECUTION_MODEL_KERNEL: &str = r#"
#[kernel]
fn plan(_seed: u32) {
    let mut acc = thread::global_id(0);
    acc = acc + thread::local_id(1);
    acc = acc + thread::block_id(2);
    acc = acc + thread::block_dim(0);
    acc = acc + thread::grid_dim(1);
    thread::sync();
    thread::fence(Scope::Workgroup, Order::Release);
    thread::fence(Scope::Device, Order::AcqRel);
    thread::fence(Scope::System, Order::SeqCst);
    let _ = acc;
}
"#;

#[test]
fn execution_model_builtins_lower_to_ptx() {
    let image = compile(EXECUTION_MODEL_KERNEL);
    assert_eq!(image.kernels, ["_coral_plan"]);
    let text = ptx(&image);
    assert!(
        text.contains(".visible .entry _coral_plan("),
        "missing kernel entry: {text}"
    );
    assert!(text.contains("bar.sync"), "missing barrier: {text}");
    assert!(
        text.contains("membar.cta"),
        "missing workgroup fence: {text}"
    );
    assert!(text.contains("membar.gl"), "missing device fence: {text}");
    assert!(text.contains("membar.sys"), "missing system fence: {text}");
}

#[test]
fn execution_model_ptx_is_deterministic() {
    let (output, checked) = front_end(EXECUTION_MODEL_KERNEL);
    let backend = PtxBackend::new(PtxOptions::default());
    let first = backend.compile(&output, &checked).expect("first image");
    let second = backend.compile(&output, &checked).expect("second image");
    assert_eq!(first, second, "PTX emission is not byte-stable");
}

const FAMILY_ASM_KERNEL: &str = r#"
#[kernel(family = cuda)]
fn saxpy_ptx(
    a: &gpu::DeviceSlice<f32>,
    b: &gpu::DeviceSlice<f32>,
    out: &mut gpu::DeviceSlice<f32>,
    alpha: f32,
) {
    let i = thread::global_id(0);
    if i < out.len() {
        let x = a[i];
        let y = b[i];
        let mut z = 0.0f32;
        unsafe {
            asm!("fma.rn.f32 $0, $1, $2, $3;", out(reg) z, in(reg) alpha, in(reg) x, in(reg) y);
        }
        out[i] = z;
    }
}
"#;

#[test]
fn family_qualified_inline_asm_lowers_to_ptx() {
    let image = compile(FAMILY_ASM_KERNEL);
    assert_eq!(image.kernels, ["_coral_saxpy_ptx"]);
    let text = ptx(&image);
    assert!(
        text.contains(".visible .entry _coral_saxpy_ptx("),
        "missing kernel entry: {text}"
    );
    assert!(
        text.contains("// begin inline asm") && text.contains("fma.rn.f32 %r"),
        "missing inline-asm template: {text}"
    );
    // Three slices plus one scalar expand to seven machine parameters.
    assert!(
        text.contains(".param .u64 .ptr .align 1 _coral_saxpy_ptx_param_0,"),
        "missing slice pointer parameter: {text}"
    );
    assert!(
        text.contains(".param .f32 _coral_saxpy_ptx_param_6"),
        "missing scalar parameter after the slice pairs: {text}"
    );
}

#[test]
fn family_qualified_inline_asm_is_deterministic() {
    let (output, checked) = front_end(FAMILY_ASM_KERNEL);
    let backend = PtxBackend::new(PtxOptions::default());
    let first = backend.compile(&output, &checked).expect("first image");
    let second = backend.compile(&output, &checked).expect("second image");
    assert_eq!(first, second, "PTX emission is not byte-stable");
}
