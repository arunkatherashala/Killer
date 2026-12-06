//! The VS Code extension files under editors/vscode must parse and keep the scopes the grammar promises.

use killer_native::json_lang;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("editors").join("vscode")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn every_json_file_parses() {
    for rel in [
        "package.json",
        "language-configuration.json",
        "syntaxes/killer.tmLanguage.json",
        "snippets/killer.json",
    ] {
        let text = read(rel);
        if let Err(e) = json_lang::parse(&text) {
            panic!("{rel} is not valid JSON: {e}");
        }
    }
}

#[test]
fn package_json_wires_language_grammar_snippets_and_entry() {
    let pkg = read("package.json");
    for needle in [
        "\"id\": \"killer\"",
        "\".killer\"",
        "\"scopeName\": \"source.killer\"",
        "\"onLanguage:killer\"",
        "./syntaxes/killer.tmLanguage.json",
        "./snippets/killer.json",
        "./language-configuration.json",
        "./client/extension.js",
        "killer.server.path",
    ] {
        assert!(pkg.contains(needle), "package.json lacks {needle}");
    }
    for rel in [
        "syntaxes/killer.tmLanguage.json",
        "snippets/killer.json",
        "language-configuration.json",
        "client/extension.js",
    ] {
        assert!(root().join(rel).exists(), "{rel} missing");
    }
}

#[test]
fn grammar_scopes_cover_comments_strings_keywords_numbers() {
    let g = read("syntaxes/killer.tmLanguage.json");
    for scope in [
        "comment.line.number-sign.killer",
        "comment.line.double-slash.killer",
        "comment.line.double-dash.killer",
        "string.quoted.double.killer",
        "string.quoted.single.killer",
        "constant.numeric.integer.killer",
        "constant.numeric.float.killer",
        "constant.numeric.hex.killer",
        "keyword.control.conditional.killer",
        "keyword.control.loop.killer",
        "storage.type.killer",
        "entity.name.function.killer",
        "entity.name.type.class.killer",
        "support.function.builtin.killer",
        "constant.language.killer",
    ] {
        assert!(g.contains(&format!("\"{scope}\"")), "grammar lacks scope {scope}");
    }
    for kw in [
        "fn", "class", "if", "else", "while", "for", "return", "import", "try", "catch", "match", "async", "await",
    ] {
        assert!(
            g.contains(&format!("|{kw}|"))
                || g.contains(&format!("({kw}|"))
                || g.contains(&format!("|{kw})"))
                || g.contains(&format!("({kw})")),
            "grammar lacks keyword {kw}"
        );
    }
    // the comment markers themselves
    assert!(g.contains("\"match\": \"#.*$\""));
    assert!(g.contains("\"match\": \"//.*$\""));
    assert!(g.contains("--(?!-).*$"));
}

#[test]
fn extension_launches_the_language_server_and_snippets_have_prefixes() {
    let js = read("client/extension.js");
    assert!(
        js.contains("killer_lsp") && js.contains("spawn") && js.contains("Content-Length"),
        "extension must spawn the server and frame LSP"
    );
    let snippets = read("snippets/killer.json");
    assert!(snippets.contains("\"prefix\"") && snippets.contains("\"body\""));
    let cfg = read("language-configuration.json");
    assert!(cfg.contains("brackets") && cfg.contains("lineComment"));
}

// ---- packaging (.vsix) -------------------------------------------------------------------------

/// A python interpreter for package_vsix.py, or None (the packaging checks are skipped then).
fn python() -> Option<Vec<String>> {
    for cand in [vec!["python"], vec!["python3"], vec!["py", "-3"]] {
        let ok = std::process::Command::new(cand[0])
            .args(&cand[1..])
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return Some(cand.iter().map(|s| s.to_string()).collect());
        }
    }
    None
}

