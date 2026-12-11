//! Execution tests for the Cranelift JIT path (design §11.5, §12.3).
//!
//! Each test lowers a program through the shared front end, compiles it into
//! executable memory at both tiers, loads it through the `coralrt_jit`
//! registry and enters it via the stable trampoline — the same path the
//! driver's `--emit=run` takes.

use coralc_codegen_cranelift::{
    HostSymbol, JitOptions, JitProgram, JitTier, compile_jit, host_target,
};
use coralrt_jit::{Artifact, CodeKeeper, Registry, run};

mod common;

use common::monomorphize;

struct Session {
    token: u64,
    _program: JitProgram,
}

impl CodeKeeper for Session {
    fn code_token(&self) -> u64 {
        self.token
    }
}

/// Compiles `source` at `tier`, loads it and returns the program result.
fn execute(source: &str, tier: JitTier) -> i32 {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize(source);
    let hosts: Vec<HostSymbol<'_>> = coralrt_jit::host_symbols()
        .into_iter()
        .map(|(name, address)| HostSymbol { name, address })
        .collect();
    let program = compile_jit(&output, &target, tier, &hosts, JitOptions::default())
        .unwrap_or_else(|error| panic!("JIT compilation failed: {error:?}"));
    let token = u64::try_from(program.entry()).expect("a non-null entry address");
    let mut artifact = Artifact::new(token);
    for (symbol, address) in program.symbols() {
        artifact.insert(symbol.clone(), *address);
    }
    let registry = Registry::new();
    coralrt_jit::load(&registry, &artifact).expect("loading the artifact");
    let session = Session {
        token,
        _program: program,
    };
    run(&registry, &artifact, &session).expect("executing the entry")
}

const FIB_SOURCE: &str = "fn fib(n: i32) -> i32 {\n    if n < 2 {\n        n\n    } else {\n        \
                           fib(n - 1) + fib(n - 2)\n    }\n}\n\nfn main() -> i32 {\n    fib(10)\n}\n";

/// Programs exercised at every tier, with the expected exit code.
const PROGRAMS: &[(&str, &str, i32)] = &[
    ("return-constant", "fn main() -> i32 {\n    42\n}\n", 42),
    ("fibonacci", FIB_SOURCE, 55),
    (
        "generics",
        "fn identity<T>(value: T) -> T {\n    value\n}\n\nfn main() -> i32 {\n    \
         let a = identity(40);\n    let b = identity(true);\n    \
         if b { identity(a + 2) } else { 0 }\n}\n",
        42,
    ),
    (
        "floats",
        "fn main() -> i32 {\n    let x = 1.5;\n    (x * 28.0) as i32\n}\n",
        42,
    ),
    (
        "loops",
        "fn main() -> i32 {\n    let mut i = 0;\n    let mut acc = 0;\n    \
         while i < 6 {\n        i = i + 1;\n        acc = acc + i;\n    }\n    acc\n}\n",
        21,
    ),
    (
        "unit-main",
        "fn main() {\n    let value = 1 + 2;\n    let _ = value;\n}\n",
        0,
    ),
];

#[test]
fn both_tiers_execute_every_program_with_the_expected_result() {
    for tier in [JitTier::Baseline, JitTier::Optimized] {
        for (name, source, expected) in PROGRAMS {
            let code = execute(source, tier);
            assert_eq!(code, *expected, "`{name}` at {tier:?}");
        }
    }
}

#[test]
fn tier_zero_and_tier_one_agree_on_every_program() {
    for (name, source, _) in PROGRAMS {
        let zero = execute(source, JitTier::Baseline);
        let one = execute(source, JitTier::Optimized);
        assert_eq!(zero, one, "`{name}` must agree across tiers");
    }
}

#[test]
fn entry_symbol_resolves_to_the_entry_address() {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize("fn main() -> i32 {\n    42\n}\n");
    let program = compile_jit(
        &output,
        &target,
        JitTier::Baseline,
        &[],
        JitOptions::default(),
    )
    .expect("compilation without host symbols");
    assert_eq!(
        program.symbol(coralrt_jit::ENTRY_SYMBOL),
        Some(program.entry())
    );
    assert_ne!(program.entry(), 0);
}

#[test]
fn programs_without_main_have_no_entry() {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize("fn helper(value: i32) -> i32 {\n    value + 1\n}\n");
    let program = compile_jit(
        &output,
        &target,
        JitTier::Baseline,
        &[],
        JitOptions::default(),
    )
    .expect("helper-only compilation");
    assert_eq!(program.entry(), 0);
    let registry = Registry::new();
    let artifact = Artifact::new(1);
    let error = coralrt_jit::resolve_entry(&registry, &artifact).expect_err("no entry symbol");
    assert!(matches!(error, coralrt_jit::LoadError::MissingEntry(_)));
}

