//! `onnx_*` builtins: a small, dependency-free ONNX inference engine for convolutional models.
//!
//! * `m = onnx_load(path)` reads a `.onnx` file (float32 weights) and returns a model handle.
//! * `onnx_info(m)` -> `{"inputs": [{"name", "shape"}], "outputs": [names]}`.
//! * `onnx_run(m, inputs)` -> `{output name: tensor}`. A tensor is `{"shape": [..], "data": bytes}` where `data` is
//!   little-endian float32 (an array of numbers is accepted as input too). `inputs` is a dict of input name ->
//!   tensor, or one tensor when the model has a single input.
//! * `onnx_close(m)`.
//! * `f32_pack(array)` -> bytes, `f32_unpack(bytes)` -> array, `f32_get(bytes, i)`, `f32_len(bytes)`.
//!
//! Supported operators: Conv (grouped, dilated), PRelu, Relu, Add, Sub, Mul, Clip, Sigmoid, MaxPool,
//! GlobalAveragePool, Pad, Resize (nearest, linear), Reshape, Transpose, Concat, Squeeze, Gemm, Identity. That covers
//! MediaPipe's palm detector and hand landmark models; an unsupported operator is reported by name when the model
//! is loaded, never silently skipped.

use crate::error::VmError;
use crate::value::{SharedArray, SharedDict, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const NAMES: &[&str] = &[
    "onnx_load",
    "onnx_info",
    "onnx_run",
    "onnx_close",
    "f32_pack",
    "f32_unpack",
    "f32_get",
    "f32_len",
];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args).map_err(|e| VmError::runtime_error(format!("{name}: {e}"))))
}

// ------------------------------------------------------------------------------------------------
// Tensors

#[derive(Clone, Debug, Default)]
pub struct Tensor {
    pub shape: Vec<usize>,
    /// float data (empty for an integer tensor)
    pub f: Vec<f32>,
    /// int64 data (only for integer initialisers such as shapes and pads)
    pub i: Vec<i64>,
}

impl Tensor {
    fn float(shape: Vec<usize>, f: Vec<f32>) -> Tensor {
        Tensor {
            shape,
            f,
            i: Vec::new(),
        }
    }

    fn len(&self) -> usize {
        self.shape.iter().product()
    }

    fn is_int(&self) -> bool {
        self.f.is_empty() && !self.i.is_empty()
    }

    /// The values as integers, whichever way they are stored (a float tensor is truncated).
    fn ints(&self) -> Vec<i64> {
        if self.is_int() {
            self.i.clone()
        } else {
            self.f.iter().map(|v| *v as i64).collect()
        }
    }

    fn check(&self) -> Result<(), String> {
        let n = self.len();
        if !self.is_int() && self.f.len() != n {
            return Err(format!(
                "a tensor of shape {:?} holds {} values, not {}",
                self.shape,
                n,
                self.f.len()
            ));
        }
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------
// Protobuf reader (just enough of the wire format for ONNX)

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed32([u8; 4]),
    Skip,
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b, p: 0 }
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = *self.b.get(self.p).ok_or("truncated protobuf")?;
            self.p += 1;
            if shift >= 64 {
                return Err("malformed varint".into());
            }
            v |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.p.checked_add(n).ok_or("truncated protobuf")?;
        let s = self.b.get(self.p..end).ok_or("truncated protobuf")?;
        self.p = end;
        Ok(s)
    }

    fn next(&mut self) -> Result<Option<(u32, Wire<'a>)>, String> {
        if self.p >= self.b.len() {
            return Ok(None);
        }
        let key = self.varint()?;
        let field = (key >> 3) as u32;
        let wire = match key & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => {
                self.take(8)?;
                Wire::Skip
            }
            2 => {
                let n = self.varint()? as usize;
                Wire::Bytes(self.take(n)?)
            }
            5 => {
                let s = self.take(4)?;
                Wire::Fixed32([s[0], s[1], s[2], s[3]])
            }
            other => return Err(format!("unsupported protobuf wire type {other}")),
        };
        Ok(Some((field, wire)))
    }
}

fn packed_varints(b: &[u8]) -> Result<Vec<i64>, String> {
    let mut r = Reader::new(b);
    let mut out = Vec::new();
    while r.p < b.len() {
        out.push(r.varint()? as i64);
    }
    Ok(out)
}

fn packed_f32(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

// ------------------------------------------------------------------------------------------------
// ONNX graph

#[derive(Clone, Debug)]
#[allow(dead_code)] // some ONNX attr kinds are parsed but not needed by the supported ops
enum Attr {
    F(f32),
    I(i64),
    S(String),
    Ints(Vec<i64>),
    Floats(Vec<f32>),
    T(Tensor),
}

struct Node {
    op: String,
    inputs: Vec<String>,
    outputs: Vec<String>,
    attrs: HashMap<String, Attr>,
}

pub struct Model {
    nodes: Vec<Node>,
    inits: HashMap<String, Rc<Tensor>>,
    inputs: Vec<(String, Vec<i64>)>,
    outputs: Vec<String>,
}

fn parse_tensor(b: &[u8]) -> Result<(String, Tensor), String> {
    let mut r = Reader::new(b);
    let (mut dims, mut dtype, mut name) = (Vec::<i64>::new(), 0i64, String::new());
    let (mut raw, mut floats, mut ints64, mut ints32) =
        (None::<&[u8]>, Vec::<f32>::new(), Vec::<i64>::new(), Vec::<i64>::new());
    while let Some((f, w)) = r.next()? {
        match (f, w) {
            (1, Wire::Varint(v)) => dims.push(v as i64),
            (1, Wire::Bytes(p)) => dims.extend(packed_varints(p)?),
            (2, Wire::Varint(v)) => dtype = v as i64,
            (4, Wire::Bytes(p)) => floats.extend(packed_f32(p)),
            (4, Wire::Fixed32(c)) => floats.push(f32::from_le_bytes(c)),
            (5, Wire::Bytes(p)) => ints32.extend(packed_varints(p)?),
            (5, Wire::Varint(v)) => ints32.push(v as i64),
            (7, Wire::Bytes(p)) => ints64.extend(packed_varints(p)?),
            (7, Wire::Varint(v)) => ints64.push(v as i64),
            (8, Wire::Bytes(p)) => name = String::from_utf8_lossy(p).into_owned(),
            (9, Wire::Bytes(p)) => raw = Some(p),
            _ => {}
        }
    }
    let mut shape = Vec::with_capacity(dims.len());
    for d in &dims {
        shape.push(usize::try_from(*d).map_err(|_| format!("tensor '{name}' has a negative dimension"))?);
    }
    let n: usize = shape.iter().product();
    let t = match dtype {
        1 => {
            let f = match raw {
                Some(p) => packed_f32(p),
                None => floats,
            };
            Tensor::float(shape, f)
        }
        7 => {
            let i = match raw {
                Some(p) => p
                    .chunks_exact(8)
                    .map(|c| i64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]))
                    .collect(),
                None => ints64,
            };
            Tensor {
                shape,
                f: Vec::new(),
                i,
            }
        }
        6 => {
            let i = match raw {
                Some(p) => p
                    .chunks_exact(4)
                    .map(|c| i64::from(i32::from_le_bytes([c[0], c[1], c[2], c[3]])))
                    .collect(),
                None => ints32,
            };
            Tensor {
                shape,
                f: Vec::new(),
                i,
            }
        }
        other => {
            return Err(format!(
                "tensor '{name}' has data type {other}; only float32, int32 and int64 are supported"
            ))
        }
    };
    if n != 0 && t.f.len() + t.i.len() != n {
        return Err(format!(
            "tensor '{name}' holds {} values for shape {:?}",
            t.f.len() + t.i.len(),
            t.shape
        ));
    }
    Ok((name, t))
}

