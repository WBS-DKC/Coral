//! End-to-end tests for the SPIR-V device backend.
//!
//! Each test runs the full front end over a fixture, monomorphizes the result
//! and compiles the device instances to a SPIR-V binary, then decodes the
//! instruction stream and inspects its structure. Executing the image needs
//! the Vulkan runtime, which lands in a later slice; these tests pin the
//! module header, entry points, decorations and instruction coverage and the
//! byte-level determinism of the emitter.

use coralc_codegen_gpu::{DeviceFormat, SpirvBackend, SpirvOptions};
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

// Opcode and enum numbers of the SPIR-V subset under test.
const OP_NAME: u16 = 5;
const OP_MEMORY_MODEL: u16 = 14;
const OP_ENTRY_POINT: u16 = 15;
const OP_EXECUTION_MODE: u16 = 16;
const OP_CAPABILITY: u16 = 17;
const OP_TYPE_RUNTIME_ARRAY: u16 = 29;
const OP_TYPE_STRUCT: u16 = 30;
const OP_FUNCTION_CALL: u16 = 57;
const OP_VARIABLE: u16 = 59;
const OP_LOAD: u16 = 61;
const OP_STORE: u16 = 62;
const OP_ACCESS_CHAIN: u16 = 65;
const OP_DECORATE: u16 = 71;
const OP_SWITCH: u16 = 251;
const OP_CONTROL_BARRIER: u16 = 224;
const OP_MEMORY_BARRIER: u16 = 225;

const DECORATE_BLOCK: u32 = 2;
const DECORATE_BUILT_IN: u32 = 11;
const DECORATE_BINDING: u32 = 33;
const DECORATE_DESCRIPTOR_SET: u32 = 34;

const STORAGE_PUSH_CONSTANT: u32 = 9;
const STORAGE_STORAGE_BUFFER: u32 = 12;

/// Runs the front end, MIR construction and monomorphization.
///
/// # Panics
///
/// Panics with the collected diagnostics when any stage reports an error, so a
/// fixture regression names the failing stage instead of returning `None`.
fn front_end(text: &str) -> (MonoOutput, CheckOutput) {
    let mut map = SourceMap::new();
    let id = map.add_file("spirv-test.coral", text);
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
    let backend = SpirvBackend::new(SpirvOptions::default());
    backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"))
}

/// Decodes the binary into its raw words after validating the header.
fn words(image: &coralc_codegen_gpu::DeviceImage) -> Vec<u32> {
    assert_eq!(image.format, DeviceFormat::Spirv);
    assert_eq!(image.bytes.len() % 4, 0, "SPIR-V is a word stream");
    let words: Vec<u32> = image
        .bytes
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    assert_eq!(words[0], 0x0723_0203, "wrong magic number");
    assert_eq!(words[1], 0x0001_0600, "wrong version (want SPIR-V 1.6)");
    assert_eq!(words[4], 0, "wrong schema word");
    words
}

/// One decoded instruction: opcode and operands.
#[derive(Debug)]
struct Inst {
    opcode: u16,
    operands: Vec<u32>,
}

fn instructions(words: &[u32]) -> Vec<Inst> {
    let mut out = Vec::new();
    let mut position = 5usize;
    while position < words.len() {
        let head = words[position];
        #[allow(clippy::cast_possible_truncation)]
        let opcode = (head & 0xFFFF) as u16;
        let count = (head >> 16) as usize;
        assert!(count >= 1, "instruction with zero words");
        assert!(
            position + count <= words.len(),
            "truncated instruction stream"
        );
        out.push(Inst {
            opcode,
            operands: words[position + 1..position + count].to_vec(),
        });
        position += count;
    }
    out
}

fn find_inst(insts: &[Inst], opcode: u16) -> Vec<&Inst> {
    insts.iter().filter(|inst| inst.opcode == opcode).collect()
}

/// Decodes a SPIR-V literal string operand sequence.
fn literal_string(operands: &[u32]) -> String {
    let mut bytes = Vec::new();
    for word in operands {
        for byte in word.to_le_bytes() {
            if byte == 0 {
                return String::from_utf8(bytes).expect("UTF-8 literal string");
            }
            bytes.push(byte);
        }
    }
    panic!("unterminated SPIR-V literal string");
}

