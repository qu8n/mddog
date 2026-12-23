#!/bin/sh
# Writes the licenses of the crates in the binary to the file named in $1.
set -eu
cargo about generate --locked --fail about.hbs -o "$1"
if grep -nE '<(year|owner|copyright holders)>' "$1"; then
  echo "licenses.sh: a crate has no license text of its own: add or update its clarify entry in about.toml" >&2
  exit 1
fi
