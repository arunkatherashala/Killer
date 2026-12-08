#![allow(unsafe_code)]
//! Array helpers and the SIMD kernels behind the vector builtins `dot`, `norm` and `cosine`
//! (see the "f64 kernels" section: AVX2 + FMA with run-time detection, scalar fallback).
//! `unsafe` is limited to the `x86` kernels, each block with a `SAFETY` comment.

// SIMD Acceleration: Vectorized array operations for ~2-4x speedup
use crate::error::VmError;
use crate::value::Value;

/// SIMD-optimized array operations
pub struct SimdArrayOps;

impl SimdArrayOps {
    /// Add scalar to all array elements (vectorized)
    pub fn array_add_scalar(array: &[Value], scalar: f64) -> Result<Vec<Value>, VmError> {
        // Use iterator-based computation which can be auto-vectorized by LLVM
        Ok(array
            .iter()
            .map(|v| match v {
                Value::Number(n) => Value::Number(n + scalar),
                other => other.clone(), // Non-numeric values pass through
            })
            .collect())
    }

    /// Multiply all array elements by scalar (vectorized)
    pub fn array_mul_scalar(array: &[Value], scalar: f64) -> Result<Vec<Value>, VmError> {
        Ok(array
            .iter()
            .map(|v| match v {
                Value::Number(n) => Value::Number(n * scalar),
                other => other.clone(),
            })
            .collect())
    }

    /// Sum all numeric elements in array (vectorized)
    pub fn array_sum(array: &[Value]) -> Result<f64, VmError> {
        Ok(array.iter().fold(0.0, |acc, v| {
            match v {
                Value::Number(n) => acc + n,
                _ => acc, // Skip non-numeric values
            }
        }))
    }

    /// Check if all elements satisfy condition (vectorized)
    pub fn array_all_numbers(array: &[Value]) -> bool {
        array.iter().all(|v| matches!(v, Value::Number(_)))
    }

    /// Parallel-friendly filter for array operations
    pub fn array_filter_numeric(array: &[Value]) -> Vec<f64> {
        array
            .iter()
            .filter_map(|v| match v {
                Value::Number(n) => Some(*n),
                _ => None,
            })
            .collect()
    }

    /// Fast numeric array operations using contiguous memory
    pub fn numeric_array_reduce<F>(array: &[Value], initial: f64, mut op: F) -> Result<f64, VmError>
    where
        F: FnMut(f64, f64) -> f64,
    {
        Ok(array.iter().fold(initial, |acc, v| match v {
            Value::Number(n) => op(acc, *n),
            _ => acc,
        }))
    }

    /// Optimized array map for numeric operations
    pub fn numeric_array_map<F>(array: &[Value], op: F) -> Result<Vec<Value>, VmError>
    where
        F: Fn(f64) -> f64,
    {
        Ok(array
            .iter()
            .map(|v| match v {
                Value::Number(n) => Value::Number(op(*n)),
                other => other.clone(),
            })
            .collect())
    }

    /// Count non-zero elements (used for optimization)
    pub fn count_numbers(array: &[Value]) -> usize {
        array.iter().filter(|v| matches!(v, Value::Number(_))).count()
    }

    /// Extract numeric slice for direct computation
    /// Returns indices of numeric elements for batch operations
    pub fn numeric_indices(array: &[Value]) -> Vec<usize> {
        array
            .iter()
            .enumerate()
            .filter_map(|(i, v)| if matches!(v, Value::Number(_)) { Some(i) } else { None })
            .collect()
    }

    /// Bulk multiply operation on numeric arrays
    pub fn bulk_multiply(array: &mut [Value], scalar: f64) -> Result<(), VmError> {
        for v in array.iter_mut() {
            if let Value::Number(n) = v {
                *n *= scalar;
            }
        }
        Ok(())
    }

    /// Bulk add operation on numeric arrays
    pub fn bulk_add(array: &mut [Value], scalar: f64) -> Result<(), VmError> {
        for v in array.iter_mut() {
            if let Value::Number(n) = v {
                *n += scalar;
            }
        }
        Ok(())
    }
}

/// Optimized batch operations for builtin functions
pub struct BatchOperations;

