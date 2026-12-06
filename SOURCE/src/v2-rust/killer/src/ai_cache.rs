//! Content-addressed disk cache for AI calls, so repeated work is not paid for twice.
//!
//! * Embeddings (`llm_embed`, `llm_embed_batch`) are cached by default: one entry per text, so
//!   re-running a RAG pipeline only embeds the chunks that changed.
//! * Completions (`llm_complete(opts, prompt)`, and the legacy 4-argument form) are cached only
//!   when asked for: option `cache: true`, or `KILLER_AI_CACHE=all` for every call. Streaming
//!   (`llm_stream`, `llm_stream_cb`) is never cached in this version.
//! * Errors and partial or failed responses are never written.
//!
//! The key is SHA-256 over a length-prefixed encoding of: format version, kind, provider,
//! normalized endpoint URL, model and the full request input (for completions the exact request
//! body, which carries every message and sampling parameter). The API key is never part of the
//! key and never written to disk. Texts, prompts and replies ARE stored in plain form.
//!
//! Environment: `KILLER_AI_CACHE` (`0`/`off` disables everything, `all` also caches completions),
//! `KILLER_CACHE_DIR` (default `<home>/.killer/cache/ai`), `KILLER_CACHE_MAX_MB` (default 500),
//! `KILLER_CACHE_MAX_AGE_DAYS` (default 7). Entries live in `<dir>/ab/cd/<hash>.kac`; writes go to
//! a unique temp file that is renamed into place, so concurrent writers (threads or processes)
//! never leave a torn entry. A corrupt, truncated or expired entry is a miss and is removed.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::VmError;
use crate::value::{SharedDict, Value};

/// Bump when the key encoding or the file layout changes; old entries then simply miss.
pub const FORMAT_VERSION: u32 = 1;
const MAGIC: &[u8; 4] = b"KAIC";
const EXT: &str = "kac";
const STAMP: &str = ".prune_stamp";
/// A stamp younger than this lets a new process trust its byte count instead of scanning.
const STAMP_FRESH_SECS: u64 = 3600;
/// Temp files older than this are leftovers of a crashed writer.
const STALE_TMP_SECS: u64 = 3600;

pub const NAMES: &[&str] = &["ai_cache_stats", "ai_cache_prune"];

static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// Bytes believed to be on disk (from the last prune or stamp, plus this process's writes).
static ESTIMATE: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static PRUNE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Embed = 1,
    Complete = 2,
}

impl Kind {
    fn tag(self) -> &'static str {
        match self {
            Kind::Embed => "embed",
            Kind::Complete => "complete",
        }
    }
}

/// `KILLER_AI_CACHE`: `Off` (0/off/false/no), `All` (all), else `Default`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Off,
    Default,
    All,
}

pub fn mode() -> Mode {
    match std::env::var("KILLER_AI_CACHE") {
        Ok(v) => match v.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" | "no" | "none" => Mode::Off,
            "all" => Mode::All,
            _ => Mode::Default,
        },
        Err(_) => Mode::Default,
    }
}

/// The per-call `cache` option: `Some(true)`, `Some(false)` or absent.
pub fn opt_cache(opts: &SharedDict) -> Option<bool> {
    match opts.get("cache") {
        Some(Value::Bool(b)) => Some(b),
        _ => None,
    }
}

/// The cache reads and writes files, so it is off where the host denies file access.
fn fs_allowed() -> bool {
    let c = crate::security::current_capabilities();
    c.allow_file_read && c.allow_file_write
}

/// Embeddings: on unless `KILLER_AI_CACHE=0` or `cache: false`.
pub fn embed_enabled(opt: Option<bool>) -> bool {
    mode() != Mode::Off && opt != Some(false) && fs_allowed()
}

