$ErrorActionPreference = "Stop"

Set-Location (Join-Path $PSScriptRoot "..")

$env:RUSTFLAGS = ("$env:RUSTFLAGS -D warnings").Trim()
$env:RUSTDOCFLAGS = ("$env:RUSTDOCFLAGS -D warnings").Trim()

function Assert-LastExit {
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

# LLVM detection mirrors `scripts/ci.sh`: the real `coralc_codegen_llvm`
# lowering lives behind its `llvm` feature and needs `LLVM_SYS_211_PREFIX` at
# build time (design §11.4). A prefix only counts when `llvm-config` reports
# major version 21, so a preinstalled LLVM of another version falls back to
# the stub path instead of failing deep inside `llvm-sys`. Without LLVM every
# stage builds the stub backend, so only the feature-enabled stages and the
# driver's `llvm` feature are skipped instead of the whole crate.
function Test-LlvmUsable([string]$prefix) {
    $config = Join-Path $prefix "bin\llvm-config.exe"
    if (-not (Test-Path $config)) {
        return $false
    }
    $version = & $config --version 2>$null
    return ($version -like "21.*")
}

$llvmPrefix = $env:LLVM_SYS_211_PREFIX
$llvmRejected = ""
if ($llvmPrefix) {
    if (-not (Test-LlvmUsable $llvmPrefix)) {
        $llvmRejected = $llvmPrefix
        $llvmPrefix = ""
    }
}
else {
    foreach ($candidate in @("C:\Program Files\LLVM", "C:\LLVM")) {
        if (Test-Path (Join-Path $candidate "bin\llvm-config.exe")) {
            if (Test-LlvmUsable $candidate) {
                $llvmPrefix = $candidate
                break
            }
            $llvmRejected = $candidate
        }
    }
}
$driverLlvmArgs = @()
if ($llvmPrefix) {
    $env:LLVM_SYS_211_PREFIX = $llvmPrefix
    Write-Host "==> LLVM 21 found at ${llvmPrefix}: the LLVM backend is part of every stage."
    $driverLlvmArgs = @("-p", "coralc_driver", "--features", "llvm")
}
elseif ($llvmRejected) {
    Write-Host "==> LLVM at $llvmRejected is not LLVM 21: building the backend stub and skipping the driver's llvm feature."
}
else {
    Write-Host "==> LLVM 21 not found: building the backend stub and skipping the driver's llvm feature."
}

Write-Host "==> cargo fmt --all -- --check"
cargo fmt --all -- --check
Assert-LastExit

Write-Host "==> cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings
Assert-LastExit

if ($llvmPrefix) {
    Write-Host "==> cargo clippy (backend with the llvm feature)"
    cargo clippy -p coralc_codegen_llvm --features llvm --all-targets --locked -- -D warnings
    Assert-LastExit
    Write-Host "==> cargo clippy (GPU backend with the llvm feature)"
    cargo clippy -p coralc_codegen_gpu --features llvm --all-targets --locked -- -D warnings
    Assert-LastExit
}

# `coralrt_core` is a standalone `#![no_std]` package (see the root Cargo.toml
# `exclude`); its test target cannot be built at all because the crate defines
# a panic handler, so it is linted with `--lib` and verified end to end by the
# driver tests.
$runtimeManifest = "runtime/coralrt_core/Cargo.toml"

Write-Host "==> cargo fmt (coralrt_core)"
cargo fmt --manifest-path $runtimeManifest --all -- --check
Assert-LastExit

Write-Host "==> cargo clippy (coralrt_core)"
cargo clippy --manifest-path $runtimeManifest --lib --locked -- -D warnings
Assert-LastExit

Write-Host "==> cargo build (coralrt_core)"
cargo build --manifest-path $runtimeManifest --locked
Assert-LastExit

Write-Host "==> cargo test"
cargo test --workspace --all-targets --locked
Assert-LastExit

if ($driverLlvmArgs.Count -gt 0) {
    Write-Host "==> cargo test (driver with the llvm feature)"
    cargo test @driverLlvmArgs --all-targets --locked
    Assert-LastExit
    Write-Host "==> cargo test (backend with the llvm feature)"
    cargo test -p coralc_codegen_llvm --features llvm --all-targets --locked
    Assert-LastExit
    Write-Host "==> cargo test (GPU backend with the llvm feature)"
    cargo test -p coralc_codegen_gpu --features llvm --all-targets --locked
    Assert-LastExit
}

Write-Host "==> cargo test --doc"
$metadata = cargo metadata --no-deps --locked --format-version 1
Assert-LastExit
if ($metadata -match '"kind":\["lib"\]') {
    cargo test --workspace --doc --locked
    Assert-LastExit
}
else {
    Write-Host "No library targets; doc tests skipped."
}

Write-Host "==> cargo doc"
cargo doc --workspace --no-deps --document-private-items --locked
Assert-LastExit

if ($llvmPrefix) {
    Write-Host "==> cargo doc (backend with the llvm feature)"
    cargo doc -p coralc_codegen_llvm --features llvm --no-deps --document-private-items --locked
    Assert-LastExit
    Write-Host "==> cargo doc (GPU backend with the llvm feature)"
    cargo doc -p coralc_codegen_gpu --features llvm --no-deps --document-private-items --locked
    Assert-LastExit
}

Write-Host "==> cargo build"
cargo build --workspace --locked
Assert-LastExit

Write-Host "CI checks passed."