impl BatchOperations {
    /// Optimized array map using SIMD-friendly patterns
    pub fn optimized_map(
        array: &[Value],
        callback_fn: impl Fn(&Value) -> Result<Value, VmError>,
    ) -> Result<Vec<Value>, VmError> {
        // Pre-allocate with capacity
        let mut result = Vec::with_capacity(array.len());

        for item in array {
            result.push(callback_fn(item)?);
        }

        Ok(result)
    }

    /// Optimized array filter using SIMD-friendly patterns
    pub fn optimized_filter(
        array: &[Value],
        callback_fn: impl Fn(&Value) -> Result<bool, VmError>,
    ) -> Result<Vec<Value>, VmError> {
        let mut result = Vec::new();

        for item in array {
            if callback_fn(item)? {
                result.push(item.clone());
            }
        }

        Ok(result)
    }

    /// Optimized array reduce
    pub fn optimized_reduce(
        array: &[Value],
        initial: Option<Value>,
        callback_fn: impl Fn(Value, &Value) -> Result<Value, VmError>,
    ) -> Result<Value, VmError> {
        let has_initial = initial.is_some();
        let mut accumulator = match initial {
            Some(val) => val,
            None => {
                if array.is_empty() {
                    return Err(VmError::runtime_error(
                        "Reduce on empty array without initial value".to_string(),
                    ));
                }
                array[0].clone()
            }
        };

        let start_idx = if has_initial { 0 } else { 1 };

        for item in &array[start_idx..] {
            accumulator = callback_fn(accumulator, item)?;
        }

        Ok(accumulator)
    }

    /// Parallel-friendly array concatenation
    pub fn array_concat(arrays: &[Vec<Value>]) -> Vec<Value> {
        let total_len: usize = arrays.iter().map(|a| a.len()).sum();
        let mut result = Vec::with_capacity(total_len);

        for array in arrays {
            result.extend_from_slice(array);
        }

        result
    }
}

// --- f64 kernels for the vector builtins (dot, norm, cosine) --------------------------------------
//
// `dot_f64` / `dot3_f64` pick an AVX2 + FMA kernel at run time on x86_64 CPUs that have both
// features, and the plain scalar loop everywhere else (other x86 CPUs, aarch64, wasm, ...).
// The SIMD kernels keep several partial sums and fuse multiply and add, so their result can
// differ from the scalar loop in the last bits (floating-point addition is not associative).
// Inputs shorter than `SIMD_MIN_LEN` always take the scalar loop.

/// Vectors shorter than this use the scalar loop (the SIMD set-up does not pay off).
pub const SIMD_MIN_LEN: usize = 8;

/// Does this CPU run the AVX2 + FMA kernels? (detected once by `std`, then a cached load)
#[inline]
pub fn has_avx2_fma() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2") && std::arch::is_x86_feature_detected!("fma")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// Name of the kernel set in use: "avx2+fma" or "scalar".
pub fn simd_backend() -> &'static str {
    if has_avx2_fma() {
        "avx2+fma"
    } else {
        "scalar"
    }
}

/// Sum of `a[i] * b[i]`, left to right (the reference the SIMD kernels are tested against).
/// Uses the shorter length when the slices differ.
pub fn dot_scalar(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// `(a.b, a.a, b.b)` in one pass, left to right.
pub fn dot3_scalar(a: &[f64], b: &[f64]) -> (f64, f64, f64) {
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    (ab, aa, bb)
}

/// Dot product; SIMD when available. Uses the shorter length when the slices differ.
pub fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    #[cfg(target_arch = "x86_64")]
    {
        if n >= SIMD_MIN_LEN && has_avx2_fma() {
            // SAFETY: the CPU supports AVX2 and FMA (checked at run time on the line above), and
            // both slices have exactly `n` elements, which is what the kernel requires.
            return unsafe { x86::dot(a, b) };
        }
    }
    dot_scalar(a, b)
}

/// `(a.b, a.a, b.b)` in one pass (for cosine similarity); SIMD when available.
pub fn dot3_f64(a: &[f64], b: &[f64]) -> (f64, f64, f64) {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    #[cfg(target_arch = "x86_64")]
    {
        if n >= SIMD_MIN_LEN && has_avx2_fma() {
            // SAFETY: as in `dot_f64`: AVX2 + FMA were detected and the slices are both `n` long.
            return unsafe { x86::dot3(a, b) };
        }
    }
    dot3_scalar(a, b)
}

