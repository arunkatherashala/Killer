//! `import "other.killer"` — compile-time inclusion of another Killer file.
//!
//! The imported file's text replaces the `import` line, so its functions, classes and globals
//! are visible to the importing file exactly as if they had been written there. Paths are
//! resolved relative to the importing file (the driver sets the base directory with
//! [`set_base_dir`]), then `packages/`.
//!
//! `import name` (bare) and `import "name/sub.killer"` also resolve through installed packages
//! (`packages/<name>`, `.killer/packages/<name>`) and path dependencies, see [`crate::pkg_paths`].
//! A package's entry file is inlined, so its functions are called by name like any other import.
//!
//! A file is included once (repeated or circular imports are skipped). An import that cannot be
//! found anywhere is a compile error naming the import and the places searched; only a few legacy
//! standard-library names (`import math`) are still passed through to the runtime loader.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::sourcemap::{Loc, SourceMap};

thread_local! {
    static BASE_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static MAIN_FILE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Name shown in diagnostics for the script being compiled (normally its path as typed).
pub fn set_main_file(name: impl Into<String>) {
    MAIN_FILE.with(|b| *b.borrow_mut() = Some(name.into()));
}

/// Name of the main script for diagnostics (`<script>` when the driver never set one).
pub fn main_file() -> String {
    MAIN_FILE
        .with(|b| b.borrow().clone())
        .unwrap_or_else(|| "<script>".to_string())
}

const MAX_DEPTH: usize = 32;
const MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// Directory that relative imports are resolved against (normally the main script's folder).
pub fn set_base_dir(dir: impl Into<PathBuf>) {
    BASE_DIR.with(|b| *b.borrow_mut() = Some(dir.into()));
}

/// Point import resolution and diagnostics at a script file (what a driver does before running
/// it): relative imports are resolved against the script's own folder, not the current directory.
pub fn set_script(path: &str) {
    set_main_file(path);
    let dir = Path::new(path)
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    set_base_dir(dir);
}

fn base_dir() -> PathBuf {
    BASE_DIR
        .with(|b| b.borrow().clone())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// Names the old runtime loader accepted without finding anything; they stay silent no-ops.
const LEGACY_NAMES: &[&str] = &[
    "math",
    "string",
    "strings",
    "json",
    "io",
    "fs",
    "os",
    "time",
    "datetime",
    "http",
    "std",
    "random",
    "regex",
    "crypto",
    "sys",
    "path",
    "csv",
    "collections",
    "net",
    "env",
    "process",
];

/// True for the legacy standard-library style names that a missing import tolerates.
pub fn is_legacy_import(name: &str) -> bool {
    LEGACY_NAMES.contains(&name)
}

/// The target of an `import "path"` or `import name` line: (spec, quoted).
fn import_target(line: &str) -> Option<(&str, bool)> {
    let rest = line.trim().strip_prefix("import ")?.trim();
    let rest = rest.strip_suffix(';').unwrap_or(rest).trim();
    if let Some(inner) = rest.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        if inner.is_empty() || inner.contains('"') {
            return None;
        }
        return Some((inner, true));
    }
    // bare: `import name` (a trailing `{ a, b }` selection is accepted and ignored)
    let name = rest.split(|c: char| c.is_whitespace() || c == '{').next().unwrap_or("");
    let tail = rest[name.len()..].trim();
    let valid = !name.is_empty()
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && (tail.is_empty() || (tail.starts_with('{') && tail.ends_with('}')));
    valid.then_some((name, false))
}

/// Files searched, in order, for an import relative to the importing file's folder.
fn local_candidates(path: &str, quoted: bool, from: &Path) -> Vec<PathBuf> {
    if !quoted {
        // bare names are packages or sibling files `name.killer`
        return vec![
            from.join(format!("{path}.killer")),
            from.join("packages").join(format!("{path}.killer")),
        ];
    }
    vec![
        from.join(path),
        from.join(format!("{path}.killer")),
        from.join("packages").join(path),
        from.join("packages").join(format!("{path}.killer")),
    ]
}

/// Find the file for an import: the importing file's folder, then installed packages and path
/// dependencies. `Err` lists where it looked.
fn locate(path: &str, quoted: bool, from: &Path, base: &Path) -> Result<PathBuf, Vec<String>> {
    let local = local_candidates(path, quoted, from);
    if let Some(f) = local.iter().find(|c| c.is_file()) {
        return Ok(f.clone());
    }
    let mut tried: Vec<String> = local.iter().map(|c| c.to_string_lossy().replace('\\', "/")).collect();
    let mut roots = vec![from.to_path_buf()];
    if from != base {
        roots.push(base.to_path_buf());
    }
    for root in roots {
        match crate::pkg_paths::find(path, &root) {
            Ok(f) => return Ok(f),
            Err(t) => {
                for x in t {
                    if !tried.contains(&x) {
                        tried.push(x);
                    }
                }
            }
        }
    }
    Err(tried)
}

struct Expander {
    seen: HashSet<PathBuf>,
    total: usize,
    base: PathBuf,
    raw_base: PathBuf,
    project: Option<PathBuf>,
    files: Vec<String>,
    sources: Vec<String>,
    locs: Vec<Loc>,
}

impl Expander {
    /// Name shown for an imported file: relative to the main script's folder when possible.
    fn display_name(&self, file: &Path) -> String {
        let rel = match file.strip_prefix(&self.base) {
            Ok(r) => r,
            Err(_) => self
                .project
                .as_deref()
                .and_then(|p| file.strip_prefix(p).ok())
                .unwrap_or(file),
        };
        rel.to_string_lossy().replace('\\', "/")
    }

    /// Expand `source` (the file with index `file_idx`) into `out`, recording the origin of every
    /// line that ends in a newline. An unterminated last line is left for the caller to finish.
    fn expand(
        &mut self,
        source: &str,
        file_idx: u32,
        dir: &Path,
        depth: usize,
        out: &mut String,
    ) -> Result<(), String> {
        let mut in_triple = false;
        let mut poly_depth = 0i32;
        for (n, line) in source.split_inclusive('\n').enumerate() {
            let here = Loc {
                file: file_idx,
                line: n as u32 + 1,
            };
            let terminated = line.ends_with('\n');
            // `import` lines inside a multi-line string or an `@lang { }` block are text, not imports.
            let verbatim = if poly_depth > 0 {
                poly_depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
                true
            } else if in_triple {
                if line.matches("\"\"\"").count() % 2 == 1 {
                    in_triple = false;
                }
                true
            } else {
                let t = line.trim();
                let head = match t.split_once('=') {
                    Some((l, r))
                        if !l.trim().is_empty() && l.trim().chars().all(|c| c.is_alphanumeric() || c == '_') =>
                    {
                        r.trim_start()
                    }
                    _ => t,
                };
                if head.starts_with('@') && head.contains('{') {
                    let open = head.matches('{').count() as i32 - head.matches('}').count() as i32;
                    poly_depth = open.max(0);
                    true
                } else {
                    if line.matches("\"\"\"").count() % 2 == 1 {
                        in_triple = true;
                    }
                    false
                }
            };
            let target = if verbatim { None } else { import_target(line) };
            let Some((path, quoted)) = target else {
                out.push_str(line);
                if terminated {
                    self.locs.push(here);
                }
                continue;
            };
            if depth > MAX_DEPTH {
                return Err("imports are nested too deeply".to_string());
            }
            crate::security::require_file_read().map_err(|e| e.to_string())?;
            let file = match locate(path, quoted, dir, &self.raw_base) {
                Ok(f) => f,
                Err(tried) => {
                    if LEGACY_NAMES.contains(&path) {
                        // standard-library style names: the runtime loader treats them as no-ops
                        out.push_str(line);
                        if terminated {
                            self.locs.push(here);
                        }
                        continue;
                    }
                    let at = self.files.get(file_idx as usize).cloned().unwrap_or_default();
                    return Err(format!(
                        "{}:{}: cannot find import {}\n  looked in:\n{}\n  hint: install dependencies with `killer_pkg install`, or fix the name",
                        at,
                        here.line,
                        if quoted { format!("\"{}\"", path) } else { path.to_string() },
                        tried.iter().map(|t| format!("    {}", t)).collect::<Vec<_>>().join("\n")
                    ));
                }
            };
            let canonical = file.canonicalize().unwrap_or_else(|_| file.clone());
            if !self.seen.insert(canonical.clone()) {
                out.push('\n'); // already included: keep the line count
                self.locs.push(here);
                continue;
            }
            let mut text = std::fs::read_to_string(&file).map_err(|e| format!("import \"{}\": {}", path, e))?;
            if text.starts_with('\u{feff}') {
                text.remove(0);
            }
            self.total += text.len();
            if self.total > MAX_TOTAL_BYTES {
                return Err("imported files are too large".to_string());
            }
            let parent = canonical
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| dir.to_path_buf());
            let shown = if canonical.starts_with(&self.base)
                || self.project.as_deref().is_some_and(|p| canonical.starts_with(p))
            {
                self.display_name(&canonical)
            } else {
                self.display_name(&file)
            };
            self.files.push(shown);
            self.sources.push(text.clone());
            let inner_idx = (self.files.len() - 1) as u32;
            let before = out.len();
            self.expand(&text, inner_idx, &parent, depth + 1, out)?;
            if !out[before..].ends_with('\n') {
                out.push('\n');
                self.locs.push(Loc {
                    file: inner_idx,
                    line: text.split('\n').count() as u32,
                });
            }
        }
        Ok(())
    }
}

