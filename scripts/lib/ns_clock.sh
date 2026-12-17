# shellcheck shell=bash
# Nanosecond wall clock shared by the benchmark scripts.
#
# `date +%s%N` is GNU-only: BSD and macOS `date` print a literal `N`, which turns
# `$((end - start))` into a syntax error that kills the script under `set -e`.
# Candidates are probed by running them once and accepting only an all-digit
# answer whose sub-second part is non-zero, so a stale `python3` shim (the
# Microsoft Store alias is on PATH but is not an interpreter) or a
# seconds-granularity clock cannot pass and report bogus timings.
#
# Usage: source "<repo>/scripts/lib/ns_clock.sh"; coral_setup_ns_clock bench.sh

ns_python3() { python3 -c 'import time; print(time.time_ns())' 2>/dev/null; }
ns_python() { python -c 'import time; print(time.time_ns())' 2>/dev/null; }
ns_perl() { perl -MTime::HiRes=time -e 'printf "%d\n", int(time() * 1000000000)' 2>/dev/null; }
ns_gnu_date() { date +%s%N 2>/dev/null; }

coral_ns_impl=""

coral_setup_ns_clock() {
    local script=$1 candidate probe
    for candidate in ns_python3 ns_python ns_perl ns_gnu_date; do
        # `|| continue`: under `set -e` a failing command substitution in an
        # assignment ends the script, which is exactly what a host whose `python3`
        # is the non-functional Microsoft Store alias would hit.
        probe="$($candidate)" || continue
        # Native Windows programs can end their lines with CR; a stray `\r` must
        # not disqualify an otherwise numeric clock.
        probe="${probe%$'\r'}"
        case "$probe" in
        '' | *[!0-9]*) continue ;;
        esac
        # A whole-second clock leaves nine zero digits in the nanosecond field.
        if ((probe % 1000000000 == 0)); then
            continue
        fi
        coral_ns_impl="$candidate"
        break
    done
    if [[ -z "$coral_ns_impl" ]]; then
        echo "$script: no usable nanosecond clock found." >&2
        echo "$script: need one of python3/python (time.time_ns), perl (Time::HiRes)" >&2
        echo "          or GNU date (+%s%N); refusing to report bogus timings." >&2
        return 1
    fi
    echo "==> nanosecond clock: $coral_ns_impl"
}

time_ns() { "$coral_ns_impl"; }
