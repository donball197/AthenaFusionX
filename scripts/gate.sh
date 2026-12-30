#!/usr/bin/env bash
set -euo pipefail
p=nexus_runtime_core
min=1257   # raise as you add tests
cargo fmt -p $p -- --check
cargo clippy -j 3 -p $p --all-targets -- -D warnings
log=$(mktemp)
cargo test -j 3 -p $p 2>&1 | tee "$log"
n=$(grep -m1 -oE 'test result: ok\. [0-9]+' "$log" | grep -oE '[0-9]+$')
[ "$n" -ge "$min" ] || { echo "GATE FAIL: $n unit tests, expected >= $min"; exit 1; }
echo "GATE OK ($n unit tests)"
