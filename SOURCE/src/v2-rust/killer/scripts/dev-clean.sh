#!/usr/bin/env sh
# Developer helper (not part of the Killer runtime): report the size of Killer's own cargo
# target directory; run `cargo clean` only with --clean. Honors CARGO_TARGET_DIR.
# Usage: scripts/dev-clean.sh [--clean]
set -eu
crate="$(cd "$(dirname "$0")/.." && pwd)"
target="${CARGO_TARGET_DIR:-$crate/target}"
if [ ! -d "$target" ]; then
  echo "no target dir at $target"
  exit 0
fi
echo "target: $target"
du -sh "$target" 2>/dev/null | cut -f1 | sed 's/^/size:   /'
for d in "$target"/*/; do
  [ -d "$d" ] && du -sh "$d" 2>/dev/null | sed 's/^/  /'
done
if [ "${1:-}" = "--clean" ]; then
  echo "running cargo clean ..."
  (cd "$crate" && cargo clean --target-dir "$target")
  echo "done"
else
  echo "report only; pass --clean to run cargo clean"
fi
