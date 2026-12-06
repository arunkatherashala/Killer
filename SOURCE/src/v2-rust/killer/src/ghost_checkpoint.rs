//! Crash-safe checkpoints ("recovery files") for Ghost VM capsules.
//!
//! A checkpoint is a snapshot of the capsule's mutable state (pc, stack, RAM, code, extended pages) taken at an
//! instruction boundary. Format `GRC2` (little-endian):
//!
//! ```text
//! "GRC2"  u16 version=2  u16 flags (bit0 halted, bit1 HMAC trailer present)  u64 seq
//! [32] capsule id = SHA-256 binding of the capsule (code, RAM size, format, VM revision, capabilities)
//! u32 pc  u32 n  n * i64 stack  u32 ram_len ram  u32 code_len code  u16 pages (u8 index + 4096 bytes)*
//! [32] SHA-256 of everything above        [32] HMAC-SHA256(key, everything above)  (only with flag bit1)
//! ```
//!
//! Files: `<path>` (newest), `<path>.prev` (the one before), `<path>.tmp` (write in progress, never read).
//! A save writes and `sync_all`s the temp file, renames `<path>` to `<path>.prev`, then renames the temp file to
//! `<path>`. At every instant at least one of the two names holds a complete, checksummed snapshot.
//! See `docs/GHOST_CAPSULES.md` for the guarantees and the threat model.

use super::{
    ghost_vm_sha, run, Capsule, GhostError, GhostHost, RunStatus, MAX_CODE, MAX_PAGES, MAX_RAM, MAX_STACK, PAGE_SIZE,
    SYS_CHECKPOINT,
};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Magic of the current checkpoint format.
pub const CHECKPOINT_MAGIC: &[u8; 4] = b"GRC2";
/// Magic of the old, unchecked recovery layout (pc + stack + RAM only). Still readable without a key.
pub const LEGACY_RECOVERY_MAGIC: &[u8; 4] = b"GRCV";
/// Version field written into `GRC2` files.
pub const CHECKPOINT_VERSION: u16 = 2;
const FLAG_HALTED: u16 = 1;
const FLAG_HMAC: u16 = 2;
const HEADER_LEN: usize = 4 + 2 + 2 + 8 + 32;
const DIGEST_LEN: usize = 32;

/// Why a checkpoint file was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointError {
    /// The file could not be read (other than "not found").
    Io(String),
    /// Torn, truncated, bit-flipped or otherwise malformed (checksum or structure). Safe to ignore.
    Corrupt(String),
    /// Well-formed, but written for a different capsule (code / RAM size / format differ).
    WrongCapsule,
    /// A key is configured and the file has no valid HMAC (tampered, or written without the key).
    Untrusted(String),
}

impl std::fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CheckpointError::Io(e) => write!(f, "cannot read checkpoint: {e}"),
            CheckpointError::Corrupt(e) => write!(f, "corrupt checkpoint: {e}"),
            CheckpointError::WrongCapsule => write!(f, "checkpoint belongs to a different capsule"),
            CheckpointError::Untrusted(e) => write!(f, "untrusted checkpoint: {e}"),
        }
    }
}

impl std::error::Error for CheckpointError {}

impl CheckpointError {
    /// `true` for errors that mean "someone else's or tampered state" rather than a torn write.
    pub fn is_security_relevant(&self) -> bool {
        matches!(self, CheckpointError::WrongCapsule | CheckpointError::Untrusted(_))
    }
}

