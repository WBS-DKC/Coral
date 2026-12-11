#!/usr/bin/env bash
# AOT benchmark suite (compiler design §11.4, D7 task 5): compile time,
# compiler memory and run time of every `tests/bench/*.coral` kernel for each
# available backend. Benchmarks never run inside `scripts/ci.sh`; this script
# prints a markdown table meant to be pasted into the roadmap stage record.
#
# Usage: bash scripts/bench.sh [--runs N]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

runs=5
if [[ "${1:-}" == "--runs" ]]; then
    runs="${2:?--runs needs a count}"
fi

llvm_prefix="${LLVM_SYS_211_PREFIX:-}"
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
cargo build --release -p coralc_driver "${features[@]}" --locked

coralc="target/release/coralc"
if [[ -x "$coralc.exe" ]]; then
    coralc="$coralc.exe"
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT

time_ns() {
    date +%s%N
}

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
        for sample in "${samples[@]}"; do
            if ((sample < best)); then
                best="$sample"
            fi
        done
        median="$(printf '%s\n' "${samples[@]}" | sort -n | awk '{values[NR] = $1} END {print values[int((NR + 1) / 2)]}')"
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
