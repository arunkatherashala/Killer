//! Image tracing builtins: image file -> gray pixels -> contours -> one ordered path.
//!
//! * `image_read(path)` -> `[w, h, pixels]` (luminance 0..255, row-major). PGM/PPM (P1..P6), BMP (8/24/32 bit),
//!   PNG (8/16 bit, gray, RGB, RGBA, gray+alpha, palette, non-interlaced).
//! * `otsu_threshold(pixels)` -> number t; "dark" means value < t.
//! * `trace_contours(pixels, w, h, threshold[, min_len[, invert]])` -> list of closed contours (`[x, y]` lists,
//!   first point repeated at the end). Marching squares with linear interpolation. threshold < 0 means Otsu.
//! * `simplify_path(points, tol)` -> Douglas-Peucker (closed input stays closed).
//! * `join_contours(contours)` -> one list of `[x, y, up]`; `up` = 1 when the segment ending there is pen-up.
//! * `resample_path(points, n)` -> `n` points of `[x, y, up]` at uniform arc length over the closed path.
//! * `path_length(points)` -> length of the open polyline. `top_indices(values, n)` -> indices of the n largest.

use crate::error::VmError;
use crate::value::{SharedArray, Value};
use std::collections::HashMap;

const NAMES: &[&str] = &[
    "image_read",
    "otsu_threshold",
    "trace_contours",
    "simplify_path",
    "join_contours",
    "resample_path",
    "path_length",
    "top_indices",
];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn err(name: &str, msg: impl std::fmt::Display) -> VmError {
    VmError::runtime_error(format!("{name}: {msg}"))
}

fn arr(v: Vec<Value>) -> Value {
    Value::Array(SharedArray::new(v))
}

fn num_arg(name: &str, args: &[Value], i: usize) -> Result<f64, VmError> {
    match args.get(i) {
        Some(Value::Number(n)) => Ok(*n),
        _ => Err(err(name, format!("argument {} must be a number", i + 1))),
    }
}

fn opt_num(name: &str, args: &[Value], i: usize, default: f64) -> Result<f64, VmError> {
    match args.get(i) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(if *b { 1.0 } else { 0.0 }),
        Some(Value::Number(n)) => Ok(*n),
        _ => Err(err(name, format!("argument {} must be a number", i + 1))),
    }
}

fn numbers(name: &str, v: &Value) -> Result<Vec<f64>, VmError> {
    let Value::Array(a) = v else {
        return Err(err(name, "expected a list of numbers"));
    };
    a.borrow()
        .iter()
        .map(|x| match x {
            Value::Number(n) => Ok(*n),
            _ => Err(err(name, "list elements must be numbers")),
        })
        .collect()
}

/// Point lists: `[x, y]` or `[x, y, up]` elements.
fn points(name: &str, v: &Value) -> Result<Vec<[f64; 3]>, VmError> {
    let Value::Array(a) = v else {
        return Err(err(name, "expected a list of [x, y] points"));
    };
    let mut out = Vec::new();
    for p in a.borrow().iter() {
        let Value::Array(p) = p else {
            return Err(err(name, "points must be [x, y] lists"));
        };
        let p = p.borrow();
        if p.len() < 2 {
            return Err(err(name, "points must be [x, y] lists"));
        }
        let g = |i: usize| match p.get(i) {
            Some(Value::Number(n)) => Ok(*n),
            None => Ok(0.0),
            _ => Err(err(name, "point coordinates must be numbers")),
        };
        out.push([g(0)?, g(1)?, g(2)?]);
    }
    Ok(out)
}

