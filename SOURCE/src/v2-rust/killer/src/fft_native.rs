//! `fft`, `ifft`, `fft_mag`, `dominant_freq`: discrete Fourier transform builtins.
//!
//! * `fft(list)` / `ifft(list)`: the list holds numbers (real) or `[re, im]` pairs; the result is a list of
//!   `[re, im]` pairs. `ifft` divides by N, so `ifft(fft(x)) == x`.
//! * `fft_mag(list)`: the magnitudes of `fft(list)`.
//! * `dominant_freq(list, sample_rate)`: frequency (Hz) of the strongest bin in 1..=N/2 (DC excluded).
//!
//! Radix-2 for lengths that are a power of two, Bluestein (chirp-z through a power-of-two convolution) otherwise.

use crate::error::VmError;
use crate::value::{SharedArray, Value};
use std::f64::consts::PI;

const NAMES: &[&str] = &["fft", "ifft", "fft_mag", "dominant_freq"];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn err(name: &str, msg: impl std::fmt::Display) -> VmError {
    VmError::runtime_error(format!("{name}: {msg}"))
}

fn num(name: &str, v: &Value) -> Result<f64, VmError> {
    match v {
        Value::Number(n) => Ok(*n),
        _ => Err(err(name, "elements must be numbers or [re, im] pairs of numbers")),
    }
}

fn read(name: &str, v: &Value) -> Result<(Vec<f64>, Vec<f64>), VmError> {
    let Value::Array(arr) = v else {
        return Err(err(name, "the first argument must be a list"));
    };
    let items = arr.borrow();
    if items.is_empty() {
        return Err(err(name, "the list is empty"));
    }
    let (mut re, mut im) = (Vec::with_capacity(items.len()), Vec::with_capacity(items.len()));
    for it in items.iter() {
        match it {
            Value::Array(p) => {
                let p = p.borrow();
                if p.len() != 2 {
                    return Err(err(name, "a complex element must be a [re, im] pair"));
                }
                re.push(num(name, &p[0])?);
                im.push(num(name, &p[1])?);
            }
            other => {
                re.push(num(name, other)?);
                im.push(0.0);
            }
        }
    }
    Ok((re, im))
}

fn pairs(re: &[f64], im: &[f64]) -> Value {
    let out: Vec<Value> = re
        .iter()
        .zip(im)
        .map(|(r, i)| Value::Array(SharedArray::new(vec![Value::Number(*r), Value::Number(*i)])))
        .collect();
    Value::Array(SharedArray::new(out))
}

/// In-place iterative radix-2 transform; `re.len()` must be a power of two. `inverse` flips the sign (no scaling).
fn radix2(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    if n <= 1 {
        return;
    }
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    // Twiddles computed directly per index (not by repeated multiplication) for accuracy.
    let tw: Vec<(f64, f64)> = (0..n / 2)
        .map(|k| {
            let a = sign * 2.0 * PI * k as f64 / n as f64;
            (a.cos(), a.sin())
        })
        .collect();
    let mut len = 2;
    while len <= n {
        let step = n / len;
        let half = len / 2;
        let mut start = 0;
        while start < n {
            for k in 0..half {
                let (wr, wi) = tw[k * step];
                let (a, b) = (start + k, start + k + half);
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
            start += len;
        }
        len <<= 1;
    }
}

/// Forward or (unscaled) inverse DFT of any length.
fn transform(re: &mut Vec<f64>, im: &mut Vec<f64>, inverse: bool) {
    let n = re.len();
    if n.is_power_of_two() {
        radix2(re, im, inverse);
        return;
    }
    // Bluestein: X[k] = w[k] * sum_n (x[n] w[n]) * conj(w[k-n]), w[k] = exp(sign*i*pi*k^2/N).
    let sign = if inverse { 1.0 } else { -1.0 };
    let m = (2 * n - 1).next_power_of_two();
    let chirp: Vec<(f64, f64)> = (0..n)
        .map(|k| {
            // k^2 mod 2N keeps the angle small and exact for large k.
            let kk = ((k as u128 * k as u128) % (2 * n as u128)) as f64;
            let a = sign * PI * kk / n as f64;
            (a.cos(), a.sin())
        })
        .collect();
    let (mut ar, mut ai) = (vec![0.0; m], vec![0.0; m]);
    for k in 0..n {
        let (cr, ci) = chirp[k];
        ar[k] = re[k] * cr - im[k] * ci;
        ai[k] = re[k] * ci + im[k] * cr;
    }
    let (mut br, mut bi) = (vec![0.0; m], vec![0.0; m]);
    br[0] = chirp[0].0;
    bi[0] = -chirp[0].1;
    for k in 1..n {
        let (cr, ci) = (chirp[k].0, -chirp[k].1);
        br[k] = cr;
        bi[k] = ci;
        br[m - k] = cr;
        bi[m - k] = ci;
    }
    radix2(&mut ar, &mut ai, false);
    radix2(&mut br, &mut bi, false);
    for i in 0..m {
        let (r, s) = (ar[i] * br[i] - ai[i] * bi[i], ar[i] * bi[i] + ai[i] * br[i]);
        ar[i] = r;
        ai[i] = s;
    }
    radix2(&mut ar, &mut ai, true);
    let inv_m = 1.0 / m as f64;
    for k in 0..n {
        let (cr, ci) = chirp[k];
        let (xr, xi) = (ar[k] * inv_m, ai[k] * inv_m);
        re[k] = xr * cr - xi * ci;
        im[k] = xr * ci + xi * cr;
    }
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    let want = if name == "dominant_freq" { 2 } else { 1 };
    if args.len() != want {
        return Err(err(name, format!("expects {want} argument(s)")));
    }
    let (mut re, mut im) = read(name, &args[0])?;
    let n = re.len();
    transform(&mut re, &mut im, name == "ifft");
    match name {
        "fft" => Ok(pairs(&re, &im)),
        "ifft" => {
            let s = 1.0 / n as f64;
            re.iter_mut().for_each(|x| *x *= s);
            im.iter_mut().for_each(|x| *x *= s);
            Ok(pairs(&re, &im))
        }
        "fft_mag" => {
            let out: Vec<Value> = re.iter().zip(&im).map(|(r, i)| Value::Number(r.hypot(*i))).collect();
            Ok(Value::Array(SharedArray::new(out)))
        }
        _ => {
            let rate = num(name, &args[1])?;
            if n < 2 {
                return Err(err(name, "needs at least 2 samples"));
            }
            let (mut best, mut best_mag) = (1usize, -1.0f64);
            for k in 1..=n / 2 {
                let m = re[k].hypot(im[k]);
                if m > best_mag {
                    best = k;
                    best_mag = m;
                }
            }
            Ok(Value::Number(best as f64 * rate / n as f64))
        }
    }
}
