//! Killer's GGUF dequantizers (src/inference/quant.rs) against reference data from ggml's own
//! Python package (gguf-py `gguf.quants`), written by scripts/quant_reference.py.
//!
//! Opt-in: runs only when `KILLER_QUANT_REF_DIR` names a directory with a `manifest.tsv` (see the
//! script); otherwise it prints `skipped:` and passes. The killer-integration workflow fills the
//! directory with random blocks of every supported type and with the smallest tensors of real
//! GGUF models from Hugging Face. `KILLER_QUANT_REF_EXPECT` (comma list of type names) makes a
//! type that has no reference data a failure.
//!
//! A value passes when it is bit-identical or within 1e-6 (relative above 1.0); NaN matches NaN.
//! A reference NaN/Inf also matches Killer's 0.0: `quant::f16_to_f32` maps f16 NaN/Inf to 0.0 on purpose.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use killer_native::inference::gguf::{GgmlType, GgufFile};
use killer_native::inference::quant;

/// The ggml type name of a Killer type (the GGUF type ids are mapped in `GgmlType::from_u32`).
fn ggml_name(t: GgmlType) -> &'static str {
    match t {
        GgmlType::F32 => "F32",
        GgmlType::F16 => "F16",
        GgmlType::BF16 => "BF16",
        GgmlType::Q4_0 => "Q4_0",
        GgmlType::Q4_1 => "Q4_1",
        GgmlType::Q5_0 => "Q5_0",
        GgmlType::Q5_1 => "Q5_1",
        GgmlType::Q8_0 => "Q8_0",
        GgmlType::Q2K => "Q2_K",
        GgmlType::Q3KS | GgmlType::Q3KM | GgmlType::Q3KL => "Q3_K",
        GgmlType::Q4KS | GgmlType::Q4KM => "Q4_K",
        GgmlType::Q5KS | GgmlType::Q5KM => "Q5_K",
        GgmlType::Q6K => "Q6_K",
        GgmlType::Q8K => "Q8_K",
        GgmlType::IQ4NL => "IQ4_NL",
        GgmlType::IQ4XS => "IQ4_XS",
        GgmlType::TQ2_0 => "TQ2_0",
        _ => "other",
    }
}

/// Killer's dequantizer for raw blocks of `t`.
fn dequant(t: GgmlType, data: &[u8], n: usize) -> Option<Vec<f32>> {
    Some(match ggml_name(t) {
        "F32" => data
            .as_chunks::<4>()
            .0
            .iter()
            .take(n)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect(),
        "F16" => data
            .as_chunks::<2>()
            .0
            .iter()
            .take(n)
            .map(|b| quant::f16_to_f32(u16::from_le_bytes([b[0], b[1]])))
            .collect(),
        "BF16" => quant::dequant_bf16(data, n),
        "Q4_0" => quant::dequant_q4_0(data, n),
        "Q4_1" => quant::dequant_q4_1(data, n),
        "Q5_0" => quant::dequant_q5_0(data, n),
        "Q5_1" => quant::dequant_q5_1(data, n),
        "Q8_0" => quant::dequant_q8_0(data, n),
        "Q2_K" => quant::dequant_q2_k(data, n),
        "Q3_K" => quant::dequant_q3_k(data, n),
        "Q4_K" => quant::dequant_q4_k(data, n),
        "Q5_K" => quant::dequant_q5_k(data, n),
        "Q6_K" => quant::dequant_q6_k(data, n),
        "Q8_K" => quant::dequant_q8_k(data, n),
        "IQ4_NL" => quant::dequant_iq4_nl(data, n),
        "IQ4_XS" => quant::dequant_iq4_xs(data, n),
        "TQ2_0" => quant::dequant_tq2_0(data, n),
        _ => return None,
    })
}

fn read_f32(path: &Path) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {}", path.display(), e));
    b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// `Err(description)` on the first mismatch; `Ok(bit-identical count)` otherwise.
// `!(diff <= tol)` on purpose: a NaN difference must count as a mismatch.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn compare(got: &[f32], want: &[f32]) -> Result<usize, String> {
    if got.len() != want.len() {
        return Err(format!("{} values, reference has {}", got.len(), want.len()));
    }
    let mut exact = 0;
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        if g.to_bits() == w.to_bits() || (g.is_nan() && w.is_nan()) {
            exact += 1;
        } else if !w.is_finite() && *g == 0.0 {
            // by design: quant::f16_to_f32 maps an f16 NaN/Inf (exponent 31) to 0.0 so one bad value cannot
            // poison every matrix product downstream; ggml keeps the NaN/Inf. Random F16 data hits this.
            exact += 1;
        } else if !((g - w).abs() <= 1e-6 * w.abs().max(1.0)) {
            return Err(format!(
                "element {} (block {}): killer {:e} reference {:e}",
                i,
                i / 256,
                g,
                w
            ));
        }
    }
    Ok(exact)
}