#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;

    /// Horizontal sum of the four lanes.
    #[target_feature(enable = "avx2,fma")]
    unsafe fn hsum(v: __m256d) -> f64 {
        let mut lanes = [0.0f64; 4];
        // SAFETY: `lanes` is 4 f64 = 32 bytes, exactly one unaligned 256-bit store.
        unsafe { _mm256_storeu_pd(lanes.as_mut_ptr(), v) };
        (lanes[0] + lanes[1]) + (lanes[2] + lanes[3])
    }

    /// AVX2 + FMA dot product. Caller guarantees: the CPU has AVX2 and FMA, `a.len() == b.len()`.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn dot(a: &[f64], b: &[f64]) -> f64 {
        debug_assert_eq!(a.len(), b.len());
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): every load reads 4 f64 starting at index `i + k` with
        // `i + k + 4 <= n`, and `n` is the length of both slices, so all reads are in bounds;
        // `loadu` has no alignment requirement. The intrinsics need AVX2 + FMA, which the caller
        // guarantees (this function is only called after run-time detection).
        let mut s = unsafe {
            let (mut c0, mut c1, mut c2, mut c3) = (
                _mm256_setzero_pd(),
                _mm256_setzero_pd(),
                _mm256_setzero_pd(),
                _mm256_setzero_pd(),
            );
            while i + 16 <= n {
                c0 = _mm256_fmadd_pd(_mm256_loadu_pd(pa.add(i)), _mm256_loadu_pd(pb.add(i)), c0);
                c1 = _mm256_fmadd_pd(_mm256_loadu_pd(pa.add(i + 4)), _mm256_loadu_pd(pb.add(i + 4)), c1);
                c2 = _mm256_fmadd_pd(_mm256_loadu_pd(pa.add(i + 8)), _mm256_loadu_pd(pb.add(i + 8)), c2);
                c3 = _mm256_fmadd_pd(_mm256_loadu_pd(pa.add(i + 12)), _mm256_loadu_pd(pb.add(i + 12)), c3);
                i += 16;
            }
            while i + 4 <= n {
                c0 = _mm256_fmadd_pd(_mm256_loadu_pd(pa.add(i)), _mm256_loadu_pd(pb.add(i)), c0);
                i += 4;
            }
            hsum(_mm256_add_pd(_mm256_add_pd(c0, c1), _mm256_add_pd(c2, c3)))
        };
        while i < n {
            s += a[i] * b[i];
            i += 1;
        }
        s
    }

    /// AVX2 + FMA `(a.b, a.a, b.b)`. Same contract as [`dot`].
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn dot3(a: &[f64], b: &[f64]) -> (f64, f64, f64) {
        debug_assert_eq!(a.len(), b.len());
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): loads at `i` and `i + 4` only run while `i + 8 <= n` (or `i + 4 <= n`
        // for the single-step loop), and both slices are `n` long, so every read is in bounds;
        // `loadu` has no alignment requirement. AVX2 + FMA are guaranteed by the caller.
        let (mut ab, mut aa, mut bb) = unsafe {
            let z = _mm256_setzero_pd();
            let (mut ab0, mut ab1, mut aa0, mut aa1, mut bb0, mut bb1) = (z, z, z, z, z, z);
            while i + 8 <= n {
                let (x0, y0) = (_mm256_loadu_pd(pa.add(i)), _mm256_loadu_pd(pb.add(i)));
                let (x1, y1) = (_mm256_loadu_pd(pa.add(i + 4)), _mm256_loadu_pd(pb.add(i + 4)));
                ab0 = _mm256_fmadd_pd(x0, y0, ab0);
                aa0 = _mm256_fmadd_pd(x0, x0, aa0);
                bb0 = _mm256_fmadd_pd(y0, y0, bb0);
                ab1 = _mm256_fmadd_pd(x1, y1, ab1);
                aa1 = _mm256_fmadd_pd(x1, x1, aa1);
                bb1 = _mm256_fmadd_pd(y1, y1, bb1);
                i += 8;
            }
            while i + 4 <= n {
                let (x0, y0) = (_mm256_loadu_pd(pa.add(i)), _mm256_loadu_pd(pb.add(i)));
                ab0 = _mm256_fmadd_pd(x0, y0, ab0);
                aa0 = _mm256_fmadd_pd(x0, x0, aa0);
                bb0 = _mm256_fmadd_pd(y0, y0, bb0);
                i += 4;
            }
            (
                hsum(_mm256_add_pd(ab0, ab1)),
                hsum(_mm256_add_pd(aa0, aa1)),
                hsum(_mm256_add_pd(bb0, bb1)),
            )
        };
        while i < n {
            let (x, y) = (a[i], b[i]);
            ab += x * y;
            aa += x * x;
            bb += y * y;
            i += 1;
        }
        (ab, aa, bb)
    }

    /// Horizontal sum of the eight f32 lanes: (0+4, 1+5, 2+6, 3+7), then pairs, then the last two.
    #[target_feature(enable = "avx2,fma")]
    fn hsum_ps(v: __m256) -> f32 {
        let s = _mm_add_ps(_mm256_castps256_ps128(v), _mm256_extractf128_ps::<1>(v));
        let s = _mm_add_ps(s, _mm_movehl_ps(s, s));
        let s = _mm_add_ss(s, _mm_shuffle_ps::<0b01>(s, s));
        _mm_cvtss_f32(s)
    }

    /// AVX2 + FMA f32 dot product. Caller guarantees: the CPU has AVX2 and FMA, `a.len() == b.len()`.
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
        debug_assert_eq!(a.len(), b.len());
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): every load reads 8 f32 starting at index `i + k` with
        // `i + k + 8 <= n`, and both slices are `n` long, so all reads are in bounds; `loadu` has
        // no alignment requirement. AVX2 + FMA are guaranteed by the caller.
        let mut s = unsafe {
            let z = _mm256_setzero_ps();
            let (mut c0, mut c1, mut c2, mut c3) = (z, z, z, z);
            while i + 32 <= n {
                c0 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), c0);
                c1 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i + 8)), _mm256_loadu_ps(pb.add(i + 8)), c1);
                c2 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i + 16)), _mm256_loadu_ps(pb.add(i + 16)), c2);
                c3 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i + 24)), _mm256_loadu_ps(pb.add(i + 24)), c3);
                i += 32;
            }
            while i + 8 <= n {
                c0 = _mm256_fmadd_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)), c0);
                i += 8;
            }
            hsum_ps(_mm256_add_ps(_mm256_add_ps(c0, c1), _mm256_add_ps(c2, c3)))
        };
        while i < n {
            s += a[i] * b[i];
            i += 1;
        }
        s
    }

    /// AVX2 + FMA squared L2 distance `sum (a[i] - b[i])^2`. Same contract as [`dot_f32`].
    #[target_feature(enable = "avx2,fma")]
    pub unsafe fn l2sq_f32(a: &[f32], b: &[f32]) -> f32 {
        debug_assert_eq!(a.len(), b.len());
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): as in `dot_f32`: reads of 8 f32 at `i + k` only while
        // `i + k + 8 <= n`, both slices `n` long, unaligned loads; AVX2 + FMA from the caller.
        let mut s = unsafe {
            let z = _mm256_setzero_ps();
            let (mut c0, mut c1, mut c2, mut c3) = (z, z, z, z);
            while i + 32 <= n {
                let d0 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)));
                let d1 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i + 8)), _mm256_loadu_ps(pb.add(i + 8)));
                let d2 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i + 16)), _mm256_loadu_ps(pb.add(i + 16)));
                let d3 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i + 24)), _mm256_loadu_ps(pb.add(i + 24)));
                c0 = _mm256_fmadd_ps(d0, d0, c0);
                c1 = _mm256_fmadd_ps(d1, d1, c1);
                c2 = _mm256_fmadd_ps(d2, d2, c2);
                c3 = _mm256_fmadd_ps(d3, d3, c3);
                i += 32;
            }
            while i + 8 <= n {
                let d0 = _mm256_sub_ps(_mm256_loadu_ps(pa.add(i)), _mm256_loadu_ps(pb.add(i)));
                c0 = _mm256_fmadd_ps(d0, d0, c0);
                i += 8;
            }
            hsum_ps(_mm256_add_ps(_mm256_add_ps(c0, c1), _mm256_add_ps(c2, c3)))
        };
        while i < n {
            let d = a[i] - b[i];
            s += d * d;
            i += 1;
        }
        s
    }
}