fn pts_value(p: &[[f64; 3]], flag: bool) -> Value {
    arr(p
        .iter()
        .map(|q| {
            let mut v = vec![Value::Number(q[0]), Value::Number(q[1])];
            if flag {
                v.push(Value::Number(q[2]));
            }
            arr(v)
        })
        .collect())
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "image_read" => {
            crate::security::require_file_read()?;
            let Some(Value::Str(p)) = args.first() else {
                return Err(err(name, "image_read(path)"));
            };
            let path = p.clone().into_string();
            let bytes = std::fs::read(&path).map_err(|e| err(name, format!("{path}: {e}")))?;
            let img = decode(&bytes).map_err(|e| err(name, e))?;
            Ok(arr(vec![
                Value::Number(img.w as f64),
                Value::Number(img.h as f64),
                arr(img.gray.into_iter().map(Value::Number).collect()),
            ]))
        }
        "otsu_threshold" => {
            let g = numbers(name, args.first().ok_or_else(|| err(name, "otsu_threshold(pixels)"))?)?;
            Ok(Value::Number(otsu(&g)))
        }
        "trace_contours" => {
            if args.len() < 4 {
                return Err(err(
                    name,
                    "trace_contours(pixels, w, h, threshold[, min_len[, invert]])",
                ));
            }
            let g = numbers(name, &args[0])?;
            let w = num_arg(name, args, 1)? as usize;
            let h = num_arg(name, args, 2)? as usize;
            if w == 0 || h == 0 || g.len() != w * h {
                return Err(err(name, "pixels length must equal w*h"));
            }
            let mut thr = num_arg(name, args, 3)?;
            if thr < 0.0 {
                thr = otsu(&g);
            }
            let min_len = opt_num(name, args, 4, 0.0)?;
            let invert = opt_num(name, args, 5, 0.0)? != 0.0;
            let cs = trace(&g, w, h, thr, invert);
            let out: Vec<Value> = cs
                .iter()
                .filter(|c| length(c, false) >= min_len)
                .map(|c| pts_value(c, false))
                .collect();
            Ok(arr(out))
        }
        "simplify_path" => {
            if args.len() != 2 {
                return Err(err(name, "simplify_path(points, tol)"));
            }
            let p = points(name, &args[0])?;
            let tol = num_arg(name, args, 1)?;
            Ok(pts_value(&simplify(&p, tol), false))
        }
        "join_contours" => {
            let Some(Value::Array(a)) = args.first() else {
                return Err(err(name, "join_contours(contours)"));
            };
            let mut cs = Vec::new();
            for c in a.borrow().iter() {
                let p = points(name, c)?;
                if p.len() >= 2 {
                    cs.push(p);
                }
            }
            Ok(pts_value(&join(cs), true))
        }
        "resample_path" => {
            if args.len() != 2 {
                return Err(err(name, "resample_path(points, n)"));
            }
            let p = points(name, &args[0])?;
            let n = num_arg(name, args, 1)? as usize;
            if n == 0 || p.is_empty() {
                return Err(err(name, "need at least one point and n >= 1"));
            }
            resample(&p, n)
                .map(|r| pts_value(&r, true))
                .ok_or_else(|| err(name, "path has zero length"))
        }
        "path_length" => {
            let p = points(name, args.first().ok_or_else(|| err(name, "path_length(points)"))?)?;
            Ok(Value::Number(length(&p, false)))
        }
        _ => {
            // top_indices
            if args.len() != 2 {
                return Err(err(name, "top_indices(values, n)"));
            }
            let v = numbers(name, &args[0])?;
            let n = (num_arg(name, args, 1)?.max(0.0) as usize).min(v.len());
            let mut idx: Vec<usize> = (0..v.len()).collect();
            idx.sort_by(|a, b| v[*b].partial_cmp(&v[*a]).unwrap_or(std::cmp::Ordering::Equal));
            Ok(arr(idx.into_iter().take(n).map(|i| Value::Number(i as f64)).collect()))
        }
    }
}

// ---------------------------------------------------------------- image decoding

struct Image {
    w: usize,
    h: usize,
    gray: Vec<f64>,
}

fn luma(r: f64, g: f64, b: f64) -> f64 {
    0.299 * r + 0.587 * g + 0.114 * b
}