fn packager(args: &[&std::ffi::OsStr]) -> std::process::Output {
    let py = python().expect("python checked by caller");
    std::process::Command::new(&py[0])
        .args(&py[1..])
        .arg(root().join("package_vsix.py"))
        .args(args)
        .output()
        .expect("run package_vsix.py")
}

fn u16_at(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}
fn u32_at(b: &[u8], i: usize) -> usize {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
}

/// Minimal zip reader: (name, bytes) in central-directory order. The packager stores entries
/// uncompressed, so only method 0 is accepted.
fn read_zip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let eocd = (0..=bytes.len() - 22)
        .rev()
        .find(|&i| u32_at(bytes, i) == 0x0605_4b50)
        .expect("end of central directory");
    let count = u16_at(bytes, eocd + 10);
    let mut at = u32_at(bytes, eocd + 16);
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(u32_at(bytes, at), 0x0201_4b50, "central directory signature");
        let method = u16_at(bytes, at + 10);
        let csize = u32_at(bytes, at + 20);
        let size = u32_at(bytes, at + 24);
        let (n, e, c) = (u16_at(bytes, at + 28), u16_at(bytes, at + 30), u16_at(bytes, at + 32));
        let local = u32_at(bytes, at + 42);
        let name = String::from_utf8(bytes[at + 46..at + 46 + n].to_vec()).unwrap();
        assert_eq!(method, 0, "{name}: expected a stored entry");
        assert_eq!(csize, size, "{name}: stored sizes differ");
        assert_eq!(u32_at(bytes, local), 0x0403_4b50, "{name}: local header signature");
        let data_at = local + 30 + u16_at(bytes, local + 26) + u16_at(bytes, local + 28);
        out.push((name, bytes[data_at..data_at + csize].to_vec()));
        at += 46 + n + e + c;
    }
    out
}

/// First `"key": "value"` string in package.json (enough for name/version/publisher/vscode).
fn json_str(pkg: &str, key: &str) -> String {
    let pat = format!("\"{key}\":");
    let i = pkg.find(&pat).unwrap_or_else(|| panic!("package.json lacks {key}")) + pat.len();
    let rest = pkg[i..].trim_start().strip_prefix('"').expect("string value");
    rest[..rest.find('"').unwrap()].to_string()
}

