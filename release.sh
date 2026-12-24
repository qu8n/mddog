#!/bin/sh
set -eu
# The push hook runs this too, but only after the crate is on crates.io for good.
./check.sh
# The release workflow needs this to pass, and by then the crate is already on crates.io.
mkdir -p target
./licenses.sh target/THIRD-PARTY-LICENSES
version=$(git cliff --bumped-version 2>/dev/null)
cargo release "${version#v}" "$@"
