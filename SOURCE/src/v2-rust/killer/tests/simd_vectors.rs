//! SIMD kernels of the vector builtins (`dot`, `norm`, `cosine`, `top_k`) against the scalar
//! reference, plus the builtins end to end. The SIMD kernels may round differently from the
//! left-to-right scalar sum (FMA, several partial sums), so they are compared with a tolerance.
use killer_native::simd_ops::{dot3_f64, dot3_scalar, dot_f64, dot_scalar, simd_backend};
use killer_native::vec_builtins::{cosine, top_k_indices};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn run(src: &str) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_simd_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer_super"))
        .arg(&path)
        .arg("--run")
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .trim()
    .to_string()
}

/// Deterministic pseudo-random numbers in [-1, 1) (no new crates).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }
    fn vec(&mut self, n: usize) -> Vec<f64> {
        (0..n).map(|_| self.next()).collect()
    }
}

/// |got - want| within a few ulps of the magnitude of the terms summed.
fn close(got: f64, want: f64, a: &[f64], b: &[f64]) -> bool {
    let scale: f64 = a.iter().zip(b).map(|(x, y)| (x * y).abs()).sum::<f64>().max(1e-300);
    (got - want).abs() <= scale * 1e-13
}

const LENGTHS: &[usize] = &[
    0, 1, 2, 3, 4, 5, 7, 8, 9, 15, 16, 17, 31, 33, 63, 64, 65, 255, 256, 257, 1000, 1001, 4099,
];

#[test]
fn dot_kernel_matches_scalar_on_all_lengths() {
    let mut r = Lcg(7);
    for &n in LENGTHS {
        let (a, b) = (r.vec(n), r.vec(n));
        let (got, want) = (dot_f64(&a, &b), dot_scalar(&a, &b));
        assert!(
            close(got, want, &a, &b),
            "n={} got {} want {} ({})",
            n,
            got,
            want,
            simd_backend()
        );
        if n < 8 {
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "short vectors take the scalar loop (n={})",
                n
            );
        }
    }
}

#[test]
fn dot3_kernel_matches_scalar_on_all_lengths() {
    let mut r = Lcg(11);
    for &n in LENGTHS {
        let (a, b) = (r.vec(n), r.vec(n));
        let (g, w) = (dot3_f64(&a, &b), dot3_scalar(&a, &b));
        assert!(close(g.0, w.0, &a, &b), "ab n={}", n);
        assert!(close(g.1, w.1, &a, &a), "aa n={}", n);
        assert!(close(g.2, w.2, &b, &b), "bb n={}", n);
    }
}

#[test]
fn kernels_on_random_lengths_and_offsets() {
    // unaligned starts: slices beginning at every offset 0..4 of a longer buffer
    let mut r = Lcg(99);
    let (a, b) = (r.vec(3000), r.vec(3000));
    for off in 0..4 {
        for _ in 0..40 {
            let n = ((r.next() + 1.0) * 1400.0) as usize;
            let (x, y) = (&a[off..off + n], &b[off..off + n]);
            assert!(close(dot_f64(x, y), dot_scalar(x, y), x, y), "off={} n={}", off, n);
        }
    }
}

#[test]
fn kernels_exact_on_small_integers_and_handle_special_values() {
    // small whole numbers: every partial sum is exact, so any summation order gives the same bits
    let a: Vec<f64> = (0..1001).map(|i| ((i * 31) % 21) as f64 - 10.0 + 0.5).collect();
    let b: Vec<f64> = (0..1001).map(|i| ((i * 7) % 19) as f64 - 9.0 + 0.25).collect();
    assert_eq!(dot_f64(&a, &b), dot_scalar(&a, &b));
    // NaN and infinity propagate as in the scalar loop (the builtins reject them before this)
    let mut n = a.clone();
    n[500] = f64::NAN;
    assert!(dot_f64(&n, &b).is_nan());
    n[500] = f64::INFINITY;
    assert_eq!(dot_f64(&n, &b), dot_scalar(&n, &b));
    n[501] = f64::NEG_INFINITY;
    assert!(dot_f64(&n, &b).is_nan() || dot_f64(&n, &b) == dot_scalar(&n, &b));
    // zero vectors
    let z = vec![0.0; 100];
    assert_eq!(cosine(&z, &a[..100]), 0.0);
    assert_eq!(dot_f64(&z, &z), 0.0);
}