/// NEON f32 kernels. NEON is part of the aarch64 base architecture (enabled for every aarch64
/// target `rustc` ships), so no run-time detection is needed.
#[cfg(target_arch = "aarch64")]
mod neon {
    use std::arch::aarch64::*;

    /// NEON f32 dot product over `min(a.len(), b.len())` elements.
    pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): every `vld1q_f32` reads 4 f32 at index `i + k` with
        // `i + k + 4 <= n <= len` of both slices, so all reads are in bounds (no alignment needed).
        // NEON is enabled for every aarch64 target.
        let mut s = unsafe {
            let z = vdupq_n_f32(0.0);
            let (mut c0, mut c1, mut c2, mut c3) = (z, z, z, z);
            while i + 16 <= n {
                c0 = vfmaq_f32(c0, vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
                c1 = vfmaq_f32(c1, vld1q_f32(pa.add(i + 4)), vld1q_f32(pb.add(i + 4)));
                c2 = vfmaq_f32(c2, vld1q_f32(pa.add(i + 8)), vld1q_f32(pb.add(i + 8)));
                c3 = vfmaq_f32(c3, vld1q_f32(pa.add(i + 12)), vld1q_f32(pb.add(i + 12)));
                i += 16;
            }
            while i + 4 <= n {
                c0 = vfmaq_f32(c0, vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
                i += 4;
            }
            vaddvq_f32(vaddq_f32(vaddq_f32(c0, c1), vaddq_f32(c2, c3)))
        };
        while i < n {
            s += a[i] * b[i];
            i += 1;
        }
        s
    }

    /// NEON squared L2 distance over `min(a.len(), b.len())` elements.
    pub fn l2sq_f32(a: &[f32], b: &[f32]) -> f32 {
        let n = a.len().min(b.len());
        let (pa, pb) = (a.as_ptr(), b.as_ptr());
        let mut i = 0;
        // SAFETY (whole block): as in `dot_f32`: reads of 4 f32 at `i + k` only while
        // `i + k + 4 <= n`, `n` is at most the length of both slices.
        let mut s = unsafe {
            let z = vdupq_n_f32(0.0);
            let (mut c0, mut c1) = (z, z);
            while i + 8 <= n {
                let d0 = vsubq_f32(vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
                let d1 = vsubq_f32(vld1q_f32(pa.add(i + 4)), vld1q_f32(pb.add(i + 4)));
                c0 = vfmaq_f32(c0, d0, d0);
                c1 = vfmaq_f32(c1, d1, d1);
                i += 8;
            }
            while i + 4 <= n {
                let d0 = vsubq_f32(vld1q_f32(pa.add(i)), vld1q_f32(pb.add(i)));
                c0 = vfmaq_f32(c0, d0, d0);
                i += 4;
            }
            vaddvq_f32(vaddq_f32(c0, c1))
        };
        while i < n {
            let d = a[i] - b[i];
            s += d * d;
            i += 1;
        }
        s
    }
}

// --- f32 kernels for the vector store (vec_search, cosine_similarity, l2_distance) ---------------
//
// Three kernel sets, chosen once per process by `f32_backend()`:
// * `Avx2Fma`: x86_64 CPUs with AVX2 and FMA (run-time detection), 8 lanes, 4 partial sums.
// * `Neon`: every aarch64 CPU (NEON is part of the base architecture), 4 lanes, 4 partial sums.
// * `Scalar`: everything else, or when `KILLER_NO_SIMD_SEARCH` is set to anything but "" / "0".
// The scalar kernels are the exact loops the store used before #80 (`iter().map().sum()`), so with
// the switch set the scores are bit-for-bit those of the old code. The SIMD kernels sum in a
// different order and fuse multiply and add; the documented bound for a cosine score of two
// `n`-element vectors is `|simd - scalar| <= 2 * (n + 2) * f32::EPSILON` (measured: far smaller).

/// The f32 kernel set in use (see the section comment above).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F32Backend {
    Scalar,
    Avx2Fma,
    Neon,
}