/// Ids decorated with `decoration`.
fn decorated_ids(insts: &[Inst], decoration: u32) -> Vec<u32> {
    find_inst(insts, OP_DECORATE)
        .into_iter()
        .filter(|inst| inst.operands[1] == decoration)
        .map(|inst| inst.operands[0])
        .collect()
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
fn kernels_and_helpers_land_in_one_spirv_module() {
    let image = compile(SCALAR_KERNEL);
    assert_eq!(image.kernels, ["_coral_fill"]);
    assert_eq!(image.device_functions, ["_coral_add"]);
    let words = words(&image);
    let bound = words[3];
    assert!(bound > 1, "empty id bound");
    let insts = instructions(&words);

    let capabilities: Vec<u32> = find_inst(&insts, OP_CAPABILITY)
        .into_iter()
        .map(|inst| inst.operands[0])
        .collect();
    assert!(capabilities.contains(&1), "missing Shader capability");

    let model = find_inst(&insts, OP_MEMORY_MODEL);
    assert_eq!(model.len(), 1, "exactly one memory model");
    assert_eq!(model[0].operands, [0, 1], "want Logical GLSL450");

    let entries = find_inst(&insts, OP_ENTRY_POINT);
    assert_eq!(entries.len(), 1, "one entry point");
    let entry = entries[0];
    assert_eq!(entry.operands[0], 5, "want the GLCompute model");
    let name = literal_string(&entry.operands[2..]);
    assert_eq!(name, "_coral_fill");

    let modes = find_inst(&insts, OP_EXECUTION_MODE);
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0].operands[0], entry.operands[1]);
    assert_eq!(&modes[0].operands[1..], &[17, 64, 1, 1], "LocalSize 64x1x1");

    let calls = find_inst(&insts, OP_FUNCTION_CALL);
    assert!(!calls.is_empty(), "helper call missing");

    let names: Vec<String> = find_inst(&insts, OP_NAME)
        .into_iter()
        .map(|inst| literal_string(&inst.operands[1..]))
        .collect();
    assert!(names.iter().any(|name| name == "_coral_add"));
    assert!(names.iter().any(|name| name == "_coral_fill"));
}

#[test]
fn spirv_emission_is_deterministic() {
    let (output, checked) = front_end(SCALAR_KERNEL);
    let backend = SpirvBackend::new(SpirvOptions::default());
    let first = backend.compile(&output, &checked).expect("first image");
    let second = backend.compile(&output, &checked).expect("second image");
    assert_eq!(first, second, "SPIR-V emission is not byte-stable");
}

#[test]
fn kernels_for_other_families_are_omitted() {
    let (output, checked) = front_end(
        r#"
#[kernel(family = cuda)]
fn only_cuda() {
}
"#,
    );
    let backend = SpirvBackend::new(SpirvOptions::default());
    let error = backend
        .compile(&output, &checked)
        .expect_err("no Vulkan kernel must fail selection");
    assert!(
        error.to_string().contains("`vulkan` family"),
        "unexpected error: {error}"
    );
}

