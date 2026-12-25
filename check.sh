#!/bin/sh
set -e
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
./package-check.sh
# The slowest tests mostly wait, so CI's 3 or 4 cores can run 8 at once.
cores=$(getconf _NPROCESSORS_ONLN)
export RUST_TEST_THREADS=$((cores > 8 ? cores : 8))
cargo test --locked
plugins/claude-code/check.sh