/// Replace every `import "file"` line in `source` with the file's (recursively expanded) text.
pub fn resolve(source: &str) -> Result<String, String> {
    resolve_mapped(source).map(|(text, _)| text)
}

/// The Python-style `open()` / `File` written in Killer, included when a script uses `open(`.
const FILE_PRELUDE: &str = include_str!("std/file.killer");

/// Name shown in diagnostics for the embedded file library.
const FILE_PRELUDE_NAME: &str = "<std>/file.killer";

/// `Fraction(n, d)` (exact fractions) and `Complex(re, im)`, written in Killer.
const NUMBERS_PRELUDE: &str = include_str!("std/numbers.killer");
const NUMBERS_PRELUDE_NAME: &str = "<std>/numbers.killer";

/// `Matrix(rows)`, `matrix_zeros(r, c)` and `matrix_identity(n)`, written in Killer.
const MATRIX_PRELUDE: &str = include_str!("std/matrix.killer");
const MATRIX_PRELUDE_NAME: &str = "<std>/matrix.killer";

/// `spark_open`, `spark_sql`, `spark_close` and `spark_tables`: a Spark SQL client (Databricks Statement Execution API
/// and Apache Livy), written in Killer.
const SPARK_PRELUDE: &str = include_str!("std/spark.killer");
const SPARK_PRELUDE_NAME: &str = "<std>/spark.killer";