#[test]
fn instrumented_tier_zero_profiles_and_calls_through_trampolines() {
    extern "C" fn sentinel(_: i32) -> i32 {
        7
    }

    let target = host_target().expect("the host triple is supported");
    let output = monomorphize(FIB_SOURCE);
    let registry = Registry::new();
    let mut hosts: Vec<HostSymbol<'_>> = coralrt_jit::host_symbols()
        .into_iter()
        .map(|(name, address)| HostSymbol { name, address })
        .collect();
    for instance in &output.instances {
        let mangled = coralc_codegen_cranelift::mangle(&instance.symbol);
        let entry = registry.reserve(&mangled).expect("trampoline reservation");
        let alias = coralc_codegen_cranelift::trampoline_alias(&mangled);
        let alias: &'static str = Box::leak(alias.into_boxed_str());
        hosts.push(HostSymbol {
            name: alias,
            address: entry,
        });
    }
    let baseline = compile_jit(
        &output,
        &target,
        JitTier::Baseline,
        &hosts,
        JitOptions {
            indirect_calls: true,
            profile: true,
        },
    )
    .expect("instrumented tier-0 compilation");
    assert_eq!(baseline.profile_symbols().len(), output.instances.len());
    coralrt_jit::register_profile_symbols(baseline.profile_symbols());
    coralrt_jit::profile_hub().set_hot_threshold(1);

    let token = u64::try_from(baseline.entry()).expect("a non-null entry address");
    let mut artifact = Artifact::new(token);
    for (symbol, address) in baseline.symbols() {
        artifact.insert(symbol.clone(), *address);
    }
    coralrt_jit::load(&registry, &artifact).expect("loading tier 0");

    // Redirect `fib` to a sentinel: instrumented tier-0 code calls fib through
    // its trampoline, so main must observe the sentinel instead of 55.
    let fib_symbol = baseline
        .profile_symbols()
        .iter()
        .find(|symbol| symbol.contains("fib"))
        .expect("fib is instrumented")
        .clone();
    registry
        .bind(&fib_symbol, sentinel as *const () as usize)
        .expect("sentinel bind");
    let keeper = Session {
        token,
        _program: baseline,
    };
    assert_eq!(run(&registry, &artifact, &keeper).expect("tier-0 run"), 7);

    let hub = coralrt_jit::profile_hub();
    let main_symbol = keeper
        ._program
        .profile_symbols()
        .iter()
        .find(|symbol| symbol.contains("main"))
        .expect("main is instrumented");
    assert!(hub.stats(main_symbol).expect("main profiled").calls() >= 1);
    assert!(
        !hub.hot_candidates().is_empty(),
        "the threshold was reached"
    );

    // Promote: compile one whole-program tier-1 image and rebind every
    // trampoline. The fib sentinel is replaced by the real tier-1 body.
    let entry = registry
        .entry(coralrt_jit::ENTRY_SYMBOL)
        .expect("the entry is bound");
    let before = registry.snapshot();
    let optimized = compile_jit(
        &output,
        &target,
        JitTier::Optimized,
        &hosts,
        JitOptions::default(),
    )
    .expect("tier-1 compilation");
    assert!(optimized.profile_symbols().is_empty());
    for (symbol, address) in optimized.symbols() {
        registry.bind(symbol, *address).expect("tier-1 rebind");
    }
    for name in keeper._program.profile_symbols() {
        let _ = hub.mark_optimized(name);
    }
    let after = registry.snapshot();
    assert_ne!(
        before.get(&fib_symbol),
        after.get(&fib_symbol),
        "fib now targets tier-1"
    );
    assert_eq!(
        registry.entry(coralrt_jit::ENTRY_SYMBOL),
        Some(entry),
        "the entry trampoline stays stable"
    );
    assert!(
        hub.hot_candidates().is_empty(),
        "promotion consumed the candidates"
    );

    let mut promoted = Artifact::new(token);
    for (symbol, address) in optimized.symbols() {
        promoted.insert(symbol.clone(), *address);
    }
    assert_eq!(run(&registry, &promoted, &keeper).expect("tier-1 run"), 55);
}

#[test]
fn jit_reports_shapes_the_backend_does_not_lower_yet() {
    let target = host_target().expect("the host triple is supported");
    let output = monomorphize(include_str!("fixtures/unsupported.coral"));
    let Err(error) = compile_jit(
        &output,
        &target,
        JitTier::Baseline,
        &[],
        JitOptions::default(),
    ) else {
        panic!("aggregate values are not lowered yet");
    };
    assert!(
        matches!(
            error,
            coralc_codegen::CodegenError::UnsupportedType { .. }
                | coralc_codegen::CodegenError::UnsupportedMir { .. }
        ),
        "unexpected error: {error:?}"
    );
}