impl F32Backend {
    pub fn name(self) -> &'static str {
        match self {
            F32Backend::Scalar => "scalar",
            F32Backend::Avx2Fma => "avx2+fma",
            F32Backend::Neon => "neon",
        }
    }
}

/// Is `KILLER_NO_SIMD_SEARCH` set (to anything but "" or "0")? Read once per process.
pub fn simd_search_disabled() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("KILLER_NO_SIMD_SEARCH"), Ok(v) if !v.is_empty() && v != "0"))
}

/// The best kernel set this CPU supports, ignoring the switch.
pub fn f32_backend_native() -> F32Backend {
    #[cfg(target_arch = "aarch64")]
    {
        F32Backend::Neon
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if has_avx2_fma() {
            F32Backend::Avx2Fma
        } else {
            F32Backend::Scalar
        }
    }
}

/// The kernel set the vector store uses: `f32_backend_native()` unless `KILLER_NO_SIMD_SEARCH` is set.
pub fn f32_backend() -> F32Backend {
    static B: std::sync::OnceLock<F32Backend> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        if simd_search_disabled() {
            F32Backend::Scalar
        } else {
            f32_backend_native()
        }
    })
}

/// `a.b` over the shorter length, left to right (the pre-#80 loop).
pub fn dot_f32_scalar(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(&x, &y)| x * y).sum()
}