/// Completions: only with `cache: true`, or `KILLER_AI_CACHE=all` (unless `cache: false`).
pub fn complete_enabled(opt: Option<bool>) -> bool {
    let on = match mode() {
        Mode::Off => false,
        Mode::All => opt != Some(false),
        Mode::Default => opt == Some(true),
    };
    on && fs_allowed()
}

fn env_f64(name: &str, default: f64) -> f64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(default)
}

/// Disk budget in bytes (`KILLER_CACHE_MAX_MB`, fractions allowed).
pub fn max_bytes() -> u64 {
    (env_f64("KILLER_CACHE_MAX_MB", 500.0) * 1024.0 * 1024.0) as u64
}

/// Maximum entry age in seconds (`KILLER_CACHE_MAX_AGE_DAYS`, fractions allowed).
pub fn max_age_secs() -> f64 {
    env_f64("KILLER_CACHE_MAX_AGE_DAYS", 7.0) * 86_400.0
}

fn home() -> PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
}

/// `KILLER_CACHE_DIR`, else `<home>/.killer/cache/ai`.
pub fn cache_dir() -> PathBuf {
    match std::env::var("KILLER_CACHE_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => home().join(".killer").join("cache").join("ai"),
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// --- keys --------------------------------------------------------------------------------------

/// Lower-case the scheme and host, drop trailing slashes; the path is kept as written.
pub fn normalize_url(u: &str) -> String {
    let t = u.trim().trim_end_matches('/');
    match t.find("://") {
        Some(i) => {
            let scheme = &t[..i];
            let rest = &t[i + 3..];
            let (auth, path) = match rest.find('/') {
                Some(j) => rest.split_at(j),
                None => (rest, ""),
            };
            format!(
                "{}://{}{}",
                scheme.to_ascii_lowercase(),
                auth.to_ascii_lowercase(),
                path
            )
        }
        None => t.to_ascii_lowercase(),
    }
}

/// Builds a cache key. Every part is length-prefixed, so no two different inputs encode alike.
pub struct KeyBuilder {
    h: Sha256,
    kind: Kind,
    model: String,
}

impl KeyBuilder {
    /// `endpoint` is the request URL (normalized here); never pass anything holding a secret.
    pub fn new(kind: Kind, provider: &str, endpoint: &str, model: &str) -> Self {
        let mut b = KeyBuilder {
            h: Sha256::new(),
            kind,
            model: model.to_string(),
        };
        b.part(b"killer-ai-cache");
        b.part(&FORMAT_VERSION.to_le_bytes());
        b.part(kind.tag().as_bytes());
        b.part(provider.to_ascii_lowercase().as_bytes());
        b.part(normalize_url(endpoint).as_bytes());
        b.part(model.as_bytes());
        b
    }

    fn part(&mut self, bytes: &[u8]) {
        self.h.update((bytes.len() as u64).to_le_bytes());
        self.h.update(bytes);
    }

    /// A named input (text, request body, a parameter).
    pub fn field(mut self, name: &str, value: &[u8]) -> Self {
        self.part(name.as_bytes());
        self.part(value);
        self
    }

    pub fn finish(self) -> Key {
        Key {
            hash: self.h.finalize().into(),
            kind: self.kind,
            model: self.model,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub hash: [u8; 32],
    pub kind: Kind,
    pub model: String,
}

impl Key {
    pub fn hex(&self) -> String {
        self.hash.iter().map(|b| format!("{:02x}", b)).collect()
    }
}

fn entry_path(dir: &Path, hex: &str) -> PathBuf {
    dir.join(&hex[0..2]).join(&hex[2..4]).join(format!("{}.{}", hex, EXT))
}

// --- entry encoding ------------------------------------------------------------------------------
// MAGIC | version u32 | kind u8 | created u64 (unix s) | key hash [32] | model len u16 | model
// | payload len u64 | payload | first 8 bytes of SHA-256 over everything before. All little-endian.

fn encode(key: &Key, payload: &[u8], created: u64) -> Vec<u8> {
    let model = key.model.as_bytes();
    let model = &model[..model.len().min(u16::MAX as usize)];
    let mut out = Vec::with_capacity(payload.len() + model.len() + 72);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.push(key.kind as u8);
    out.extend_from_slice(&created.to_le_bytes());
    out.extend_from_slice(&key.hash);
    out.extend_from_slice(&(model.len() as u16).to_le_bytes());
    out.extend_from_slice(model);
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(payload);
    let sum = Sha256::digest(&out);
    out.extend_from_slice(&sum[..8]);
    out
}

/// The payload when `bytes` is an intact, unexpired entry for `key`; `None` otherwise.
fn decode(bytes: &[u8], key: &Key, now: u64, max_age: f64) -> Option<Vec<u8>> {
    let body_len = bytes.len().checked_sub(8)?;
    let (body, sum) = bytes.split_at(body_len);
    if Sha256::digest(body)[..8] != *sum {
        return None;
    }
    let mut r = Reader { b: body, at: 0 };
    if r.take(4)? != MAGIC || r.u32()? != FORMAT_VERSION || r.take(1)?[0] != key.kind as u8 {
        return None;
    }
    let created = r.u64()?;
    if r.take(32)? != key.hash {
        return None;
    }
    let model_len = u16::from_le_bytes(r.take(2)?.try_into().ok()?) as usize;
    r.take(model_len)?;
    let n = usize::try_from(r.u64()?).ok()?;
    let payload = r.take(n)?.to_vec();
    if r.at != body.len() {
        return None;
    }
    if now.saturating_sub(created) as f64 > max_age {
        return None;
    }
    Some(payload)
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.b.get(self.at..end)?;
        self.at = end;
        Some(s)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
}

/// Embedding rows are stored as raw little-endian f64 (exactly what the builtins return).
pub fn f64s_to_bytes(v: &[f64]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn bytes_to_f64s(b: &[u8]) -> Option<Vec<f64>> {
    if !b.len().is_multiple_of(8) {
        return None;
    }
    Some(
        b.chunks_exact(8)
            .map(|c| f64::from_le_bytes(c.try_into().unwrap_or([0; 8])))
            .collect(),
    )
}

// --- lookups and writes --------------------------------------------------------------------------

/// The cached payload for `key`, counting a hit or a miss. Bad entries are removed.
pub fn get(key: &Key) -> Option<Vec<u8>> {
    let path = entry_path(&cache_dir(), &key.hex());
    let found = match fs::read(&path) {
        Ok(bytes) => {
            let p = decode(&bytes, key, now_secs(), max_age_secs());
            if p.is_none() {
                let _ = fs::remove_file(&path);
            }
            p
        }
        Err(_) => None,
    };
    if found.is_some() {
        HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        MISSES.fetch_add(1, Ordering::Relaxed);
    }
    found
}

fn create_root(dir: &Path) -> std::io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700); // entries hold prompts and texts in plain form
    }
    b.create(dir)
}

/// Store `payload` under `key`. Failures are silent: the cache is an optimization only.
pub fn put(key: &Key, payload: &[u8]) {
    let dir = cache_dir();
    first_write_of_process(&dir);
    let hex = key.hex();
    let path = entry_path(&dir, &hex);
    let Some(parent) = path.parent() else { return };
    if create_root(&dir).is_err() || fs::create_dir_all(parent).is_err() {
        return;
    }
    let bytes = encode(key, payload, now_secs());
    let tmp = parent.join(format!(
        ".{}.{}.{}.tmp",
        &hex[..16],
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::File::create(&tmp).and_then(|mut f| f.write_all(&bytes));
    if written.is_err() || fs::rename(&tmp, &path).is_err() {
        // another writer may hold the target open (Windows); its entry is just as good
        let _ = fs::remove_file(&tmp);
        return;
    }
    WRITES.fetch_add(1, Ordering::Relaxed);
    let total = ESTIMATE.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
    if total > max_bytes() {
        prune_dir(&dir);
    }
}

/// The first write of a process prunes, unless another process did so within the last hour
/// (then its recorded size is the starting estimate).
fn first_write_of_process(dir: &Path) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let stamp = fs::read_to_string(dir.join(STAMP)).ok().and_then(|s| {
        let mut it = s.split_whitespace();
        let at: u64 = it.next()?.parse().ok()?;
        let bytes: u64 = it.next()?.parse().ok()?;
        Some((at, bytes))
    });
    match stamp {
        Some((at, bytes)) if now_secs().saturating_sub(at) < STAMP_FRESH_SECS => {
            ESTIMATE.store(bytes, Ordering::Relaxed);
        }
        _ => {
            prune_dir(dir);
        }
    }
}

// --- pruning, stats, clearing --------------------------------------------------------------------

struct Entry {
    path: PathBuf,
    mtime: SystemTime,
    len: u64,
}

fn is_hex2(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Every entry file (and, separately, temp files) under the two fan-out levels. Only names this
/// module creates are ever touched, so a misconfigured `KILLER_CACHE_DIR` cannot lose user files.
fn scan(dir: &Path) -> (Vec<Entry>, Vec<Entry>) {
    let mut entries = Vec::new();
    let mut tmps = Vec::new();
    let level = |p: &Path| -> Vec<PathBuf> {
        fs::read_dir(p)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| is_hex2(&e.file_name()) && e.path().is_dir())
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    };
    for a in level(dir) {
        for b in level(&a) {
            let Ok(rd) = fs::read_dir(&b) else { continue };
            for f in rd.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                let Ok(md) = f.metadata() else { continue };
                if !md.is_file() {
                    continue;
                }
                let e = Entry {
                    path: f.path(),
                    mtime: md.modified().unwrap_or(UNIX_EPOCH),
                    len: md.len(),
                };
                if name.starts_with('.') && name.ends_with(".tmp") {
                    tmps.push(e);
                } else if name.len() == 64 + 1 + EXT.len() && name.ends_with(&format!(".{}", EXT)) {
                    entries.push(e);
                }
            }
        }
    }
    (entries, tmps)
}

fn age_secs(now: SystemTime, t: SystemTime) -> f64 {
    now.duration_since(t).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// Remove stale temp files, entries older than the age limit, then the oldest entries (by mtime)
/// until the total is at most 90% of the budget. Returns the number of entries removed.
pub fn prune_dir(dir: &Path) -> usize {
    let _guard = PRUNE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let now = SystemTime::now();
    let max_age = max_age_secs();
    let budget = max_bytes();
    let (mut entries, tmps) = scan(dir);
    for t in tmps {
        if age_secs(now, t.mtime) > STALE_TMP_SECS as f64 {
            let _ = fs::remove_file(&t.path);
        }
    }
    let mut removed = 0usize;
    entries.retain(|e| {
        if age_secs(now, e.mtime) > max_age {
            if fs::remove_file(&e.path).is_ok() {
                removed += 1;
            }
            false
        } else {
            true
        }
    });
    let mut total: u64 = entries.iter().map(|e| e.len).sum();
    if total > budget {
        entries.sort_by_key(|e| e.mtime);
        let target = budget - budget / 10;
        for e in &entries {
            if total <= target {
                break;
            }
            if fs::remove_file(&e.path).is_ok() {
                removed += 1;
                total = total.saturating_sub(e.len);
            }
        }
    }
    ESTIMATE.store(total, Ordering::Relaxed);
    if dir.is_dir() {
        let _ = fs::write(dir.join(STAMP), format!("{} {}\n", now_secs(), total));
    }
    removed
}

/// (entries, bytes) currently on disk.
pub fn disk_usage(dir: &Path) -> (usize, u64) {
    let (entries, _) = scan(dir);
    (entries.len(), entries.iter().map(|e| e.len).sum())
}

/// Remove every entry (and temp file) this cache created. Returns the number of entries removed.
pub fn clear_dir(dir: &Path) -> usize {
    let _guard = PRUNE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let (entries, tmps) = scan(dir);
    for t in tmps {
        let _ = fs::remove_file(&t.path);
    }
    let removed = entries.iter().filter(|e| fs::remove_file(&e.path).is_ok()).count();
    let _ = fs::remove_file(dir.join(STAMP));
    ESTIMATE.store(0, Ordering::Relaxed);
    removed
}

/// (hits, misses, writes) in this process.
pub fn counters() -> (u64, u64, u64) {
    (
        HITS.load(Ordering::Relaxed),
        MISSES.load(Ordering::Relaxed),
        WRITES.load(Ordering::Relaxed),
    )
}

/// The endpoint part of the key for the legacy positional `llm_complete` / `llm_embed` forms,
/// which always talk to the provider default (Ollama: `OLLAMA_HOST`, else localhost).
pub fn legacy_endpoint(p: &crate::llm::LlmProvider) -> String {
    use crate::llm::LlmProvider;
    match p {
        LlmProvider::Ollama => {
            let (host, port) = crate::llm::ollama_endpoint(None);
            format!("legacy:http://{}:{}", host, port)
        }
        LlmProvider::OpenAI => "legacy:https://api.openai.com/v1".to_string(),
        LlmProvider::Anthropic => "legacy:https://api.anthropic.com/v1".to_string(),
        LlmProvider::Groq => "legacy:https://api.groq.com/openai/v1".to_string(),
    }
}

// --- builtins ------------------------------------------------------------------------------------

fn int(n: u64) -> Value {
    Value::Integer(n.min(i64::MAX as u64) as i64)
}

/// `ai_cache_stats()`: entries, bytes, hits, misses, writes, dir, mode, max_mb, max_age_days.
pub fn builtin_stats(args: &[Value]) -> Result<Value, VmError> {
    if !args.is_empty() {
        return Err(VmError::runtime_error("ai_cache_stats() takes no arguments"));
    }
    crate::security::require_file_read()?;
    let dir = cache_dir();
    let (entries, bytes) = disk_usage(&dir);
    let (hits, misses, writes) = counters();
    let mode = match mode() {
        Mode::Off => "off",
        Mode::Default => "default",
        Mode::All => "all",
    };
    Ok(Value::Dict(SharedDict::from_pairs(vec![
        ("entries".to_string(), int(entries as u64)),
        ("bytes".to_string(), int(bytes)),
        ("hits".to_string(), int(hits)),
        ("misses".to_string(), int(misses)),
        ("writes".to_string(), int(writes)),
        ("dir".to_string(), Value::Str(dir.to_string_lossy().to_string().into())),
        ("mode".to_string(), Value::Str(mode.to_string().into())),
        (
            "max_mb".to_string(),
            Value::Number(env_f64("KILLER_CACHE_MAX_MB", 500.0)),
        ),
        (
            "max_age_days".to_string(),
            Value::Number(env_f64("KILLER_CACHE_MAX_AGE_DAYS", 7.0)),
        ),
    ])))
}

/// `ai_cache_prune()`: apply the age and size limits now; returns the number of entries removed.
pub fn builtin_prune(args: &[Value]) -> Result<Value, VmError> {
    if !args.is_empty() {
        return Err(VmError::runtime_error("ai_cache_prune() takes no arguments"));
    }
    crate::security::require_file_write()?;
    Ok(int(prune_dir(&cache_dir()) as u64))
}

/// `ai_cache_clear()`: delete every cache entry; returns the number removed.
pub fn builtin_clear(args: &[Value]) -> Result<Value, VmError> {
    if !args.is_empty() {
        return Err(VmError::runtime_error("ai_cache_clear() takes no arguments"));
    }
    crate::security::require_file_write()?;
    Ok(int(clear_dir(&cache_dir()) as u64))
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    match name {
        "ai_cache_stats" => Some(builtin_stats(args)),
        "ai_cache_prune" => Some(builtin_prune(args)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &str) -> Key {
        KeyBuilder::new(Kind::Embed, "openai", "https://api.openai.com/v1/embeddings", "m")
            .field("input", text.as_bytes())
            .finish()
    }

    #[test]
    fn keys_separate_every_component_and_length_prefixing_prevents_collisions() {
        let base = key("hello");
        assert_eq!(base, key("hello"));
        assert_ne!(base.hash, key("hello ").hash);
        let other_model = KeyBuilder::new(Kind::Embed, "openai", "https://api.openai.com/v1/embeddings", "m2")
            .field("input", b"hello")
            .finish();
        assert_ne!(base.hash, other_model.hash);
        let other_url = KeyBuilder::new(Kind::Embed, "openai", "https://example.com/v1/embeddings", "m")
            .field("input", b"hello")
            .finish();
        assert_ne!(base.hash, other_url.hash);
        let other_kind = KeyBuilder::new(Kind::Complete, "openai", "https://api.openai.com/v1/embeddings", "m")
            .field("input", b"hello")
            .finish();
        assert_ne!(base.hash, other_kind.hash);
        // "ab"+"c" and "a"+"bc" must differ
        let a = KeyBuilder::new(Kind::Embed, "p", "u", "m").field("ab", b"c").finish();
        let b = KeyBuilder::new(Kind::Embed, "p", "u", "m").field("a", b"bc").finish();
        assert_ne!(a.hash, b.hash);
        assert_eq!(base.hex().len(), 64);
    }

    #[test]
    fn url_normalization_only_touches_scheme_host_and_trailing_slash() {
        assert_eq!(normalize_url("HTTP://LocalHost:8080/V1/"), "http://localhost:8080/V1");
        assert_eq!(normalize_url("https://api.openai.com/v1"), "https://api.openai.com/v1");
    }

    #[test]
    fn entries_round_trip_and_any_damage_is_a_miss() {
        let k = key("round trip");
        let payload = f64s_to_bytes(&[0.1, -2.5e-300, f64::MIN_POSITIVE, 1.0 / 3.0]);
        let enc = encode(&k, &payload, 1_000);
        let got = decode(&enc, &k, 1_000, 10.0).expect("intact entry");
        assert_eq!(got, payload);
        assert_eq!(bytes_to_f64s(&got).unwrap()[3].to_bits(), (1.0f64 / 3.0).to_bits());
        // truncation, a flipped byte, a different key, expiry
        assert!(decode(&enc[..enc.len() - 1], &k, 1_000, 10.0).is_none());
        let mut bad = enc.clone();
        bad[30] ^= 1;
        assert!(decode(&bad, &k, 1_000, 10.0).is_none());
        assert!(decode(&enc, &key("other"), 1_000, 10.0).is_none());
        assert!(decode(&enc, &k, 1_011, 10.0).is_none());
        assert!(decode(b"", &k, 0, 10.0).is_none());
    }

    #[test]
    fn prune_and_clear_only_touch_cache_files() {
        let dir = std::env::temp_dir().join(format!("killer_aic_unit_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let k = key("x");
        let p = entry_path(&dir, &k.hex());
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, encode(&k, b"abc", now_secs())).unwrap();
        fs::write(dir.join("notes.txt"), "user file").unwrap();
        fs::write(p.parent().unwrap().join("other.txt"), "user file").unwrap();
        assert_eq!(disk_usage(&dir).0, 1);
        assert_eq!(prune_dir(&dir), 0);
        assert_eq!(clear_dir(&dir), 1);
        assert!(dir.join("notes.txt").exists());
        assert!(p.parent().unwrap().join("other.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
