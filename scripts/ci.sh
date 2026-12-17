#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# Every stage's output goes to a tee'd log so a failure can surface the
# relevant lines as a GitHub annotation (public, unlike the raw job log).
ci_log="$(mktemp -t coral-ci-XXXXXX.log)"
stage_name="initialisation"
stage() {
    stage_name="$1"
    echo "==> $1"
}
on_error() {
    local status=$?
    local tail_text
    tail_text="$(tail -n 25 "$ci_log" 2>/dev/null | tr '\n' '~' | sed 's/%/%25/g' | cut -c1-800)"
    echo "::error title=ci.sh failed (${stage_name}, exit ${status})::${tail_text}"
    exit "$status"
}
trap on_error ERR
exec > >(tee "$ci_log") 2>&1

export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"
export RUSTDOCFLAGS="${RUSTDOCFLAGS:-} -D warnings"

# LLVM detection: `coralc_codegen_llvm` links LLVM 21.1 statically through
# `llvm-sys` and needs `LLVM_SYS_211_PREFIX` at build time (design §11.4).
# The backend crate's real lowering lives behind its `llvm` feature; without
# an LLVM installation every stage builds the stub, and the driver's `llvm`
# feature plus the feature-enabled backend stages are skipped instead.
#
# A usable prefix needs `llvm-config` reporting major version 21 and — on
# Linux — the static archives `llvm-sys` links. Ubuntu images can carry a
# shared-only LLVM 21 whose llvm-config probe succeeds but whose final link
# fails with `could not find native static library Polly`, so the libPolly
# archive is part of the detection.
llvm_prefix="${LLVM_SYS_211_PREFIX:-}"
# Environment values are sometimes pasted with surrounding quotes, which
# would make every path probe fail; tolerate them.
llvm_prefix="${llvm_prefix%\"}"
llvm_prefix="${llvm_prefix#\"}"
llvm_rejected=""
llvm_usable() {
    local prefix="$1"
    [[ -x "$prefix/bin/llvm-config" ]] || return 1
    local version
    version="$("$prefix/bin/llvm-config" --version 2>/dev/null)" || return 1
    [[ "$version" == 21.* ]] || return 1
    if [[ "$(uname)" == "Linux" ]]; then
        local libdir
        libdir="$("$prefix/bin/llvm-config" --libdir)" || return 1
        [[ -f "$libdir/libPolly.a" ]] || return 1
    fi
}
if [[ -n "$llvm_prefix" ]]; then
    if ! llvm_usable "$llvm_prefix"; then
        llvm_rejected="$llvm_prefix"
        llvm_prefix=""
    fi
else
    # Homebrew names the versioned keg `llvm@21`; older formulae and the
    # Debian layout use `llvm-21`.
    for candidate in /usr/lib/llvm-21 /usr/local/opt/llvm-21 /opt/homebrew/opt/llvm-21 \
        /usr/local/opt/llvm@21 /opt/homebrew/opt/llvm@21; do
        if [[ -x "$candidate/bin/llvm-config" ]]; then
            if llvm_usable "$candidate"; then
                llvm_prefix="$candidate"
                break
            fi
            llvm_rejected="$candidate"
        fi
    done
fi
if [[ -z "$llvm_prefix" ]] && command -v llvm-config-21 >/dev/null 2>&1; then
    candidate="$(llvm-config-21 --prefix)"
    if llvm_usable "$candidate"; then
        llvm_prefix="$candidate"
    else
        llvm_rejected="$candidate"
    fi
fi
driver_llvm_args=()
if [[ -n "$llvm_prefix" ]]; then
    export LLVM_SYS_211_PREFIX="$llvm_prefix"
    # Homebrew's LLVM lists `-lzstd` among its system libraries, but Apple's
    # `cc` does not search the Homebrew lib directory.
    if [[ "$(uname)" == "Darwin" ]]; then
        homebrew_root="${llvm_prefix%/opt/*}"
        for library_dir in "$homebrew_root/lib" "$homebrew_root/opt/zstd/lib"; do
            if [[ -d "$library_dir" ]]; then
                export RUSTFLAGS="$RUSTFLAGS -L $library_dir"
            fi
        done
    fi
    echo "==> LLVM 21 found at $llvm_prefix: the LLVM backend is part of every stage."
    driver_llvm_args=(-p coralc_driver --features llvm)
elif [[ -n "$llvm_rejected" ]]; then
    echo "==> LLVM 21 at $llvm_rejected cannot link statically (no libPolly.a): building the backend stub and skipping the driver's llvm feature."
else
    echo "==> LLVM 21 not found: building the backend stub and skipping the driver's llvm feature."
fi

stage "cargo fmt --all -- --check"
cargo fmt --all -- --check

stage "shell script syntax"
for script in scripts/*.sh scripts/lib/*.sh; do
    bash -n "$script"
done

stage "dependency audit (scripts/audit.sh)"
bash scripts/audit.sh

stage "cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    stage "cargo clippy (backend with the llvm feature)"
    cargo clippy -p coralc_codegen_llvm --features llvm --all-targets --locked -- -D warnings
    stage "cargo clippy (GPU backend with the llvm feature)"
    cargo clippy -p coralc_codegen_gpu --features llvm --all-targets --locked -- -D warnings
fi

# `coralrt_core` is a standalone `#![no_std]` package (see the root Cargo.toml
# `exclude`), so the workspace commands above do not cover it. Its test target
# cannot be built at all: the crate defines a panic handler, which collides
# with the harness, so it is linted with `--lib` and verified end to end by the
# driver tests below.
runtime_manifest="runtime/coralrt_core/Cargo.toml"

stage "cargo fmt (coralrt_core)"
cargo fmt --manifest-path "$runtime_manifest" --all -- --check

stage "cargo clippy (coralrt_core)"
cargo clippy --manifest-path "$runtime_manifest" --lib --locked -- -D warnings

stage "cargo build (coralrt_core)"
cargo build --manifest-path "$runtime_manifest" --locked

# Hybrid executables (`--emit=exe` with `#[jit]` code, design §12.5) link a
# second static library, `coralrt_jit`, whose `staticlib` variant only exists
# as an artifact when the package itself is built. The driver tests emit such
# executables, so build it before the test stage; discovery finds it in the
# shared target directory.
stage "cargo build (coralrt_jit)"
cargo build -p coralrt_jit --locked

stage "cargo test"
cargo test --workspace --all-targets --locked

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    stage "cargo test (driver with the llvm feature)"
    cargo test "${driver_llvm_args[@]}" --all-targets --locked
    stage "cargo test (backend with the llvm feature)"
    cargo test -p coralc_codegen_llvm --features llvm --all-targets --locked
    stage "cargo test (GPU backend with the llvm feature)"
    cargo test -p coralc_codegen_gpu --features llvm --all-targets --locked
fi

stage "cargo test --doc"
metadata="$(cargo metadata --no-deps --locked --format-version 1)"
if grep -q '"kind":\["lib"\]' <<<"$metadata"; then
    cargo test --workspace --doc --locked
else
    echo "No library targets; doc tests skipped."
fi

stage "cargo doc"
cargo doc --workspace --no-deps --document-private-items --locked

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    stage "cargo doc (backend with the llvm feature)"
    cargo doc -p coralc_codegen_llvm --features llvm --no-deps --document-private-items --locked
    stage "cargo doc (GPU backend with the llvm feature)"
    cargo doc -p coralc_codegen_gpu --features llvm --no-deps --document-private-items --locked
fi

stage "cargo build"
cargo build --workspace --locked

echo "CI checks passed."
