//! Built-in cache management: one size cap and one age limit over every cache Killer writes,
//! applied after `killer run` / `test` / `install` and on demand with `killer cache clean`.
//! Design and exit tests: docs/CACHE.md.
//!
//! Safety rules, enforced here and nowhere else:
//! - only entries under a known cache root are considered, and every root is canonicalized;
//! - symlinks are never followed and never removed (reported as `refused`);
//! - a path is removed only if its canonical form is strictly inside its canonical root;
//! - entries registered with [`mark_in_use`] or used since the process started are kept.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DEFAULT_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(14 * 86_400);
const LOG_NAME: &str = "evictions.log";
const LOG_MAX: u64 = 256 * 1024;

// ------------------------------------------------------------------ config

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub limit: u64,
    pub max_age: Duration,
    pub auto: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            limit: DEFAULT_LIMIT,
            max_age: DEFAULT_MAX_AGE,
            auto: true,
        }
    }
}

/// "2GB", "500 MB", "1.5g", "4096" (bytes); 1024-based.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let t = s.trim().to_ascii_lowercase();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().map_err(|_| format!("bad size '{s}'"))?;
    let mult: f64 = match unit.trim().trim_end_matches("ib").trim_end_matches('b') {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1024.0 * 1024.0,
        "g" => 1024.0 * 1024.0 * 1024.0,
        "t" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return Err(format!("bad size unit in '{s}' (use B, KB, MB, GB, TB)")),
    };
    if !n.is_finite() || n < 0.0 {
        return Err(format!("bad size '{s}'"));
    }
    Ok((n * mult) as u64)
}

/// "14d", "12h", "30m", "90s", "2w".
pub fn parse_age(s: &str) -> Result<Duration, String> {
    let t = s.trim().to_ascii_lowercase();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let n: f64 = num.parse().map_err(|_| format!("bad age '{s}'"))?;
    let secs = match unit.trim() {
        "s" | "" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86_400.0,
        "w" => 7.0 * 86_400.0,
        _ => return Err(format!("bad age unit in '{s}' (use s, m, h, d, w)")),
    };
    if !n.is_finite() || n < 0.0 {
        return Err(format!("bad age '{s}'"));
    }
    Ok(Duration::from_secs_f64(n * secs))
}

/// The `[cache]` table of a killer.toml text, over the defaults.
pub fn config_from_toml(text: &str) -> Result<Config, String> {
    let mut c = Config::default();
    let t = crate::pkg_toml::parse(text).map_err(|e| format!("killer.toml: {e:?}"))?;
    if let Some(cache) = t.get_table("cache") {
        use crate::pkg_toml::Value;
        match cache.get("limit") {
            Some(Value::Str(s)) => c.limit = parse_size(s)?,
            Some(Value::Int(i)) if *i >= 0 => c.limit = *i as u64,
            None => {}
            _ => return Err("[cache] limit must be a string like \"2GB\"".into()),
        }
        match cache.get("max_age") {
            Some(Value::Str(s)) => c.max_age = parse_age(s)?,
            None => {}
            _ => return Err("[cache] max_age must be a string like \"14d\"".into()),
        }
        match cache.get("auto") {
            Some(Value::Bool(b)) => c.auto = *b,
            None => {}
            _ => return Err("[cache] auto must be true or false".into()),
        }
    }
    Ok(c)
}

/// Defaults, then `<project>/killer.toml`, then `KILLER_CACHE_LIMIT` / `KILLER_CACHE_AUTO`.
pub fn load_config(project: &Path) -> Result<Config, String> {
    let mut c = match fs::read_to_string(project.join("killer.toml")) {
        Ok(text) => config_from_toml(&text)?,
        Err(_) => Config::default(),
    };
    if let Ok(v) = std::env::var("KILLER_CACHE_LIMIT") {
        if !v.trim().is_empty() {
            c.limit = parse_size(&v).map_err(|e| format!("KILLER_CACHE_LIMIT: {e}"))?;
        }
    }
    if let Ok(v) = std::env::var("KILLER_CACHE_AUTO") {
        if matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no") {
            c.auto = false;
        }
    }
    Ok(c)
}

// ------------------------------------------------------------------ roots

#[derive(Clone, Debug)]
pub struct Root {
    pub name: &'static str,
    pub path: PathBuf,
    /// false: shown by `killer cache`, never pruned.
    pub evictable: bool,
    /// true: every file is an entry; false: every top-level child (file or whole dir) is one.
    pub per_file: bool,
    /// Only file names accepted here are entries (per-file roots).
    pub accept: Option<fn(&str) -> bool>,
}

fn ai_name(n: &str) -> bool {
    n.ends_with(".kac") || (n.starts_with('.') && n.ends_with(".tmp"))
}

