#!/bin/sh
set -e
deny() {
  why=$1 pattern=$2
  shift 2
  if grep -rnE -e "$pattern" "$@"; then
    echo "check: $why. See Rules in CONTRIBUTING.md" >&2
    exit 1
  fi
}
deny "render uses viewer, term, headless or config" 'crate::(\{|viewer|term|headless|config)' src/render
deny "headless uses the viewer" 'viewer::' src/headless.rs src/render_once.rs
deny "app.rs uses more than term::Key" 'crate::(render|config|term::[^K])' src/viewer/app.rs
deny "only theme.rs formats SGR colors" '\[[34]8;2;\{' --exclude=theme.rs src
deny "only render::remote uses the network" 'ureq|TcpStream' --exclude=remote.rs src
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
./package-check.sh
# The slowest tests mostly wait, so CI's 3 or 4 cores can run 8 at once.
cores=$(getconf _NPROCESSORS_ONLN)
export RUST_TEST_THREADS=$((cores > 8 ? cores : 8))
# package-check.sh ran the unit tests, on the crate as published.
cargo test --locked --test '*'
plugins/claude-code/check.sh