/// `a.a`, left to right.
pub fn sumsq_f32_scalar(a: &[f32]) -> f32 {
    a.iter().map(|&v| v * v).sum()
}

/// `sum (a[i] - b[i])^2` over the shorter length, left to right (the pre-#80 `l2_distance` loop).
pub fn l2sq_f32_scalar(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(&x, &y)| (x - y).powi(2)).sum()
}

/// Inputs shorter than this always use the scalar loop.
pub const SIMD_MIN_LEN_F32: usize = 8;

/// Dot product with an explicit kernel set (used by the store, which picks the set once per scan).
/// Uses the shorter length when the slices differ. A set this CPU cannot run falls back to scalar.
#[inline]
pub fn dot_f32_with(backend: F32Backend, a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    if n >= SIMD_MIN_LEN_F32 {
        match backend {
            #[cfg(target_arch = "x86_64")]
            F32Backend::Avx2Fma if has_avx2_fma() => {
                // SAFETY: AVX2 and FMA were detected at run time (the guard), both slices are `n` long.
                return unsafe { x86::dot_f32(a, b) };
            }
            #[cfg(target_arch = "aarch64")]
            F32Backend::Neon => return neon::dot_f32(a, b),
            _ => {}
        }
    }
    dot_f32_scalar(a, b)
}

/// Squared L2 distance with an explicit kernel set (shorter length when the slices differ).
#[inline]
pub fn l2sq_f32_with(backend: F32Backend, a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);
    if n >= SIMD_MIN_LEN_F32 {
        match backend {
            #[cfg(target_arch = "x86_64")]
            F32Backend::Avx2Fma if has_avx2_fma() => {
                // SAFETY: as in `dot_f32_with`: AVX2 + FMA detected, both slices `n` long.
                return unsafe { x86::l2sq_f32(a, b) };
            }
            #[cfg(target_arch = "aarch64")]
            F32Backend::Neon => return neon::l2sq_f32(a, b),
            _ => {}
        }
    }
    l2sq_f32_scalar(a, b)
}

/// Dot product with the process-wide kernel set (`f32_backend()`).
pub fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    dot_f32_with(f32_backend(), a, b)
}

/// Euclidean norm `sqrt(a.a)` with an explicit kernel set.
#[inline]
pub fn norm_f32_with(backend: F32Backend, a: &[f32]) -> f32 {
    match backend {
        F32Backend::Scalar => sumsq_f32_scalar(a).sqrt(),
        _ => dot_f32_with(backend, a, a).sqrt(),
    }
}

