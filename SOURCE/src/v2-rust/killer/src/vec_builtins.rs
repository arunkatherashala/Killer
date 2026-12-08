//! Dense vector store and vector math builtins.
//!
//! `vec_new(dim)` returns a handle (a dict `{type: "vec_store", id, dim}`); the data lives in a
//! process-wide registry behind a `Mutex`, so handles are valid on every thread and no Killer
//! value is ever stored there (metadata is kept as JSON text). Free a store with `vec_free`.
//!
//! Builtins: vec_new, vec_add, vec_search, vec_get, vec_delete, vec_len, vec_clear, vec_free,
//! vec_save, vec_load, cosine, dot, norm, top_k.
//!
//! File format (little endian): "KVEC1\n", u32 dim, u64 count, then per entry
//! u32 id_len, id bytes, u32 meta_len, meta JSON bytes, dim x f32. The loader validates every
//! length against the bytes that remain, so a corrupt or hostile file cannot over-allocate.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::error::VmError;
use crate::inference::vector_store::{cosine_from_parts, TopK};
use crate::simd_ops::{dot_f32_with, norm_f32_with, F32Backend};
use crate::value::{SharedArray, SharedDict, Value};

const MAGIC: &[u8] = b"KVEC1\n";
const MAX_DIM: usize = 65_536;

struct Entry {
    id: String,
    /// `norm_f32_with(store.backend, row)`, kept so a search computes one dot product per entry.
    norm: f32,
    meta: String, // JSON text
}

struct Store {
    dim: usize,
    entries: Vec<Entry>,
    /// The vectors, row `i` (of entry `i`) at `data[i * dim..(i + 1) * dim]`.
    data: Vec<f32>,
    index: HashMap<String, usize>,
    /// Kernel set for norms and searches (`simd_ops::f32_backend()`; fixed per store so the cached
    /// norms and the search kernel always agree).
    backend: F32Backend,
}

impl Store {
    fn new(dim: usize, backend: F32Backend) -> Self {
        Store {
            dim,
            entries: Vec::new(),
            data: Vec::new(),
            index: HashMap::new(),
            backend,
        }
    }

    fn row(&self, i: usize) -> &[f32] {
        &self.data[i * self.dim..(i + 1) * self.dim]
    }

    /// Append an entry (`vec.len() == dim`); the caller updates `index`.
    fn push(&mut self, id: String, vec: &[f32], meta: String) {
        let norm = norm_f32_with(self.backend, vec);
        self.data.extend_from_slice(vec);
        self.entries.push(Entry { id, norm, meta });
    }

    /// Overwrite entry `i` (`vec.len() == dim`).
    fn set(&mut self, i: usize, id: String, vec: &[f32], meta: String) {
        let norm = norm_f32_with(self.backend, vec);
        let d = self.dim;
        self.data[i * d..(i + 1) * d].copy_from_slice(vec);
        self.entries[i] = Entry { id, norm, meta };
    }

    /// Remove entry `i` by moving the last one into its place (like `Vec::swap_remove`).
    fn swap_remove(&mut self, i: usize) {
        let (d, last) = (self.dim, self.entries.len() - 1);
        if i != last {
            self.data.copy_within(last * d..(last + 1) * d, i * d);
        }
        self.data.truncate(last * d);
        self.entries.swap_remove(i);
    }

    /// The `k` best entries for `q` by cosine similarity, best first (order: see `TopK`), as
    /// `(score, entry index)`. One dot product per entry (norms are cached), no per-entry allocation.
    /// `q.len()` must equal `self.dim`. Entries whose metadata does not match `filter` are skipped.
    fn search(&self, q: &[f32], k: usize, filter: Option<&SharedDict>) -> Vec<(f32, usize)> {
        if k == 0 {
            return Vec::new();
        }
        let backend = self.backend;
        let qn = norm_f32_with(backend, q);
        let mut top = TopK::new(k, self.entries.len());
        for (i, (e, row)) in self.entries.iter().zip(self.data.chunks_exact(self.dim)).enumerate() {
            if let Some(f) = filter {
                if !matches_filter(&meta_to_value(&e.meta), f) {
                    continue;
                }
            }
            top.push(cosine_from_parts(dot_f32_with(backend, row, q), e.norm, qn), i);
        }
        top.into_sorted()
    }
}

static REGISTRY: Mutex<Option<HashMap<u64, Store>>> = Mutex::new(None);
static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn err<T>(msg: impl Into<String>) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg.into()))
}