fn decode(b: &[u8]) -> Result<Image, String> {
    if b.len() >= 2 && b[0] == b'P' && (b'1'..=b'6').contains(&b[1]) {
        decode_pnm(b)
    } else if b.len() >= 2 && &b[..2] == b"BM" {
        decode_bmp(b)
    } else if b.len() >= 8 && b[..8] == [0x89, b'P', b'N', b'G', 13, 10, 0x1a, 10] {
        decode_png(b)
    } else {
        Err("unsupported image format (PGM/PPM, BMP and PNG are supported)".into())
    }
}

fn pnm_token(b: &[u8], pos: &mut usize) -> Option<String> {
    loop {
        while *pos < b.len() && b[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos < b.len() && b[*pos] == b'#' {
            while *pos < b.len() && b[*pos] != b'\n' {
                *pos += 1;
            }
        } else {
            break;
        }
    }
    let s = *pos;
    while *pos < b.len() && !b[*pos].is_ascii_whitespace() {
        *pos += 1;
    }
    if s == *pos {
        None
    } else {
        Some(String::from_utf8_lossy(&b[s..*pos]).into_owned())
    }
}

fn decode_pnm(b: &[u8]) -> Result<Image, String> {
    let kind = b[1] - b'0';
    let mut pos = 2usize;
    let bad = || "bad PNM header".to_string();
    let w: usize = pnm_token(b, &mut pos).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let h: usize = pnm_token(b, &mut pos).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let maxval: f64 = if kind == 1 || kind == 4 {
        1.0
    } else {
        pnm_token(b, &mut pos).and_then(|s| s.parse().ok()).ok_or_else(bad)?
    };
    if w == 0 || h == 0 || w.checked_mul(h).is_none_or(|n| n > 1 << 26) || !(1.0..=65535.0).contains(&maxval) {
        return Err("bad PNM dimensions".into());
    }
    let chan = if kind == 3 || kind == 6 { 3 } else { 1 };
    let count = w * h * chan;
    let scale = 255.0 / maxval;
    let mut vals: Vec<f64> = Vec::with_capacity(count);
    match kind {
        1..=3 => {
            for _ in 0..count {
                let v: f64 = pnm_token(b, &mut pos)
                    .and_then(|s| s.parse().ok())
                    .ok_or("PNM data too short")?;
                vals.push(if kind == 1 {
                    if v == 0.0 {
                        255.0
                    } else {
                        0.0
                    }
                } else {
                    v * scale
                });
            }
        }
        4 => {
            pos += 1; // single whitespace after the header
            let stride = w.div_ceil(8);
            if b.len() < pos + stride * h {
                return Err("PNM data too short".into());
            }
            for y in 0..h {
                for x in 0..w {
                    let bit = (b[pos + y * stride + x / 8] >> (7 - x % 8)) & 1;
                    vals.push(if bit == 0 { 255.0 } else { 0.0 });
                }
            }
        }
        _ => {
            pos += 1;
            let bps = if maxval > 255.0 { 2 } else { 1 };
            if b.len() < pos + count * bps {
                return Err("PNM data too short".into());
            }
            for i in 0..count {
                let v = if bps == 2 {
                    (((b[pos + 2 * i] as u32) << 8) | b[pos + 2 * i + 1] as u32) as f64
                } else {
                    b[pos + i] as f64
                };
                vals.push(v * scale);
            }
        }
    }
    let gray = if chan == 3 {
        vals.chunks(3).map(|c| luma(c[0], c[1], c[2])).collect()
    } else {
        vals
    };
    Ok(Image { w, h, gray })
}

fn le16(b: &[u8], i: usize) -> Result<usize, String> {
    b.get(i..i + 2)
        .map(|s| s[0] as usize | ((s[1] as usize) << 8))
        .ok_or_else(|| "truncated file".to_string())
}
fn le32(b: &[u8], i: usize) -> Result<u32, String> {
    b.get(i..i + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(|| "truncated file".to_string())
}

fn decode_bmp(b: &[u8]) -> Result<Image, String> {
    let off = le32(b, 10)? as usize;
    let dib = le32(b, 14)? as usize;
    if dib < 40 {
        return Err("unsupported BMP header".into());
    }
    let w = le32(b, 18)? as i32;
    let hh = le32(b, 22)? as i32;
    let bpp = le16(b, 28)?;
    let comp = le32(b, 30)?;
    if w <= 0 || hh == 0 || !(comp == 0 || (comp == 3 && bpp == 32)) || !matches!(bpp, 8 | 24 | 32) {
        return Err("unsupported BMP (need uncompressed 8, 24 or 32 bit)".into());
    }
    let (w, top_down, h) = (w as usize, hh < 0, hh.unsigned_abs() as usize);
    if w.checked_mul(h).is_none_or(|n| n > 1 << 26) {
        return Err("BMP too large".into());
    }
    let stride = (w * bpp).div_ceil(32) * 4;
    if b.len() < off + stride * h {
        return Err("truncated BMP".into());
    }
    let mut pal = Vec::new();
    if bpp == 8 {
        let mut n = le32(b, 46)? as usize;
        if n == 0 || n > 256 {
            n = 256;
        }
        for i in 0..n {
            let q = b
                .get(14 + dib + 4 * i..14 + dib + 4 * i + 4)
                .ok_or("truncated BMP palette")?;
            pal.push(luma(q[2] as f64, q[1] as f64, q[0] as f64));
        }
    }
    let mut gray = Vec::with_capacity(w * h);
    for y in 0..h {
        let row = if top_down { y } else { h - 1 - y };
        let base = off + row * stride;
        for x in 0..w {
            gray.push(match bpp {
                8 => *pal.get(b[base + x] as usize).unwrap_or(&0.0),
                24 => {
                    let q = &b[base + 3 * x..];
                    luma(q[2] as f64, q[1] as f64, q[0] as f64)
                }
                _ => {
                    // 32 bit: the fourth byte is alpha only for BI_BITFIELDS; plain BI_RGB writers leave it 0
                    let q = &b[base + 4 * x..];
                    let a = if comp == 3 { q[3] as f64 / 255.0 } else { 1.0 };
                    luma(q[2] as f64, q[1] as f64, q[0] as f64) * a + 255.0 * (1.0 - a)
                }
            });
        }
    }
    Ok(Image { w, h, gray })
}

fn be32(b: &[u8], i: usize) -> usize {
    u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

fn decode_png(b: &[u8]) -> Result<Image, String> {
    let mut pos = 8;
    let (mut w, mut h, mut depth, mut ctype, mut interlace) = (0usize, 0usize, 0u8, 0u8, 0u8);
    let mut pal: Vec<[f64; 3]> = Vec::new();
    let mut idat = Vec::new();
    while pos + 12 <= b.len() {
        let len = be32(b, pos);
        let kind = &b[pos + 4..pos + 8];
        let data = b.get(pos + 8..pos + 8 + len).ok_or("truncated PNG")?;
        match kind {
            b"IHDR" if len >= 13 => {
                w = be32(data, 0);
                h = be32(data, 4);
                depth = data[8];
                ctype = data[9];
                interlace = data[12];
            }
            b"PLTE" => {
                pal = data
                    .chunks(3)
                    .filter(|c| c.len() == 3)
                    .map(|c| [c[0] as f64, c[1] as f64, c[2] as f64])
                    .collect()
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    if w == 0 || h == 0 || w.checked_mul(h).is_none_or(|n| n > 1 << 25) {
        return Err("bad PNG dimensions".into());
    }
    if interlace != 0 || !(depth == 8 || depth == 16) {
        return Err("unsupported PNG (need 8 or 16 bit, non-interlaced)".into());
    }
    let chan = match ctype {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err("bad PNG colour type".into()),
    };
    let bps = (depth / 8) as usize;
    let bpp = chan * bps;
    let stride = w * bpp;
    let raw = crate::inflate::zlib_decompress(&idat, h * (stride + 1) + 16)?;
    if raw.len() < h * (stride + 1) {
        return Err("PNG data too short".into());
    }
    let mut img = vec![0u8; h * stride];
    for y in 0..h {
        let f = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for i in 0..stride {
            let a = if i >= bpp { img[y * stride + i - bpp] as i32 } else { 0 };
            let up = if y > 0 { img[(y - 1) * stride + i] as i32 } else { 0 };
            let c = if y > 0 && i >= bpp {
                img[(y - 1) * stride + i - bpp] as i32
            } else {
                0
            };
            let pred = match f {
                0 => 0,
                1 => a,
                2 => up,
                3 => (a + up) / 2,
                4 => {
                    let p = a + up - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - up).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        up
                    } else {
                        c
                    }
                }
                _ => return Err("bad PNG filter".into()),
            };
            img[y * stride + i] = (line[i] as i32 + pred) as u8;
        }
    }
    let s = |y: usize, x: usize, c: usize| img[y * stride + x * bpp + c * bps] as f64;
    let mut gray = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            gray.push(match ctype {
                0 => s(y, x, 0),
                2 => luma(s(y, x, 0), s(y, x, 1), s(y, x, 2)),
                3 => {
                    let p = pal.get(s(y, x, 0) as usize).ok_or("bad PNG palette index")?;
                    luma(p[0], p[1], p[2])
                }
                4 => {
                    let a = s(y, x, 1) / 255.0;
                    s(y, x, 0) * a + 255.0 * (1.0 - a)
                }
                _ => {
                    let a = s(y, x, 3) / 255.0;
                    luma(s(y, x, 0), s(y, x, 1), s(y, x, 2)) * a + 255.0 * (1.0 - a)
                }
            });
        }
    }
    Ok(Image { w, h, gray })
}

// ---------------------------------------------------------------- threshold and contours

fn otsu(g: &[f64]) -> f64 {
    let mut hist = [0f64; 256];
    for v in g {
        hist[v.round().clamp(0.0, 255.0) as usize] += 1.0;
    }
    let total: f64 = hist.iter().sum();
    let sum_all: f64 = hist.iter().enumerate().map(|(i, c)| i as f64 * c).sum();
    let (mut w0, mut s0) = (0.0, 0.0);
    let (mut best, mut first, mut last) = (-1.0, 0usize, 0usize);
    for (t, c) in hist.iter().enumerate() {
        w0 += c;
        s0 += t as f64 * c;
        let w1 = total - w0;
        if w0 == 0.0 || w1 == 0.0 {
            continue;
        }
        let (m0, m1) = (s0 / w0, (sum_all - s0) / w1);
        let var = w0 * w1 * (m0 - m1) * (m0 - m1);
        if var > best * (1.0 + 1e-12) {
            best = var;
            first = t;
            last = t;
        } else if (var - best).abs() <= best * 1e-12 {
            last = t;
        }
    }
    (first + last) as f64 / 2.0 + 0.5
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn length(p: &[[f64; 3]], close: bool) -> f64 {
    let mut l: f64 = p.windows(2).map(|w| dist(w[0], w[1])).sum();
    if close && p.len() > 1 {
        l += dist(p[p.len() - 1], p[0]);
    }
    l
}

type Edge = (u64, (usize, usize), (usize, usize), bool);

/// Marching squares on a padded grid (outside the image counts as background); saddles are resolved with the
/// cell-centre average. Returns closed contours in pixel coordinates (pixel centres at integers).
fn trace(g: &[f64], w: usize, h: usize, thr: f64, invert: bool) -> Vec<Vec<[f64; 3]>> {
    let (pw, ph) = (w + 2, h + 2);
    // d < 0 means inside; None = padding (always outside)
    let d = |x: usize, y: usize| -> Option<f64> {
        if x == 0 || y == 0 || x > w || y > h {
            return None;
        }
        let v = g[(y - 1) * w + (x - 1)];
        Some(if invert { thr - v } else { v - thr })
    };
    let inside = |x: usize, y: usize| d(x, y).is_some_and(|v| v < 0.0);
    let hkey = |x: usize, y: usize| ((y * pw + x) * 2) as u64;
    let vkey = |x: usize, y: usize| ((y * pw + x) * 2 + 1) as u64;
    let mut adj: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut pt: HashMap<u64, [f64; 3]> = HashMap::new();
    for y in 0..ph - 1 {
        for x in 0..pw - 1 {
            let (tl, tr, br, bl) = (inside(x, y), inside(x + 1, y), inside(x + 1, y + 1), inside(x, y + 1));
            if tl == tr && tr == br && br == bl {
                continue;
            }
            let top: Edge = (hkey(x, y), (x, y), (x + 1, y), tl != tr);
            let right: Edge = (vkey(x + 1, y), (x + 1, y), (x + 1, y + 1), tr != br);
            let bottom: Edge = (hkey(x, y + 1), (x, y + 1), (x + 1, y + 1), bl != br);
            let left: Edge = (vkey(x, y), (x, y), (x, y + 1), tl != bl);
            let es = [top, right, bottom, left];
            let cut: Vec<&Edge> = es.iter().filter(|e| e.3).collect();
            for e in &cut {
                pt.entry(e.0).or_insert_with(|| {
                    let (a, b) = (e.1, e.2);
                    let t = match (d(a.0, a.1), d(b.0, b.1)) {
                        (Some(da), Some(db)) if (da - db).abs() > 0.0 => (da / (da - db)).clamp(0.0, 1.0),
                        _ => 0.5,
                    };
                    [
                        (a.0 as f64 + t * (b.0 as f64 - a.0 as f64)) - 1.0,
                        (a.1 as f64 + t * (b.1 as f64 - a.1 as f64)) - 1.0,
                        0.0,
                    ]
                });
            }
            let mut pairs: Vec<(u64, u64)> = Vec::new();
            if cut.len() == 2 {
                pairs.push((cut[0].0, cut[1].0));
            } else if cut.len() == 4 {
                let sum: f64 = [(x, y), (x + 1, y), (x + 1, y + 1), (x, y + 1)]
                    .iter()
                    .map(|&(a, b)| d(a, b).unwrap_or(1.0))
                    .sum();
                let centre_in = sum / 4.0 < 0.0;
                // tl and br inside: an inside centre joins them, so the tr and bl corners are cut off
                let cut_tr_bl = if tl { centre_in } else { !centre_in };
                if cut_tr_bl {
                    pairs.push((top.0, right.0));
                    pairs.push((bottom.0, left.0));
                } else {
                    pairs.push((top.0, left.0));
                    pairs.push((bottom.0, right.0));
                }
            }
            for (a, b) in pairs {
                adj.entry(a).or_default().push(b);
                adj.entry(b).or_default().push(a);
            }
        }
    }
    let mut seen: HashMap<u64, bool> = HashMap::new();
    let mut keys: Vec<u64> = adj.keys().copied().collect();
    keys.sort_unstable();
    let mut out = Vec::new();
    for &start in &keys {
        if seen.contains_key(&start) {
            continue;
        }
        let mut loop_pts = Vec::new();
        let (mut prev, mut cur) = (u64::MAX, start);
        loop {
            seen.insert(cur, true);
            loop_pts.push(pt[&cur]);
            let nb = &adj[&cur];
            if nb.len() != 2 {
                break;
            }
            let next = if nb[0] != prev { nb[0] } else { nb[1] };
            if next == start || seen.contains_key(&next) {
                break;
            }
            prev = cur;
            cur = next;
        }
        if loop_pts.len() >= 3 {
            loop_pts.push(loop_pts[0]);
            out.push(loop_pts);
        }
    }
    out
}

// ---------------------------------------------------------------- path operations

fn simplify(p: &[[f64; 3]], tol: f64) -> Vec<[f64; 3]> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let closed = dist(p[0], p[p.len() - 1]) < 1e-12;
    if closed {
        let far = (1..p.len() - 1)
            .max_by(|a, b| {
                dist(p[*a], p[0])
                    .partial_cmp(&dist(p[*b], p[0]))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(1);
        let mut a = dp(&p[..=far], tol);
        let b = dp(&p[far..], tol);
        a.extend_from_slice(&b[1..]);
        a
    } else {
        dp(p, tol)
    }
}

fn seg_dist(p: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 {
        return dist(p, a);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
    (p[0] - (a[0] + t * dx)).hypot(p[1] - (a[1] + t * dy))
}

fn dp(p: &[[f64; 3]], tol: f64) -> Vec<[f64; 3]> {
    let n = p.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        let (mut worst, mut wi) = (0.0, 0usize);
        for i in a + 1..b {
            let dd = seg_dist(p[i], p[a], p[b]);
            if dd > worst {
                worst = dd;
                wi = i;
            }
        }
        if worst > tol {
            keep[wi] = true;
            stack.push((a, wi));
            stack.push((wi, b));
        }
    }
    p.iter().zip(keep).filter(|(_, k)| *k).map(|(q, _)| *q).collect()
}

/// One ordered path: biggest contour first, then nearest-vertex greedy; each contour is entered at its vertex
/// closest to the pen and the jump to it is a pen-up segment.
fn join(mut cs: Vec<Vec<[f64; 3]>>) -> Vec<[f64; 3]> {
    for c in cs.iter_mut() {
        if c.len() > 1 && dist(c[0], c[c.len() - 1]) < 1e-12 {
            c.pop(); // work on the open vertex ring
        }
    }
    cs.retain(|c| !c.is_empty());
    let mut out: Vec<[f64; 3]> = Vec::new();
    if cs.is_empty() {
        return out;
    }
    let big = (0..cs.len())
        .max_by(|a, b| {
            length(&cs[*a], true)
                .partial_cmp(&length(&cs[*b], true))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(0);
    let mut pen: Option<[f64; 3]> = None;
    let mut next = Some(big);
    while let Some(ci) = next {
        let c = cs.swap_remove(ci);
        let start = match pen {
            None => 0,
            Some(p) => (0..c.len())
                .min_by(|a, b| {
                    dist(c[*a], p)
                        .partial_cmp(&dist(c[*b], p))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .unwrap_or(0),
        };
        for k in 0..=c.len() {
            let q = c[(start + k) % c.len()];
            let up = if k == 0 && pen.is_some() { 1.0 } else { 0.0 };
            out.push([q[0], q[1], up]);
        }
        let here = c[start];
        pen = Some(here);
        next = (0..cs.len()).min_by(|a, b| {
            let da = cs[*a].iter().map(|q| dist(*q, here)).fold(f64::MAX, f64::min);
            let db = cs[*b].iter().map(|q| dist(*q, here)).fold(f64::MAX, f64::min);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    out
}

fn resample(p: &[[f64; 3]], n: usize) -> Option<Vec<[f64; 3]>> {
    // segments i -> i+1 carry the up flag of their end point; the closing segment is pen-up
    let m = p.len();
    let mut segs: Vec<(usize, usize, f64, f64)> = Vec::with_capacity(m);
    for i in 0..m {
        let j = (i + 1) % m;
        let up = if j == 0 || p[j][2] != 0.0 { 1.0 } else { 0.0 };
        segs.push((i, j, dist(p[i], p[j]), up));
    }
    let total: f64 = segs.iter().map(|s| s.2).sum();
    if total <= 0.0 {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    let (mut si, mut start) = (0usize, 0.0);
    for k in 0..n {
        let d = total * k as f64 / n as f64;
        while si + 1 < segs.len() && start + segs[si].2 <= d {
            start += segs[si].2;
            si += 1;
        }
        let (a, b, l, up) = segs[si];
        let f = if l > 0.0 {
            ((d - start) / l).clamp(0.0, 1.0)
        } else {
            0.0
        };
        out.push([p[a][0] + (p[b][0] - p[a][0]) * f, p[a][1] + (p[b][1] - p[a][1]) * f, up]);
    }
    Some(out)
}
