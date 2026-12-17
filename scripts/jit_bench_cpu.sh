#!/usr/bin/env bash
# Supplemental CPU-time probes for the D8 JIT strategy report. Mirrors the
# representative rows of scripts/jit_bench.sh but reports user/sys CPU seconds
# and peak RSS so profile-hook and monitor overhead can be separated from real
# compute. Run on the VM; prints markdown rows.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

coralc=target/release/coralc
[[ -x "$coralc.exe" ]] && coralc="$coralc.exe"

runs=${1:-5}

# shellcheck source=lib/ns_clock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/ns_clock.sh"
coral_setup_ns_clock jit_bench_cpu.sh >/dev/null

row() { printf '| %s | %s | %s | %s | %s | %s | %s |\n' "$1" "$2" "$3" "$4" "$5" "$6" "$7"; }

echo
echo "| 程序 | 策略 | 用户 CPU 中位 (s) | 系统 CPU 中位 (s) | 墙钟中位 (ms) | 峰值 RSS (MiB) | 采样数 |"
echo "| --- | --- | --- | --- | --- | --- | --- |"

probe() {
    local source=$1 label=$2
    shift 2
    local users=() syss=() walls=() rsses=()
    # discarded warm-up
    /usr/bin/time -q -f '%U %S %M' -o /tmp/probe.tmp "$@" "$source" >/dev/null 2>&1 || true
    for _ in $(seq "$runs"); do
        local start end u s m
        start=$(time_ns)
        /usr/bin/time -q -f '%U %S %M' -o /tmp/probe.tmp "$@" "$source" >/dev/null 2>&1 || true
        end=$(date +%s%N)
        read -r u s m </tmp/probe.tmp
        users+=("$u") syss+=("$s") walls+=($(((end - start) / 1000000))) rsses+=("$m")
    done
    local um sm wm rm
    um=$(printf '%s\n' "${users[@]}" | sort -n | awk '{v[NR]=$1} END {print v[int((NR+1)/2)]}')
    sm=$(printf '%s\n' "${syss[@]}" | sort -n | awk '{v[NR]=$1} END {print v[int((NR+1)/2)]}')
    wm=$(printf '%s\n' "${walls[@]}" | sort -n | awk '{v[NR]=$1} END {print v[int((NR+1)/2)]}')
    rm=$(printf '%s\n' "${rsses[@]}" | sort -n | awk '{v[NR]=$1} END {print int(v[int((NR+1)/2)]/1024)}')
    row "$(basename "$source" .coral)" "$label" "$um" "$sm" "$wm" "$rm" "$runs"
}

probe tests/bench/jit/hot_calls_full.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
probe tests/bench/jit/hot_calls_full.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
probe tests/bench/jit/hot_calls_full.coral "auto（阈值 1）" "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 1
probe tests/bench/jit/hot_calls_full.coral "auto（默认阈值 1000）" "$coralc" --emit=run --jit-tier auto
probe tests/bench/jit/hot_calls_full.coral "auto（阈值 4000000000，不提升）" "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 4000000000
probe tests/bench/jit/loop_sum_full.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
probe tests/bench/jit/loop_sum_full.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
probe tests/bench/jit/loop_sum_full.coral "auto（默认阈值 1000）" "$coralc" --emit=run --jit-tier auto
probe tests/bench/jit/float_mix_full.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
probe tests/bench/jit/float_mix_full.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
probe tests/bench/jit/float_mix_full.coral "auto（默认阈值 1000）" "$coralc" --emit=run --jit-tier auto