#[derive(Default)]
struct Tally {
    pass: usize,
    fail: usize,
    values: usize,
    exact: usize,
}

#[test]
fn dequantizers_match_the_ggml_reference() {
    let Some(dir) = std::env::var_os("KILLER_QUANT_REF_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        println!("skipped: KILLER_QUANT_REF_DIR is not set (see scripts/quant_reference.py)");
        return;
    };
    let manifest = std::fs::read_to_string(dir.join("manifest.tsv"))
        .unwrap_or_else(|e| panic!("{}/manifest.tsv: {}", dir.display(), e));
    let mut tally: BTreeMap<String, Tally> = BTreeMap::new();
    let mut failures = Vec::new();
    let mut skips = Vec::new();
    for line in manifest.lines().filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split('\t').collect();
        if f[0] == "skip" {
            skips.push(format!("{}: {}", f[1], f.get(2).unwrap_or(&"")));
            continue;
        }
        let (kind, name, id, block, size, n): (&str, &str, u32, usize, usize, usize) = (
            f[0],
            f[1],
            f[2].parse().unwrap(),
            f[3].parse().unwrap(),
            f[4].parse().unwrap(),
            f[5].parse().unwrap(),
        );
        let what = if kind == "tensor" {
            format!(
                "{} {} in {}",
                name,
                f[7],
                Path::new(f[6])
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default()
            )
        } else {
            format!("{} {}", name, f[6])
        };
        let result = (|| -> Result<usize, String> {
            let t = GgmlType::from_u32(id).ok_or_else(|| format!("type id {} is unknown to GgmlType::from_u32", id))?;
            if ggml_name(t) != name {
                return Err(format!("type id {} maps to {:?}, ggml calls it {}", id, t, name));
            }
            if (t.elements_per_block(), t.bytes_per_block()) != (block, size) {
                return Err(format!(
                    "block of {} elements / {} bytes, ggml has {} / {}",
                    t.elements_per_block(),
                    t.bytes_per_block(),
                    block,
                    size
                ));
            }
            let (got, reference) = if kind == "tensor" {
                let file = GgufFile::open(f[6])?;
                let info = file.tensors.get(f[7]).ok_or_else(|| format!("no tensor {}", f[7]))?;
                if info.dtype != t {
                    return Err(format!("the loader reads it as {:?}", info.dtype));
                }
                // the reference covers the first `n` elements (whole blocks)
                let mut all = file.load_tensor_f32(f[7])?;
                all.truncate(n);
                (all, dir.join(f[8]))
            } else {
                let raw = std::fs::read(dir.join(f[6])).map_err(|e| e.to_string())?;
                (dequant(t, &raw, n).ok_or("no dequantizer")?, dir.join(f[7]))
            };
            compare(&got, &read_f32(&reference))
        })();
        let e = tally.entry(name.to_string()).or_default();
        match result {
            Ok(exact) => {
                e.pass += 1;
                e.values += n;
                e.exact += exact;
                println!("ok    {}: {} values, {} bit-identical", what, n, exact);
            }
            Err(why) => {
                e.fail += 1;
                println!("FAIL  {}: {}", what, why);
                failures.push(format!("{}: {}", what, why));
            }
        }
    }
    println!("\nper type:");
    for (name, t) in &tally {
        println!(
            "{} {:7} {} checks passed, {} failed; {} values, {} bit-identical",
            if t.fail == 0 { "PASS" } else { "FAIL" },
            name,
            t.pass,
            t.fail,
            t.values,
            t.exact
        );
    }
    for s in &skips {
        println!("skip {}", s);
    }
    let expect = std::env::var("KILLER_QUANT_REF_EXPECT").unwrap_or_default();
    let missing: Vec<&str> = expect
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty() && !tally.contains_key(*n))
        .collect();
    assert!(!tally.is_empty(), "the manifest has no checks");
    assert!(
        missing.is_empty(),
        "no reference data for {:?} (KILLER_QUANT_REF_EXPECT)",
        missing
    );
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
