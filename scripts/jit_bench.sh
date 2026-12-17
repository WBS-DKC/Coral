#!/usr/bin/env bash
# JIT strategy experiment driver (D8 review_3): compares JIT-0, JIT-1 and the
# tiered auto mode on startup time, run time and peak RSS over the fixed
# programs in tests/bench/jit/. Prints markdown tables meant to be pasted into
# Coral_编译器_D8_JIT策略实验报告.md. Never runs inside scripts/ci.sh.
#
# Usage: bash scripts/jit_bench.sh [--startup-runs N] [--run-runs N]
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

startup_runs=21
run_runs=9
while [[ $# -gt 0 ]]; do
    case "$1" in
        --startup-runs)
            startup_runs="${2:?--startup-runs needs a count}"
            shift 2
            ;;
        --run-runs)
            run_runs="${2:?--run-runs needs a count}"
            shift 2
            ;;
        *)
            echo "usage: $0 [--startup-runs N] [--run-runs N]" >&2
            exit 2
            ;;
    esac
done

echo "==> building coralc (release)"
cargo build --release -p coralc_driver --locked
coralc="target/release/coralc"
if [[ -x "$coralc.exe" ]]; then
    coralc="$coralc.exe"
fi

workdir="$(mktemp -d)"
trap 'rm -rf "$workdir"' EXIT
errlog="$workdir/stderr.log"
: >"$errlog"

# Peak RSS comes from GNU time when the host has it; wall clock is always
# measured by this script so rows stay comparable across hosts.
gnu_time=""
if [[ -x /usr/bin/time ]] && /usr/bin/time -f '%M' true >/dev/null 2>&1; then
    gnu_time=/usr/bin/time
fi

# shellcheck source=lib/ns_clock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/ns_clock.sh"
coral_setup_ns_clock jit_bench.sh >/dev/null
now_ns() { time_ns; }
median() {
    sort -n | awk '{values[NR] = $1} END {print values[int((NR + 1) / 2)]}'
}
minof() { sort -n | head -1; }
maxof() { sort -n | tail -1; }

# bench: runs a command `runs` times after one discarded warm-up and prints
# "median_wall_ms min_wall_ms max_wall_ms median_rss_mib".
bench() {
    local runs=$1
    shift
    local samples=()
    local rsses=()
    if [[ -n "$gnu_time" ]]; then
        "$gnu_time" -q -f '%M' -o "$workdir/rss.txt" "$@" >/dev/null 2>>"$errlog" || true
    else
        "$@" >/dev/null 2>>"$errlog" || true
    fi
    for _ in $(seq "$runs"); do
        local start end rss=0
        start="$(now_ns)"
        if [[ -n "$gnu_time" ]]; then
            "$gnu_time" -q -f '%M' -o "$workdir/rss.txt" "$@" >/dev/null 2>>"$errlog" || true
            # GNU time appends a "Command exited with non-zero status" line to
            # the -o file when the probe returns non-zero; -q suppresses it and
            # the grep keeps only the numeric RSS line as a safeguard.
            rss="$(grep -oE '^[0-9]+$' "$workdir/rss.txt" 2>/dev/null | tail -1 || true)"
            rss="${rss:-0}"
        else
            "$@" >/dev/null 2>>"$errlog" || true
        fi
        end="$(now_ns)"
        samples+=($(((end - start) / 1000000)))
        rsses+=("$rss")
    done
    local med min max rss_med
    med="$(printf '%s\n' "${samples[@]}" | median)"
    min="$(printf '%s\n' "${samples[@]}" | minof)"
    max="$(printf '%s\n' "${samples[@]}" | maxof)"
    rss_med="$(printf '%s\n' "${rsses[@]}" | median)"
    echo "$med $min $max $(( ${rss_med:-0} / 1024 ))"
}

row() {
    printf '| %s | %s | %s | %s | %s | %s |\n' "$1" "$2" "$3" "$4" "$5" "$6"
}

startup_table() {
    echo
    echo "| 程序 | 策略 | 中位 (ms) | 最小 (ms) | 最大 (ms) | 峰值 RSS (MiB) |"
    echo "| --- | --- | --- | --- | --- | --- |"
}

# startup_row: one startup measurement, prints the markdown row.
startup_row() {
    local source=$1
    local label=$2
    shift 2
    local med min max rss
    read -r med min max rss <<<"$(bench "$startup_runs" "$@" "$source")"
    row "$(basename "$source" .coral)" "$label" "$med" "$min" "$max" "$rss"
}