/// SHA-256 binding of a capsule: domain tag, GHST format version, VM revision, capabilities, RAM size and code.
/// The initial pc/stack/RAM contents are not part of it, so a capsule file that `ghost_vm run` rewrites with new
/// state keeps its id; a different program (or a different RAM size) gets a different id.
pub fn capsule_binding_id(c: &Capsule) -> [u8; 32] {
    let mut buf = Vec::with_capacity(c.code.len() + 40);
    buf.extend_from_slice(b"GHOST-CKPT-ID\0");
    buf.extend_from_slice(&c.format_version.to_le_bytes());
    buf.extend_from_slice(&c.vm_revision.to_le_bytes());
    buf.extend_from_slice(&c.capabilities.to_le_bytes());
    buf.extend_from_slice(&(c.ram.len() as u32).to_le_bytes());
    buf.extend_from_slice(&(c.code.len() as u32).to_le_bytes());
    buf.extend_from_slice(&c.code);
    ghost_vm_sha::sha256(&buf)
}

/// Decoded checkpoint contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointState {
    pub seq: u64,
    pub halted: bool,
    pub capsule_id: [u8; 32],
    pub pc: u32,
    pub stack: Vec<i64>,
    pub ram: Vec<u8>,
    pub code: Vec<u8>,
    pub pages: Vec<Option<Vec<u8>>>,
}

impl CheckpointState {
    pub fn from_capsule(c: &Capsule, capsule_id: [u8; 32], seq: u64, halted: bool) -> Self {
        Self {
            seq,
            halted,
            capsule_id,
            pc: c.pc,
            stack: c.stack.clone(),
            ram: c.ram.clone(),
            code: c.code.clone(),
            pages: c.pages.clone(),
        }
    }

    /// Checks that this state fits `c` (same RAM size, sane pc) without changing anything.
    fn check_fits(&self, c: &Capsule) -> Result<(), CheckpointError> {
        if self.ram.len() != c.ram.len() {
            return Err(CheckpointError::WrongCapsule);
        }
        if self.pc as usize > self.code.len() {
            return Err(CheckpointError::Corrupt("pc beyond code".into()));
        }
        Ok(())
    }

    fn apply(&self, c: &mut Capsule) {
        c.pc = self.pc;
        c.stack = self.stack.clone();
        c.ram = self.ram.clone();
        c.code = self.code.clone();
        c.pages = self.pages.clone();
    }
}

/// Serializes a checkpoint. With `key`, an HMAC-SHA256 trailer is added (flag bit1).
pub fn encode_checkpoint(s: &CheckpointState, key: Option<&[u8]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + s.ram.len() + s.code.len() + s.stack.len() * 8 + 96);
    let mut flags = 0u16;
    if s.halted {
        flags |= FLAG_HALTED;
    }
    if key.is_some() {
        flags |= FLAG_HMAC;
    }
    out.extend_from_slice(CHECKPOINT_MAGIC);
    out.extend_from_slice(&CHECKPOINT_VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&s.seq.to_le_bytes());
    out.extend_from_slice(&s.capsule_id);
    out.extend_from_slice(&s.pc.to_le_bytes());
    out.extend_from_slice(&(s.stack.len() as u32).to_le_bytes());
    for v in &s.stack {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(s.ram.len() as u32).to_le_bytes());
    out.extend_from_slice(&s.ram);
    out.extend_from_slice(&(s.code.len() as u32).to_le_bytes());
    out.extend_from_slice(&s.code);
    let pages: Vec<(usize, &Vec<u8>)> = s
        .pages
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.as_ref().map(|d| (i, d)))
        .collect();
    out.extend_from_slice(&(pages.len() as u16).to_le_bytes());
    for (i, d) in pages {
        out.push(i as u8);
        out.extend_from_slice(d);
    }
    let digest = ghost_vm_sha::sha256(&out);
    let tag = key.map(|k| ghost_vm_sha::hmac_sha256(k, &out));
    out.extend_from_slice(&digest);
    if let Some(t) = tag {
        out.extend_from_slice(&t);
    }
    out
}