fn with_store<R>(id: u64, f: impl FnOnce(&mut Store) -> Result<R, VmError>) -> Result<R, VmError> {
    let mut g = REGISTRY.lock().unwrap_or_else(|p| p.into_inner());
    match g.as_mut().and_then(|m| m.get_mut(&id)) {
        Some(s) => f(s),
        None => err("vector store handle is not valid (freed, or never created)"),
    }
}

fn register(store: Store) -> Value {
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dim = store.dim;
    REGISTRY
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(id, store);
    Value::Dict(SharedDict::from_pairs(vec![
        ("type".to_string(), Value::Str("vec_store".to_string().into())),
        ("id".to_string(), Value::Number(id as f64)),
        ("dim".to_string(), Value::Number(dim as f64)),
    ]))
}

fn handle_id(v: &Value, who: &str) -> Result<u64, VmError> {
    if let Value::Dict(d) = v {
        if let (Some(Value::Str(t)), Some(Value::Number(id))) = (d.get("type"), d.get("id")) {
            if t == "vec_store" {
                return Ok(id as u64);
            }
        }
    }
    err(format!("{}() expects a store from vec_new()/vec_load()", who))
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        _ => None,
    }
}

fn floats(v: &Value, who: &str) -> Result<Vec<f32>, VmError> {
    match v {
        Value::Array(a) => a
            .clone_elements()
            .iter()
            .map(|x| match num(x) {
                Some(n) if n.is_finite() => Ok(n as f32),
                Some(_) => err(format!("{}(): vector contains NaN or infinity", who)),
                None => err(format!(
                    "{}(): vector elements must be numbers, got {}",
                    who,
                    x.type_name()
                )),
            })
            .collect(),
        other => err(format!(
            "{}() expects an array of numbers, got {}",
            who,
            other.type_name()
        )),
    }
}

fn to_array(v: &[f32]) -> Value {
    Value::Array(SharedArray::new(v.iter().map(|x| Value::Number(*x as f64)).collect()))
}

fn id_string(v: &Value, who: &str) -> Result<String, VmError> {
    match v {
        Value::Str(s) => Ok(s.clone().into_string()),
        Value::Number(n) if n.fract() == 0.0 => Ok(format!("{}", *n as i64)),
        Value::Integer(i) => Ok(i.to_string()),
        other => err(format!(
            "{}(): id must be a string or whole number, got {}",
            who,
            other.type_name()
        )),
    }
}

fn meta_to_value(meta: &str) -> Value {
    crate::json_lang::parse(meta).unwrap_or(Value::Null)
}

/// Does `meta` contain every key/value pair of `filter`? (equality on top-level keys)
fn matches_filter(meta: &Value, filter: &SharedDict) -> bool {
    let Value::Dict(m) = meta else { return filter.is_empty() };
    filter.iter().all(|(k, want)| match m.get(&k) {
        Some(have) => values_equal(&have, &want),
        None => false,
    })
}

fn values_equal(a: &Value, b: &Value) -> bool {
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        _ => match (a, b) {
            (Value::Str(x), Value::Str(y)) => x == y,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Null, Value::Null) => true,
            // anything else (arrays, dicts) compares by JSON text
            _ => match (crate::json_lang::stringify(a, 0), crate::json_lang::stringify(b, 0)) {
                (Ok(x), Ok(y)) => x == y,
                _ => false,
            },
        },
    }
}

// --- math -----------------------------------------------------------------------
//
// `dot`, `norm`, `cosine` and `top_k` read the numbers straight out of the array (no copy of the
// `Value`s) into a per-thread f64 scratch buffer and run the kernels of `simd_ops` (AVX2 + FMA when
// the CPU has them). Values keep full f64 precision; before 2026-12 they were rounded to f32 first.

/// Scratch buffers kept larger than this (in elements) are freed after the call.
const SCRATCH_KEEP: usize = 1 << 16;

