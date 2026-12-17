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
# Candidate directories mirror the breadth of `scripts/ci.sh`'s Unix probe list
# (system keg, versioned keg, `@`-keg, …): the official installer lands in
# `C:\Program Files\LLVM`, MSYS-style copies in `C:\LLVM`, and the self-built
# `/MD` static 21.1.8 this project documents for every Windows gate run lives in
# `C:\LLVM-21-md`. Probing only the first two silently skipped the LLVM stages on
# the gate host and over-reported a clean run, so the documented locations come
# first.
$llvmCandidates = @("C:\LLVM-21-md", "C:\LLVM-21", "C:\llvm-21-md", "D:\LLVM-21-md",
                    "C:\Program Files\LLVM", "C:\Program Files (x86)\LLVM", "C:\LLVM")
if ($env:LOCALAPPDATA) {
    $llvmCandidates += (Join-Path $env:LOCALAPPDATA "Programs\LLVM")
}
if ($env:USERPROFILE) {
    $llvmCandidates += (Join-Path $env:USERPROFILE "scoop\apps\llvm\current")
}
$llvmRejected = ""
if ($llvmPrefix) {
    if (-not (Test-LlvmUsable $llvmPrefix)) {
        $llvmRejected = $llvmPrefix
        $llvmPrefix = ""
    }
}
else {
    foreach ($candidate in $llvmCandidates) {
        if (Test-Path (Join-Path $candidate "bin\llvm-config.exe")) {
            if (Test-LlvmUsable $candidate) {
                $llvmPrefix = $candidate
                break
            }
            $llvmRejected = $candidate
        }
    }
}
# `llvm-config` on PATH is the last resort, like `llvm-config-21` in ci.sh.
if (-not $llvmPrefix) {
    foreach ($tool in @("llvm-config", "llvm-config-21", "llvm-config.exe")) {
        $command = Get-Command $tool -ErrorAction SilentlyContinue
        if (-not $command) {
            continue
        }
        $candidate = Split-Path -Parent (Split-Path -Parent $command.Source)
        if (Test-LlvmUsable $candidate) {
            $llvmPrefix = $candidate
            break
        }
        $llvmRejected = $candidate
    }
}
$driverLlvmArgs = @()
if ($llvmPrefix) {
    $env:LLVM_SYS_211_PREFIX = $llvmPrefix
    Write-Host "==> LLVM 21 found at ${llvmPrefix}: the LLVM backend is part of every stage."
    $driverLlvmArgs = @("-p", "coralc_driver", "--features", "llvm")
}
elseif ($llvmRejected) {
    Write-Host ""
    Write-Host ">>> LLVM STAGES SKIPPED: the LLVM at $llvmRejected is not a usable LLVM 21"
    Write-Host ">>> (llvm-config missing or its --version is not 21.*), so the backend stub is"
    Write-Host ">>> built and the driver's llvm feature plus the LLVM clippy/test/doc stages are"
    Write-Host ">>> NOT part of this run - a green result here does not cover the LLVM backend."
    Write-Host ">>> Probed: $($llvmCandidates -join ', ') and llvm-config on PATH."
}
else {
    Write-Host ""
    Write-Host ">>> LLVM STAGES SKIPPED: no LLVM 21 installation was found, so the backend stub"
    Write-Host ">>> is built and the driver's llvm feature plus the LLVM clippy/test/doc stages"
    Write-Host ">>> are NOT part of this run - a green result here does not cover the LLVM backend."
    Write-Host ">>> Probed: $($llvmCandidates -join ', ') and llvm-config on PATH."
    Write-Host ">>> Set LLVM_SYS_211_PREFIX to an LLVM 21 prefix to include them."
}

Start-Stage "cargo fmt --all -- --check"
cargo fmt --all -- --check 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

# Dependency audit (compiler design §16.5, §17.4), mirroring
# `scripts/audit.sh`: lockfiles match the manifests, no git sources, every
# registry package is checksummed, and `[workspace.dependencies]` holds only
# exact pins or path dependencies.
Start-Stage "dependency audit"
cargo metadata --locked --format-version 1 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Null
Assert-LastExit
cargo metadata --manifest-path runtime/coralrt_core/Cargo.toml --locked --format-version 1 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Null
Assert-LastExit