struct Reader<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], CheckpointError> {
        if self.b.len() - self.i < n {
            return Err(CheckpointError::Corrupt(format!("truncated {what}")));
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }
    fn u16(&mut self, what: &str) -> Result<u16, CheckpointError> {
        let s = self.take(2, what)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self, what: &str) -> Result<u32, CheckpointError> {
        let s = self.take(4, what)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self, what: &str) -> Result<u64, CheckpointError> {
        let s = self.take(8, what)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
}

/// Parses and verifies a `GRC2` checkpoint. With `key`, a valid HMAC trailer is required; without a key only the
/// SHA-256 checksum is checked (that catches torn writes and bit rot, not deliberate edits).
pub fn decode_checkpoint(bytes: &[u8], key: Option<&[u8]>) -> Result<CheckpointState, CheckpointError> {
    if bytes.len() >= 4 && &bytes[0..4] == LEGACY_RECOVERY_MAGIC {
        return Err(CheckpointError::Corrupt(
            "legacy GRCV file (use load_checkpoint)".into(),
        ));
    }
    if bytes.len() < HEADER_LEN + DIGEST_LEN {
        return Err(CheckpointError::Corrupt("file too short".into()));
    }
    if &bytes[0..4] != CHECKPOINT_MAGIC {
        return Err(CheckpointError::Corrupt("bad magic".into()));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    if version != CHECKPOINT_VERSION {
        return Err(CheckpointError::Corrupt(format!(
            "unsupported checkpoint version {version}"
        )));
    }
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    if flags & !(FLAG_HALTED | FLAG_HMAC) != 0 {
        return Err(CheckpointError::Corrupt("unknown flags".into()));
    }
    let has_mac = flags & FLAG_HMAC != 0;
    let trailer = DIGEST_LEN + if has_mac { DIGEST_LEN } else { 0 };
    if bytes.len() < HEADER_LEN + trailer {
        return Err(CheckpointError::Corrupt("file too short".into()));
    }
    let body_end = bytes.len() - trailer;
    let body = &bytes[..body_end];
    let digest = &bytes[body_end..body_end + DIGEST_LEN];
    if !crate::encryption::constant_time_compare(&ghost_vm_sha::sha256(body), digest) {
        return Err(CheckpointError::Corrupt(
            "checksum mismatch (torn or damaged write)".into(),
        ));
    }
    if let Some(k) = key {
        if !has_mac {
            return Err(CheckpointError::Untrusted("no HMAC, but a key is configured".into()));
        }
        let tag = &bytes[body_end + DIGEST_LEN..];
        if !crate::encryption::constant_time_compare(&ghost_vm_sha::hmac_sha256(k, body), tag) {
            return Err(CheckpointError::Untrusted(
                "HMAC mismatch (tampered or wrong key)".into(),
            ));
        }
    }
    let mut r = Reader { b: body, i: 8 };
    let seq = r.u64("seq")?;
    let mut capsule_id = [0u8; 32];
    capsule_id.copy_from_slice(r.take(32, "capsule id")?);
    let pc = r.u32("pc")?;
    let n = r.u32("stack length")? as usize;
    if n > MAX_STACK {
        return Err(CheckpointError::Corrupt("stack too large".into()));
    }
    let raw = r.take(n * 8, "stack")?;
    let stack = raw
        .chunks_exact(8)
        .map(|c| {
            let mut a = [0u8; 8];
            a.copy_from_slice(c);
            i64::from_le_bytes(a)
        })
        .collect();
    let rl = r.u32("ram length")? as usize;
    if rl > MAX_RAM {
        return Err(CheckpointError::Corrupt("ram too large".into()));
    }
    let ram = r.take(rl, "ram")?.to_vec();
    let cl = r.u32("code length")? as usize;
    if cl > MAX_CODE {
        return Err(CheckpointError::Corrupt("code too large".into()));
    }
    let code = r.take(cl, "code")?.to_vec();
    let np = r.u16("page count")? as usize;
    if np > MAX_PAGES {
        return Err(CheckpointError::Corrupt("too many pages".into()));
    }
    let mut pages: Vec<Option<Vec<u8>>> = Vec::new();
    for _ in 0..np {
        let idx = r.take(1, "page index")?[0] as usize;
        let data = r.take(PAGE_SIZE, "page data")?.to_vec();
        while pages.len() <= idx {
            pages.push(None);
        }
        if pages[idx].is_some() {
            return Err(CheckpointError::Corrupt("duplicate page".into()));
        }
        pages[idx] = Some(data);
    }
    if r.i != body.len() {
        return Err(CheckpointError::Corrupt("trailing bytes".into()));
    }
    if pc as usize > code.len() {
        return Err(CheckpointError::Corrupt("pc beyond code".into()));
    }
    Ok(CheckpointState {
        seq,
        halted: flags & FLAG_HALTED != 0,
        capsule_id,
        pc,
        stack,
        ram,
        code,
        pages,
    })
}

/// Parses the old `GRCV` layout (no checksum, no binding) strictly against `c`: exact length, same RAM size.
fn decode_legacy(bytes: &[u8], c: &Capsule) -> Result<CheckpointState, CheckpointError> {
    let mut r = Reader { b: bytes, i: 4 };
    let pc = r.u32("pc")?;
    let n = r.u32("stack length")? as usize;
    if n > MAX_STACK {
        return Err(CheckpointError::Corrupt("stack too large".into()));
    }
    let stack = r.take(n * 8, "stack")?.chunks_exact(8).map(|x| {
        let mut a = [0u8; 8];
        a.copy_from_slice(x);
        i64::from_le_bytes(a)
    });
    let stack: Vec<i64> = stack.collect();
    let rl = r.u32("ram length")? as usize;
    let ram = r.take(rl, "ram")?.to_vec();
    if r.i != bytes.len() {
        return Err(CheckpointError::Corrupt("trailing bytes".into()));
    }
    let st = CheckpointState {
        seq: 0,
        halted: false,
        capsule_id: capsule_binding_id(c),
        pc,
        stack,
        ram,
        code: c.code.clone(),
        pages: c.pages.clone(),
    };
    st.check_fits(c)?;
    Ok(st)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// `(newest, previous, temp)` file names used for the checkpoint at `path`.
pub fn checkpoint_paths(path: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        path.to_path_buf(),
        with_suffix(path, ".prev"),
        with_suffix(path, ".tmp"),
    )
}

/// Rename with a few retries: on Windows a virus scanner or indexer can hold a just-written file for a moment.
fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last = None;
    for attempt in 0..8u64 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(5 * (attempt + 1)));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("rename failed")))
}