/// `gui_show(title, html, handlers)`: a window made from a served page plus the system browser.
const GUI_PRELUDE: &str = include_str!("std/gui.killer");
const GUI_PRELUDE_NAME: &str = "<std>/gui.killer";

/// True when `source` calls `name(` as a plain function (not `x.name(`, `fn name(`, a longer word, or text inside a
/// string or comment).
fn calls_plain_function(masked: &str, name: &str) -> bool {
    let pat = format!("{name}(");
    let b = masked.as_bytes();
    masked.match_indices(&pat).any(|(i, _)| {
        i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.' || b[i - 1] >= 0x80)
    })
}

/// True when the script uses `Fraction(` or `Complex(` and defines neither a function nor a class of those names.
fn needs_numbers_prelude(source: &str) -> bool {
    if !(crate::linemask::has(source, "Fraction(") || crate::linemask::has(source, "Complex(")) {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    for name in ["Fraction", "Complex"] {
        if text.contains(&format!("fn {name}")) || text.contains(&format!("class {name}")) {
            return false;
        }
    }
    calls_plain_function(&text, "Fraction") || calls_plain_function(&text, "Complex")
}

/// True when the script uses `Matrix(`, `matrix_zeros(` or `matrix_identity(` and defines no `Matrix` of its own.
fn needs_matrix_prelude(source: &str) -> bool {
    if !(crate::linemask::has(source, "Matrix(")
        || crate::linemask::has(source, "matrix_zeros(")
        || crate::linemask::has(source, "matrix_identity("))
    {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    if text.contains("fn Matrix")
        || text.contains("class Matrix")
        || text.contains("fn matrix_zeros")
        || text.contains("fn matrix_identity")
    {
        return false;
    }
    calls_plain_function(&text, "Matrix")
        || calls_plain_function(&text, "matrix_zeros")
        || calls_plain_function(&text, "matrix_identity")
}

/// The functions the embedded Spark library defines (the linter reads this so it does not call them undefined).
pub const SPARK_FUNCTIONS: [&str; 4] = ["spark_open", "spark_sql", "spark_close", "spark_tables"];

/// Functions defined by the other embedded Killer libraries (`std/*.killer`), which a script may call without
/// defining them (the linter must not call them undefined).
pub const PRELUDE_FUNCTIONS: [&str; 10] = [
    "open",
    "File",
    "Fraction",
    "Complex",
    "Matrix",
    "matrix_zeros",
    "matrix_identity",
    "gui_show",
    "window",
    "message_box",
];

/// True when the script calls one of `SPARK_FUNCTIONS` and defines no `spark_open` of its own.
fn needs_spark_prelude(source: &str) -> bool {
    if !SPARK_FUNCTIONS
        .iter()
        .any(|n| crate::linemask::has(source, &format!("{n}(")))
    {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    if text.contains("fn spark_open") {
        return false;
    }
    SPARK_FUNCTIONS.iter().any(|n| calls_plain_function(&text, n))
}

/// `window(...)` and `message_box(...)`: native widgets (see `gui_native.rs`).
const GUI_NATIVE_PRELUDE: &str = include_str!("std/gui_native.killer");
const GUI_NATIVE_PRELUDE_NAME: &str = "<std>/gui_native.killer";

/// True when the script calls `window(` or `message_box(` and defines neither.
fn needs_gui_native_prelude(source: &str) -> bool {
    if !(crate::linemask::has(source, "window(") || crate::linemask::has(source, "message_box(")) {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    if text.contains("fn window") || text.contains("fn message_box") || text.contains("class __Window") {
        return false;
    }
    calls_plain_function(&text, "window") || calls_plain_function(&text, "message_box")
}

/// True when the script calls `gui_show(` and defines no `gui_show` of its own.
fn needs_gui_prelude(source: &str) -> bool {
    if !crate::linemask::has(source, "gui_show(") {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    !text.contains("fn gui_show") && calls_plain_function(&text, "gui_show")
}

/// True when `source` calls the builtin-style `open(...)` (not a method `x.open(`, a longer name such as
/// `reopen(`, or text inside a string or comment) and defines neither its own `open` nor a class `File`.
fn needs_file_prelude(source: &str) -> bool {
    if !crate::linemask::has(source, "open(") {
        return false;
    }
    let m = crate::lambda::mask(source);
    let text = String::from_utf8_lossy(&m);
    if text.contains("fn open") || text.contains("class File") {
        return false;
    }
    let b = text.as_bytes();
    text.match_indices("open(")
        .any(|(i, _)| i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.'))
}

/// Like [`resolve`], also returning the origin (file, line) of every line of the result.
pub fn resolve_mapped(source: &str) -> Result<(String, SourceMap), String> {
    let main = main_file();
    let prelude = needs_file_prelude(source);
    let numbers = needs_numbers_prelude(source);
    let matrix = needs_matrix_prelude(source);
    let spark = needs_spark_prelude(source);
    let gui = needs_gui_prelude(source);
    let gui_native = needs_gui_native_prelude(source);
    if !prelude && !numbers && !matrix && !spark && !gui && !gui_native && !crate::linemask::has(source, "import") {
        return Ok((source.to_string(), SourceMap::identity(&main, source)));
    }
    let dir = base_dir();
    let canonical_base = dir.canonicalize().unwrap_or_else(|_| dir.clone());
    let project = crate::pkg_manifest::find_root(&dir).map(|p| p.canonicalize().unwrap_or(p));
    let mut ex = Expander {
        seen: HashSet::new(),
        total: 0,
        base: canonical_base,
        raw_base: dir.clone(),
        project,
        files: vec![main],
        sources: vec![String::new()],
        locs: Vec::new(),
    };
    let mut out = String::with_capacity(source.len());
    if prelude {
        // the embedded file library goes first, as a file of its own, so error lines in the script stay right
        ex.files.push(FILE_PRELUDE_NAME.to_string());
        ex.sources.push(FILE_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(FILE_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: FILE_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    if numbers {
        ex.files.push(NUMBERS_PRELUDE_NAME.to_string());
        ex.sources.push(NUMBERS_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(NUMBERS_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: NUMBERS_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    if matrix {
        ex.files.push(MATRIX_PRELUDE_NAME.to_string());
        ex.sources.push(MATRIX_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(MATRIX_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: MATRIX_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    if spark {
        ex.files.push(SPARK_PRELUDE_NAME.to_string());
        ex.sources.push(SPARK_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(SPARK_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: SPARK_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    if gui {
        ex.files.push(GUI_PRELUDE_NAME.to_string());
        ex.sources.push(GUI_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(GUI_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: GUI_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    if gui_native {
        ex.files.push(GUI_NATIVE_PRELUDE_NAME.to_string());
        ex.sources.push(GUI_NATIVE_PRELUDE.to_string());
        let idx = (ex.files.len() - 1) as u32;
        ex.expand(GUI_NATIVE_PRELUDE, idx, &dir, 1, &mut out)?;
        if !out.ends_with('\n') {
            out.push('\n');
            ex.locs.push(Loc {
                file: idx,
                line: GUI_NATIVE_PRELUDE.split('\n').count() as u32,
            });
        }
    }
    ex.expand(source, 0, &dir, 0, &mut out)?;
    // the (possibly empty) text after the last newline is the last line
    ex.locs.push(Loc {
        file: 0,
        line: source.split('\n').count() as u32,
    });
    ex.sources[0] = source.to_string();
    Ok((
        out,
        SourceMap {
            files: ex.files,
            locs: ex.locs,
            sources: std::rc::Rc::new(ex.sources),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("killer_imp_{}_{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn source_without_imports_is_untouched() {
        assert_eq!(resolve("x = 1\nprintln(x)\n").unwrap(), "x = 1\nprintln(x)\n");
    }

    #[test]
    fn imports_are_inlined_relative_to_the_importing_file() {
        let d = temp_dir("inline");
        std::fs::create_dir_all(d.join("lib")).unwrap();
        std::fs::write(
            d.join("lib/a.killer"),
            "import \"b.killer\"\nfn a() {\n  return b() + 1\n}\n",
        )
        .unwrap();
        std::fs::write(d.join("lib/b.killer"), "fn b() {\n  return 1\n}\n").unwrap();
        set_base_dir(&d);
        let out = resolve("import \"lib/a.killer\"\nprintln(a())\n").unwrap();
        assert!(out.contains("fn b()"), "{out}");
        assert!(out.contains("fn a()"), "{out}");
        assert!(out.ends_with("println(a())\n"), "{out}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mapped_import_records_the_origin_of_every_line() {
        let d = temp_dir("mapped");
        std::fs::create_dir_all(d.join("lib")).unwrap();
        std::fs::write(
            d.join("lib/a.killer"),
            "import \"b.killer\"\nfn a() {\n  return b() + 1\n}",
        )
        .unwrap();
        std::fs::write(d.join("lib/b.killer"), "fn b() {\n  return 1\n}\n").unwrap();
        set_base_dir(&d);
        set_main_file("main.killer");
        let (out, map) = resolve_mapped("x = 1\nimport \"lib/a.killer\"\nprintln(a())\n").unwrap();
        assert_eq!(map.locs.len(), crate::sourcemap::line_count(&out), "{out}");
        let line_of = |needle: &str| out.split('\n').position(|l| l.contains(needle)).unwrap() + 1;
        assert_eq!(map.resolve(line_of("x = 1")), Some(("main.killer", 1)));
        assert_eq!(map.resolve(line_of("return 1")), Some(("lib/b.killer", 2)));
        assert_eq!(map.resolve(line_of("return b() + 1")), Some(("lib/a.killer", 3)));
        assert_eq!(map.resolve(line_of("println(a())")), Some(("main.killer", 3)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn repeated_and_circular_imports_are_included_once() {
        let d = temp_dir("cycle");
        std::fs::write(d.join("x.killer"), "import \"y.killer\"\nfn x() {\n  return 1\n}\n").unwrap();
        std::fs::write(d.join("y.killer"), "import \"x.killer\"\nfn y() {\n  return 2\n}\n").unwrap();
        set_base_dir(&d);
        let out = resolve("import \"x.killer\"\nimport \"y.killer\"\n").unwrap();
        assert_eq!(out.matches("fn x()").count(), 1, "{out}");
        assert_eq!(out.matches("fn y()").count(), 1, "{out}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn spark_library_is_included_only_for_scripts_that_call_it() {
        assert!(needs_spark_prelude("s = spark_open(\"livy://h:8998\")\n"));
        assert!(needs_spark_prelude("rows = spark_sql(s, \"SELECT 1\")\n"));
        assert!(needs_spark_prelude("spark_close(s)\n"));
        assert!(!needs_spark_prelude("println(\"spark_open(x)\") # spark_sql(\n"));
        assert!(!needs_spark_prelude("x.spark_sql(1)\nmy_spark_close(2)\n"));
        assert!(!needs_spark_prelude(
            "fn spark_open(a) { return a }\nprintln(spark_open(1))\n"
        ));
        assert!(!needs_spark_prelude("println(1)\n"));
        let (text, _) = resolve_mapped("s = spark_open(\"livy://h\")\n").unwrap();
        assert!(
            text.contains("fn spark_sql(") && text.contains("class __SparkSession"),
            "{text}"
        );
        let (text, _) = resolve_mapped("println(1)\n").unwrap();
        assert!(!text.contains("__SparkSession"));
    }

    #[test]
    fn missing_imports_are_compile_errors_but_legacy_names_pass_through() {
        let d = temp_dir("missing");
        set_base_dir(&d);
        set_main_file("main.killer");
        let e = resolve("x = 1\nimport \"nope.killer\"\n").unwrap_err();
        assert!(
            e.contains("main.killer:2") && e.contains("cannot find import \"nope.killer\"") && e.contains("looked in"),
            "{e}"
        );
        let e = resolve("import somepkg\n").unwrap_err();
        assert!(
            e.contains("cannot find import somepkg") && e.contains(".killer/packages/somepkg"),
            "{e}"
        );
        assert_eq!(resolve("import math\n").unwrap(), "import math\n");
        assert_eq!(resolve("import math { sqrt }\n").unwrap(), "import math { sqrt }\n");
        let _ = std::fs::remove_dir_all(&d);
    }
}