/// Where Killer keeps its per-user state: `$KILLER_HOME`, else `~/.killer`.
pub fn killer_home() -> PathBuf {
    if let Ok(h) = std::env::var("KILLER_HOME") {
        if !h.trim().is_empty() {
            return PathBuf::from(h);
        }
    }
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(".killer")
}

/// Nearest directory at or above `start` holding a killer.toml, else `start`.
pub fn find_project(start: &Path) -> PathBuf {
    let mut d = Some(start);
    while let Some(p) = d {
        if p.join("killer.toml").is_file() {
            return p.to_path_buf();
        }
        d = p.parent();
    }
    start.to_path_buf()
}

/// Every cache root Killer knows about (docs/CACHE.md table).
pub fn known_roots(home: &Path, project: &Path) -> Vec<Root> {
    let ai = match std::env::var("KILLER_CACHE_DIR") {
        Ok(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => home.join("cache").join("ai"),
    };
    let r = |name, path, evictable, per_file, accept| Root {
        name,
        path,
        evictable,
        per_file,
        accept,
    };
    vec![
        r("ai", ai, true, true, Some(ai_name as fn(&str) -> bool)),
        r("jit", home.join("jit_cache"), true, true, None),
        r("git", project.join(".killer").join("git"), true, false, None),
        r("compile", project.join(".cache").join("killer"), true, true, None),
        r("packages", project.join(".killer").join("packages"), false, false, None),
        r("models", home.join("models"), false, false, None),
        r("registry", home.join("registry"), false, false, None),
    ]
}

// ------------------------------------------------------------------ in use

static IN_USE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Protect `path` (an entry, or a directory of entries) from removal for this process.
pub fn mark_in_use(path: &Path) {
    let p = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(mut v) = IN_USE.lock() {
        v.push(p);
    }
}

fn registered_in_use(path: &Path) -> bool {
    IN_USE
        .lock()
        .map(|v| v.iter().any(|p| path.starts_with(p)))
        .unwrap_or(false)
}

// ------------------------------------------------------------------ scan

#[derive(Clone, Debug)]
pub struct Entry {
    pub root: &'static str,
    pub root_path: PathBuf,
    pub path: PathBuf,
    pub bytes: u64,
    pub last_used: SystemTime,
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub entries: Vec<Entry>,
    /// Symlinks found under a root: never followed, never removed.
    pub refused: Vec<PathBuf>,
    /// Per root: (name, canonical path, bytes, entries, evictable).
    pub totals: Vec<(&'static str, PathBuf, u64, usize, bool)>,
}

fn used(md: &fs::Metadata) -> SystemTime {
    let m = md.modified().unwrap_or(UNIX_EPOCH);
    match md.accessed() {
        Ok(a) if a > m => a,
        _ => m,
    }
}

/// Size and newest use of a tree, without following symlinks.
fn tree(path: &Path, refused: &mut Vec<PathBuf>) -> (u64, SystemTime) {
    let Ok(md) = fs::symlink_metadata(path) else {
        return (0, UNIX_EPOCH);
    };
    if md.file_type().is_symlink() {
        refused.push(path.to_path_buf());
        return (0, UNIX_EPOCH);
    }
    if md.is_file() {
        return (md.len(), used(&md));
    }
    let mut bytes = 0;
    let mut newest = md.modified().unwrap_or(UNIX_EPOCH);
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            let (b, t) = tree(&e.path(), refused);
            bytes += b;
            newest = newest.max(t);
        }
    }
    (bytes, newest)
}

fn walk_files(root: &Root, canon: &Path, dir: &Path, out: &mut Scan) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = fs::symlink_metadata(&p) else { continue };
        if md.file_type().is_symlink() {
            out.refused.push(p);
        } else if md.is_dir() {
            walk_files(root, canon, &p, out);
        } else if md.is_file() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == LOG_NAME || root.accept.is_some_and(|f| !f(&name)) {
                continue;
            }
            out.entries.push(Entry {
                root: root.name,
                root_path: canon.to_path_buf(),
                path: p,
                bytes: md.len(),
                last_used: used(&md),
            });
        }
    }
}

/// Find every entry under `roots`; missing roots are skipped.
pub fn scan(roots: &[Root]) -> Scan {
    let mut out = Scan::default();
    for root in roots {
        let Ok(canon) = fs::canonicalize(&root.path) else {
            continue;
        };
        if !canon.is_dir() {
            continue;
        }
        let before = out.entries.len();
        if root.per_file {
            walk_files(root, &canon, &canon, &mut out);
        } else if let Ok(rd) = fs::read_dir(&canon) {
            for e in rd.flatten() {
                let p = e.path();
                let (bytes, last_used) = tree(&p, &mut out.refused);
                if fs::symlink_metadata(&p)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(true)
                {
                    continue;
                }
                out.entries.push(Entry {
                    root: root.name,
                    root_path: canon.clone(),
                    path: p,
                    bytes,
                    last_used,
                });
            }
        }
        let mine = out.entries.split_off(before);
        let bytes = mine.iter().map(|e| e.bytes).sum();
        out.totals
            .push((root.name, canon.clone(), bytes, mine.len(), root.evictable));
        if root.evictable {
            out.entries.extend(mine);
        }
    }
    out
}