runtime_row() {
    local source=$1
    local label=$2
    shift 2
    local med min max rss
    read -r med min max rss <<<"$(bench "$run_runs" "$@" "$source")"
    row "$(basename "$source" .coral)" "$label" "$med" "$min" "$max" "$rss"
}

echo
echo "**环境**：$(uname -srm)，$(nproc) vCPU；GNU time ${gnu_time:-不可用}；"
echo "startup runs = $startup_runs（含 1 次预热丢弃），run runs = $run_runs（含 1 次预热丢弃）。"

echo
echo "### 表 A 冷启动（每次全新进程，无 JIT 缓存）"
startup_table
startup_row tests/bench/jit/startup_trivial.coral "前端 --check（无代码生成）" \
    "$coralc" --check
startup_row tests/bench/jit/startup_trivial.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
startup_row tests/bench/jit/startup_trivial.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
startup_row tests/bench/jit/startup_trivial.coral "auto（默认阈值 1000）" \
    "$coralc" --emit=run --jit-tier auto
startup_row tests/bench/jit/startup_functions.coral "前端 --check（无代码生成）" \
    "$coralc" --check
startup_row tests/bench/jit/startup_functions.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
startup_row tests/bench/jit/startup_functions.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
startup_row tests/bench/jit/startup_functions.coral "auto（默认阈值 1000）" \
    "$coralc" --emit=run --jit-tier auto

echo
echo "### 表 B 预热 JIT 缓存后的启动（固定层级；第二次及以后的进程）"
startup_table
for tier in 0 1; do
    cachedir="$workdir/cache-$tier"
    mkdir -p "$cachedir"
    "$coralc" --emit=run --jit-tier "$tier" --jit-cache-dir "$cachedir" \
        tests/bench/jit/startup_functions.coral >/dev/null 2>>"$errlog" || true
    startup_row tests/bench/jit/startup_functions.coral "JIT-$tier 缓存命中" \
        "$coralc" --emit=run --jit-tier "$tier" --jit-cache-dir "$cachedir"
done

echo
echo "### 表 C 运行时间（完整负载；峰值 RSS 为编译+运行全过程）"
startup_table
for kernel in loop_sum float_mix; do
    runtime_row "tests/bench/jit/${kernel}_full.coral" "JIT-0" "$coralc" --emit=run --jit-tier 0
    runtime_row "tests/bench/jit/${kernel}_full.coral" "JIT-1" "$coralc" --emit=run --jit-tier 1
    runtime_row "tests/bench/jit/${kernel}_full.coral" "auto（默认阈值 1000）" \
        "$coralc" --emit=run --jit-tier auto
done
runtime_row tests/bench/jit/hot_calls_full.coral "JIT-0" "$coralc" --emit=run --jit-tier 0
runtime_row tests/bench/jit/hot_calls_full.coral "JIT-1" "$coralc" --emit=run --jit-tier 1
runtime_row tests/bench/jit/hot_calls_full.coral "auto（阈值 1）" \
    "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 1
runtime_row tests/bench/jit/hot_calls_full.coral "auto（阈值 1000）" \
    "$coralc" --emit=run --jit-tier auto
runtime_row tests/bench/jit/hot_calls_full.coral "auto（阈值 10000000）" \
    "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 10000000
runtime_row tests/bench/jit/hot_calls_full.coral "auto（阈值 4000000000，不提升）" \
    "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 4000000000

echo
echo "### 表 D 启动/编译基线（同形状、可忽略负载；用于从表 C 减去）"
startup_table
for kernel in loop_sum float_mix hot_calls; do
    runtime_row "tests/bench/jit/${kernel}_small.coral" "JIT-0" "$coralc" --emit=run --jit-tier 0
    runtime_row "tests/bench/jit/${kernel}_small.coral" "JIT-1" "$coralc" --emit=run --jit-tier 1
done
runtime_row tests/bench/jit/loop_sum_small.coral "auto（默认阈值 1000）" \
    "$coralc" --emit=run --jit-tier auto
runtime_row tests/bench/jit/float_mix_small.coral "auto（默认阈值 1000）" \
    "$coralc" --emit=run --jit-tier auto
runtime_row tests/bench/jit/hot_calls_small.coral "auto（阈值 4000000000）" \
    "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 4000000000
runtime_row tests/bench/jit/hot_calls_small.coral "auto（阈值 1）" \
    "$coralc" --emit=run --jit-tier auto --jit-hot-threshold 1

if [[ -s "$errlog" ]]; then
    echo
    echo "**警告**：以下 stderr 输出被忽略，请人工确认：" >&2
    cat "$errlog" >&2
fi