/// Makes the directory entry changes (renames) durable. Unix only; on Windows NTFS journals the rename itself.
fn sync_parent_dir(path: &Path) {
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = File::create(path)?;
    f.write_all(bytes)?;
    f.flush()?;
    f.sync_all()
}

/// Replaces `path` with `bytes` atomically: write `<path>.tmp`, `sync_all`, rename over `path`. A crash leaves
/// either the old or the new complete file (plus maybe a stale `.tmp`, which is overwritten next time).
pub fn write_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = with_suffix(path, ".tmp");
    write_synced(&tmp, bytes)?;
    rename_retry(&tmp, path)?;
    sync_parent_dir(path);
    Ok(())
}

/// Writes an encoded checkpoint with the A/B rotation described in the module docs. `rotate`: move the current
/// newest file to `.prev` first (pass `false` when the current newest file is known to be bad, so a good `.prev`
/// is not overwritten by it).
pub fn write_checkpoint_files(path: &Path, bytes: &[u8], rotate: bool) -> io::Result<()> {
    let (primary, prev, tmp) = checkpoint_paths(path);
    write_synced(&tmp, bytes)?;
    if rotate && primary.exists() {
        rename_retry(&primary, &prev)?;
    }
    rename_retry(&tmp, &primary)?;
    sync_parent_dir(path);
    Ok(())
}