#[test]
fn non_vulkan_families_are_rejected() {
    let (output, checked) = front_end(SCALAR_KERNEL);
    let backend = SpirvBackend::new(SpirvOptions::default());
    let error = backend
        .compile_for_family(&output, &checked, Family::Cuda)
        .expect_err("SPIR-V does not emit the CUDA family");
    assert!(
        error.to_string().contains("`vulkan` family only"),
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
    let backend = SpirvBackend::new(SpirvOptions::default());
    let error = backend
        .compile(&output, &checked)
        .expect_err("a value-returning kernel has no entry-point spelling");
    assert!(
        error.to_string().contains("must return `()`"),
        "unexpected error: {error}"
    );
}

#[test]
fn zero_workgroups_are_rejected() {
    let (output, checked) = front_end(SCALAR_KERNEL);
    let backend = SpirvBackend::new(SpirvOptions {
        workgroup: [0, 1, 1],
    });
    let error = backend
        .compile(&output, &checked)
        .expect_err("a zero workgroup is invalid");
    assert!(
        error.to_string().contains("non-zero"),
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
fn execution_model_builtins_lower_to_spirv() {
    let image = compile(EXECUTION_MODEL_KERNEL);
    assert_eq!(image.kernels, ["_coral_plan"]);
    let insts = instructions(&words(&image));

    let builtins: Vec<u32> = find_inst(&insts, OP_DECORATE)
        .into_iter()
        .filter(|inst| inst.operands[1] == DECORATE_BUILT_IN)
        .map(|inst| inst.operands[2])
        .collect();
    for wanted in [24, 26, 27, 28] {
        assert!(
            builtins.contains(&wanted),
            "missing builtin {wanted}: {builtins:?}"
        );
    }

    // Operands are constant ids; resolve them through the constant pool.
    let constant_value = |id: u32| -> u32 {
        find_inst(&insts, 43)
            .into_iter()
            .find(|inst| inst.operands[1] == id)
            .map(|inst| inst.operands[2])
            .expect("barrier constant")
    };
    let barriers = find_inst(&insts, OP_CONTROL_BARRIER);
    assert_eq!(barriers.len(), 1, "one workgroup barrier");
    let resolved_barrier: Vec<u32> = barriers[0]
        .operands
        .iter()
        .map(|id| constant_value(*id))
        .collect();
    assert_eq!(resolved_barrier, [2, 2, 0x108]);

    let fences: Vec<Vec<u32>> = find_inst(&insts, OP_MEMORY_BARRIER)
        .into_iter()
        .map(|inst| inst.operands.clone())
        .collect();
    assert_eq!(fences.len(), 3, "three fences: {fences:?}");
    let resolved: Vec<(u32, u32)> = fences
        .iter()
        .map(|operands| (constant_value(operands[0]), constant_value(operands[1])))
        .collect();
    assert!(resolved.contains(&(2, 0x144)), "workgroup release fence");
    assert!(
        resolved.contains(&(1, 0x348)),
        "device acquire-release fence"
    );
    assert!(resolved.contains(&(0, 0x350)), "system seq-cst fence");

    // The push-constant block carries the `_seed` scalar parameter.
    let push = find_inst(&insts, OP_VARIABLE)
        .into_iter()
        .find(|inst| inst.operands[2] == STORAGE_PUSH_CONSTANT)
        .expect("push constant variable");
    let entry = find_inst(&insts, OP_ENTRY_POINT)[0];
    // Operands: execution model, function id, name literal, then the
    // interface ids.
    let interface = &entry.operands[2 + literal_words("_coral_plan")..];
    assert!(
        interface.contains(&push.operands[1]),
        "push constant missing from the entry interface: {interface:?}"
    );
}

/// Number of words occupied by the literal string plus its terminator,
/// matching the emitter padding rule.
fn literal_words(text: &str) -> usize {
    text.len() / 4 + 1
}

const SAXPY_KERNEL: &str = r#"
#[kernel]
fn saxpy(a: &gpu::DeviceSlice<f32>, x: &gpu::DeviceSlice<f32>, out: &gpu::DeviceSlice<f32>, alpha: f32) {
    let i = thread::global_id(0);
    if i < 1024 {
        out[i] = alpha * x[i] + a[i];
    }
}
"#;

/// All branch targets of one `OpSwitch`: the default and every case label.
fn switch_targets(inst: &Inst) -> Vec<u32> {
    let mut targets = vec![inst.operands[1]];
    let mut position = 3;
    while position < inst.operands.len() {
        targets.push(inst.operands[position]);
        position += 2;
    }
    targets
}

/// Nested block selections must stay inside their construct: an arm records
/// the successor state and joins the arm's own merge instead of jumping into
/// a sibling state-dispatch arm, which is invalid structured control flow
/// that drivers may reject (the NVIDIA compiler crashes on it).
#[test]
fn block_switches_stay_inside_their_selection() {
    let image = compile(SCALAR_KERNEL);
    let insts = instructions(&words(&image));
    let switches: Vec<&Inst> = find_inst(&insts, OP_SWITCH);
    assert!(
        switches.len() >= 2,
        "state dispatch plus the loop comparison"
    );
    let dispatch_arms = switch_targets(switches[0]);
    for nested in &switches[1..] {
        for target in switch_targets(nested) {
            assert!(
                !dispatch_arms.contains(&target),
                "switch arm jumps into dispatch arm {target}"
            );
        }
    }
}

#[test]
fn device_slices_lower_to_storage_buffers() {
    let image = compile(SAXPY_KERNEL);
    assert_eq!(image.kernels, ["_coral_saxpy"]);
    let insts = instructions(&words(&image));

    let storage_vars: Vec<u32> = find_inst(&insts, OP_VARIABLE)
        .into_iter()
        .filter(|inst| inst.operands[2] == STORAGE_STORAGE_BUFFER)
        .map(|inst| inst.operands[1])
        .collect();
    assert_eq!(storage_vars.len(), 3, "three storage buffers");
    let bindings: Vec<u32> = find_inst(&insts, OP_DECORATE)
        .into_iter()
        .filter(|inst| inst.operands[1] == DECORATE_BINDING)
        .map(|inst| inst.operands[2])
        .collect();
    assert_eq!(bindings, [0, 1, 2], "bindings follow parameter order");
    let sets = decorated_ids(&insts, DECORATE_DESCRIPTOR_SET);
    assert_eq!(sets.len(), 3, "one descriptor set per buffer");

    // All three buffers are `f32` slices: the runtime-array and wrapper
    // struct types are interned and shared, so one declaration serves all.
    assert_eq!(
        find_inst(&insts, OP_TYPE_RUNTIME_ARRAY).len(),
        1,
        "interned runtime array type"
    );
    let blocks = decorated_ids(&insts, DECORATE_BLOCK);
    assert!(blocks.len() >= 4, "three buffer blocks plus the push block");

    assert!(
        !find_inst(&insts, OP_ACCESS_CHAIN).is_empty(),
        "element access chains missing"
    );
    assert!(!find_inst(&insts, OP_LOAD).is_empty(), "loads missing");
    assert!(!find_inst(&insts, OP_STORE).is_empty(), "stores missing");
    assert!(
        !find_inst(&insts, OP_SWITCH).is_empty(),
        "state dispatch switch missing"
    );

    let entry = find_inst(&insts, OP_ENTRY_POINT)[0];
    for var in &storage_vars {
        assert!(
            entry.operands.contains(var),
            "buffer {var} missing from the entry interface"
        );
    }
    assert!(
        !find_inst(&insts, OP_TYPE_STRUCT).is_empty(),
        "buffer wrapper struct missing"
    );
}