// ------------------------------------------------------------------ plan

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Age,
    Limit,
    All,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Age => "age",
            Reason::Limit => "limit",
            Reason::All => "all",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Eviction {
    pub root_path: PathBuf,
    pub path: PathBuf,
    pub bytes: u64,
    pub reason: Reason,
}

/// Kept no matter what: registered in use, or used at/after `started` (this process's start).
pub fn in_use(e: &Entry, started: SystemTime) -> bool {
    e.last_used >= started || registered_in_use(&e.path)
}

/// What a clean removes. `all`: every entry not in use. Otherwise entries older than `max_age`,
/// then least-recently-used entries until the evictable total is at most `limit`.
pub fn plan(scan: &Scan, cfg: &Config, all: bool, now: SystemTime, started: SystemTime) -> Vec<Eviction> {
    let mut es: Vec<&Entry> = scan.entries.iter().collect();
    es.sort_by(|a, b| a.last_used.cmp(&b.last_used).then_with(|| a.path.cmp(&b.path)));
    let ev = |e: &Entry, reason| Eviction {
        root_path: e.root_path.clone(),
        path: e.path.clone(),
        bytes: e.bytes,
        reason,
    };
    let mut out = Vec::new();
    if all {
        return es
            .into_iter()
            .filter(|e| !in_use(e, started))
            .map(|e| ev(e, Reason::All))
            .collect();
    }
    let mut total: u64 = es.iter().map(|e| e.bytes).sum();
    let mut gone = vec![false; es.len()];
    for (i, e) in es.iter().enumerate() {
        let age = now.duration_since(e.last_used).unwrap_or_default();
        if age > cfg.max_age && !in_use(e, started) {
            out.push(ev(e, Reason::Age));
            total -= e.bytes;
            gone[i] = true;
        }
    }
    for (i, e) in es.iter().enumerate() {
        if total <= cfg.limit {
            break;
        }
        if !gone[i] && !in_use(e, started) {
            out.push(ev(e, Reason::Limit));
            total -= e.bytes;
        }
    }
    out
}

// ------------------------------------------------------------------ remove