/// Which file a restore came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointSource {
    /// `<path>` (the newest snapshot).
    Primary,
    /// `<path>.prev` (the newest one was missing or bad).
    Previous,
    /// An old `GRCV` file at `<path>` (accepted only when no key is configured).
    Legacy,
}

/// A checkpoint that was applied to the capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored {
    pub source: CheckpointSource,
    pub seq: u64,
    pub halted: bool,
}

/// Outcome of [`load_checkpoint`]: what was restored (if anything) and which files were skipped and why.
#[derive(Debug, Default)]
pub struct LoadReport {
    pub restored: Option<Restored>,
    pub rejected: Vec<(PathBuf, CheckpointError)>,
}

fn read_candidate(
    file: &Path,
    c: &Capsule,
    id: &[u8; 32],
    key: Option<&[u8]>,
) -> Option<Result<(CheckpointState, bool), CheckpointError>> {
    let bytes = match fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => return Some(Err(CheckpointError::Io(e.to_string()))),
    };
    if bytes.len() >= 4 && &bytes[0..4] == LEGACY_RECOVERY_MAGIC {
        if key.is_some() {
            return Some(Err(CheckpointError::Untrusted(
                "legacy GRCV file has no HMAC, but a key is configured".into(),
            )));
        }
        return Some(decode_legacy(&bytes, c).map(|s| (s, true)));
    }
    Some(decode_checkpoint(&bytes, key).and_then(|s| {
        if &s.capsule_id != id {
            return Err(CheckpointError::WrongCapsule);
        }
        s.check_fits(c)?;
        Ok((s, false))
    }))
}

impl CheckpointError {
    /// `true` when this rejection must stop a fresh start: the file is someone else's ([`WrongCapsule`]),
    /// failed authentication ([`Untrusted`]), or could not be read at all ([`Io`]). A torn or corrupt file
    /// ([`Corrupt`]) is the normal result of a crash during a write and is simply skipped.
    ///
    /// [`WrongCapsule`]: CheckpointError::WrongCapsule
    /// [`Untrusted`]: CheckpointError::Untrusted
    /// [`Io`]: CheckpointError::Io
    /// [`Corrupt`]: CheckpointError::Corrupt
    pub fn blocks_fresh_start(&self) -> bool {
        !matches!(self, CheckpointError::Corrupt(_))
    }
}

/// Restores the newest usable checkpoint for `c` from `path` (or `path.prev` when `path` is missing or bad).
/// Nothing in `c` changes unless a file passed every check.
///
/// * `Ok(report)` with `report.restored == None`: fresh start (no files, or only torn/corrupt ones).
/// * `Err(e)`: no usable file and at least one was rejected for a reason in
///   [`CheckpointError::blocks_fresh_start`]; the caller should refuse to run rather than overwrite it.
pub fn load_checkpoint(
    c: &mut Capsule,
    path: &Path,
    id: &[u8; 32],
    key: Option<&[u8]>,
) -> Result<LoadReport, CheckpointError> {
    let (primary, prev, _) = checkpoint_paths(path);
    let mut report = LoadReport::default();
    for (file, slot) in [(primary, CheckpointSource::Primary), (prev, CheckpointSource::Previous)] {
        match read_candidate(&file, c, id, key) {
            None => {}
            Some(Err(e)) => report.rejected.push((file, e)),
            Some(Ok((s, legacy))) => {
                s.apply(c);
                let source = if legacy { CheckpointSource::Legacy } else { slot };
                report.restored = Some(Restored {
                    source,
                    seq: s.seq,
                    halted: s.halted,
                });
                return Ok(report);
            }
        }
    }
    if let Some((_, e)) = report.rejected.iter().find(|(_, e)| e.blocks_fresh_start()) {
        return Err(e.clone());
    }
    Ok(report)
}

