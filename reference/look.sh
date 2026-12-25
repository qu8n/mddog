#!/bin/sh
# Lists the fixtures that a change draws differently than BASE (default: main), with both pictures of each.
# Remote images and buttons don't show in --render, so they aren't compared.
set -eu
cd "$(dirname "$0")/.."
base=$(git rev-parse "${1:-main}")
work=${TMPDIR:-/tmp}/mddog-look
old=$work/$base
mkdir -p "$work/config"
if [ ! -x "$old/debug/mdd" ]; then
  git worktree add --detach "$old/src" "$base" >&2
  trap 'git worktree remove --force "$old/src"' EXIT
  (cd "$old/src" && CARGO_TARGET_DIR=$old cargo build --locked --quiet)
fi
CARGO_TARGET_DIR=$work/new cargo build --locked --quiet
export MDDOG_DISPLAY_SCALE=1 XDG_CONFIG_HOME="$work/config" MDDOG_CACHE_DIR="$work/cache"
export work old
find fixtures reference/probes README.md -name '*.md' | xargs -P 8 -I{} sh -c '
  for theme in light dark; do
    out=$work/$(echo "$1" | tr / _)-$theme
    "$old/debug/mdd" --render "$out-old.png" --cols 100 --rows 1000 --theme "$theme" "$1" >/dev/null
    "$work/new/debug/mdd" --render "$out-new.png" --cols 100 --rows 1000 --theme "$theme" "$1" >/dev/null
    cmp -s "$out-old.png" "$out-new.png" || echo "changed: $out-old.png $out-new.png"
  done' _ {} | sort
