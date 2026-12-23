# FFT builtins and the Fourier drawing example

Status: pre-registered exit tests (written and committed before any code). They are not changed afterwards.

## Surface

* `fft(list)` and `ifft(list)`: the list holds real numbers or `[re, im]` pairs; the result is a list of `[re, im]` pairs.
  `ifft` is scaled by 1/N so `ifft(fft(x)) == x`. Radix-2 for powers of two, Bluestein for every other length.
  Empty list: error. Length 1: identity.
* `fft_mag(list)`: list of magnitudes of `fft(list)`.
* `dominant_freq(list, sample_rate)`: frequency in Hz of the largest-magnitude bin in 1..N/2 (DC excluded) of a real signal.
* Code lives in `src/fft_native.rs`; shared files get only the registration hook lines.

## Exit tests (Killer `test "name" { }`, in `tests/test_fft.killer` and `tests/test_fourier_drawing.killer`)

1. `fft` equals a naive O(N^2) DFT written in Killer within 1e-9 (max abs error over re and im) for every length 1..64, and for the primes 97, 127, 251 and the powers 128, 256. Inputs: deterministic pseudo-random complex values.
2. `ifft(fft(x))` equals `x` within 1e-9 for the same lengths.
3. Known spectra: impulse gives all ones; constant c gives [N*c, 0, ...]; `cos(2*pi*k*n/N)` gives N/2 at bins k and N-k and ~0 elsewhere (1e-9); `fft_mag` of these agrees; `dominant_freq` of a 50 Hz sine sampled at 1000 Hz (N=1000, a non-power-of-two) is 50 within 1e-6 and of a 120 Hz sine at 1024 Hz sampling (N=512) is 120 within 1e-6.
4. Fourier drawing (`examples/fourier_drawing.killer`, functions importable): for the generated star and heart contours the RMS reconstruction error, relative to the shape size (bounding-box diagonal), is non-increasing as n grows over the series n = 1, 2, 4, 8, 16, 32, N, strictly lower at n = N than at n = 1, and below 0.001 (0.1%) at n = N.
5. The example runs end to end (`killer run`) and writes an SVG; the test parses it: well-formed XML (balanced tags, root `svg`), contains at least one `circle`, one `path`, and an `animate` element.
6. Invalid input (empty list, non-number element) raises an error rather than crashing.

## Speed comparison (reported, not a pass/fail gate)

FFT of 2^16 points: Killer (release build) against NumPy `numpy.fft.fft`, same input, best of several runs. NumPy is expected to win; the ratio is reported as measured.

## Test commands

`killer test tests/test_fft.killer` and the existing builtin tests (`cargo test --release --test builtin_pythonic`), run once at the end.
