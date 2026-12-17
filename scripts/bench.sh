#!/usr/bin/env bash
# AOT benchmark suite (compiler design §11.4, D7 task 5): compile time,
# compiler memory and run time of every `tests/bench/*.coral` kernel for each
# available backend. Benchmarks never run inside `scripts/ci.sh`; this script
# prints a markdown table meant to be pasted into the roadmap stage record.
#
# The second section is the hybrid tiering gate (compiler design §12.5,
# §18.4): every `tests/bench/hybrid/*_jit.coral` hybrid executable is
# compared against its fully AOT twin `*_aot.coral`, and the run-time median
# regression budget calibrated for the release gates applies. The script
# exits non-zero when a budget is exceeded, like the CI gate it mirrors.
#
# Usage: bash scripts/bench.sh [--runs N]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

runs=5
if [[ "${1:-}" == "--runs" ]]; then
    runs="${2:?--runs needs a count}"
fi

llvm_prefix="${LLVM_SYS_211_PREFIX:-}"
# Environment values are sometimes pasted with surrounding quotes, which would
# make every path probe fail; tolerate them like `scripts/ci.sh` does.
llvm_prefix="${llvm_prefix%\"}"
llvm_prefix="${llvm_prefix#\"}"
if [[ -z "$llvm_prefix" ]]; then
    for candidate in /usr/lib/llvm-21 /usr/local/opt/llvm-21 /opt/homebrew/opt/llvm-21; do
        if [[ -x "$candidate/bin/llvm-config" ]]; then
            llvm_prefix="$candidate"
            break
        fi
    done
fi
backends=(cranelift)
features=()
if [[ -n "$llvm_prefix" ]]; then
    export LLVM_SYS_211_PREFIX="$llvm_prefix"
    backends+=(llvm)
    features=(--features llvm)
fi

echo "==> building coralc (release)"
# `bash` 3.2 with `set -u` aborts on `"${features[@]}"` when the array is empty,
# which is the no-LLVM case, so the expansion is guarded.
cargo build --release -p coralc_driver ${features[@]+"${features[@]}"} --locked
# `coralrt_core` is a standalone `#![no_std]` package (root Cargo.toml
# `exclude`), so the command above does not build it, and `--emit=exe` fails on
# a fresh checkout with "the runtime library … was not found". Same stage as
# `scripts/ci.sh`; `--manifest-path` keeps the working directory intact.
echo "==> building coralrt_core (release, standalone)"
cargo build --release --manifest-path runtime/coralrt_core/Cargo.toml --locked
# `coralrt_jit` is built too so hybrid executables (§12.5) find their release
# `staticlib` artifact in the shared target directory.
cargo build --release -p coralrt_jit --locked

coralc="target/release/coralc"
if [[ -x "$coralc.exe" ]]; then
    coralc="$coralc.exe"
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

# Nanosecond wall clock, probed once for portability (see the library header).
# shellcheck source=lib/ns_clock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/ns_clock.sh"
coral_setup_ns_clock bench.sh

# Maximum RSS comes from GNU time when the host has it; the wall clock is
# always measured by this script so rows stay comparable across hosts.
gnu_time=""
if [[ -x /usr/bin/time ]] && /usr/bin/time -f '%M' true >/dev/null 2>&1; then
    gnu_time=/usr/bin/time
fi

