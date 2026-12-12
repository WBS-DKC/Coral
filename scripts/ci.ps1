# "Continue", not "Stop": with "Stop" any stderr line of a native command
# redirected through 2>&1 (cargo writes progress and diagnostics there)
# becomes a terminating NativeCommandError. Failures are enforced by
# Assert-LastExit after every cargo invocation, and the trap below still
# escapes genuine terminating errors as annotations.
$ErrorActionPreference = "Continue"

Set-Location (Join-Path $PSScriptRoot "..")

# Every stage's output goes to a tee'd log so a failure can surface the
# relevant lines as a GitHub annotation (public, unlike the raw job log).
$ciLog = Join-Path ([System.IO.Path]::GetTempPath()) ("coral-ci-{0}.log" -f $PID)
New-Item -ItemType File -Path $ciLog -Force | Out-Null
$script:StageName = "initialisation"

function ConvertTo-Annotation([string]$text) {
    $flat = $text.Replace("%", "%25").Replace("`r", "%0D").Replace("`n", "%0A")
    if ($flat.Length -gt 800) {
        $flat = $flat.Substring(0, 800)
    }
    return $flat
}

function Read-LogTail {
    try {
        $lines = Get-Content -Path $ciLog -Tail 25 -ErrorAction Stop
        return ($lines -join "~")
    }
    catch {
        return "(no log tail available)"
    }
}

# A terminating error (a .NET exception, a cmdlet with -ErrorAction Stop, …)
# would otherwise end the job with a bare exit code; surface the stage and
# the log tail as an annotation like every other failure.
trap {
    $message = ($_ | Out-String).Trim()
    $tail = Read-LogTail
    Write-Host "::error title=ci.ps1 failed (${script:StageName}, terminating error)::$(ConvertTo-Annotation ($message + '~' + $tail))"
    exit 1
}

function Start-Stage([string]$name) {
    $script:StageName = $name
    Write-Host "==> $name"
}

function Assert-LastExit {
    if ($LASTEXITCODE -ne 0) {
        $tail = Read-LogTail
        Write-Host "::error title=ci.ps1 failed (${script:StageName}, exit $LASTEXITCODE)::$(ConvertTo-Annotation $tail)"
        exit $LASTEXITCODE
    }
}

$env:RUSTFLAGS = ("$env:RUSTFLAGS -D warnings").Trim()
$env:RUSTDOCFLAGS = ("$env:RUSTDOCFLAGS -D warnings").Trim()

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
if ($llvmPrefix) {
    # Environment values are sometimes pasted with surrounding quotes, which
    # would make every path probe fail; tolerate them.
    $llvmPrefix = $llvmPrefix.Trim().Trim('"')
}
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

Start-Stage "cargo fmt --all -- --check"
cargo fmt --all -- --check 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

Start-Stage "cargo clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

if ($llvmPrefix) {
    Start-Stage "cargo clippy (backend with the llvm feature)"
    cargo clippy -p coralc_codegen_llvm --features llvm --all-targets --locked -- -D warnings 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
    Start-Stage "cargo clippy (GPU backend with the llvm feature)"
    cargo clippy -p coralc_codegen_gpu --features llvm --all-targets --locked -- -D warnings 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
}

# `coralrt_core` is a standalone `#![no_std]` package (see the root Cargo.toml
# `exclude`); its test target cannot be built at all because the crate defines
# a panic handler, so it is linted with `--lib` and verified end to end by the
# driver tests.
$runtimeManifest = "runtime/coralrt_core/Cargo.toml"

Start-Stage "cargo fmt (coralrt_core)"
cargo fmt --manifest-path $runtimeManifest --all -- --check 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

Start-Stage "cargo clippy (coralrt_core)"
cargo clippy --manifest-path $runtimeManifest --lib --locked -- -D warnings 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

Start-Stage "cargo build (coralrt_core)"
cargo build --manifest-path $runtimeManifest --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

Start-Stage "cargo test"
cargo test --workspace --all-targets --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

if ($driverLlvmArgs.Count -gt 0) {
    Start-Stage "cargo test (driver with the llvm feature)"
    cargo test @driverLlvmArgs --all-targets --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
    Start-Stage "cargo test (backend with the llvm feature)"
    cargo test -p coralc_codegen_llvm --features llvm --all-targets --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
    Start-Stage "cargo test (GPU backend with the llvm feature)"
    cargo test -p coralc_codegen_gpu --features llvm --all-targets --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
}

Start-Stage "cargo test --doc"
$metadata = cargo metadata --no-deps --locked --format-version 1 2>&1 | Tee-Object -FilePath $ciLog -Append
Assert-LastExit
if ($metadata -match '"kind":\["lib"\]') {
    cargo test --workspace --doc --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
}
else {
    Write-Host "No library targets; doc tests skipped."
}

Start-Stage "cargo doc"
cargo doc --workspace --no-deps --document-private-items --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

if ($llvmPrefix) {
    Start-Stage "cargo doc (backend with the llvm feature)"
    cargo doc -p coralc_codegen_llvm --features llvm --no-deps --document-private-items --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
    Start-Stage "cargo doc (GPU backend with the llvm feature)"
    cargo doc -p coralc_codegen_gpu --features llvm --no-deps --document-private-items --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
    Assert-LastExit
}

Start-Stage "cargo build"
cargo build --workspace --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

Write-Host "CI checks passed."
