#!/usr/bin/env bash
# Reproducible-build check (compiler design §14.5): the same program compiled
# twice — in different directories, under different timezones and at
# different wall-clock times — must yield byte-identical objects, executables
# and `.coralmeta` documents. Windows links pass `/Brepro` so the PE timestamp
# is content-derived; Unix links are deterministic by default. macOS
# executables are excluded until the real-machine run confirms `-no_uuid`
# coverage (ld64 stamps a random LC_UUID per link); objects and metadata are
# still compared there.
#
# This script is a release gate, not part of `scripts/ci.sh`; run it before a
# v1 candidate review together with `scripts/bench.sh`.
#
# Usage: bash scripts/repro.sh
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "==> building coralc (debug)"
cargo build -p coralc_driver --locked

# `coralrt_core` is a standalone `#![no_std]` package (root Cargo.toml
# `exclude`), so the workspace build above does not produce its static library
# and the `--emit=exe` stage below fails on a fresh checkout with "the runtime
# library … was not found". Same stage as `scripts/ci.sh`; `--manifest-path`
# keeps the working directory intact.
echo "==> building coralrt_core (debug, standalone)"
cargo build --manifest-path runtime/coralrt_core/Cargo.toml --locked

coralc="target/debug/coralc"
if [[ -x "$coralc.exe" ]]; then
    coralc="$coralc.exe"
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
first="$workdir/first"
second="$workdir/second"
mkdir -p "$first" "$second"

cat > "$first/prog.coral" <<'CORAL'
macro twice { ($x:expr) => { $x }; }

tag pinned fragile;

fn main() -> i32 {
    println!("repro");
    twice!(0)
}
CORAL
cp "$first/prog.coral" "$second/prog.coral"

digest() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

status=0
echo "| artifact | first | second | verdict |"
echo "| --- | --- | --- | --- |"
compare() {
    local artifact="$1" left="$2" right="$3"
    local ldigest rdigest verdict
    ldigest="$(digest "$left")"
    rdigest="$(digest "$right")"
    verdict="PASS"
    if [[ "$ldigest" != "$rdigest" ]]; then
        verdict="FAIL"
        status=1
    fi
    printf '| %s | %s | %s | %s |\n' "$artifact" "${ldigest:0:16}" "${rdigest:0:16}" "$verdict"
}

TZ=UTC "$coralc" --emit=obj --output "$first/prog.obj" "$first/prog.coral"
TZ=Asia/Shanghai "$coralc" --emit=obj --output "$second/prog.obj" "$second/prog.coral"
compare "object" "$first/prog.obj" "$second/prog.obj"

TZ=UTC "$coralc" --emit=metadata --release --tag fast --output "$first/prog.coralmeta" "$first/prog.coral"
TZ=Asia/Shanghai "$coralc" --emit=metadata --release --tag fast --output "$second/prog.coralmeta" "$second/prog.coral"
compare "metadata" "$first/prog.coralmeta" "$second/prog.coralmeta"

TZ=UTC "$coralc" --emit=exe --output "$first/prog.exe" "$first/prog.coral"
sleep 2
TZ=Asia/Shanghai "$coralc" --emit=exe --output "$second/prog.exe" "$second/prog.coral"
if [[ "$(uname -s)" == "Darwin" ]]; then
    echo "| executable | — | — | SKIP (ld64 LC_UUID; pending real-machine run) |"
else
    compare "executable" "$first/prog.exe" "$second/prog.exe"
fi

if ((status != 0)); then
    echo "reproducible-build check failed" >&2
    exit 1
fi
echo "reproducible-build check passed"
