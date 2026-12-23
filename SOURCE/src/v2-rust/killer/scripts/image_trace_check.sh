#!/bin/sh
# Generates the test images and runs the image-trace Killer tests.
# usage: scripts/image_trace_check.sh [path/to/killer] ; needs numpy Python at $PYTHON
set -e
HERE=$(cd "$(dirname "$0")/.." && pwd)
KILLER=${1:-killer}
PYTHON=${PYTHON:-C:/Users/skathera/AppData/Local/miniconda3/python.exe}
OUT=${TRACE_IMG_DIR:-$(mktemp -d)}
"$PYTHON" -I "$HERE/scripts/gen_trace_images.py" "$OUT"
cd "$HERE"
TRACE_IMG_DIR="$OUT" "$KILLER" test tests/test_image_trace.killer