/// Remove `path` only if it is not a symlink and its canonical form is strictly inside the
/// canonical `root`.
pub fn safe_remove(root: &Path, path: &Path) -> Result<(), String> {
    let root = fs::canonicalize(root).map_err(|e| format!("root {}: {e}", root.display()))?;
    let md = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if md.file_type().is_symlink() {
        return Err(format!("refused: {} is a symlink", path.display()));
    }
    let canon = fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if canon == root || !canon.starts_with(&root) {
        return Err(format!(
            "refused: {} is outside cache root {}",
            path.display(),
            root.display()
        ));
    }
    if md.is_dir() {
        fs::remove_dir_all(&canon)
    } else {
        fs::remove_file(&canon)
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

fn log_line(log: &Path, reason: &str, bytes: u64, path: &Path) {
    if let Some(dir) = log.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(log).map(|m| m.len() > LOG_MAX).unwrap_or(false) {
        if let Ok(text) = fs::read_to_string(log) {
            let keep = &text[text.len() / 2..];
            let keep = keep.find('\n').map(|i| &keep[i + 1..]).unwrap_or("");
            let _ = fs::write(log, keep);
        }
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{now}\t{reason}\t{bytes}\t{}", path.display());
    }
}

/// Remove every planned entry; log each removal and each refused symlink. Returns (removed, bytes).
pub fn execute(plan: &[Eviction], refused: &[PathBuf], log: Option<&Path>) -> (usize, u64) {
    let (mut n, mut bytes) = (0, 0);
    for e in plan {
        match safe_remove(&e.root_path, &e.path) {
            Ok(()) => {
                n += 1;
                bytes += e.bytes;
                if let Some(l) = log {
                    log_line(l, e.reason.as_str(), e.bytes, &e.path);
                }
            }
            Err(msg) => {
                if let Some(l) = log {
                    log_line(l, "refused", 0, Path::new(&msg));
                }
            }
        }
    }
    if let Some(l) = log {
        for r in refused {
            log_line(l, "refused", 0, r);
        }
    }
    (n, bytes)
}

// ------------------------------------------------------------------ driver hooks

pub fn log_path(home: &Path) -> PathBuf {
    home.join("cache").join(LOG_NAME)
}

/// Run after a command: prune per `cfg` if `cfg.auto`. Returns what was removed.
pub fn auto_prune(roots: &[Root], cfg: &Config, started: SystemTime, log: Option<&Path>) -> Vec<Eviction> {
    if !cfg.auto {
        return Vec::new();
    }
    let s = scan(roots);
    let p = plan(&s, cfg, false, SystemTime::now(), started);
    if p.is_empty() {
        return p;
    }
    execute(&p, &[], log);
    p
}

/// The driver's hook after `run` / `test` / `install`: silent, never fails the command.
pub fn after_command(started: SystemTime) {
    let Ok(cwd) = std::env::current_dir() else { return };
    let project = find_project(&cwd);
    let Ok(cfg) = load_config(&project) else { return };
    let home = killer_home();
    let log = log_path(&home);
    auto_prune(&known_roots(&home, &project), &cfg, started, Some(&log));
}

pub fn human(b: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", units[i])
    }
}

/// `killer cache` and `killer cache clean [--dry-run] [--all]`.
pub fn cmd_cache(args: &[String]) -> i32 {
    let started = SystemTime::now();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let project = find_project(&cwd);
    let cfg = match load_config(&project) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("killer cache: {e}");
            return 2;
        }
    };
    let home = killer_home();
    let roots = known_roots(&home, &project);
    let s = scan(&roots);
    match args.first().map(|s| s.as_str()) {
        None | Some("list") => {
            println!(
                "limit {}  max_age {}d  auto {}",
                human(cfg.limit),
                cfg.max_age.as_secs_f64() / 86_400.0,
                if cfg.auto { "on" } else { "off" }
            );
            let mut total = 0;
            for (name, path, bytes, n, evictable) in &s.totals {
                if *evictable {
                    total += bytes;
                }
                let tag = if *evictable { "" } else { "  (kept, never pruned)" };
                println!(
                    "  {name:<9} {:>10}  {n:>6} entries  {}{tag}",
                    human(*bytes),
                    path.display()
                );
            }
            println!("  managed total {}", human(total));
            if !s.refused.is_empty() {
                println!("  {} symlink(s) under cache roots refused", s.refused.len());
            }
            0
        }
        Some("clean") => {
            let rest = &args[1..];
            let dry = rest.iter().any(|a| a == "--dry-run" || a == "-n");
            let all = rest.iter().any(|a| a == "--all");
            if let Some(bad) = rest
                .iter()
                .find(|a| !matches!(a.as_str(), "--dry-run" | "-n" | "--all"))
            {
                eprintln!("killer cache clean: unknown option `{bad}`\nusage: killer cache clean [--dry-run] [--all]");
                return 2;
            }
            let p = plan(&s, &cfg, all, SystemTime::now(), started);
            for e in &p {
                println!(
                    "{}{}\t{}\t{}",
                    if dry { "would remove " } else { "remove " },
                    e.reason.as_str(),
                    human(e.bytes),
                    e.path.display()
                );
            }
            for r in &s.refused {
                println!("refused symlink\t{}", r.display());
            }
            let total: u64 = p.iter().map(|e| e.bytes).sum();
            if dry {
                println!("dry run: {} entries, {} (nothing deleted)", p.len(), human(total));
            } else {
                let (n, b) = execute(&p, &s.refused, Some(&log_path(&home)));
                println!("removed {n} entries, {}", human(b));
            }
            0
        }
        Some(other) => {
            eprintln!("killer cache: unknown subcommand `{other}`\nusage: killer cache [clean [--dry-run] [--all]]");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_ages() {
        assert_eq!(parse_size("2GB").unwrap(), 2 * 1024 * 1024 * 1024);
        assert_eq!(parse_size("500 mb").unwrap(), 500 * 1024 * 1024);
        assert_eq!(parse_size("1.5k").unwrap(), 1536);
        assert_eq!(parse_size("4096").unwrap(), 4096);
        assert!(parse_size("2XB").is_err());
        assert_eq!(parse_age("14d").unwrap(), Duration::from_secs(14 * 86_400));
        assert_eq!(parse_age("90s").unwrap(), Duration::from_secs(90));
        assert!(parse_age("3y").is_err());
    }

    #[test]
    fn toml_section() {
        let c = config_from_toml("[cache]\nlimit = \"10MB\"\nmax_age = \"2h\"\nauto = false\n").unwrap();
        assert_eq!(
            c,
            Config {
                limit: 10 * 1024 * 1024,
                max_age: Duration::from_secs(7200),
                auto: false
            }
        );
        assert_eq!(
            config_from_toml("[package]\nname = \"x\"\n").unwrap(),
            Config::default()
        );
        assert!(config_from_toml("[cache]\nauto = \"yes\"\n").is_err());
    }
}