/// Squared L2 distance with the process-wide kernel set.
pub fn l2sq_f32(a: &[f32], b: &[f32]) -> f32 {
    l2sq_f32_with(f32_backend(), a, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_array_add_scalar() {
        let array = vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)];
        let result = SimdArrayOps::array_add_scalar(&array, 10.0).unwrap();

        assert_eq!(result.len(), 3);
        match &result[0] {
            Value::Number(n) => assert_eq!(*n, 11.0),
            _ => panic!("Expected number"),
        }
    }

    #[test]
    fn test_array_sum() {
        let array = vec![Value::Number(1.0), Value::Number(2.0), Value::Number(3.0)];
        let sum = SimdArrayOps::array_sum(&array).unwrap();
        assert_eq!(sum, 6.0);
    }

    #[test]
    fn test_numeric_indices() {
        let array = vec![
            Value::Number(1.0),
            Value::Str("hello".to_string().into()),
            Value::Number(2.0),
        ];
        let indices = SimdArrayOps::numeric_indices(&array);
        assert_eq!(indices, vec![0, 2]);
    }

    /// xorshift64* numbers in [-1, 1).
    fn rnd(state: &mut u64) -> f32 {
        *state ^= *state >> 12;
        *state ^= *state << 25;
        *state ^= *state >> 27;
        let x = state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        ((x >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }

    #[test]
    fn f32_kernels_match_scalar_for_all_dims() {
        let native = f32_backend_native();
        let mut st = 0x1234_5678_9abc_def1u64;
        for dim in (1..=70).chain([384, 768, 1536]) {
            for _ in 0..8 {
                let a: Vec<f32> = (0..dim).map(|_| rnd(&mut st)).collect();
                let b: Vec<f32> = (0..dim).map(|_| rnd(&mut st)).collect();
                // error bound of a length-n f32 sum of products: about n * eps * sum |a_i b_i|
                let mag: f32 = a.iter().zip(&b).map(|(x, y)| (x * y).abs()).sum();
                let bound = 2.0 * (dim as f32 + 2.0) * f32::EPSILON * mag.max(f32::MIN_POSITIVE);
                let exact: f64 = a.iter().zip(&b).map(|(x, y)| *x as f64 * *y as f64).sum();
                let d = dot_f32_with(native, &a, &b);
                assert!((d - dot_f32_scalar(&a, &b)).abs() <= bound, "dot dim {}", dim);
                assert!((d as f64 - exact).abs() <= bound as f64, "dot vs f64, dim {}", dim);
                let l2mag: f32 = a.iter().zip(&b).map(|(x, y)| (x - y) * (x - y)).sum();
                let l2b = 2.0 * (dim as f32 + 2.0) * f32::EPSILON * l2mag.max(f32::MIN_POSITIVE);
                assert!(
                    (l2sq_f32_with(native, &a, &b) - l2sq_f32_scalar(&a, &b)).abs() <= l2b,
                    "l2 dim {}",
                    dim
                );
                let c1 = crate::inference::vector_store::cosine_similarity_with(native, &a, &b);
                let c0 = crate::inference::vector_store::cosine_similarity_with(F32Backend::Scalar, &a, &b);
                assert!(
                    (c1 - c0).abs() <= 2.0 * (dim as f32 + 2.0) * f32::EPSILON,
                    "cosine dim {}",
                    dim
                );
                // the scalar set is the old code exactly
                assert_eq!(
                    dot_f32_with(F32Backend::Scalar, &a, &b).to_bits(),
                    dot_f32_scalar(&a, &b).to_bits()
                );
            }
        }
        // different lengths use the shorter one; empty input is 0
        let a = [1.0f32; 20];
        let b = [2.0f32; 9];
        assert_eq!(dot_f32_with(native, &a, &b), 18.0);
        assert_eq!(l2sq_f32_with(native, &a, &b), 9.0);
        assert_eq!(dot_f32_with(native, &[], &b), 0.0);
        assert_eq!(norm_f32_with(native, &[3.0, 4.0]), 5.0);
    }

    #[test]
    fn f32_backend_names() {
        assert!(["scalar", "avx2+fma", "neon"].contains(&f32_backend().name()));
        if simd_search_disabled() {
            assert_eq!(f32_backend(), F32Backend::Scalar);
        } else {
            assert_eq!(f32_backend(), f32_backend_native());
        }
    }
}