thread_local! {
    static SCRATCH: std::cell::RefCell<(Vec<f64>, Vec<f64>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Copy the numbers of array `v` into `buf` (cleared first). Errors name `who` and match the
/// checks of `floats`: non-arrays, non-numbers, NaN and infinity are rejected.
fn fill_f64(buf: &mut Vec<f64>, v: &Value, who: &str) -> Result<(), VmError> {
    buf.clear();
    let Value::Array(a) = v else {
        return err(format!("{}() expects an array of numbers, got {}", who, v.type_name()));
    };
    let items = a.borrow();
    buf.reserve(items.len());
    for x in items.iter() {
        match x {
            Value::Number(n) if n.is_finite() => buf.push(*n),
            Value::Integer(i) => buf.push(*i as f64),
            Value::Number(_) => return err(format!("{}(): vector contains NaN or infinity", who)),
            other => {
                return err(format!(
                    "{}(): vector elements must be numbers, got {}",
                    who,
                    other.type_name()
                ))
            }
        }
    }
    Ok(())
}

fn trim_scratch(buf: &mut Vec<f64>) {
    if buf.capacity() > SCRATCH_KEEP {
        *buf = Vec::new();
    }
}

/// Run `f` on the f64 contents of one array argument.
fn with_one<R>(v: &Value, who: &str, f: impl FnOnce(&[f64]) -> R) -> Result<R, VmError> {
    SCRATCH.with(|s| {
        let mut s = s.borrow_mut();
        let r = fill_f64(&mut s.0, v, who).map(|_| f(&s.0));
        trim_scratch(&mut s.0);
        r
    })
}

/// Run `f` on the f64 contents of two array arguments of equal length.
fn with_pair<R>(args: &[Value], who: &str, f: impl FnOnce(&[f64], &[f64]) -> R) -> Result<R, VmError> {
    let [a, b] = args else {
        return err(format!("{}(a, b) expects two arrays", who));
    };
    SCRATCH.with(|s| {
        let mut s = s.borrow_mut();
        let (x, y) = &mut *s;
        let r = fill_f64(x, a, who).and_then(|_| fill_f64(y, b, who)).and_then(|_| {
            if x.len() != y.len() {
                return err(format!(
                    "{}(): vectors differ in length ({} vs {})",
                    who,
                    x.len(),
                    y.len()
                ));
            }
            Ok(f(x, y))
        });
        trim_scratch(x);
        trim_scratch(y);
        r
    })
}

/// Dot product (SIMD when available, see `simd_ops::dot_f64`).
pub fn dot(a: &[f64], b: &[f64]) -> f64 {
    crate::simd_ops::dot_f64(a, b)
}

pub fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// Cosine similarity; 0 when either vector has (near) zero length.
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let (ab, aa, bb) = crate::simd_ops::dot3_f64(a, b);
    let (na, nb) = (aa.sqrt(), bb.sqrt());
    if na < 1e-12 || nb < 1e-12 {
        0.0
    } else {
        ab / (na * nb)
    }
}

/// Indices of the `k` largest scores, best first (ties keep the earlier index first).
/// NaN scores are never selected. Selects the `k` best in linear time, then sorts only those.
pub fn top_k_indices(scores: &[f64], k: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..scores.len()).filter(|&i| !scores[i].is_nan()).collect();
    // a strict total order (no NaN left): higher score first, then lower index
    let order = |a: &usize, b: &usize| {
        scores[*b]
            .partial_cmp(&scores[*a])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.cmp(b))
    };
    if k == 0 {
        return Vec::new();
    }
    if k < idx.len() {
        idx.select_nth_unstable_by(k - 1, order);
        idx.truncate(k);
    }
    idx.sort_unstable_by(order);
    idx
}

// --- persistence ------------------------------------------------------------------

fn serialize(s: &Store) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(s.dim as u32).to_le_bytes());
    out.extend_from_slice(&(s.entries.len() as u64).to_le_bytes());
    for (i, e) in s.entries.iter().enumerate() {
        out.extend_from_slice(&(e.id.len() as u32).to_le_bytes());
        out.extend_from_slice(e.id.as_bytes());
        out.extend_from_slice(&(e.meta.len() as u32).to_le_bytes());
        out.extend_from_slice(e.meta.as_bytes());
        for x in s.row(i) {
            out.extend_from_slice(&x.to_le_bytes());
        }
    }
    out
}

struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if n > self.b.len() - self.pos {
            return Err("file is truncated or corrupt".to_string());
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
}

fn deserialize(bytes: &[u8]) -> Result<Store, String> {
    if !bytes.starts_with(MAGIC) {
        return Err("not a Killer vector store file".to_string());
    }
    let mut r = Reader {
        b: bytes,
        pos: MAGIC.len(),
    };
    let dim = r.u32()? as usize;
    if dim == 0 || dim > MAX_DIM {
        return Err("invalid dimension".to_string());
    }
    let count = r.u64()?;
    let mut store = Store::new(dim, crate::simd_ops::f32_backend());
    for _ in 0..count {
        let idl = r.u32()? as usize;
        let id = String::from_utf8(r.take(idl)?.to_vec()).map_err(|_| "id is not UTF-8".to_string())?;
        let ml = r.u32()? as usize;
        let meta = String::from_utf8(r.take(ml)?.to_vec()).map_err(|_| "metadata is not UTF-8".to_string())?;
        let raw = r.take(dim.checked_mul(4).ok_or("bad dimension")?)?;
        let vec: Vec<f32> = raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect();
        if store.index.insert(id.clone(), store.entries.len()).is_some() {
            return Err("duplicate id in file".to_string());
        }
        store.push(id, &vec, meta);
    }
    if r.pos != bytes.len() {
        return Err("trailing bytes after the last entry".to_string());
    }
    Ok(store)
}