#[test]
fn packager_builds_a_valid_deterministic_vsix() {
    if python().is_none() {
        eprintln!("skip: no python interpreter for package_vsix.py");
        return;
    }
    let dir = std::env::temp_dir().join(format!("killer_vsix_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("a.vsix"), dir.join("b.vsix"));
    for p in [&a, &b] {
        let o = packager(&["--out".as_ref(), p.as_os_str()]);
        assert!(
            o.status.success(),
            "package_vsix.py failed: {}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
    let bytes = std::fs::read(&a).unwrap();
    assert_eq!(
        bytes,
        std::fs::read(&b).unwrap(),
        "two builds of the same sources differ"
    );
    let entries = read_zip(&bytes);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names[0], "[Content_Types].xml");
    assert_eq!(names[1], "extension.vsixmanifest");
    for want in [
        "extension/package.json",
        "extension/README.md",
        "extension/LICENSE.txt",
        "extension/client/extension.js",
        "extension/language-configuration.json",
        "extension/syntaxes/killer.tmLanguage.json",
        "extension/snippets/killer.json",
    ] {
        assert!(names.contains(&want), "vsix lacks {want}: {names:?}");
    }
    for n in &names[2..] {
        assert!(n.starts_with("extension/"), "stray entry {n}");
        assert!(
            !n.contains("/test/") && !n.ends_with(".py") && !n.contains("dist/"),
            "dev-only file shipped: {n}"
        );
    }
    // every shipped file is byte-identical to its source (LICENSE comes from the crate root)
    for (n, data) in &entries[2..] {
        let rel = n.strip_prefix("extension/").unwrap();
        let src = if rel == "LICENSE.txt" {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("LICENSE")
        } else {
            root().join(rel)
        };
        assert_eq!(
            &std::fs::read(&src).unwrap(),
            data,
            "{n} differs from {}",
            src.display()
        );
    }
    let ct = String::from_utf8(entries[0].1.clone()).unwrap();
    for ext in [".json", ".js", ".md", ".txt", ".vsixmanifest"] {
        assert!(
            ct.contains(&format!("Extension=\"{ext}\"")),
            "[Content_Types].xml lacks {ext}"
        );
    }
    let manifest = String::from_utf8(entries[1].1.clone()).unwrap();
    let pkg = read("package.json");
    let (name, version, publisher) = (
        json_str(&pkg, "name"),
        json_str(&pkg, "version"),
        json_str(&pkg, "publisher"),
    );
    assert!(manifest.contains("PackageManifest Version=\"2.0.0\""));
    assert!(
        manifest.contains(&format!(
            "Id=\"{name}\" Version=\"{version}\" Publisher=\"{publisher}\""
        )),
        "{manifest}"
    );
    assert!(manifest.contains(&format!(
        "Microsoft.VisualStudio.Code.Engine\" Value=\"{}\"",
        json_str(&pkg, "vscode")
    )));
    assert!(manifest.contains("InstallationTarget Id=\"Microsoft.VisualStudio.Code\""));
    assert!(manifest.contains("Type=\"Microsoft.VisualStudio.Code.Manifest\" Path=\"extension/package.json\""));
    // given a directory, the file is named like vsce names it: <name>-<version>.vsix
    let o = packager(&["--out".as_ref(), dir.as_os_str()]);
    assert!(o.status.success());
    assert!(dir.join(format!("{name}-{version}.vsix")).is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_json_has_the_fields_vscode_requires() {
    let pkg = read("package.json");
    for key in [
        "\"name\"",
        "\"publisher\"",
        "\"version\"",
        "\"engines\"",
        "\"vscode\"",
        "\"main\"",
        "\"activationEvents\"",
        "\"contributes\"",
    ] {
        assert!(pkg.contains(key), "package.json lacks {key}");
    }
    assert!(
        !pkg.contains("\"dependencies\""),
        "the extension must not need npm packages"
    );
    // the server defaults to `killer lsp`
    assert!(pkg.contains("\"default\": \"killer\"") && pkg.contains("\"default\": [\"lsp\"]"));
    if python().is_some() {
        let o = packager(&["--check".as_ref()]);
        assert!(
            o.status.success(),
            "package_vsix.py --check: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

#[test]
fn javascript_requires_only_node_builtins_and_vscode() {
    const ALLOWED: &[&str] = &["vscode", "child_process", "path", "fs", "os", "util", "events"];
    for rel in ["client/extension.js", "test/smoke/index.js"] {
        let js = read(rel);
        let mut found = 0;
        let mut rest = js.as_str();
        while let Some(i) = rest.find("require(") {
            rest = &rest[i + "require(".len()..];
            let q = rest.chars().next().unwrap();
            assert!(q == '"' || q == '\'', "{rel}: dynamic require(...)");
            let end = rest[1..].find(q).unwrap();
            let module = &rest[1..1 + end];
            assert!(
                ALLOWED.contains(&module),
                "{rel}: require(\"{module}\") is neither a Node built-in nor vscode"
            );
            found += 1;
        }
        assert!(found > 0, "{rel}: no require() found");
    }
    let js = read("client/extension.js");
    for needle in [
        "\"initialize\"",
        "\"initialized\"",
        "textDocument/didOpen",
        "textDocument/didChange",
        "textDocument/didClose",
        "textDocument/publishDiagnostics",
        "textDocument/hover",
        "textDocument/completion",
        "textDocument/definition",
        "ENOENT",
        "killer.server.path",
    ] {
        assert!(js.contains(needle), "client lacks {needle}");
    }
}
