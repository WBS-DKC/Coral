#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"
export RUSTDOCFLAGS="${RUSTDOCFLAGS:-} -D warnings"

# LLVM detection: `coralc_codegen_llvm` links LLVM 21.1 statically through
# `llvm-sys` and needs `LLVM_SYS_211_PREFIX` at build time (design §11.4).
# The backend crate's real lowering lives behind its `llvm` feature; without
# an LLVM installation every stage builds the stub, and the driver's `llvm`
# feature plus the feature-enabled backend stages are skipped instead.
llvm_prefix="${LLVM_SYS_211_PREFIX:-}"
if [[ -z "$llvm_prefix" ]]; then
    for candidate in /usr/lib/llvm-21 /usr/local/opt/llvm-21 /opt/homebrew/opt/llvm-21; do
        if [[ -x "$candidate/bin/llvm-config" ]]; then
            llvm_prefix="$candidate"
            break
        fi
    done
fi
if [[ -z "$llvm_prefix" ]] && command -v llvm-config-21 >/dev/null 2>&1; then
    llvm_prefix="$(llvm-config-21 --prefix)"
fi
driver_llvm_args=()
if [[ -n "$llvm_prefix" ]]; then
    export LLVM_SYS_211_PREFIX="$llvm_prefix"
    echo "==> LLVM 21 found at $llvm_prefix: the LLVM backend is part of every stage."
    driver_llvm_args=(-p coralc_driver --features llvm)
else
    echo "==> LLVM 21 not found: building the backend stub and skipping the driver's llvm feature."
fi

echo "==> cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "==> cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    echo "==> cargo clippy (backend with the llvm feature)"
    cargo clippy -p coralc_codegen_llvm --features llvm --all-targets --locked -- -D warnings
    echo "==> cargo clippy (GPU backend with the llvm feature)"
    cargo clippy -p coralc_codegen_gpu --features llvm --all-targets --locked -- -D warnings
fi

# `coralrt_core` is a standalone `#![no_std]` package (see the root Cargo.toml
# `exclude`), so the workspace commands above do not cover it. Its test target
# cannot be built at all: the crate defines a panic handler, which collides
# with the harness, so it is linted with `--lib` and verified end to end by the
# driver tests below.
runtime_manifest="runtime/coralrt_core/Cargo.toml"

echo "==> cargo fmt (coralrt_core)"
cargo fmt --manifest-path "$runtime_manifest" --all -- --check

echo "==> cargo clippy (coralrt_core)"
cargo clippy --manifest-path "$runtime_manifest" --lib --locked -- -D warnings

echo "==> cargo build (coralrt_core)"
cargo build --manifest-path "$runtime_manifest" --locked

echo "==> cargo test"
cargo test --workspace --all-targets --locked

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    echo "==> cargo test (driver with the llvm feature)"
    cargo test "${driver_llvm_args[@]}" --all-targets --locked
    echo "==> cargo test (backend with the llvm feature)"
    cargo test -p coralc_codegen_llvm --features llvm --all-targets --locked
    echo "==> cargo test (GPU backend with the llvm feature)"
    cargo test -p coralc_codegen_gpu --features llvm --all-targets --locked
fi

echo "==> cargo test --doc"
metadata="$(cargo metadata --no-deps --locked --format-version 1)"
if grep -q '"kind":\["lib"\]' <<<"$metadata"; then
    cargo test --workspace --doc --locked
else
    echo "No library targets; doc tests skipped."
fi

echo "==> cargo doc"
cargo doc --workspace --no-deps --document-private-items --locked

if [[ ${#driver_llvm_args[@]} -gt 0 ]]; then
    echo "==> cargo doc (backend with the llvm feature)"
    cargo doc -p coralc_codegen_llvm --features llvm --no-deps --document-private-items --locked
    echo "==> cargo doc (GPU backend with the llvm feature)"
    cargo doc -p coralc_codegen_gpu --features llvm --no-deps --document-private-items --locked
fi

echo "==> cargo build"
cargo build --workspace --locked

echo "CI checks passed."