// --- builtins -----------------------------------------------------------------------

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    Some(match name {
        "vec_new" => match args {
            [d] => match num(d) {
                Some(n) if n >= 1.0 && n.fract() == 0.0 && (n as usize) <= MAX_DIM => {
                    Ok(register(Store::new(n as usize, crate::simd_ops::f32_backend())))
                }
                _ => err(format!(
                    "vec_new(dim): dim must be a whole number from 1 to {}",
                    MAX_DIM
                )),
            },
            _ => err("vec_new(dim) expects 1 argument"),
        },
        "vec_add" => (|| {
            if args.len() < 3 || args.len() > 4 {
                return err("vec_add(store, id, vector[, meta]) expects 3 or 4 arguments");
            }
            let sid = handle_id(&args[0], "vec_add")?;
            let id = id_string(&args[1], "vec_add")?;
            let vec = floats(&args[2], "vec_add")?;
            let meta = match args.get(3) {
                None | Some(Value::Null) => "null".to_string(),
                Some(m) => crate::json_lang::stringify(m, 0).map_err(VmError::runtime_error)?,
            };
            with_store(sid, |s| {
                if vec.len() != s.dim {
                    return err(format!(
                        "vec_add(): vector has {} elements but the store dimension is {}",
                        vec.len(),
                        s.dim
                    ));
                }
                match s.index.get(&id) {
                    Some(&i) => s.set(i, id, &vec, meta),
                    None => {
                        s.index.insert(id.clone(), s.entries.len());
                        s.push(id, &vec, meta);
                    }
                }
                Ok(Value::Number(s.entries.len() as f64))
            })
        })(),
        "vec_search" => (|| {
            if args.len() < 3 || args.len() > 4 {
                return err("vec_search(store, query, k[, filter]) expects 3 or 4 arguments");
            }
            let sid = handle_id(&args[0], "vec_search")?;
            let q = floats(&args[1], "vec_search")?;
            let k = match num(&args[2]) {
                Some(n) if n >= 0.0 => n as usize,
                _ => return err("vec_search(): k must be a non-negative number"),
            };
            let filter = match args.get(3) {
                None | Some(Value::Null) => None,
                Some(Value::Dict(d)) => Some(d.clone()),
                Some(_) => return err("vec_search(): filter must be a dict"),
            };
            let hits: Vec<(f32, String, String)> = with_store(sid, |s| {
                if q.len() != s.dim {
                    return err(format!(
                        "vec_search(): query has {} elements but the store dimension is {}",
                        q.len(),
                        s.dim
                    ));
                }
                Ok(s.search(&q, k, filter.as_ref())
                    .into_iter()
                    .map(|(sc, i)| (sc, s.entries[i].id.clone(), s.entries[i].meta.clone()))
                    .collect())
            })?;
            Ok(Value::Array(SharedArray::new(
                hits.into_iter()
                    .map(|(score, id, meta)| {
                        Value::Dict(SharedDict::from_pairs(vec![
                            ("id".to_string(), Value::Str(id.into())),
                            ("score".to_string(), Value::Number(score as f64)),
                            ("meta".to_string(), meta_to_value(&meta)),
                        ]))
                    })
                    .collect(),
            )))
        })(),
        "vec_get" => (|| match args {
            [h, id] => {
                let sid = handle_id(h, "vec_get")?;
                let id = id_string(id, "vec_get")?;
                with_store(sid, |s| {
                    Ok(match s.index.get(&id) {
                        Some(&i) => Value::Dict(SharedDict::from_pairs(vec![
                            ("id".to_string(), Value::Str(id.clone().into())),
                            ("vector".to_string(), to_array(s.row(i))),
                            ("meta".to_string(), meta_to_value(&s.entries[i].meta)),
                        ])),
                        None => Value::Null,
                    })
                })
            }
            _ => err("vec_get(store, id) expects 2 arguments"),
        })(),
        "vec_delete" => (|| match args {
            [h, id] => {
                let sid = handle_id(h, "vec_delete")?;
                let id = id_string(id, "vec_delete")?;
                with_store(sid, |s| match s.index.remove(&id) {
                    Some(i) => {
                        s.swap_remove(i);
                        if i < s.entries.len() {
                            let moved = s.entries[i].id.clone();
                            s.index.insert(moved, i);
                        }
                        Ok(Value::Bool(true))
                    }
                    None => Ok(Value::Bool(false)),
                })
            }
            _ => err("vec_delete(store, id) expects 2 arguments"),
        })(),
        "vec_len" => (|| match args {
            [h] => with_store(handle_id(h, "vec_len")?, |s| Ok(Value::Number(s.entries.len() as f64))),
            _ => err("vec_len(store) expects 1 argument"),
        })(),
        "vec_clear" => (|| match args {
            [h] => with_store(handle_id(h, "vec_clear")?, |s| {
                s.entries.clear();
                s.data.clear();
                s.index.clear();
                Ok(Value::Null)
            }),
            _ => err("vec_clear(store) expects 1 argument"),
        })(),
        "vec_free" => (|| match args {
            [h] => {
                let id = handle_id(h, "vec_free")?;
                let removed = REGISTRY
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_mut()
                    .and_then(|m| m.remove(&id))
                    .is_some();
                Ok(Value::Bool(removed))
            }
            _ => err("vec_free(store) expects 1 argument"),
        })(),
        "vec_save" => (|| match args {
            [h, Value::Str(path)] => {
                crate::security::require_file_write()?;
                let bytes = with_store(handle_id(h, "vec_save")?, |s| Ok(serialize(s)))?;
                // write to a sibling temp file first so a crash never leaves a half-written store
                let tmp = format!("{}.tmp", path);
                std::fs::write(&tmp, &bytes)
                    .and_then(|_| std::fs::rename(&tmp, path))
                    .map_err(|e| {
                        let _ = std::fs::remove_file(&tmp);
                        VmError::runtime_error(format!("vec_save: {}", e))
                    })?;
                Ok(Value::Number(bytes.len() as f64))
            }
            _ => err("vec_save(store, path) expects a store and a path string"),
        })(),
        "vec_load" => (|| match args {
            [Value::Str(path)] => {
                crate::security::require_file_read()?;
                let bytes = std::fs::read(path).map_err(|e| VmError::runtime_error(format!("vec_load: {}", e)))?;
                let store = deserialize(&bytes).map_err(|e| VmError::runtime_error(format!("vec_load: {}", e)))?;
                Ok(register(store))
            }
            _ => err("vec_load(path) expects a path string"),
        })(),
        "cosine" => with_pair(args, "cosine", |a, b| Value::Number(cosine(a, b))),
        "dot" => with_pair(args, "dot", |a, b| Value::Number(dot(a, b))),
        "norm" => match args {
            [a] => with_one(a, "norm", |a| Value::Number(norm(a))),
            _ => err("norm(a) expects 1 argument"),
        },
        "top_k" => (|| match args {
            [a, k] => {
                let k = match num(k) {
                    Some(n) if n >= 0.0 => n as usize,
                    _ => {
                        // the scores are checked first, as before
                        with_one(a, "top_k", |_| ())?;
                        return err("top_k(scores, k): k must be a non-negative number");
                    }
                };
                let best = with_one(a, "top_k", |scores| top_k_indices(scores, k))?;
                Ok(Value::Array(SharedArray::new(
                    best.into_iter().map(|i| Value::Number(i as f64)).collect(),
                )))
            }
            _ => err("top_k(scores, k) expects 2 arguments"),
        })(),
        _ => return None,
    })
}