fn parse_attr(b: &[u8]) -> Result<(String, Attr), String> {
    let mut r = Reader::new(b);
    let mut name = String::new();
    let (mut f, mut i, mut s, mut t) = (None::<f32>, None::<i64>, None::<String>, None::<Tensor>);
    let (mut floats, mut ints) = (Vec::<f32>::new(), Vec::<i64>::new());
    let mut ty = 0u64;
    while let Some((field, w)) = r.next()? {
        match (field, w) {
            (1, Wire::Bytes(p)) => name = String::from_utf8_lossy(p).into_owned(),
            (2, Wire::Fixed32(c)) => f = Some(f32::from_le_bytes(c)),
            (3, Wire::Varint(v)) => i = Some(v as i64),
            (4, Wire::Bytes(p)) => s = Some(String::from_utf8_lossy(p).into_owned()),
            (5, Wire::Bytes(p)) => t = Some(parse_tensor(p)?.1),
            (7, Wire::Bytes(p)) => floats.extend(packed_f32(p)),
            (7, Wire::Fixed32(c)) => floats.push(f32::from_le_bytes(c)),
            (8, Wire::Bytes(p)) => ints.extend(packed_varints(p)?),
            (8, Wire::Varint(v)) => ints.push(v as i64),
            (20, Wire::Varint(v)) => ty = v,
            _ => {}
        }
    }
    let a = match ty {
        1 => Attr::F(f.unwrap_or(0.0)),
        2 => Attr::I(i.unwrap_or(0)),
        3 => Attr::S(s.unwrap_or_default()),
        4 => Attr::T(t.ok_or_else(|| format!("attribute '{name}' has no tensor"))?),
        6 => Attr::Floats(floats),
        7 => Attr::Ints(ints),
        0 => match (f, i, s, t) {
            (Some(v), ..) => Attr::F(v),
            (_, Some(v), ..) => Attr::I(v),
            (_, _, Some(v), _) => Attr::S(v),
            (.., Some(v)) => Attr::T(v),
            _ if !ints.is_empty() => Attr::Ints(ints),
            _ => Attr::Floats(floats),
        },
        other => return Err(format!("attribute '{name}' has unsupported type {other}")),
    };
    Ok((name, a))
}

fn parse_node(b: &[u8]) -> Result<Node, String> {
    let mut r = Reader::new(b);
    let mut n = Node {
        op: String::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
        attrs: HashMap::new(),
    };
    while let Some((f, w)) = r.next()? {
        if let Wire::Bytes(p) = w {
            match f {
                1 => n.inputs.push(String::from_utf8_lossy(p).into_owned()),
                2 => n.outputs.push(String::from_utf8_lossy(p).into_owned()),
                4 => n.op = String::from_utf8_lossy(p).into_owned(),
                5 => {
                    let (k, v) = parse_attr(p)?;
                    n.attrs.insert(k, v);
                }
                _ => {}
            }
        }
    }
    Ok(n)
}

