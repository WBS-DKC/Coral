#!/usr/bin/env bash
# Dependency-audit gate (compiler design §16.5, §17.4): every third-party
# package is version-pinned, checksummed and fetched from the registry only.
#
# Checks:
#   1. `cargo metadata --locked` succeeds for the workspace and the
#      standalone `coralrt_core` package (lockfiles match the manifests).
#   2. No `Cargo.lock` entry uses a git source; git dependencies are not an
#      audited supply channel in v1.
#   3. Every registry package in every `Cargo.lock` carries a `checksum`.
#   4. Every entry in `[workspace.dependencies]` is an exact `=` pin or a
#      path dependency (internal crates and runtimes only).
#
# `[workspace.dependencies]` entries are parsed line by line; keep one entry
# per line (the current style) when adding dependencies.
#
# Part of `scripts/ci.sh`; run directly before a v1 candidate review.
#
# Usage: bash scripts/audit.sh
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

echo "==> cargo metadata --locked (workspace)"
cargo metadata --locked --format-version 1 >/dev/null

echo "==> cargo metadata --locked (coralrt_core)"
cargo metadata --manifest-path runtime/coralrt_core/Cargo.toml --locked --format-version 1 >/dev/null

# Prints the number of checksummed registry packages; fails on git sources or
# registry packages without a checksum.
audit_lock() {
    local lock="$1" count
    if grep -n 'source = "git+' "$lock" >/dev/null 2>&1; then
        echo "$lock uses git sources, which are not an audited supply channel:" >&2
        grep -n 'source = "git+' "$lock" >&2
        return 1
    fi
    count="$(awk '
        /^\[\[package\]\]/ {
            if (in_pkg && registry && !checksum) {
                printf "%s is a registry package without a checksum\n", name > "/dev/stderr"
                bad = 1
            }
            in_pkg = 1; registry = 0; checksum = 0; name = "?"
            next
        }
        in_pkg && /^name = "/ { name = $0; sub(/^name = "/, "", name); sub(/".*$/, "", name) }
        in_pkg && /^source = "registry\+/ { registry = 1 }
        in_pkg && /^checksum = "/ { checksum = 1; count++ }
        END {
            if (in_pkg && registry && !checksum) {
                printf "%s is a registry package without a checksum\n", name > "/dev/stderr"
                bad = 1
            }
            if (bad) exit 1
            print count + 0
        }
    ' "$lock")"
    echo "| $lock | $count | PASS |"
}

echo "| lockfile | checksummed registry packages | verdict |"
echo "| --- | --- | --- |"
audit_lock Cargo.lock
audit_lock runtime/coralrt_core/Cargo.lock

# Version locking (design §16.5): exact pins keep the audited set identical
# to the built set.
echo "==> workspace.dependencies pins"
awk '
    /^\[workspace\.dependencies\]/ { in_section = 1; next }
    in_section && /^\[/ { in_section = 0 }
    in_section && /^[A-Za-z0-9_-]+ *=/ {
        count++
        if ($0 ~ /^[A-Za-z0-9_-]+ *= *"=/) next
        if ($0 ~ /\{/ && ($0 ~ /version *= *"=/ || $0 ~ /path *= *"/)) next
        printf "not an exact pin or a path dependency: %s\n", $0 > "/dev/stderr"
        bad = 1
    }
    END {
        if (bad) exit 1
        print "workspace dependencies: " count + 0 " entries, all exact pins or path dependencies"
    }
' Cargo.toml

echo "dependency audit passed"
