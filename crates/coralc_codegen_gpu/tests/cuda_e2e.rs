//! End-to-end test of a Coral kernel with device inline assembly.
//!
//! The kernel is the E-39 `saxpy_ptx` fixture: a CUDA-family-qualified kernel
//! that computes `alpha * a[i] + b[i]` through a PTX `fma` inline-assembly
//! template and writes the result back through a device slice. The full front
//! end compiles it to PTX, and the runtime JITs and launches it. On hosts
//! without the CUDA driver the test asserts the structured absence report and
//! returns, so CI hosts without NVIDIA hardware still verify the skip path.

use coralc_codegen_gpu::{DeviceFormat, PtxBackend, PtxOptions};
use coralc_device::Family;
use coralc_diag::Severity;
use coralc_hir::cfg::{CfgSet, cfg_for_file};
use coralc_hir::expand::expand;
use coralc_hir::hir::lower;
use coralc_lexer::lex;
use coralc_mir::build;
use coralc_mono::monomorphize;
use coralc_parser::parse;
use coralc_span::SourceMap;
use coralc_typeck::check_crate;
use coralrt_gpu::{Arg, Gpu, LaunchConfig, LoadError};

/// Loads the driver or reports that this host cannot run CUDA tests.
fn hardware() -> Option<Gpu> {
    match Gpu::load() {
        Ok(gpu) => Some(gpu),
        Err(LoadError::LibraryNotFound { .. }) => None,
        Err(other) => panic!("the CUDA driver library is present but unusable: {other}"),
    }
}

const SAXPY_PTX: &str = r#"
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

/// Compiles the fixture through the full front end into PTX text.
fn compile_ptx(text: &str) -> String {
    let mut map = SourceMap::new();
    let id = map.add_file("cuda-e2e.coral", text);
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
    let backend = PtxBackend::new(PtxOptions::default());
    let image = backend
        .compile(&output, &checked)
        .unwrap_or_else(|error| panic!("device compilation failed: {error:?}"));
    assert_eq!(image.format, DeviceFormat::Ptx);
    String::from_utf8(image.bytes).expect("PTX is UTF-8")
}

#[test]
fn saxpy_with_inline_fma_executes_on_cuda() {
    let Some(gpu) = hardware() else {
        return;
    };
    let devices = gpu.devices().expect("device enumeration");
    let Some(info) = devices.iter().find(|info| info.family() == Family::Cuda) else {
        return;
    };
    let device = gpu.open(info.id()).expect("open device");
    let ptx = compile_ptx(SAXPY_PTX);
    assert!(
        ptx.contains("fma.rn.f32"),
        "inline asm missing from PTX: {ptx}"
    );
    let module = device.load_module(&ptx).expect("load PTX module");
    let kernel = module.kernel("_coral_saxpy_ptx").expect("resolve kernel");
    let stream = device.stream().expect("create stream");

    const LEN: usize = 1024;
    let a = device.allocate(LEN * 4).expect("allocate a");
    let b = device.allocate(LEN * 4).expect("allocate b");
    let out = device.allocate(LEN * 4).expect("allocate out");
    let ones: Vec<u8> = std::iter::repeat_n(1.0f32.to_le_bytes(), LEN)
        .flatten()
        .collect();
    let twos: Vec<u8> = std::iter::repeat_n(2.0f32.to_le_bytes(), LEN)
        .flatten()
        .collect();
    a.copy_from_host(&ones).expect("upload a");
    b.copy_from_host(&twos).expect("upload b");

    stream
        .launch(
            &kernel,
            LaunchConfig::new([4, 1, 1], [256, 1, 1]),
            &[
                Arg::Buffer(&a),
                Arg::U64(LEN as u64),
                Arg::Buffer(&b),
                Arg::U64(LEN as u64),
                Arg::Buffer(&out),
                Arg::U64(LEN as u64),
                Arg::F32(2.0),
            ],
        )
        .expect("launch kernel");
    stream.synchronize().expect("stream synchronisation");

    let mut bytes = vec![0u8; LEN * 4];
    out.copy_to_host(&mut bytes).expect("download result");
    let values: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    assert_eq!(values[0], 4.0, "2.0 * 1.0 + 2.0");
    assert!(
        values.iter().all(|value| *value == 4.0),
        "unexpected element values: {:?}",
        &values[..8]
    );
    println!("saxpy ok");
}