/// (name, dims) of a ValueInfoProto; a symbolic or unknown dimension is reported as 0.
fn parse_value_info(b: &[u8]) -> Result<(String, Vec<i64>), String> {
    let mut r = Reader::new(b);
    let (mut name, mut dims) = (String::new(), Vec::new());
    while let Some((f, w)) = r.next()? {
        match (f, w) {
            (1, Wire::Bytes(p)) => name = String::from_utf8_lossy(p).into_owned(),
            (2, Wire::Bytes(ty)) => {
                let mut tr = Reader::new(ty);
                while let Some((tf, tw)) = tr.next()? {
                    if let (1, Wire::Bytes(tt)) = (tf, tw) {
                        let mut sr = Reader::new(tt);
                        while let Some((sf, sw)) = sr.next()? {
                            if let (2, Wire::Bytes(shape)) = (sf, sw) {
                                let mut dr = Reader::new(shape);
                                while let Some((df, dw)) = dr.next()? {
                                    if let (1, Wire::Bytes(dim)) = (df, dw) {
                                        let mut v = 0i64;
                                        let mut x = Reader::new(dim);
                                        while let Some((xf, xw)) = x.next()? {
                                            if let (1, Wire::Varint(n)) = (xf, xw) {
                                                v = n as i64;
                                            }
                                        }
                                        dims.push(v);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok((name, dims))
}

const SUPPORTED: &[&str] = &[
    "Conv",
    "PRelu",
    "Relu",
    "Add",
    "Sub",
    "Mul",
    "Clip",
    "Sigmoid",
    "MaxPool",
    "GlobalAveragePool",
    "Pad",
    "Resize",
    "Reshape",
    "Transpose",
    "Concat",
    "Squeeze",
    "Gemm",
    "Identity",
];

pub fn parse_model(bytes: &[u8]) -> Result<Model, String> {
    let mut r = Reader::new(bytes);
    let mut graph = None;
    while let Some((f, w)) = r.next()? {
        if let (7, Wire::Bytes(p)) = (f, w) {
            graph = Some(p);
        }
    }
    let graph = graph.ok_or("not an ONNX model (no graph)")?;
    let mut g = Reader::new(graph);
    let mut m = Model {
        nodes: Vec::new(),
        inits: HashMap::new(),
        inputs: Vec::new(),
        outputs: Vec::new(),
    };
    let mut all_inputs = Vec::new();
    while let Some((f, w)) = g.next()? {
        if let Wire::Bytes(p) = w {
            match f {
                1 => m.nodes.push(parse_node(p)?),
                5 => {
                    let (name, t) = parse_tensor(p)?;
                    m.inits.insert(name, Rc::new(t));
                }
                11 => all_inputs.push(parse_value_info(p)?),
                12 => m.outputs.push(parse_value_info(p)?.0),
                _ => {}
            }
        }
    }
    m.inputs = all_inputs
        .into_iter()
        .filter(|(n, _)| !m.inits.contains_key(n))
        .collect();
    for n in &m.nodes {
        if !SUPPORTED.contains(&n.op.as_str()) {
            return Err(format!("operator {} is not supported by onnx_load", n.op));
        }
    }
    Ok(m)
}

// ------------------------------------------------------------------------------------------------
// Operators

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get()).min(8)
}

/// Runs `f(first_row, chunk)` over `out` split into groups of rows (each `row_len` long, a multiple of `align`
/// rows per chunk), on several threads when there is enough work.
fn par_rows<F>(out: &mut [f32], row_len: usize, align: usize, f: F)
where
    F: Fn(usize, &mut [f32]) + Sync,
{
    if row_len == 0 || out.is_empty() {
        return;
    }
    let rows = out.len() / row_len;
    let t = threads();
    if t <= 1 || out.len() < 16_384 || rows < 2 * align {
        f(0, out);
        return;
    }
    let per = rows.div_ceil(t).div_ceil(align) * align;
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(per * row_len).enumerate() {
            let f = &f;
            s.spawn(move || f(ci * per, chunk));
        }
    });
}

const TILE: usize = 512;

/// out[oc][p] = bias[oc] + sum_k w[oc][k] * col[k][p], four output channels at a time so each `col` row is read once.
#[allow(clippy::needless_range_loop)]
fn gemm_block(w: &[f32], k: usize, col: &[f32], p: usize, bias: Option<&[f32]>, first_oc: usize, out: &mut [f32]) {
    let rows = out.len() / p;
    let mut acc = [[0f32; TILE]; 4];
    let mut p0 = 0;
    while p0 < p {
        let pl = TILE.min(p - p0);
        let mut ob = 0;
        while ob < rows {
            let nb = 4.min(rows - ob);
            for (j, a) in acc.iter_mut().enumerate().take(nb) {
                let b = bias.map_or(0.0, |b| b[first_oc + ob + j]);
                a[..pl].fill(b);
            }
            for kk in 0..k {
                let c = &col[kk * p + p0..kk * p + p0 + pl];
                if nb == 4 {
                    let w0 = w[(first_oc + ob) * k + kk];
                    let w1 = w[(first_oc + ob + 1) * k + kk];
                    let w2 = w[(first_oc + ob + 2) * k + kk];
                    let w3 = w[(first_oc + ob + 3) * k + kk];
                    let [a0, a1, a2, a3] = &mut acc;
                    let (a0, a1, a2, a3) = (&mut a0[..pl], &mut a1[..pl], &mut a2[..pl], &mut a3[..pl]);
                    for i in 0..pl {
                        let v = c[i];
                        a0[i] += w0 * v;
                        a1[i] += w1 * v;
                        a2[i] += w2 * v;
                        a3[i] += w3 * v;
                    }
                } else {
                    for (j, a) in acc.iter_mut().enumerate().take(nb) {
                        let wv = w[(first_oc + ob + j) * k + kk];
                        for i in 0..pl {
                            a[i] += wv * c[i];
                        }
                    }
                }
            }
            for (j, a) in acc.iter().enumerate().take(nb) {
                let o = (ob + j) * p + p0;
                out[o..o + pl].copy_from_slice(&a[..pl]);
            }
            ob += nb;
        }
        p0 += pl;
    }
}

pub struct ConvParams {
    pub strides: [usize; 2],
    /// top, left, bottom, right
    pub pads: [usize; 4],
    pub dilations: [usize; 2],
    pub group: usize,
}

fn out_dim(input: usize, kernel_eff: usize, stride: usize) -> Result<usize, String> {
    if input < kernel_eff || stride == 0 {
        return Err(format!("the kernel ({kernel_eff}) is larger than the input ({input})"));
    }
    Ok((input - kernel_eff) / stride + 1)
}

pub fn conv2d(x: &Tensor, w: &Tensor, bias: Option<&Tensor>, p: &ConvParams) -> Result<Tensor, String> {
    if x.shape.len() != 4 || w.shape.len() != 4 {
        return Err("Conv needs 4-D input and weights".into());
    }
    let (n, c, h, wd) = (x.shape[0], x.shape[1], x.shape[2], x.shape[3]);
    let (m, cg, kh, kw) = (w.shape[0], w.shape[1], w.shape[2], w.shape[3]);
    let g = p.group.max(1);
    if cg * g != c || m % g != 0 {
        return Err(format!(
            "Conv: {c} input channels do not fit weights {:?} with group {g}",
            w.shape
        ));
    }
    if let Some(b) = bias {
        if b.f.len() != m {
            return Err("Conv: the bias length is not the number of output channels".into());
        }
    }
    let [sh, sw] = p.strides;
    let [pt, pl, pb, pr] = p.pads;
    let [dh, dw] = p.dilations;
    let oh = out_dim(h + pt + pb, dh * (kh - 1) + 1, sh)?;
    let ow = out_dim(wd + pl + pr, dw * (kw - 1) + 1, sw)?;
    let pix = oh * ow;
    let mg = m / g;
    let k = cg * kh * kw;
    let mut out = vec![0f32; n * m * pix];
    let bias_f = bias.map(|b| b.f.as_slice());
    let direct = kh == 1 && kw == 1 && sh == 1 && sw == 1 && pt + pl + pb + pr == 0;

    let depthwise = cg == 1 && mg == 1;

    for ni in 0..n {
        if depthwise {
            // every output channel reads exactly one input channel: parallel over channels
            let planes = &x.f[ni * c * h * wd..(ni + 1) * c * h * wd];
            let oslice = &mut out[ni * m * pix..(ni + 1) * m * pix];
            par_rows(oslice, pix, 1, |row0, chunk| {
                for (r, orow) in chunk.chunks_mut(pix).enumerate() {
                    let oc = row0 + r;
                    let plane = &planes[oc * h * wd..(oc + 1) * h * wd];
                    orow.fill(bias_f.map_or(0.0, |b| b[oc]));
                    for ky in 0..kh {
                        for kx in 0..kw {
                            let wv = w.f[oc * k + ky * kw + kx];
                            for oy in 0..oh {
                                let iy = (oy * sh + ky * dh) as isize - pt as isize;
                                if iy < 0 || iy >= h as isize {
                                    continue;
                                }
                                let src = &plane[iy as usize * wd..(iy as usize + 1) * wd];
                                let dst = &mut orow[oy * ow..(oy + 1) * ow];
                                for (ox, d) in dst.iter_mut().enumerate() {
                                    let ix = (ox * sw + kx * dw) as isize - pl as isize;
                                    if ix >= 0 && ix < wd as isize {
                                        *d += wv * src[ix as usize];
                                    }
                                }
                            }
                        }
                    }
                }
            });
            continue;
        }
        for gi in 0..g {
            let xin = &x.f[(ni * c + gi * cg) * h * wd..(ni * c + (gi + 1) * cg) * h * wd];
            let wg = &w.f[gi * mg * k..(gi + 1) * mg * k];
            let ob = (ni * m + gi * mg) * pix;
            let oslice = &mut out[ob..ob + mg * pix];
            let first = gi * mg;
            if direct {
                par_rows(oslice, pix, 4, |row0, chunk| {
                    gemm_block(wg, k, xin, pix, bias_f.map(|b| &b[first..]), row0, chunk)
                });
            } else {
                let mut col = vec![0f32; k * pix];
                for ci in 0..cg {
                    let plane = &xin[ci * h * wd..(ci + 1) * h * wd];
                    for ky in 0..kh {
                        for kx in 0..kw {
                            let row = &mut col[((ci * kh + ky) * kw + kx) * pix..((ci * kh + ky) * kw + kx + 1) * pix];
                            for oy in 0..oh {
                                let iy = (oy * sh + ky * dh) as isize - pt as isize;
                                let dst = &mut row[oy * ow..(oy + 1) * ow];
                                if iy < 0 || iy >= h as isize {
                                    dst.fill(0.0);
                                    continue;
                                }
                                let src = &plane[iy as usize * wd..(iy as usize + 1) * wd];
                                for (ox, d) in dst.iter_mut().enumerate() {
                                    let ix = (ox * sw + kx * dw) as isize - pl as isize;
                                    *d = if ix >= 0 && ix < wd as isize {
                                        src[ix as usize]
                                    } else {
                                        0.0
                                    };
                                }
                            }
                        }
                    }
                }
                let col = &col;
                par_rows(oslice, pix, 4, |row0, chunk| {
                    gemm_block(wg, k, col, pix, bias_f.map(|b| &b[first..]), row0, chunk)
                });
            }
        }
    }
    Ok(Tensor::float(vec![n, m, oh, ow], out))
}

fn strides_of(shape: &[usize]) -> Vec<usize> {
    let mut s = vec![1; shape.len()];
    for i in (0..shape.len().saturating_sub(1)).rev() {
        s[i] = s[i + 1] * shape[i + 1];
    }
    s
}

/// Numpy-style broadcasting of a binary operation.
fn binary(a: &Tensor, b: &Tensor, f: impl Fn(f32, f32) -> f32) -> Result<Tensor, String> {
    a.check()?;
    b.check()?;
    if a.shape == b.shape {
        let d = a.f.iter().zip(&b.f).map(|(x, y)| f(*x, *y)).collect();
        return Ok(Tensor::float(a.shape.clone(), d));
    }
    if b.f.len() == 1 {
        let y = b.f[0];
        return Ok(Tensor::float(a.shape.clone(), a.f.iter().map(|x| f(*x, y)).collect()));
    }
    let rank = a.shape.len().max(b.shape.len());
    let pad = |s: &[usize]| -> Vec<usize> {
        let mut v = vec![1; rank - s.len()];
        v.extend_from_slice(s);
        v
    };
    let (sa, sb) = (pad(&a.shape), pad(&b.shape));
    let mut shape = Vec::with_capacity(rank);
    for i in 0..rank {
        if sa[i] == sb[i] || sb[i] == 1 {
            shape.push(sa[i]);
        } else if sa[i] == 1 {
            shape.push(sb[i]);
        } else {
            return Err(format!("shapes {:?} and {:?} do not broadcast", a.shape, b.shape));
        }
    }
    let (ta, tb) = (strides_of(&sa), strides_of(&sb));
    let eff =
        |s: &[usize], t: &[usize]| -> Vec<usize> { (0..rank).map(|i| if s[i] == 1 { 0 } else { t[i] }).collect() };
    let (ea, eb) = (eff(&sa, &ta), eff(&sb, &tb));
    let total: usize = shape.iter().product();
    let last = shape.last().copied().unwrap_or(1);
    let (ia, ib) = (ea[rank - 1], eb[rank - 1]);
    let mut out = Vec::with_capacity(total);
    let mut idx = vec![0usize; rank];
    while out.len() < total {
        let (mut oa, mut ob) = (0usize, 0usize);
        for d in 0..rank - 1 {
            oa += idx[d] * ea[d];
            ob += idx[d] * eb[d];
        }
        for j in 0..last {
            out.push(f(a.f[oa + j * ia], b.f[ob + j * ib]));
        }
        let mut d = rank - 1;
        while d > 0 {
            d -= 1;
            idx[d] += 1;
            if idx[d] < shape[d] {
                break;
            }
            idx[d] = 0;
        }
        if rank == 1 {
            break;
        }
    }
    Ok(Tensor::float(shape, out))
}

fn map(a: &Tensor, f: impl Fn(f32) -> f32) -> Result<Tensor, String> {
    a.check()?;
    Ok(Tensor::float(a.shape.clone(), a.f.iter().map(|v| f(*v)).collect()))
}

fn normalize_axis(axis: i64, rank: usize) -> Result<usize, String> {
    let a = if axis < 0 { axis + rank as i64 } else { axis };
    if a < 0 || a as usize >= rank {
        return Err(format!("axis {axis} is out of range for rank {rank}"));
    }
    Ok(a as usize)
}

fn transpose(a: &Tensor, perm: &[usize]) -> Result<Tensor, String> {
    a.check()?;
    let rank = a.shape.len();
    if perm.len() != rank || perm.iter().any(|p| *p >= rank) {
        return Err("Transpose: bad permutation".into());
    }
    if rank == 0 {
        return Ok(a.clone());
    }
    let shape: Vec<usize> = perm.iter().map(|p| a.shape[*p]).collect();
    let st = strides_of(&a.shape);
    let pst: Vec<usize> = perm.iter().map(|p| st[*p]).collect();
    let total = a.len();
    let mut out = Vec::with_capacity(total);
    if total == 0 {
        return Ok(Tensor::float(shape, out));
    }
    let last = shape[rank - 1];
    let lstride = pst[rank - 1];
    let mut idx = vec![0usize; rank];
    while out.len() < total {
        let base: usize = (0..rank - 1).map(|d| idx[d] * pst[d]).sum();
        for j in 0..last {
            out.push(a.f[base + j * lstride]);
        }
        let mut d = rank - 1;
        while d > 0 {
            d -= 1;
            idx[d] += 1;
            if idx[d] < shape[d] {
                break;
            }
            idx[d] = 0;
        }
        if rank == 1 {
            break;
        }
    }
    Ok(Tensor::float(shape, out))
}

fn pad_tensor(a: &Tensor, pads: &[i64], value: f32) -> Result<Tensor, String> {
    a.check()?;
    let rank = a.shape.len();
    if rank == 0 || pads.len() != 2 * rank || pads.iter().any(|p| *p < 0) {
        return Err("Pad: needs 2 non-negative pads per dimension".into());
    }
    let begin: Vec<usize> = pads[..rank].iter().map(|p| *p as usize).collect();
    let end: Vec<usize> = pads[rank..].iter().map(|p| *p as usize).collect();
    let shape: Vec<usize> = (0..rank).map(|i| a.shape[i] + begin[i] + end[i]).collect();
    let mut out = vec![value; shape.iter().product()];
    if a.f.is_empty() {
        return Ok(Tensor::float(shape, out));
    }
    let ost = strides_of(&shape);
    let last = a.shape[rank - 1];
    let mut idx = vec![0usize; rank];
    let rows = a.len() / last.max(1);
    for r in 0..rows {
        let dst: usize = (0..rank - 1).map(|d| (idx[d] + begin[d]) * ost[d]).sum::<usize>() + begin[rank - 1];
        out[dst..dst + last].copy_from_slice(&a.f[r * last..(r + 1) * last]);
        let mut d = rank - 1;
        while d > 0 {
            d -= 1;
            idx[d] += 1;
            if idx[d] < a.shape[d] {
                break;
            }
            idx[d] = 0;
        }
    }
    Ok(Tensor::float(shape, out))
}

pub struct PoolParams {
    pub kernel: [usize; 2],
    pub strides: [usize; 2],
    pub pads: [usize; 4],
    pub ceil: bool,
}

fn max_pool(x: &Tensor, p: &PoolParams) -> Result<Tensor, String> {
    x.check()?;
    if x.shape.len() != 4 {
        return Err("MaxPool needs a 4-D input".into());
    }
    let (n, c, h, w) = (x.shape[0], x.shape[1], x.shape[2], x.shape[3]);
    let [kh, kw] = p.kernel;
    let [sh, sw] = p.strides;
    let [pt, pl, pb, pr] = p.pads;
    let dim = |i: usize, k: usize, s: usize, a: usize, b: usize| -> Result<usize, String> {
        let span = i + a + b;
        if span < k || s == 0 {
            return Err("MaxPool: the window is larger than the input".into());
        }
        let q = span - k;
        Ok(if p.ceil { q.div_ceil(s) } else { q / s } + 1)
    };
    let oh = dim(h, kh, sh, pt, pb)?;
    let ow = dim(w, kw, sw, pl, pr)?;
    let mut out = vec![f32::NEG_INFINITY; n * c * oh * ow];
    for plane in 0..n * c {
        let src = &x.f[plane * h * w..(plane + 1) * h * w];
        let dst = &mut out[plane * oh * ow..(plane + 1) * oh * ow];
        for oy in 0..oh {
            for ox in 0..ow {
                let mut best = f32::NEG_INFINITY;
                for ky in 0..kh {
                    let iy = (oy * sh + ky) as isize - pt as isize;
                    if iy < 0 || iy >= h as isize {
                        continue;
                    }
                    for kx in 0..kw {
                        let ix = (ox * sw + kx) as isize - pl as isize;
                        if ix >= 0 && ix < w as isize {
                            best = best.max(src[iy as usize * w + ix as usize]);
                        }
                    }
                }
                dst[oy * ow + ox] = best;
            }
        }
    }
    Ok(Tensor::float(vec![n, c, oh, ow], out))
}

fn global_avg_pool(x: &Tensor) -> Result<Tensor, String> {
    x.check()?;
    if x.shape.len() != 4 {
        return Err("GlobalAveragePool needs a 4-D input".into());
    }
    let (n, c, hw) = (x.shape[0], x.shape[1], x.shape[2] * x.shape[3]);
    let out = (0..n * c)
        .map(|i| x.f[i * hw..(i + 1) * hw].iter().sum::<f32>() / hw.max(1) as f32)
        .collect();
    Ok(Tensor::float(vec![n, c, 1, 1], out))
}

#[derive(Clone, Copy, PartialEq)]
enum Coord {
    HalfPixel,
    PytorchHalfPixel,
    AlignCorners,
    Asymmetric,
    TfHalfPixelForNn,
}

fn resize(
    x: &Tensor,
    out_hw: [usize; 2],
    scales: [f32; 2],
    linear: bool,
    coord: Coord,
    nearest_mode: &str,
) -> Result<Tensor, String> {
    x.check()?;
    if x.shape.len() != 4 {
        return Err("Resize needs a 4-D input".into());
    }
    let (n, c, h, w) = (x.shape[0], x.shape[1], x.shape[2], x.shape[3]);
    let [oh, ow] = out_hw;
    let src_pos = |xr: usize, scale: f32, lr: usize, lo: usize| -> f32 {
        let xr = xr as f32;
        match coord {
            Coord::HalfPixel => (xr + 0.5) / scale - 0.5,
            Coord::PytorchHalfPixel => {
                if lr > 1 {
                    (xr + 0.5) / scale - 0.5
                } else {
                    0.0
                }
            }
            Coord::AlignCorners => {
                if lr > 1 {
                    xr * (lo as f32 - 1.0) / (lr as f32 - 1.0)
                } else {
                    0.0
                }
            }
            Coord::Asymmetric => xr / scale,
            Coord::TfHalfPixelForNn => (xr + 0.5) / scale,
        }
    };
    let near = |v: f32, len: usize| -> usize {
        let r = match nearest_mode {
            "floor" => v.floor(),
            "ceil" => v.ceil(),
            "round_prefer_ceil" => (v + 0.5).floor(),
            _ => {
                if (v - v.floor() - 0.5).abs() < 1e-6 {
                    v.floor()
                } else {
                    v.round()
                }
            }
        };
        r.max(0.0).min(len as f32 - 1.0) as usize
    };
    let mut out = vec![0f32; n * c * oh * ow];
    for plane in 0..n * c {
        let src = &x.f[plane * h * w..(plane + 1) * h * w];
        let dst = &mut out[plane * oh * ow..(plane + 1) * oh * ow];
        for oy in 0..oh {
            let sy = src_pos(oy, scales[0], oh, h);
            for ox in 0..ow {
                let sx = src_pos(ox, scales[1], ow, w);
                dst[oy * ow + ox] = if linear {
                    let (y0, x0) = (sy.floor(), sx.floor());
                    let (fy, fx) = (sy - y0, sx - x0);
                    let cl = |v: f32, len: usize| v.max(0.0).min(len as f32 - 1.0) as usize;
                    let (ya, yb, xa, xb) = (cl(y0, h), cl(y0 + 1.0, h), cl(x0, w), cl(x0 + 1.0, w));
                    let top = src[ya * w + xa] * (1.0 - fx) + src[ya * w + xb] * fx;
                    let bot = src[yb * w + xa] * (1.0 - fx) + src[yb * w + xb] * fx;
                    top * (1.0 - fy) + bot * fy
                } else {
                    src[near(sy, h) * w + near(sx, w)]
                };
            }
        }
    }
    Ok(Tensor::float(vec![n, c, oh, ow], out))
}

fn gemm(
    a: &Tensor,
    b: &Tensor,
    c: Option<&Tensor>,
    alpha: f32,
    beta: f32,
    ta: bool,
    tb: bool,
) -> Result<Tensor, String> {
    a.check()?;
    b.check()?;
    if a.shape.len() != 2 || b.shape.len() != 2 {
        return Err("Gemm needs 2-D inputs".into());
    }
    let (m, k) = if ta {
        (a.shape[1], a.shape[0])
    } else {
        (a.shape[0], a.shape[1])
    };
    let (k2, n) = if tb {
        (b.shape[1], b.shape[0])
    } else {
        (b.shape[0], b.shape[1])
    };
    if k != k2 {
        return Err(format!("Gemm: inner dimensions {k} and {k2} differ"));
    }
    let av = |i: usize, j: usize| {
        if ta {
            a.f[j * a.shape[1] + i]
        } else {
            a.f[i * a.shape[1] + j]
        }
    };
    let bv = |i: usize, j: usize| {
        if tb {
            b.f[j * b.shape[1] + i]
        } else {
            b.f[i * b.shape[1] + j]
        }
    };
    let mut out = vec![0f32; m * n];
    for i in 0..m {
        for kk in 0..k {
            let x = alpha * av(i, kk);
            for j in 0..n {
                out[i * n + j] += x * bv(kk, j);
            }
        }
    }
    let mut t = Tensor::float(vec![m, n], out);
    if let Some(c) = c {
        t = binary(&t, &map(c, |v| v * beta)?, |x, y| x + y)?;
    }
    Ok(t)
}

fn reshape(a: &Tensor, spec: &[i64]) -> Result<Tensor, String> {
    let total = a.len();
    let mut shape = Vec::with_capacity(spec.len());
    let mut infer = None;
    let mut known = 1usize;
    for (i, d) in spec.iter().enumerate() {
        let v = match *d {
            0 => *a.shape.get(i).ok_or("Reshape: a 0 dimension has no source")?,
            -1 => {
                if infer.is_some() {
                    return Err("Reshape: only one dimension may be -1".into());
                }
                infer = Some(i);
                1
            }
            n if n > 0 => n as usize,
            _ => return Err("Reshape: bad dimension".into()),
        };
        known *= v;
        shape.push(v);
    }
    if let Some(i) = infer {
        if known == 0 || !total.is_multiple_of(known) {
            return Err("Reshape: the size does not divide evenly".into());
        }
        shape[i] = total / known;
    } else if known != total {
        return Err(format!(
            "Reshape: {:?} has {total} values, the target has {known}",
            a.shape
        ));
    }
    Ok(Tensor {
        shape,
        f: a.f.clone(),
        i: a.i.clone(),
    })
}

fn concat(parts: &[Rc<Tensor>], axis: i64) -> Result<Tensor, String> {
    let first = parts.first().ok_or("Concat: no inputs")?;
    let rank = first.shape.len();
    let ax = normalize_axis(axis, rank)?;
    let mut shape = first.shape.clone();
    shape[ax] = 0;
    for p in parts {
        p.check()?;
        if p.shape.len() != rank || (0..rank).any(|d| d != ax && p.shape[d] != first.shape[d]) {
            return Err("Concat: the shapes differ outside the axis".into());
        }
        shape[ax] += p.shape[ax];
    }
    let outer: usize = shape[..ax].iter().product();
    let inner: usize = shape[ax + 1..].iter().product();
    let mut out = Vec::with_capacity(shape.iter().product());
    for o in 0..outer {
        for p in parts {
            let chunk = p.shape[ax] * inner;
            out.extend_from_slice(&p.f[o * chunk..(o + 1) * chunk]);
        }
    }
    Ok(Tensor::float(shape, out))
}

// ------------------------------------------------------------------------------------------------
// Running a model

fn attr_i(n: &Node, key: &str, default: i64) -> i64 {
    match n.attrs.get(key) {
        Some(Attr::I(v)) => *v,
        _ => default,
    }
}

fn attr_f(n: &Node, key: &str, default: f32) -> f32 {
    match n.attrs.get(key) {
        Some(Attr::F(v)) => *v,
        _ => default,
    }
}

fn attr_s<'a>(n: &'a Node, key: &str, default: &'a str) -> &'a str {
    match n.attrs.get(key) {
        Some(Attr::S(v)) => v.as_str(),
        _ => default,
    }
}

fn attr_ints(n: &Node, key: &str) -> Option<Vec<i64>> {
    match n.attrs.get(key) {
        Some(Attr::Ints(v)) => Some(v.clone()),
        _ => None,
    }
}

fn pair(v: Option<Vec<i64>>, default: usize) -> Result<[usize; 2], String> {
    match v {
        None => Ok([default, default]),
        Some(v) if v.len() == 2 && v.iter().all(|x| *x >= 0) => Ok([v[0] as usize, v[1] as usize]),
        Some(_) => Err("expected two non-negative integers".into()),
    }
}

fn pads4(v: Option<Vec<i64>>) -> Result<[usize; 4], String> {
    match v {
        None => Ok([0; 4]),
        Some(v) if v.len() == 4 && v.iter().all(|x| *x >= 0) => {
            Ok([v[0] as usize, v[1] as usize, v[2] as usize, v[3] as usize])
        }
        Some(_) => Err("expected four non-negative pads".into()),
    }
}

impl Model {
    pub fn inputs(&self) -> &[(String, Vec<i64>)] {
        &self.inputs
    }

    pub fn outputs(&self) -> &[String] {
        &self.outputs
    }

    pub fn run(&self, feeds: HashMap<String, Tensor>) -> Result<Vec<(String, Tensor)>, String> {
        let mut env: HashMap<&str, Rc<Tensor>> = HashMap::new();
        for (name, t) in &self.inits {
            env.insert(name.as_str(), Rc::clone(t));
        }
        let mut feeds = feeds;
        for (name, dims) in &self.inputs {
            let t = feeds.remove(name).ok_or_else(|| format!("missing input '{name}'"))?;
            t.check()?;
            let ok =
                dims.len() == t.shape.len() && dims.iter().zip(&t.shape).all(|(d, s)| *d == 0 || *d as usize == *s);
            if !ok {
                return Err(format!(
                    "input '{name}' has shape {:?}, the model expects {:?}",
                    t.shape, dims
                ));
            }
            env.insert(name.as_str(), Rc::new(t));
        }
        for node in &self.nodes {
            let outs = self
                .exec(node, &env)
                .map_err(|e| format!("{} ({}): {e}", node.op, node.outputs.first().map_or("", |s| s.as_str())))?;
            for (name, t) in node.outputs.iter().zip(outs) {
                env.insert(name.as_str(), Rc::new(t));
            }
        }
        let mut result = Vec::new();
        for name in &self.outputs {
            let t = env
                .get(name.as_str())
                .ok_or_else(|| format!("output '{name}' was never produced"))?;
            result.push((name.clone(), (**t).clone()));
        }
        Ok(result)
    }

    fn exec(&self, n: &Node, env: &HashMap<&str, Rc<Tensor>>) -> Result<Vec<Tensor>, String> {
        let get = |i: usize| -> Result<Rc<Tensor>, String> {
            let name = n.inputs.get(i).ok_or_else(|| format!("input {i} is missing"))?;
            env.get(name.as_str())
                .cloned()
                .ok_or_else(|| format!("input '{name}' is not available"))
        };
        let opt = |i: usize| -> Option<Rc<Tensor>> {
            n.inputs
                .get(i)
                .filter(|s| !s.is_empty())
                .and_then(|s| env.get(s.as_str()).cloned())
        };
        let one = |t: Tensor| -> Result<Vec<Tensor>, String> { Ok(vec![t]) };
        match n.op.as_str() {
            "Conv" => {
                let x = get(0)?;
                let w = get(1)?;
                let b = opt(2);
                if attr_s(n, "auto_pad", "NOTSET") != "NOTSET" {
                    return Err("auto_pad is not supported".into());
                }
                let p = ConvParams {
                    strides: pair(attr_ints(n, "strides"), 1)?,
                    pads: pads4(attr_ints(n, "pads"))?,
                    dilations: pair(attr_ints(n, "dilations"), 1)?,
                    group: attr_i(n, "group", 1).max(1) as usize,
                };
                one(conv2d(&x, &w, b.as_deref(), &p)?)
            }
            "Add" => one(binary(&*get(0)?, &*get(1)?, |a, b| a + b)?),
            "Sub" => one(binary(&*get(0)?, &*get(1)?, |a, b| a - b)?),
            "Mul" => one(binary(&*get(0)?, &*get(1)?, |a, b| a * b)?),
            "PRelu" => one(binary(&*get(0)?, &*get(1)?, |x, s| if x >= 0.0 { x } else { x * s })?),
            "Relu" => one(map(&*get(0)?, |v| v.max(0.0))?),
            "Sigmoid" => one(map(&*get(0)?, |v| 1.0 / (1.0 + (-v).exp()))?),
            "Identity" => one((*get(0)?).clone()),
            "Clip" => {
                let lo = match opt(1) {
                    Some(t) => t.f.first().copied().unwrap_or(f32::NEG_INFINITY),
                    None => attr_f(n, "min", f32::NEG_INFINITY),
                };
                let hi = match opt(2) {
                    Some(t) => t.f.first().copied().unwrap_or(f32::INFINITY),
                    None => attr_f(n, "max", f32::INFINITY),
                };
                one(map(&*get(0)?, |v| v.max(lo).min(hi))?)
            }
            "MaxPool" => {
                let p = PoolParams {
                    kernel: pair(attr_ints(n, "kernel_shape"), 1)?,
                    strides: pair(attr_ints(n, "strides"), 1)?,
                    pads: pads4(attr_ints(n, "pads"))?,
                    ceil: attr_i(n, "ceil_mode", 0) != 0,
                };
                one(max_pool(&*get(0)?, &p)?)
            }
            "GlobalAveragePool" => one(global_avg_pool(&*get(0)?)?),
            "Pad" => {
                let x = get(0)?;
                let pads = match opt(1) {
                    Some(t) => t.ints(),
                    None => attr_ints(n, "pads").ok_or("pads are missing")?,
                };
                let value = opt(2)
                    .and_then(|t| t.f.first().copied())
                    .unwrap_or_else(|| attr_f(n, "value", 0.0));
                if attr_s(n, "mode", "constant") != "constant" {
                    return Err("only constant padding is supported".into());
                }
                one(pad_tensor(&x, &pads, value)?)
            }
            "Resize" => {
                let x = get(0)?;
                if x.shape.len() != 4 {
                    return Err("Resize needs a 4-D input".into());
                }
                let (h, w) = (x.shape[2], x.shape[3]);
                let (out_hw, scales) = match (opt(3), opt(2)) {
                    (Some(sizes), _) if sizes.len() == 4 => {
                        let s = sizes.ints();
                        let (oh, ow) = (s[2].max(1) as usize, s[3].max(1) as usize);
                        ([oh, ow], [oh as f32 / h as f32, ow as f32 / w as f32])
                    }
                    (_, Some(sc)) if sc.f.len() == 4 => (
                        [
                            (h as f32 * sc.f[2]).floor() as usize,
                            (w as f32 * sc.f[3]).floor() as usize,
                        ],
                        [sc.f[2], sc.f[3]],
                    ),
                    _ => return Err("Resize needs scales or sizes".into()),
                };
                let coord = match attr_s(n, "coordinate_transformation_mode", "half_pixel") {
                    "half_pixel" => Coord::HalfPixel,
                    "pytorch_half_pixel" => Coord::PytorchHalfPixel,
                    "align_corners" => Coord::AlignCorners,
                    "asymmetric" => Coord::Asymmetric,
                    "tf_half_pixel_for_nn" => Coord::TfHalfPixelForNn,
                    other => return Err(format!("coordinate_transformation_mode {other} is not supported")),
                };
                let linear = match attr_s(n, "mode", "nearest") {
                    "nearest" => false,
                    "linear" => true,
                    other => return Err(format!("Resize mode {other} is not supported")),
                };
                one(resize(
                    &x,
                    out_hw,
                    scales,
                    linear,
                    coord,
                    attr_s(n, "nearest_mode", "round_prefer_floor"),
                )?)
            }
            "Reshape" => one(reshape(&*get(0)?, &get(1)?.ints())?),
            "Transpose" => {
                let x = get(0)?;
                let perm: Vec<usize> = match attr_ints(n, "perm") {
                    Some(p) => p.iter().map(|v| *v as usize).collect(),
                    None => (0..x.shape.len()).rev().collect(),
                };
                one(transpose(&x, &perm)?)
            }
            "Concat" => {
                let mut parts = Vec::new();
                for i in 0..n.inputs.len() {
                    parts.push(get(i)?);
                }
                one(concat(&parts, attr_i(n, "axis", 0))?)
            }
            "Squeeze" => {
                let x = get(0)?;
                let axes = match opt(1) {
                    Some(t) => Some(t.ints()),
                    None => attr_ints(n, "axes"),
                };
                let rank = x.shape.len();
                let drop: Vec<usize> = match axes {
                    Some(a) => a
                        .iter()
                        .map(|v| normalize_axis(*v, rank))
                        .collect::<Result<Vec<usize>, String>>()?,
                    None => (0..rank).filter(|d| x.shape[*d] == 1).collect(),
                };
                if drop.iter().any(|d| x.shape[*d] != 1) {
                    return Err("Squeeze: only dimensions of size 1 can be removed".into());
                }
                let shape = (0..rank).filter(|d| !drop.contains(d)).map(|d| x.shape[d]).collect();
                one(Tensor {
                    shape,
                    f: x.f.clone(),
                    i: x.i.clone(),
                })
            }
            "Gemm" => {
                let c = opt(2);
                one(gemm(
                    &*get(0)?,
                    &*get(1)?,
                    c.as_deref(),
                    attr_f(n, "alpha", 1.0),
                    attr_f(n, "beta", 1.0),
                    attr_i(n, "transA", 0) != 0,
                    attr_i(n, "transB", 0) != 0,
                )?)
            }
            other => Err(format!("operator {other} is not supported")),
        }
    }
}

// ------------------------------------------------------------------------------------------------
// Killer values

fn to_bytes(f: &[f32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(f.len() * 4);
    for v in f {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

fn tensor_value(t: &Tensor) -> Value {
    let f: Vec<f32> = if t.is_int() {
        t.i.iter().map(|v| *v as f32).collect()
    } else {
        t.f.clone()
    };
    Value::Dict(SharedDict::from_pairs(vec![
        (
            "shape",
            Value::Array(SharedArray::new(
                t.shape.iter().map(|d| Value::Number(*d as f64)).collect(),
            )),
        ),
        ("data", Value::Bytes(to_bytes(&f))),
    ]))
}

fn number_list(v: &Value, what: &str) -> Result<Vec<f32>, String> {
    match v {
        Value::Bytes(b) => {
            if b.len() % 4 != 0 {
                return Err(format!("{what}: the byte length is not a multiple of 4"));
            }
            Ok(packed_f32(b))
        }
        Value::Array(a) => a
            .to_vec()
            .iter()
            .map(|x| match x {
                Value::Number(n) => Ok(*n as f32),
                Value::Integer(i) => Ok(*i as f32),
                _ => Err(format!("{what}: every element must be a number")),
            })
            .collect(),
        _ => Err(format!("{what}: expected bytes (float32) or an array of numbers")),
    }
}

fn value_tensor(v: &Value, what: &str) -> Result<Tensor, String> {
    let Value::Dict(d) = v else {
        return Err(format!("{what}: a tensor is a dict with \"shape\" and \"data\""));
    };
    let shape_v = d
        .get("shape")
        .ok_or_else(|| format!("{what}: the tensor has no \"shape\""))?;
    let Value::Array(sa) = shape_v else {
        return Err(format!("{what}: \"shape\" must be an array of integers"));
    };
    let mut shape = Vec::new();
    for s in sa.to_vec() {
        match s {
            Value::Number(n) if n >= 0.0 && n.fract() == 0.0 => shape.push(n as usize),
            Value::Integer(i) if i >= 0 => shape.push(i as usize),
            _ => return Err(format!("{what}: \"shape\" must be an array of non-negative integers")),
        }
    }
    let data = d
        .get("data")
        .ok_or_else(|| format!("{what}: the tensor has no \"data\""))?;
    let t = Tensor::float(shape, number_list(&data, what)?);
    t.check().map_err(|e| format!("{what}: {e}"))?;
    Ok(t)
}

thread_local! {
    static MODELS: RefCell<HashMap<u64, Rc<Model>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

fn model_of(args: &[Value]) -> Result<Rc<Model>, String> {
    let id = match args.first() {
        Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 => *n as u64,
        _ => return Err("the first argument must be a model handle from onnx_load()".into()),
    };
    MODELS
        .with(|m| m.borrow().get(&id).cloned())
        .ok_or_else(|| "the model is closed".to_string())
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "onnx_load" => {
            let Some(Value::Str(path)) = args.first() else {
                return Err("onnx_load(path): the path must be a string".into());
            };
            crate::security::require_file_read().map_err(|e| e.to_string())?;
            let bytes = std::fs::read(path.as_str()).map_err(|e| format!("cannot read '{path}': {e}"))?;
            let model = parse_model(&bytes).map_err(|e| format!("'{path}': {e}"))?;
            let id = NEXT.with(|n| {
                let id = n.get();
                n.set(id + 1);
                id
            });
            MODELS.with(|m| m.borrow_mut().insert(id, Rc::new(model)));
            Ok(Value::Number(id as f64))
        }
        "onnx_close" => {
            if let Some(Value::Number(n)) = args.first() {
                MODELS.with(|m| m.borrow_mut().remove(&(*n as u64)));
            }
            Ok(Value::Null)
        }
        "onnx_info" => {
            let m = model_of(args)?;
            let inputs = m
                .inputs()
                .iter()
                .map(|(n, d)| {
                    Value::Dict(SharedDict::from_pairs(vec![
                        ("name", Value::Str(n.clone().into())),
                        (
                            "shape",
                            Value::Array(SharedArray::new(d.iter().map(|x| Value::Number(*x as f64)).collect())),
                        ),
                    ]))
                })
                .collect();
            let outputs = m.outputs().iter().map(|n| Value::Str(n.clone().into())).collect();
            Ok(Value::Dict(SharedDict::from_pairs(vec![
                ("inputs", Value::Array(SharedArray::new(inputs))),
                ("outputs", Value::Array(SharedArray::new(outputs))),
            ])))
        }
        "onnx_run" => {
            let m = model_of(args)?;
            let given = args.get(1).ok_or("onnx_run(model, inputs)")?;
            let mut feeds = HashMap::new();
            let single = matches!(given, Value::Dict(d) if d.get("shape").is_some() && d.get("data").is_some());
            if single {
                let Some((name, _)) = m.inputs().first() else {
                    return Err("the model has no inputs".into());
                };
                feeds.insert(name.clone(), value_tensor(given, "input")?);
            } else if let Value::Dict(d) = given {
                for (name, _) in m.inputs() {
                    let v = d.get(name).ok_or_else(|| format!("missing input '{name}'"))?;
                    feeds.insert(name.clone(), value_tensor(&v, name)?);
                }
            } else {
                return Err("the inputs must be a dict of input name -> tensor, or one tensor".into());
            }
            let result = m.run(feeds)?;
            Ok(Value::Dict(SharedDict::from_pairs(
                result
                    .iter()
                    .map(|(n, t)| (n.clone(), tensor_value(t)))
                    .collect::<Vec<_>>(),
            )))
        }
        "f32_pack" => {
            let v = args.first().ok_or("f32_pack(array)")?;
            Ok(Value::Bytes(to_bytes(&number_list(v, "f32_pack")?)))
        }
        "f32_unpack" => {
            let v = args.first().ok_or("f32_unpack(bytes)")?;
            let f = number_list(v, "f32_unpack")?;
            Ok(Value::Array(SharedArray::new(
                f.iter().map(|x| Value::Number(f64::from(*x))).collect(),
            )))
        }
        "f32_len" => match args.first() {
            Some(Value::Bytes(b)) => Ok(Value::Number((b.len() / 4) as f64)),
            _ => Err("f32_len(bytes)".into()),
        },
        _ => match (args.first(), args.get(1)) {
            (Some(Value::Bytes(b)), Some(Value::Number(i))) if *i >= 0.0 && i.fract() == 0.0 => {
                let o = (*i as usize).checked_mul(4).ok_or("index too large")?;
                let c = b
                    .get(o..o + 4)
                    .ok_or_else(|| format!("f32_get: index {i} is past the end ({} values)", b.len() / 4))?;
                Ok(Value::Number(f64::from(f32::from_le_bytes([c[0], c[1], c[2], c[3]]))))
            }
            _ => Err("f32_get(bytes, index)".into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(shape: &[usize], f: Vec<f32>) -> Tensor {
        Tensor::float(shape.to_vec(), f)
    }

    fn seq(n: usize) -> Vec<f32> {
        (0..n).map(|i| ((i * 37 + 11) % 23) as f32 / 7.0 - 1.5).collect()
    }

    /// Straightforward convolution, the oracle for `conv2d`.
    fn conv_naive(x: &Tensor, w: &Tensor, b: Option<&[f32]>, p: &ConvParams) -> Tensor {
        let (n, c, h, wd) = (x.shape[0], x.shape[1], x.shape[2], x.shape[3]);
        let (m, cg, kh, kw) = (w.shape[0], w.shape[1], w.shape[2], w.shape[3]);
        let oh = (h + p.pads[0] + p.pads[2] - p.dilations[0] * (kh - 1) - 1) / p.strides[0] + 1;
        let ow = (wd + p.pads[1] + p.pads[3] - p.dilations[1] * (kw - 1) - 1) / p.strides[1] + 1;
        let mg = m / p.group;
        let mut out = vec![0f32; n * m * oh * ow];
        for ni in 0..n {
            for oc in 0..m {
                let g = oc / mg;
                for oy in 0..oh {
                    for ox in 0..ow {
                        let mut s = b.map_or(0.0, |b| b[oc]);
                        for ci in 0..cg {
                            for ky in 0..kh {
                                for kx in 0..kw {
                                    let iy = (oy * p.strides[0] + ky * p.dilations[0]) as isize - p.pads[0] as isize;
                                    let ix = (ox * p.strides[1] + kx * p.dilations[1]) as isize - p.pads[1] as isize;
                                    if iy >= 0 && iy < h as isize && ix >= 0 && ix < wd as isize {
                                        let xi = ((ni * c + g * cg + ci) * h + iy as usize) * wd + ix as usize;
                                        let wi = ((oc * cg + ci) * kh + ky) * kw + kx;
                                        s += x.f[xi] * w.f[wi];
                                    }
                                }
                            }
                        }
                        out[((ni * m + oc) * oh + oy) * ow + ox] = s;
                    }
                }
            }
        }
        t(&[n, m, oh, ow], out)
    }

    fn close(a: &Tensor, b: &Tensor) {
        assert_eq!(a.shape, b.shape);
        for (i, (x, y)) in a.f.iter().zip(&b.f).enumerate() {
            assert!((x - y).abs() < 1e-3, "value {i}: {x} vs {y}");
        }
    }

    #[test]
    fn conv_matches_the_naive_loop_for_every_layout() {
        let cases = [
            // (n, c, h, w, m, kh, kw, group, stride, pad, dilation)
            (1, 3, 9, 9, 8, 3, 3, 1, 1, 1, 1),
            (2, 4, 8, 10, 6, 1, 1, 1, 1, 0, 1),
            (1, 6, 11, 11, 6, 3, 3, 6, 2, 1, 1),
            (1, 4, 9, 9, 8, 3, 3, 2, 2, 0, 1),
            (1, 3, 12, 12, 5, 3, 3, 1, 1, 2, 2),
            (1, 5, 7, 7, 7, 5, 5, 1, 1, 2, 1),
        ];
        for (n, c, h, w, m, kh, kw, group, stride, pad, dil) in cases {
            let x = t(&[n, c, h, w], seq(n * c * h * w));
            let wt = t(
                &[m, c / group, kh, kw],
                seq(m * (c / group) * kh * kw).iter().map(|v| v * 0.3).collect(),
            );
            let bias = t(&[m], seq(m));
            let p = ConvParams {
                strides: [stride, stride],
                pads: [pad; 4],
                dilations: [dil, dil],
                group,
            };
            let got = conv2d(&x, &wt, Some(&bias), &p).unwrap();
            close(&got, &conv_naive(&x, &wt, Some(&bias.f), &p));
            let got = conv2d(&x, &wt, None, &p).unwrap();
            close(&got, &conv_naive(&x, &wt, None, &p));
        }
    }

    #[test]
    fn conv_with_many_channels_uses_every_tile_and_thread() {
        let (c, m, h) = (16, 24, 40);
        let x = t(&[1, c, h, h], seq(c * h * h));
        let wt = t(&[m, c, 1, 1], seq(m * c).iter().map(|v| v * 0.2).collect());
        let p = ConvParams {
            strides: [1, 1],
            pads: [0; 4],
            dilations: [1, 1],
            group: 1,
        };
        close(&conv2d(&x, &wt, None, &p).unwrap(), &conv_naive(&x, &wt, None, &p));
    }

    #[test]
    fn broadcasting_prelu_and_add() {
        let x = t(&[1, 2, 2, 2], vec![-1.0, 2.0, -3.0, 4.0, -1.0, 2.0, -3.0, 4.0]);
        let slope = t(&[2, 1, 1], vec![0.5, 2.0]);
        let r = binary(&x, &slope, |v, s| if v >= 0.0 { v } else { v * s }).unwrap();
        assert_eq!(r.f, vec![-0.5, 2.0, -1.5, 4.0, -2.0, 2.0, -6.0, 4.0]);
        let sum = binary(
            &t(&[2, 3], vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]),
            &t(&[3], vec![10.0, 20.0, 30.0]),
            |a, b| a + b,
        )
        .unwrap();
        assert_eq!(sum.f, vec![11.0, 22.0, 33.0, 14.0, 25.0, 36.0]);
        assert!(binary(&t(&[2], vec![1.0, 2.0]), &t(&[3], vec![1.0, 2.0, 3.0]), |a, b| a + b).is_err());
    }

    #[test]
    fn transpose_pad_reshape_concat() {
        let a = t(&[1, 2, 3], vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(transpose(&a, &[2, 0, 1]).unwrap().shape, vec![3, 1, 2]);
        assert_eq!(transpose(&a, &[2, 0, 1]).unwrap().f, vec![1.0, 4.0, 2.0, 5.0, 3.0, 6.0]);
        let p = pad_tensor(
            &t(&[1, 1, 2, 2], vec![1.0, 2.0, 3.0, 4.0]),
            &[0, 0, 1, 0, 0, 0, 0, 2],
            0.0,
        )
        .unwrap();
        assert_eq!(p.shape, vec![1, 1, 3, 4]);
        assert_eq!(p.f, vec![0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 3.0, 4.0, 0.0, 0.0]);
        let r = reshape(&a, &[0, -1]).unwrap();
        assert_eq!(r.shape, vec![1, 6]);
        assert!(reshape(&a, &[4, 2]).is_err());
        let c = concat(
            &[
                Rc::new(t(&[2, 1], vec![1.0, 2.0])),
                Rc::new(t(&[2, 2], vec![3.0, 4.0, 5.0, 6.0])),
            ],
            1,
        )
        .unwrap();
        assert_eq!(c.shape, vec![2, 3]);
        assert_eq!(c.f, vec![1.0, 3.0, 4.0, 2.0, 5.0, 6.0]);
    }

    #[test]
    fn pooling_resize_gemm() {
        let x = t(&[1, 1, 4, 4], (1..=16).map(|v| v as f32).collect());
        let p = max_pool(
            &x,
            &PoolParams {
                kernel: [2, 2],
                strides: [2, 2],
                pads: [0; 4],
                ceil: false,
            },
        )
        .unwrap();
        assert_eq!(p.f, vec![6.0, 8.0, 14.0, 16.0]);
        assert_eq!(global_avg_pool(&x).unwrap().f, vec![8.5]);
        let small = t(&[1, 1, 2, 2], vec![1.0, 2.0, 3.0, 4.0]);
        let up = resize(&small, [4, 4], [2.0, 2.0], false, Coord::Asymmetric, "floor").unwrap();
        assert_eq!(
            up.f,
            vec![1.0, 1.0, 2.0, 2.0, 1.0, 1.0, 2.0, 2.0, 3.0, 3.0, 4.0, 4.0, 3.0, 3.0, 4.0, 4.0]
        );
        let lin = resize(&small, [3, 3], [1.5, 1.5], true, Coord::AlignCorners, "floor").unwrap();
        assert!((lin.f[4] - 2.5).abs() < 1e-5);
        let g = gemm(
            &t(&[1, 2], vec![1.0, 2.0]),
            &t(&[3, 2], vec![1.0, 0.0, 0.0, 1.0, 1.0, 1.0]),
            Some(&t(&[3], vec![0.5, 0.5, 0.5])),
            1.0,
            1.0,
            false,
            true,
        )
        .unwrap();
        assert_eq!(g.f, vec![1.5, 2.5, 3.5]);
    }

    // A tiny protobuf writer so a whole model can be built and parsed in a test.
    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }
    fn field(num: u32, wire: u8, body: &[u8], out: &mut Vec<u8>) {
        varint((u64::from(num) << 3) | u64::from(wire), out);
        if wire == 2 {
            varint(body.len() as u64, out);
        }
        out.extend_from_slice(body);
    }
    fn text(num: u32, s: &str, out: &mut Vec<u8>) {
        field(num, 2, s.as_bytes(), out);
    }
    fn tensor_proto(name: &str, dims: &[i64], dtype: u64, raw: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        for d in dims {
            let mut v = Vec::new();
            varint(*d as u64, &mut v);
            field(1, 0, &v, &mut b);
        }
        let mut v = Vec::new();
        varint(dtype, &mut v);
        field(2, 0, &v, &mut b);
        text(8, name, &mut b);
        field(9, 2, raw, &mut b);
        b
    }
    fn node_proto(op: &str, ins: &[&str], outs: &[&str], attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut b = Vec::new();
        for i in ins {
            text(1, i, &mut b);
        }
        for o in outs {
            text(2, o, &mut b);
        }
        text(4, op, &mut b);
        for a in attrs {
            field(5, 2, a, &mut b);
        }
        b
    }
    fn ints_attr(name: &str, vals: &[i64]) -> Vec<u8> {
        let mut b = Vec::new();
        text(1, name, &mut b);
        let mut packed = Vec::new();
        for v in vals {
            varint(*v as u64, &mut packed);
        }
        field(8, 2, &packed, &mut b);
        let mut ty = Vec::new();
        varint(7, &mut ty);
        field(20, 0, &ty, &mut b);
        b
    }
    fn value_info(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for d in dims {
            let mut dv = Vec::new();
            let mut v = Vec::new();
            varint(*d, &mut v);
            field(1, 0, &v, &mut dv);
            field(1, 2, &dv, &mut shape);
        }
        let mut tt = Vec::new();
        field(2, 2, &shape, &mut tt);
        let mut ty = Vec::new();
        field(1, 2, &tt, &mut ty);
        let mut b = Vec::new();
        text(1, name, &mut b);
        field(2, 2, &ty, &mut b);
        b
    }
    fn f32_raw(v: &[f32]) -> Vec<u8> {
        to_bytes(v)
    }

    #[test]
    fn a_whole_model_parses_and_runs() {
        // y = reshape(prelu(conv(x, w) + 1), [1, -1])
        let mut g = Vec::new();
        field(
            1,
            2,
            &node_proto("Conv", &["x", "w", "b"], &["c"], &[ints_attr("pads", &[0, 0, 0, 0])]),
            &mut g,
        );
        field(1, 2, &node_proto("PRelu", &["c", "s"], &["p"], &[]), &mut g);
        field(1, 2, &node_proto("Reshape", &["p", "shape"], &["y"], &[]), &mut g);
        field(
            5,
            2,
            &tensor_proto("w", &[1, 1, 2, 2], 1, &f32_raw(&[1.0, 0.0, 0.0, -1.0])),
            &mut g,
        );
        field(5, 2, &tensor_proto("b", &[1], 1, &f32_raw(&[1.0])), &mut g);
        field(5, 2, &tensor_proto("s", &[1, 1, 1], 1, &f32_raw(&[0.5])), &mut g);
        let shape_raw: Vec<u8> = [1i64, -1].iter().flat_map(|v| v.to_le_bytes()).collect();
        field(5, 2, &tensor_proto("shape", &[2], 7, &shape_raw), &mut g);
        field(11, 2, &value_info("x", &[1, 1, 3, 3]), &mut g);
        field(12, 2, &value_info("y", &[1, 4]), &mut g);
        let mut model = Vec::new();
        field(7, 2, &g, &mut model);

        let m = parse_model(&model).unwrap();
        assert_eq!(m.inputs()[0].0, "x");
        assert_eq!(m.outputs(), ["y"]);
        let mut feeds = HashMap::new();
        feeds.insert("x".to_string(), t(&[1, 1, 3, 3], (1..=9).map(|v| v as f32).collect()));
        let out = m.run(feeds).unwrap();
        // conv: x[0,0] - x[1,1] + 1 per window: 1-5+1=-3, 2-6+1=-3, 4-8+1=-3, 5-9+1=-3 -> prelu 0.5
        assert_eq!(out[0].1.shape, vec![1, 4]);
        assert_eq!(out[0].1.f, vec![-1.5; 4]);

        let mut bad = HashMap::new();
        bad.insert("x".to_string(), t(&[1, 1, 4, 4], vec![0.0; 16]));
        assert!(m.run(bad).unwrap_err().contains("expects"));
    }

    #[test]
    fn unsupported_operators_are_named_at_load() {
        let mut g = Vec::new();
        field(1, 2, &node_proto("LSTM", &["x"], &["y"], &[]), &mut g);
        let mut model = Vec::new();
        field(7, 2, &g, &mut model);
        assert!(parse_model(&model).err().unwrap().contains("LSTM"));
        assert!(parse_model(&[1, 2, 3]).is_err());
    }

    #[test]
    fn float_bytes_round_trip() {
        let v = Value::Array(SharedArray::new(vec![Value::Number(1.5), Value::Number(-2.0)]));
        let Value::Bytes(b) = dispatch("f32_pack", &[v]).unwrap() else {
            panic!("bytes")
        };
        assert_eq!(b.len(), 8);
        let got = dispatch("f32_get", &[Value::Bytes(b.clone()), Value::Number(1.0)]).unwrap();
        assert!(matches!(got, Value::Number(n) if n == -2.0));
        assert!(dispatch("f32_get", &[Value::Bytes(b), Value::Number(2.0)]).is_err());
    }
}