/// Owns the checkpoint files of one capsule: binding id, optional HMAC key, sequence number.
#[derive(Debug, Clone)]
pub struct Checkpointer {
    path: PathBuf,
    id: [u8; 32],
    key: Option<Vec<u8>>,
    seq: u64,
    primary_good: bool,
    saves: u64,
}

impl Checkpointer {
    /// `capsule` must be the capsule as loaded from disk (its code defines the binding id).
    pub fn new(path: impl Into<PathBuf>, capsule: &Capsule, key: Option<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            id: capsule_binding_id(capsule),
            key,
            seq: 0,
            primary_good: false,
            saves: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn capsule_id(&self) -> [u8; 32] {
        self.id
    }
    /// Sequence number of the last snapshot restored or written (0 = none yet).
    pub fn seq(&self) -> u64 {
        self.seq
    }
    /// Snapshots written by this checkpointer.
    pub fn saves(&self) -> u64 {
        self.saves
    }

    /// See [`load_checkpoint`].
    pub fn restore(&mut self, c: &mut Capsule) -> Result<LoadReport, CheckpointError> {
        let r = load_checkpoint(c, &self.path, &self.id, self.key.as_deref())?;
        match r.restored {
            Some(x) => {
                self.seq = x.seq;
                self.primary_good = x.source != CheckpointSource::Previous;
            }
            None => self.primary_good = false,
        }
        Ok(r)
    }

    /// Writes a new snapshot of `c` (crash-safe, see the module docs). Returns its sequence number.
    pub fn save(&mut self, c: &Capsule, halted: bool) -> io::Result<u64> {
        let seq = self.seq + 1;
        let state = CheckpointState::from_capsule(c, self.id, seq, halted);
        let bytes = encode_checkpoint(&state, self.key.as_deref());
        write_checkpoint_files(&self.path, &bytes, self.primary_good)?;
        self.seq = seq;
        self.primary_good = true;
        self.saves += 1;
        Ok(seq)
    }
}

/// Error from [`run_durable_touch`].
#[derive(Debug)]
pub enum DurableError {
    /// The VM stopped with an error; nothing was saved (the last good snapshot stays on disk).
    Vm(GhostError),
    /// The snapshot could not be written.
    Save(String),
}

impl std::fmt::Display for DurableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DurableError::Vm(e) => write!(f, "{e}"),
            DurableError::Save(e) => write!(f, "checkpoint save failed: {e}"),
        }
    }
}

impl std::error::Error for DurableError {}

/// Host wrapper: `SYS_CHECKPOINT` writes a real crash-safe snapshot; every other syscall goes to `inner`.
pub struct DurableHost<H: GhostHost> {
    pub inner: H,
    pub checkpointer: Checkpointer,
    save_error: Option<String>,
}

impl<H: GhostHost> DurableHost<H> {
    pub fn new(inner: H, checkpointer: Checkpointer) -> Self {
        Self {
            inner,
            checkpointer,
            save_error: None,
        }
    }
}

impl<H: GhostHost> GhostHost for DurableHost<H> {
    fn syscall(&mut self, id: u8, capsule: &mut Capsule) -> Result<bool, GhostError> {
        if id == SYS_CHECKPOINT {
            // pc already points past the syscall, so resuming from this snapshot continues after it.
            if let Err(e) = self.checkpointer.save(capsule, false) {
                self.save_error = Some(e.to_string());
                return Ok(false);
            }
            return Ok(true);
        }
        self.inner.syscall(id, capsule)
    }
}

/// One "touch": run up to `fuel` instructions (or until yield / halt / host stop), then write a snapshot
/// (flagged halted when the capsule halted). A VM error writes nothing.
pub fn run_durable_touch<H: GhostHost>(
    capsule: &mut Capsule,
    host: &mut DurableHost<H>,
    fuel: Option<u32>,
) -> Result<RunStatus, DurableError> {
    let status = run(capsule, host, fuel).map_err(DurableError::Vm)?;
    if let Some(e) = host.save_error.take() {
        return Err(DurableError::Save(e));
    }
    host.checkpointer
        .save(capsule, status == RunStatus::Halted)
        .map_err(|e| DurableError::Save(e.to_string()))?;
    Ok(status)
}

