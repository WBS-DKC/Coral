//! Temporary stage timing bench (not part of the suite).
#![allow(unsafe_code)] // Allocation counter wraps the system allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use coralc_hir::cfg::{self, CfgSet};
use coralc_hir::{expand, hir};
use coralc_lexer::lex;
use coralc_span::SourceMap;

/// Counts allocations so a stage's churn is visible next to its wall time.
struct Counted;

static ALLOCS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static ALLOCATOR: Counted = Counted;

fn taken<T>(run: impl FnOnce() -> T) -> (T, u128, u64) {
    let before = ALLOCS.load(Ordering::Relaxed);
    let start = Instant::now();
    let value = run();
    (
        value,
        start.elapsed().as_millis(),
        ALLOCS.load(Ordering::Relaxed) - before,
    )
}

fn source(n: usize, generic: bool) -> String {
    let mut text = String::new();
    for index in 0..n {
        if generic {
            text.push_str(&format!(
                "fn g{index}<T>(_x: T) -> T {{ _x }}\nfn f{index}() {{ let _ = g{index}({index}i64); }}\n"
            ));
        } else {
            text.push_str(&format!("fn f{index}() {{}}\n"));
        }
    }
    text.push_str("fn main() {}\n");
    text
}

#[test]
#[ignore = "manual timing"]
fn stages() {
    for generic in [false, true] {
        for n in [2000usize, 5000] {
            let text = source(n, generic);
            let mut map = SourceMap::new();
            let id = map.add_file("bench.coral", &text);
            let src = map.file(id).expect("file");
            let (lowered, hir_ms, hir_allocs) = taken(|| {
                let lexed = lex(src);
                let parsed = coralc_parser::parse(src, &lexed.tokens);
                let cfg_set = CfgSet::new();
                let file_cfg = cfg::cfg_for_file(&cfg_set, &parsed.file, src).expect("cfg");
                let expanded = expand::expand(&parsed.file, &file_cfg, src);
                hir::lower(&expanded.file, &file_cfg, src)
            });
            let (resolved, resolve_ms, _) = taken(|| coralc_resolve::resolve(&lowered.krate, &[]));
            let (checked, typeck_ms, typeck_allocs) =
                taken(|| coralc_typeck::check_crate(&lowered.krate, src));
            let (bodies, build_ms, build_allocs) =
                taken(|| coralc_mir::build(&lowered.krate, &checked, src));
            let (mono, mono_ms, mono_allocs) =
                taken(|| coralc_mono::monomorphize(&bodies, &checked));
            let (_, dump_ms, dump_allocs) = taken(|| coralc_mono::dump(&mono, &checked.def_names));
            println!(
                "generic={generic} n={n} text={}B hir={hir_ms}ms/{hir_allocs} resolve={resolve_ms}ms typeck={typeck_ms}ms/{typeck_allocs} mirbuild={build_ms}ms/{build_allocs} mono={mono_ms}ms/{mono_allocs} instances={} dump={dump_ms}ms/{dump_allocs} diagnostics={}",
                text.len(),
                mono.instances.len(),
                mono.diagnostics.len(),
            );
            println!(
                "resolve diagnostics: {} borrow: {}",
                resolved.diagnostics.len(),
                coralc_borrowck::check(&bodies, &checked).len()
            );
        }
    }
}