echo
echo "| kernel | backend | compile wall (s) | compiler RSS (MiB) | run best (ms) | run median (ms) |"
echo "| --- | --- | --- | --- | --- | --- |"
for source in tests/bench/*.coral; do
    kernel="$(basename "$source" .coral)"
    for backend in "${backends[@]}"; do
        binary="$workdir/$kernel-$backend"
        rss_kb=""
        start="$(time_ns)"
        if [[ -n "$gnu_time" ]]; then
            "$gnu_time" -f '%M' -o "$workdir/rss.txt" \
                "$coralc" --emit=exe --backend "$backend" --output "$binary" "$source"
            rss_kb="$(cat "$workdir/rss.txt")"
        else
            "$coralc" --emit=exe --backend "$backend" --output "$binary" "$source"
        fi
        end="$(time_ns)"
        wall_ms=$(((end - start) / 1000000))

        samples=()
        for _ in $(seq "$runs"); do
            start="$(time_ns)"
            "$binary" >/dev/null || true
            end="$(time_ns)"
            samples+=($(((end - start) / 1000000)))
        done
        best=999999999
        for sample in ${samples[@]+"${samples[@]}"}; do
            if ((sample < best)); then
                best="$sample"
            fi
        done
        median="$(printf '%s\n' ${samples[@]+"${samples[@]}"} | sort -n | awk '{values[NR] = $1} END {print values[int((NR + 1) / 2)]}')"
        rss_mib="—"
        if [[ -n "$rss_kb" ]]; then
            rss_mib=$((rss_kb / 1024))
        fi
        printf '| %s | %s | %.2f | %s | %s | %s |\n' \
            "$kernel" "$backend" \
            "$(awk -v ms="$wall_ms" 'BEGIN {printf "%.2f", ms / 1000}')" \
            "$rss_mib" "$best" "$median"
    done
done

# Hybrid tiering gate (compiler design §12.5, §18.4): each
# `tests/bench/hybrid/<kernel>_jit.coral` hybrid executable is compared with
# its fully AOT twin `<kernel>_aot.coral` — identical source except for the
# `#[jit]` attributes. The §18.4 cross-layer budget allows the layered build
# a 10% run-time median regression; exceeding it exits non-zero. Rounds
# alternate between the twins so thermal drift and background load hit both
# sides equally instead of penalizing whichever binary runs later.
budget_pct=10
echo
echo "==> hybrid tiering vs full AOT (§18.4, median budget ${budget_pct}%)"
echo "| kernel | aot median (ms) | hybrid median (ms) | regression | verdict |"
echo "| --- | --- | --- | --- | --- |"
gate=0
for jit_source in tests/bench/hybrid/*_jit.coral; do
    kernel="$(basename "$jit_source" _jit.coral)"
    aot_source="tests/bench/hybrid/${kernel}_aot.coral"
    aot_binary="$workdir/$kernel-aot"
    hybrid_binary="$workdir/$kernel-hybrid"
    "$coralc" --emit=exe --backend cranelift --output "$aot_binary" "$aot_source"
    "$coralc" --emit=exe --backend cranelift --output "$hybrid_binary" "$jit_source"
    aot_samples=()
    hybrid_samples=()
    for _ in $(seq "$runs"); do
        start="$(time_ns)"
        "$aot_binary" >/dev/null || true
        end="$(time_ns)"
        aot_samples+=($(((end - start) / 1000000)))
        start="$(time_ns)"
        "$hybrid_binary" >/dev/null || true
        end="$(time_ns)"
        hybrid_samples+=($(((end - start) / 1000000)))
    done
    aot_median="$(printf '%s\n' ${aot_samples[@]+"${aot_samples[@]}"} | sort -n | awk '{values[NR] = $1} END {print values[int((NR + 1) / 2)]}')"
    hybrid_median="$(printf '%s\n' ${hybrid_samples[@]+"${hybrid_samples[@]}"} | sort -n | awk '{values[NR] = $1} END {print values[int((NR + 1) / 2)]}')"
    regression="$(awk -v aot="$aot_median" -v hybrid="$hybrid_median" 'BEGIN {
        if (aot == 0) { print "0.0" } else { printf "%.1f", (hybrid - aot) * 100 / aot }
    }')"
    verdict="PASS"
    if awk -v regression="$regression" -v budget="$budget_pct" 'BEGIN { exit !(regression > budget) }'; then
        verdict="FAIL"
        gate=1
    fi
    printf '| %s | %s | %s | %s%% | %s |\n' \
        "$kernel" "$aot_median" "$hybrid_median" "$regression" "$verdict"
done
if ((gate != 0)); then
    echo >&2
    echo "hybrid tiering exceeded the §18.4 regression budget" >&2
    exit 1
fi