/// Saves a crash-safe `GRC2` snapshot of `capsule` to `path` (no HMAC; the binding id comes from `capsule`).
pub fn save_recovery(capsule: &Capsule, path: &str) -> Result<(), io::Error> {
    let p = Path::new(path);
    let prior = fs::read(p).ok().and_then(|b| decode_checkpoint(&b, None).ok());
    let seq = prior.as_ref().map_or(0, |s| s.seq) + 1;
    let state = CheckpointState::from_capsule(capsule, capsule_binding_id(capsule), seq, false);
    write_checkpoint_files(p, &encode_checkpoint(&state, None), prior.is_some())
}

/// Restores the newest usable snapshot at `path` (or `path.prev`) into `capsule`; reads old `GRCV` files too.
/// Errors when nothing usable exists; `capsule` is unchanged in that case.
pub fn load_recovery(capsule: &mut Capsule, path: &str) -> Result<(), String> {
    let id = capsule_binding_id(capsule);
    let report = load_checkpoint(capsule, Path::new(path), &id, None).map_err(|e| e.to_string())?;
    if report.restored.is_some() {
        return Ok(());
    }
    if report.rejected.is_empty() {
        return Err(format!("no recovery file at {path}"));
    }
    let why: Vec<String> = report
        .rejected
        .iter()
        .map(|(p, e)| format!("{}: {e}", p.display()))
        .collect();
    Err(format!("no usable recovery file ({})", why.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (Capsule, CheckpointState) {
        let mut c = Capsule::with_ram_and_fuel(32, 10);
        c.code = vec![super::super::OP_NOP, super::super::OP_HALT];
        let mut s = CheckpointState::from_capsule(&c, capsule_binding_id(&c), 7, true);
        s.stack = vec![-1, 2];
        s.ram[3] = 9;
        s.pages = vec![None, Some(vec![1u8; PAGE_SIZE])];
        (c, s)
    }

    #[test]
    fn roundtrip_with_and_without_key() {
        let (_, s) = sample();
        assert_eq!(decode_checkpoint(&encode_checkpoint(&s, None), None).unwrap(), s);
        let signed = encode_checkpoint(&s, Some(b"k"));
        assert_eq!(decode_checkpoint(&signed, Some(b"k")).unwrap(), s);
        assert_eq!(decode_checkpoint(&signed, None).unwrap(), s);
        assert!(matches!(
            decode_checkpoint(&signed, Some(b"x")),
            Err(CheckpointError::Untrusted(_))
        ));
        let plain = encode_checkpoint(&s, None);
        assert!(matches!(
            decode_checkpoint(&plain, Some(b"k")),
            Err(CheckpointError::Untrusted(_))
        ));
    }

    #[test]
    fn binding_id_depends_on_code_and_ram_size_only() {
        let (c, _) = sample();
        let mut moved = c.clone();
        moved.pc = 1;
        moved.ram[0] = 5;
        moved.stack.push(3);
        assert_eq!(capsule_binding_id(&c), capsule_binding_id(&moved));
        let mut other = c.clone();
        other.code[0] = super::super::OP_HALT;
        assert_ne!(capsule_binding_id(&c), capsule_binding_id(&other));
        let mut bigger = c.clone();
        bigger.ram.push(0);
        assert_ne!(capsule_binding_id(&c), capsule_binding_id(&bigger));
    }

    #[test]
    fn truncations_never_panic() {
        let (_, s) = sample();
        let b = encode_checkpoint(&s, Some(b"k"));
        for n in 0..b.len() {
            assert!(decode_checkpoint(&b[..n], Some(b"k")).is_err());
            assert!(decode_checkpoint(&b[..n], None).is_err());
        }
    }
}
