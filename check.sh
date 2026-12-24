#!/bin/sh
set -e
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
./package-check.sh
cargo test --locked
plugins/claude-code/check.sh