#[test]
fn top_k_partial_selection_matches_full_sort() {
    let mut r = Lcg(5);
    for &n in &[0usize, 1, 2, 9, 100, 1000] {
        // many ties (coarse values) so the index tie-break is exercised
        let scores: Vec<f64> = (0..n).map(|_| (r.next() * 4.0).round()).collect();
        let mut full: Vec<usize> = (0..n).collect();
        full.sort_by(|&x, &y| scores[y].partial_cmp(&scores[x]).unwrap().then(x.cmp(&y)));
        for &k in &[0usize, 1, 3, 10, n, n + 5] {
            let want: Vec<usize> = full.iter().copied().take(k).collect();
            assert_eq!(top_k_indices(&scores, k), want, "n={} k={}", n, k);
        }
    }
    assert_eq!(top_k_indices(&[1.0, f64::NAN, 2.0], 3), vec![2, 0]);
}

#[test]
fn builtins_end_to_end() {
    let out = run("println(dot([1, 2, 3], [4, 5, 6]))\nprintln(norm([3, 4]))\nprintln(cosine([1, 0], [1, 0]))\nprintln(top_k([0.1, 0.9, 0.5, 0.9], 3))\nprintln(top_k([5, 4], 0))\n");
    assert_eq!(out, "32\n5\n1\n[1, 3, 2]\n[]");
}

#[test]
fn builtins_use_full_f64_precision() {
    // before 2026-12 the inputs were rounded to f32: 0.1 * 0.1 printed 0.010000000298023226
    assert_eq!(run("println(dot([0.1], [0.1]))"), "0.010000000000000002");
    // top_k tells apart scores that are equal in f32
    assert_eq!(run("println(top_k([1.00000001, 1.00000002], 1))"), "[1]");
}

#[test]
fn builtins_errors_unchanged() {
    let src = r#"
fn t(f) {
  try {
    f()
  } catch e {
    println(e)
  }
}
t(fn() { return dot([1], [1, 2]) })
t(fn() { return dot([1, "x"], [1, 2]) })
t(fn() { return cosine([1, 2], 3) })
t(fn() { return norm([1, sqrt(-1)]) })
t(fn() { return top_k([1, 2], -1) })
t(fn() { return dot([1]) })
"#;
    let out = run(src);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 6, "{}", out);
    assert!(lines[0].contains("vectors differ in length (1 vs 2)"), "{}", out);
    assert!(
        lines[1].contains("vector elements must be numbers, got string"),
        "{}",
        out
    );
    assert!(lines[2].contains("cosine() expects an array of numbers"), "{}", out);
    assert!(lines[3].contains("norm(): vector contains NaN or infinity"), "{}", out);
    assert!(lines[4].contains("k must be a non-negative number"), "{}", out);
    assert!(lines[5].contains("dot(a, b) expects two arrays"), "{}", out);
}

#[test]
fn builtins_on_long_vectors_match_scalar_formula() {
    // 1000-element vectors of exact values: the printed results are exact
    let src = "a = []\nb = []\nfor i in range(1000) {\n  push(a, (i % 21) - 10 + 0.5)\n  push(b, (i % 19) - 9 + 0.25)\n}\nprintln(dot(a, b))\nprintln(dot(a, a))\nprintln(floor(norm(a) * 1000000))\nprintln(floor(cosine(a, b) * 1000000000))\n";
    let a: Vec<f64> = (0..1000).map(|i| (i % 21) as f64 - 10.0 + 0.5).collect();
    let b: Vec<f64> = (0..1000).map(|i| (i % 19) as f64 - 9.0 + 0.25).collect();
    let d = dot_scalar(&a, &b);
    let aa = dot_scalar(&a, &a);
    let cos = d / (aa.sqrt() * dot_scalar(&b, &b).sqrt());
    let fmt = |x: f64| {
        if x == x.trunc() {
            format!("{}", x as i64)
        } else {
            format!("{}", x)
        }
    };
    let want = format!(
        "{}\n{}\n{}\n{}",
        fmt(d),
        fmt(aa),
        (aa.sqrt() * 1e6).floor() as i64,
        (cos * 1e9).floor() as i64
    );
    assert_eq!(run(src), want);
}
