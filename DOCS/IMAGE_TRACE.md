# Image to outline to Fourier epicycles (pre-registered)

Pipeline: image file -> gray pixels -> threshold (fixed or Otsu) -> marching-squares contours -> Douglas-Peucker
simplification -> join all contours into ONE ordered path (nearest-vertex greedy, connectors flagged pen-up)
-> uniform arc-length resample to N points -> `fft` -> keep top-n coefficients by magnitude -> reconstruct -> error.
Target material: line art, logos, signatures, silhouettes (not photos).

## Design (fixed before code)

* Loaders (native, `src/trace_native.rs`): binary and ASCII PGM (P2/P5) and PPM (P3/P6), 24/32/8-bit BMP, and
  8-bit PNG (gray, RGB, RGBA, gray+alpha, palette, non-interlaced) via the existing `inflate::zlib_decompress`.
  `image_read(path)` returns `[w, h, pixels]`, pixels = row-major luminance 0..255 (Rec.601; alpha composited on white).
* Region = dark pixels (value < threshold); optional invert flag for bright-on-dark. Threshold < 0 means Otsu.
* Builtins: `image_read`, `otsu_threshold`, `trace_contours(pixels, w, h, threshold[, min_len[, invert]])`
  (list of closed contours, each a list of `[x, y]`, first point repeated at the end), `simplify_path(points, tol)`,
  `join_contours(contours)` (one list of `[x, y, up]`; `up` = 1 when the segment ending at this point is pen-up),
  `resample_path(points, n)` (closed, uniform arc length; keeps the pen-up flag of the segment each sample lies on),
  `path_length(points)`, `top_indices(values, n)`.
* Error metrics: distance between the resampled path and its n-term reconstruction at each sample, RMS and max,
  divided by the bounding-box diagonal; samples on pen-up segments are excluded.
* Defaults: tolerance 0.7 px, N = 1024 samples, n = 300 coefficients, at most 300 circles drawn.

## Test images (script `SOURCE/src/v2-rust/killer/scripts/gen_trace_images.py`, numpy only, 256x256, dark on white, 4x4 supersampled antialiasing, seed 7)

circle (r=60 at centre), star (5 points, R=100, r=40), flower (r = 60 + 25 cos 5t), letter K (stem + two diagonal bars, 3 sharp corners
region), twoblob (disc r=40 and a 70x70 square, separate), noisy_circle (r=60 disc, no antialias, gaussian noise sigma=50).
Tiny loader images (4x3 etc.) with known pixel values are written by the same script in all formats.

## Exit tests (thresholds fixed now, never changed)

1. Loaders return the exact known pixel values for P2, P5, P3, P6, BMP24 (with row padding, bottom-up), BMP8, PNG gray, PNG RGB (tolerance 0.5 for luma).
2. Circle contour perimeter (raw marching squares, threshold 128) within 2% of 2*pi*60.
3. twoblob gives exactly 2 contours; circle 1; star 1; flower 1; K 1. The joined path is one flat list; with 2 contours it has pen-up flags (at least one `up=1`), with 1 contour none except possibly the zero-length closure.
4. Fourier reconstruction at n = 300 (N = 1024), RMS error / bbox diagonal: circle < 0.5%, star < 1%, flower < 1.5%, K < 3%. Misses are reported honestly.
5. noisy_circle: Otsu threshold between 90 and 165; exactly 1 contour with min_len 30; RMS at n = 300 < 2%.
6. SVG well formed: balanced tags, contains `<svg`, `<circle`, `<path`, `<animate`; at most 300 circles even with n = 400 kept.
7. A 256x256 image processes (load through error, SVG excluded) in < 2 s on the release binary; SVG time reported.

Tests: `tests/test_image_trace.killer` (Killer `test` framework, reads `TRACE_IMG_DIR`), driven by `scripts/image_trace_check.sh`.
