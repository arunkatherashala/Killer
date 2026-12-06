//! Checks on the source tree itself: the documented debugging switches match the ones the code reads,
//! and no foreign function is declared twice (two declarations with different Rust types are a
//! `clashing_extern_declarations` warning and, worse, one of them is wrong for the ABI).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

fn src_files() -> Vec<(String, String)> {
    let mut files = Vec::new();
    rust_files(&crate_dir().join("src"), &mut files);
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let rel = p
                .strip_prefix(crate_dir())
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (rel, std::fs::read_to_string(&p).unwrap())
        })
        .collect()
}

/// Every `"KILLER_NO_..."` / `"KILLER_X_..."` string literal in `text`.
fn switch_literals(text: &str, out: &mut BTreeSet<String>) {
    for prefix in ["\"KILLER_NO_", "\"KILLER_X_"] {
        let mut rest = text;
        while let Some(i) = rest.find(prefix) {
            let tail = &rest[i + 1..];
            let end = tail
                .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                .unwrap_or(tail.len());
            if tail[end..].starts_with('"') {
                out.insert(tail[..end].to_string());
            }
            rest = &tail[end..];
        }
    }
}

#[test]
fn compiler_switches_in_operations_md_match_the_code() {
    let mut in_code = BTreeSet::new();
    for (_, text) in src_files() {
        switch_literals(&text, &mut in_code);
    }
    let temporary: Vec<&String> = in_code.iter().filter(|s| s.starts_with("KILLER_X_")).collect();
    assert!(
        temporary.is_empty(),
        "temporary A/B switches left in src/: {:?}",
        temporary
    );

    let ops = std::fs::read_to_string(crate_dir().join("docs/OPERATIONS.md"))
        .unwrap()
        .replace("\r\n", "\n");
    let start = ops
        .find("### Compiler switches")
        .expect("docs/OPERATIONS.md has a 'Compiler switches' section");
    let section = &ops[start..];
    let section = &section[..section[3..].find("\n### ").map(|i| i + 3).unwrap_or(section.len())];
    let mut documented = BTreeSet::new();
    for (i, part) in section.split('`').enumerate() {
        if i % 2 == 1 && part.starts_with("KILLER_") {
            documented.insert(part.to_string());
        }
    }
    assert_eq!(
        documented, in_code,
        "docs/OPERATIONS.md 'Compiler switches' must list exactly the switches src/ reads"
    );
}

/// `(name, signature with the parameter names and spaces removed)` of every function declared in an
/// `extern "system"` / `extern "C"` block (not `extern fn` items with a body, not function pointer types).
fn extern_fns(text: &str) -> Vec<(String, String)> {
    let mut decls = Vec::new();
    let mut in_block = false;
    let mut depth = 0i32;
    let mut pending: Option<String> = None;
    for line in text.lines() {
        let t = line.trim();
        if !in_block {
            if (t.starts_with("extern \"system\"")
                || t.starts_with("extern \"C\"")
                || t.starts_with("unsafe extern \"system\"")
                || t.starts_with("unsafe extern \"C\""))
                && t.ends_with('{')
                && !t.contains("fn ")
            {
                in_block = true;
                depth = 1;
            }
            continue;
        }
        let code = t.split("//").next().unwrap_or("");
        if pending.is_none() {
            if let Some(rest) = code
                .strip_prefix("pub fn ")
                .or_else(|| code.strip_prefix("fn "))
                .or_else(|| code.strip_prefix("pub(crate) fn "))
            {
                pending = Some(rest.to_string());
            }
        } else if let Some(p) = pending.as_mut() {
            p.push_str(code);
        }
        if pending.as_ref().is_some_and(|p| p.contains(';')) {
            let decl = pending.take().unwrap();
            let decl = decl.split(';').next().unwrap().to_string();
            decls.push(normalize(&decl));
        }
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        if depth <= 0 {
            in_block = false;
        }
    }
    decls
}

/// `Name(a: T, b: U) -> R` to `("Name", "(T,U)->R")`.
fn normalize(decl: &str) -> (String, String) {
    let name: String = decl.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    let rest: String = decl[name.len()..].chars().filter(|c| !c.is_whitespace()).collect();
    let open = rest.find('(').unwrap_or(0);
    let mut depth = 0;
    let mut close = rest.len();
    for (i, c) in rest.char_indices().skip(open) {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = i;
                    break;
                }
            }
            _ => {}
        }
    }
    let params: Vec<String> = rest[open + 1..close]
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| match p.find(':') {
            Some(i) if !p[..i].contains('*') && !p[i..].starts_with("::") => p[i + 1..].to_string(),
            _ => p.to_string(),
        })
        .collect();
    (name, format!("({}){}", params.join(","), &rest[close + 1..]))
}

#[test]
fn no_foreign_function_is_declared_twice_with_different_types() {
    let mut seen: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (path, text) in src_files() {
        for (name, sig) in extern_fns(&text) {
            seen.entry(name).or_default().push((path.clone(), sig));
        }
    }
    let clashes: Vec<String> = seen
        .iter()
        .filter(|(_, v)| v.iter().any(|(_, s)| *s != v[0].1))
        .map(|(k, v)| format!("{}: {:?}", k, v))
        .collect();
    assert!(
        clashes.is_empty(),
        "foreign functions declared more than once with different types (declare them once, e.g. in src/win32_sys.rs):
{}",
        clashes.join(
            "
"
        )
    );
}
