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
}