function Invoke-LockAudit([string]$lockPath) {
    $state = @{
        InPackage = $false; Registry = $false; Checksum = $false; Name = "?"
        Count = 0; Problems = New-Object System.Collections.ArrayList
    }
    $flush = {
        if ($state.InPackage -and $state.Registry -and -not $state.Checksum) {
            [void]$state.Problems.Add("$($state.Name) is a registry package without a checksum")
        }
    }
    foreach ($line in Get-Content -Path $lockPath) {
        if ($line -eq '[[package]]') {
            & $flush
            $state.InPackage = $true; $state.Registry = $false; $state.Checksum = $false; $state.Name = "?"
            continue
        }
        if (-not $state.InPackage) {
            continue
        }
        if ($line -match '^name = "([^"]+)"') { $state.Name = $Matches[1] }
        elseif ($line -match '^source = "git\+') { [void]$state.Problems.Add("git source: $line") }
        elseif ($line -match '^source = "registry\+') { $state.Registry = $true }
        elseif ($line -match '^checksum = "') { $state.Checksum = $true; $state.Count++ }
    }
    & $flush
    if ($state.Problems.Count -gt 0) {
        foreach ($problem in $state.Problems) { Write-Host "audit: ${lockPath}: $problem" }
        throw "dependency audit failed for $lockPath"
    }
    Write-Host "| $lockPath | $($state.Count) | PASS |"
}

Invoke-LockAudit "Cargo.lock"
Invoke-LockAudit "runtime/coralrt_core/Cargo.lock"

$inSection = $false
$pinCount = 0
$pinProblems = New-Object System.Collections.ArrayList
foreach ($line in Get-Content -Path "Cargo.toml") {
    if ($line -eq '[workspace.dependencies]') {
        $inSection = $true
        continue
    }
    if ($inSection -and $line -match '^\[') {
        $inSection = $false
    }
    if ($inSection -and $line -match '^[A-Za-z0-9_-]+ *=') {
        $pinCount++
        if ($line -match '^[A-Za-z0-9_-]+ *= *"=') { continue }
        if ($line -match '\{' -and ($line -match 'version *= *"=' -or $line -match 'path *= *"')) { continue }
        [void]$pinProblems.Add("not an exact pin or a path dependency: $line")
    }
}
if ($pinProblems.Count -gt 0) {
    foreach ($problem in $pinProblems) { Write-Host "audit: Cargo.toml: $problem" }
    throw "dependency audit failed for [workspace.dependencies]"
}
Write-Host "workspace dependencies: $pinCount entries, all exact pins or path dependencies"
Write-Host "dependency audit passed"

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

# Hybrid executables (`--emit=exe` with `#[jit]` code, design §12.5) link a
# second static library, `coralrt_jit`, whose `staticlib` variant only exists as
# an artifact when the package itself is built. Same stage and position as
# `scripts/ci.sh`; without it the driver's hybrid tests skip silently below.
Start-Stage "cargo build (coralrt_jit)"
cargo build -p coralrt_jit --locked 2>&1 | Tee-Object -FilePath $ciLog -Append | Out-Host
Assert-LastExit

# The skip is silent by design (`compile_executable_with` reads "was not found"
# as a host that cannot link and returns), so a green `cargo test` would hide a
# missing static library and with it the whole hybrid tier. Fail the run instead
# when the artifact the linker discovers is still absent; the names cover MSVC
# and GNU toolchain hosts, the directories the two profiles the driver searches.
$jitLibraries = @("target\debug\coralrt_jit.lib", "target\debug\libcoralrt_jit.a",
                  "target\release\coralrt_jit.lib", "target\release\libcoralrt_jit.a")
$jitLibrary = $jitLibraries | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $jitLibrary) {
    $script:StageName = "coralrt_jit staticlib check"
    Write-Host "::error title=ci.ps1 failed (coralrt_jit staticlib check)::none of $($jitLibraries -join ', ') exists; the hybrid-executable tests would skip instead of running"
    exit 1
}
Write-Host "coralrt_jit static library: $jitLibrary"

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