pub const NAMES: &[&str] = &[
    "vec_new",
    "vec_add",
    "vec_search",
    "vec_get",
    "vec_delete",
    "vec_len",
    "vec_clear",
    "vec_free",
    "vec_save",
    "vec_load",
    "cosine",
    "dot",
    "norm",
    "top_k",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn arr(v: &[f64]) -> Value {
        Value::Array(SharedArray::new(v.iter().map(|x| Value::Number(*x)).collect()))
    }
    fn s(x: &str) -> Value {
        Value::Str(x.to_string().into())
    }
    fn n(x: f64) -> Value {
        Value::Number(x)
    }
    fn ok(name: &str, args: &[Value]) -> Value {
        call(name, args).unwrap().unwrap()
    }

    #[test]
    fn math_basics() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-12);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-12);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(dot(&[1.0, 2.0], &[3.0, 4.0]), 11.0);
        assert_eq!(norm(&[3.0, 4.0]), 5.0);
        assert_eq!(top_k_indices(&[0.1, 0.9, 0.5, 0.9], 3), vec![1, 3, 2]);
        assert_eq!(top_k_indices(&[], 3), Vec::<usize>::new());
        assert!(call("dot", &[arr(&[1.0]), arr(&[1.0, 2.0])]).unwrap().is_err());
    }

    #[test]
    fn add_search_filter_delete_upsert() {
        let st = ok("vec_new", &[n(2.0)]);
        let meta = |c: &str| Value::Dict(SharedDict::from_pairs(vec![("cat".to_string(), s(c))]));
        ok("vec_add", &[st.clone(), s("a"), arr(&[1.0, 0.0]), meta("x")]);
        ok("vec_add", &[st.clone(), s("b"), arr(&[0.9, 0.1]), meta("y")]);
        ok("vec_add", &[st.clone(), s("c"), arr(&[0.0, 1.0]), meta("x")]);
        assert_eq!(ok("vec_len", std::slice::from_ref(&st)), n(3.0));
        let hits = match ok("vec_search", &[st.clone(), arr(&[1.0, 0.0]), n(2.0)]) {
            Value::Array(a) => a.clone_elements(),
            _ => panic!(),
        };
        assert_eq!(hits.len(), 2);
        let first = match &hits[0] {
            Value::Dict(d) => d.get("id").unwrap(),
            _ => panic!(),
        };
        assert_eq!(first, s("a"));
        // filter on metadata
        let f = Value::Dict(SharedDict::from_pairs(vec![("cat".to_string(), s("y"))]));
        let hits = match ok("vec_search", &[st.clone(), arr(&[0.0, 1.0]), n(5.0), f]) {
            Value::Array(a) => a.clone_elements(),
            _ => panic!(),
        };
        assert_eq!(hits.len(), 1);
        // upsert keeps the count
        ok("vec_add", &[st.clone(), s("a"), arr(&[0.0, 1.0])]);
        assert_eq!(ok("vec_len", std::slice::from_ref(&st)), n(3.0));
        // delete (swap_remove) keeps the index consistent
        assert_eq!(ok("vec_delete", &[st.clone(), s("a")]), Value::Bool(true));
        assert_eq!(ok("vec_delete", &[st.clone(), s("a")]), Value::Bool(false));
        assert!(matches!(ok("vec_get", &[st.clone(), s("c")]), Value::Dict(_)));
        assert!(matches!(ok("vec_get", &[st.clone(), s("b")]), Value::Dict(_)));
        // dimension mismatch is an error
        assert!(call("vec_add", &[st.clone(), s("z"), arr(&[1.0])]).unwrap().is_err());
        assert!(call("vec_search", &[st.clone(), arr(&[1.0, 2.0, 3.0]), n(1.0)])
            .unwrap()
            .is_err());
        assert_eq!(ok("vec_free", std::slice::from_ref(&st)), Value::Bool(true));
        assert!(call("vec_len", &[st]).unwrap().is_err());
    }

    // --- #80: SIMD search vs the scalar path -------------------------------------------------

    /// Deterministic xorshift64* numbers in [-1, 1).
    struct Rng(u64);
    impl Rng {
        fn f(&mut self) -> f32 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            let x = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
            ((x >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
        }
        fn vec(&mut self, dim: usize) -> Vec<f32> {
            (0..dim).map(|_| self.f()).collect()
        }
    }

    fn store_of(dim: usize, rows: &[Vec<f32>], backend: F32Backend) -> Store {
        let mut st = Store::new(dim, backend);
        for (i, r) in rows.iter().enumerate() {
            st.index.insert(format!("e{}", i), i);
            st.push(format!("e{}", i), r, "null".to_string());
        }
        st
    }

    /// The pre-#80 `vec_search` scan: scalar cosine per entry, then a full stable sort.
    fn old_search(rows: &[Vec<f32>], q: &[f32], k: usize) -> Vec<(f32, usize)> {
        let mut scored: Vec<(f32, usize)> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (
                    crate::inference::vector_store::cosine_similarity_with(F32Backend::Scalar, r, q),
                    i,
                )
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        scored.truncate(k);
        scored
    }

    /// Documented bound for |SIMD cosine - scalar cosine| of `dim`-element vectors.
    fn tol(dim: usize) -> f32 {
        2.0 * (dim as f32 + 2.0) * f32::EPSILON
    }

    fn dims() -> Vec<usize> {
        (1..=70).chain([384, 768, 1536]).collect()
    }

    #[test]
    fn simd_search_matches_scalar_for_all_dims() {
        let native = crate::simd_ops::f32_backend_native();
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut worst = 0.0f32;
        for dim in dims() {
            let n = if dim > 100 { 120 } else { 300 };
            let mut rows: Vec<Vec<f32>> = (0..n).map(|_| rng.vec(dim)).collect();
            // exact duplicates: equal scores on both paths, so ties must break by index
            rows[n - 1] = rows[3].clone();
            rows[n - 2] = rows[3].clone();
            let (fast, slow) = (store_of(dim, &rows, native), store_of(dim, &rows, F32Backend::Scalar));
            for qi in 0..4 {
                let q = if qi == 0 { rows[3].clone() } else { rng.vec(dim) };
                for k in [1, 10, n + 5] {
                    let a = fast.search(&q, k, None);
                    let b = slow.search(&q, k, None);
                    // the scalar path is bit-for-bit the old code (scores and order)
                    let old = old_search(&rows, &q, k);
                    assert_eq!(b.len(), old.len());
                    for (x, y) in b.iter().zip(&old) {
                        assert_eq!((x.0.to_bits(), x.1), (y.0.to_bits(), y.1), "dim {} k {}", dim, k);
                    }
                    assert_eq!(a.len(), b.len(), "dim {} k {}", dim, k);
                    for r in 0..a.len() {
                        let d = (a[r].0 - b[r].0).abs();
                        worst = worst.max(d / tol(dim));
                        assert!(
                            d <= tol(dim),
                            "dim {} k {} rank {}: {} vs {}",
                            dim,
                            k,
                            r,
                            a[r].0,
                            b[r].0
                        );
                        // same entry unless a neighbour's score is within the tolerance
                        let clear = (r == 0 || b[r - 1].0 - b[r].0 > 2.0 * tol(dim))
                            && (r + 1 >= b.len() || b[r].0 - b[r + 1].0 > 2.0 * tol(dim));
                        if clear {
                            assert_eq!(a[r].1, b[r].1, "dim {} k {} rank {}", dim, k, r);
                        }
                    }
                    if qi == 0 && dim >= 4 {
                        // the query equals rows 3, n-2 and n-1: those come first, lower index first
                        // (in 1-3 dimensions other random rows can be exactly parallel to it too)
                        let want = [3, n - 2, n - 1];
                        for (r, w) in want.iter().enumerate().take(k.min(3)) {
                            assert_eq!(a[r].1, *w, "dim {} tie order (simd)", dim);
                            assert_eq!(b[r].1, *w, "dim {} tie order (scalar)", dim);
                        }
                    }
                }
            }
        }
        assert!(worst <= 1.0, "worst error / tolerance = {}", worst);
    }

    #[test]
    fn search_zero_vectors_k_too_large_and_k_zero() {
        let native = crate::simd_ops::f32_backend_native();
        for backend in [native, F32Backend::Scalar] {
            let dim = 16;
            let mut rows: Vec<Vec<f32>> = (0..5)
                .map(|i| (0..dim).map(|j| ((i + j) % 3) as f32).collect())
                .collect();
            rows[2] = vec![0.0; dim];
            let st = store_of(dim, &rows, backend);
            // zero query: every score is 0, so the order is the insertion order
            let hits = st.search(&vec![0.0; dim], 3, None);
            assert_eq!(hits.iter().map(|h| h.1).collect::<Vec<_>>(), vec![0, 1, 2]);
            assert!(hits.iter().all(|h| h.0 == 0.0));
            // zero entry scores 0; k larger than the store returns every entry
            let hits = st.search(&rows[0], 100, None);
            assert_eq!(hits.len(), 5);
            assert_eq!(hits.iter().find(|h| h.1 == 2).unwrap().0, 0.0);
            assert!(hits.windows(2).all(|w| w[0].0 >= w[1].0));
            assert!(st.search(&rows[0], 0, None).is_empty());
            assert!(store_of(dim, &[], backend).search(&rows[0], 3, None).is_empty());
        }
    }

    #[test]
    fn search_nan_scores_rank_last_and_nan_query_is_rejected() {
        // NaN cannot come in through vec_add, but a loaded file may hold any f32 bits
        let native = crate::simd_ops::f32_backend_native();
        for backend in [native, F32Backend::Scalar] {
            let dim = 12;
            let mut rows: Vec<Vec<f32>> = (0..6)
                .map(|i| (0..dim).map(|j| 1.0 + (i * j) as f32).collect())
                .collect();
            rows[0][5] = f32::NAN;
            rows[4][0] = f32::NAN;
            let st = store_of(dim, &rows, backend);
            let hits = st.search(&rows[1], 10, None);
            assert_eq!(hits.len(), 6);
            assert!(hits[..4].iter().all(|h| !h.0.is_nan()));
            assert_eq!((hits[4].1, hits[5].1), (0, 4));
            assert!(hits[4].0.is_nan() && hits[5].0.is_nan());
            assert_eq!(st.search(&rows[1], 4, None).iter().filter(|h| h.0.is_nan()).count(), 0);
        }
        let st = ok("vec_new", &[n(2.0)]);
        ok("vec_add", &[st.clone(), s("a"), arr(&[1.0, 0.0])]);
        let e = call("vec_search", &[st.clone(), arr(&[f64::NAN, 0.0]), n(1.0)])
            .unwrap()
            .unwrap_err();
        assert!(format!("{:?}", e).contains("NaN or infinity"), "{:?}", e);
        ok("vec_free", &[st]);
    }

    #[test]
    fn search_survives_save_load_delete_and_upsert() {
        let mut rng = Rng(42);
        let dim = 37;
        let st = ok("vec_new", &[n(dim as f64)]);
        let rows: Vec<Vec<f32>> = (0..60).map(|_| rng.vec(dim)).collect();
        let to_val = |r: &[f32]| arr(&r.iter().map(|x| *x as f64).collect::<Vec<_>>());
        for (i, r) in rows.iter().enumerate() {
            ok("vec_add", &[st.clone(), s(&format!("r{}", i)), to_val(r)]);
        }
        let q = to_val(&rng.vec(dim));
        let search = |h: &Value| match ok("vec_search", &[h.clone(), q.clone(), n(8.0)]) {
            Value::Array(a) => a
                .clone_elements()
                .into_iter()
                .map(|d| match d {
                    Value::Dict(d) => (d.get("id").unwrap(), d.get("score").unwrap()),
                    _ => panic!(),
                })
                .collect::<Vec<_>>(),
            _ => panic!(),
        };
        let before = search(&st);
        assert_eq!(before.len(), 8);
        let path = std::env::temp_dir().join(format!("killer_vec80_{}.kvec", std::process::id()));
        let p = path.to_string_lossy().to_string();
        ok("vec_save", &[st.clone(), s(&p)]);
        let loaded = ok("vec_load", &[s(&p)]);
        let _ = std::fs::remove_file(&path);
        // same bits on disk, same cached norms, so the very same scores and order
        assert_eq!(search(&loaded), before);
        // delete the best hit (swap_remove moves the last entry) and upsert another: the rest stays
        let Value::Str(best) = &before[0].0 else { panic!() };
        ok("vec_delete", &[loaded.clone(), Value::Str(best.clone())]);
        let after = search(&loaded);
        assert_eq!(after[..7], before[1..]);
        // every row is still intact after the move (vec_get reads the stored bits)
        for (i, r) in rows.iter().enumerate() {
            let id = format!("r{}", i);
            if Value::Str(id.clone().into()) == before[0].0 {
                continue;
            }
            let Value::Dict(d) = ok("vec_get", &[loaded.clone(), s(&id)]) else {
                panic!()
            };
            assert_eq!(d.get("vector").unwrap(), to_val(r), "{}", id);
        }
        let Value::Str(second) = &before[1].0 else { panic!() };
        ok(
            "vec_add",
            &[loaded.clone(), Value::Str(second.clone()), to_val(&vec![0.0; dim])],
        );
        let after = search(&loaded);
        assert!(
            after.iter().all(|h| h.0 != before[1].0),
            "a zero vector scores 0, below the top 8"
        );
        assert_eq!(after[0], before[2]);
        ok("vec_free", &[st]);
        ok("vec_free", &[loaded]);
    }

    #[test]
    fn save_and_load_round_trip_and_reject_corruption() {
        let st = ok("vec_new", &[n(3.0)]);
        ok(
            "vec_add",
            &[
                st.clone(),
                s("one"),
                arr(&[1.0, 2.0, 3.0]),
                Value::Dict(SharedDict::from_pairs(vec![("k".to_string(), n(7.0))])),
            ],
        );
        ok("vec_add", &[st.clone(), s("two"), arr(&[0.5, 0.5, 0.5])]);
        let path = std::env::temp_dir().join(format!("killer_vec_{}.kvec", std::process::id()));
        let p = path.to_string_lossy().to_string();
        ok("vec_save", &[st, s(&p)]);
        let loaded = ok("vec_load", &[s(&p)]);
        assert_eq!(ok("vec_len", std::slice::from_ref(&loaded)), n(2.0));
        let hit = match ok("vec_get", &[loaded, s("one")]) {
            Value::Dict(d) => d,
            _ => panic!(),
        };
        match hit.get("meta").unwrap() {
            Value::Dict(m) => assert_eq!(m.get("k").unwrap(), n(7.0)),
            _ => panic!(),
        }
        // every truncation of the file must fail cleanly (no panic, no huge allocation)
        let bytes = std::fs::read(&path).unwrap();
        for cut in 0..bytes.len() {
            assert!(deserialize(&bytes[..cut]).is_err(), "cut {}", cut);
        }
        let mut hostile = bytes.clone();
        hostile[MAGIC.len() + 4..MAGIC.len() + 12].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(deserialize(&hostile).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
