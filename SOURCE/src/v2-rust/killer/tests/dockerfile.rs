//! The default suite does not build the image (the docker-image job of the killer-integration workflow
//! does), so this checks what can be checked
//! without it: every `COPY` source in `Dockerfile` exists in the crate and is not excluded by
//! `.dockerignore`, the build stage copies everything the manifest needs for `cargo build --locked
//! --bin killer`, the runtime stage runs as a non-root user, exposes a port and has a HEALTHCHECK whose
//! script is copied into the image, and that script really probes `/healthz` of a running server.
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn dockerfile() -> String {
    std::fs::read_to_string(crate_dir().join("Dockerfile")).expect("Dockerfile in the crate directory")
}

/// Instructions with line continuations joined and comments dropped.
fn instructions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if cur.is_empty() && (line.trim_start().starts_with('#') || line.trim().is_empty()) {
            continue;
        }
        if let Some(body) = line.strip_suffix('\\') {
            cur.push_str(body);
            cur.push(' ');
        } else {
            cur.push_str(line);
            out.push(cur.trim().to_string());
            cur.clear();
        }
    }
    out
}

/// The arguments of an instruction: JSON array form or whitespace separated, `--flags` removed.
fn args(rest: &str) -> (Vec<String>, Vec<String>) {
    let rest = rest.trim();
    let mut flags = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut tail = rest;
    while let Some(f) = tail.strip_prefix("--") {
        let end = f.find(' ').unwrap_or(f.len());
        flags.push(f[..end].to_string());
        tail = f[end..].trim_start();
    }
    if tail.starts_with('[') {
        let inner = tail.trim_start_matches('[').trim_end_matches(']');
        for w in inner.split(',') {
            words.push(w.trim().trim_matches('"').to_string());
        }
    } else {
        words = tail.split_whitespace().map(|s| s.to_string()).collect();
    }
    (flags, words)
}

/// `.dockerignore` patterns (Go `filepath.Match`, relative to the context root); `!` lines re-include.
fn ignored(path: &str, patterns: &[String]) -> bool {
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => {
                if p.len() >= 2 && p[1] == b'*' {
                    // `**` matches any number of path segments
                    let rest = p[2..].strip_prefix(b"/").unwrap_or(&p[2..]);
                    (0..=s.len()).any(|i| glob(rest, &s[i..]))
                } else {
                    glob(&p[1..], s) || (!s.is_empty() && s[0] != b'/' && glob(p, &s[1..]))
                }
            }
            (Some(a), Some(b)) if a == b => glob(&p[1..], &s[1..]),
            _ => false,
        }
    }
    let mut out = false;
    // a path is excluded when it or one of its parent directories matches
    let mut prefixes = Vec::new();
    let mut acc = String::new();
    for seg in path.split('/') {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        prefixes.push(acc.clone());
    }
    for pat in patterns {
        let (neg, p) = match pat.strip_prefix('!') {
            Some(p) => (true, p),
            None => (false, pat.as_str()),
        };
        let p = p.trim_end_matches('/');
        if prefixes.iter().any(|x| glob(p.as_bytes(), x.as_bytes())) {
            out = !neg;
        }
    }
    out
}

fn ignore_patterns() -> Vec<String> {
    std::fs::read_to_string(crate_dir().join(".dockerignore"))
        .expect(".dockerignore next to the Dockerfile")
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect()
}

#[test]
fn every_copy_source_exists_and_is_in_the_build_context() {
    let text = dockerfile();
    let patterns = ignore_patterns();
    let mut copied: Vec<String> = Vec::new();
    let mut sources = 0;
    for ins in instructions(&text) {
        let Some(rest) = ins.strip_prefix("COPY ").or_else(|| ins.strip_prefix("ADD ")) else {
            continue;
        };
        let (flags, words) = args(rest);
        assert!(words.len() >= 2, "COPY needs a source and a destination: {}", ins);
        if flags.iter().any(|f| f.starts_with("from=")) {
            continue; // copies from another stage
        }
        for src in &words[..words.len() - 1] {
            let src = src.trim_start_matches("./").trim_end_matches('/');
            assert!(!src.contains(".."), "COPY source leaves the context: {}", src);
            assert!(
                !src.contains('*'),
                "keep COPY sources literal so this test can check them: {}",
                src
            );
            let p = crate_dir().join(src);
            assert!(p.exists(), "COPY source {} does not exist ({})", src, ins);
            assert!(
                !ignored(src, &patterns),
                "COPY source {} is excluded by .dockerignore",
                src
            );
            copied.push(src.to_string());
            sources += 1;
        }
    }
    assert!(
        sources >= 5,
        "expected the manifest, lock file, build script, benches, src and docker files; got {:?}",
        copied
    );
    // the manifest needs these for `cargo build --locked --bin killer`
    for needed in ["Cargo.toml", "Cargo.lock", "build.rs", "src", "benches"] {
        assert!(
            copied.iter().any(|c| c == needed),
            "the build stage does not copy {}",
            needed
        );
    }
    // every bench named in Cargo.toml exists (cargo refuses a manifest whose bench target is missing)
    let manifest = std::fs::read_to_string(crate_dir().join("Cargo.toml")).unwrap();
    let mut in_bench = false;
    for line in manifest.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_bench = l == "[[bench]]";
        } else if in_bench {
            if let Some(name) = l.strip_prefix("name = ") {
                let name = name.trim_matches('"');
                assert!(
                    crate_dir().join("benches").join(format!("{}.rs", name)).exists(),
                    "bench {} missing",
                    name
                );
            }
        }
    }
    assert!(crate_dir().join("src/bin/killer.rs").exists());
    // the sanity of the ignore matcher itself
    assert!(ignored("target/debug/x", &patterns));
    assert!(ignored("tests/http_metrics.rs", &patterns));
    assert!(!ignored("src/std/file.killer", &patterns));
}

#[test]
fn the_image_builds_locked_and_runs_as_non_root_with_a_healthcheck() {
    let ins = instructions(&dockerfile());
    let froms: Vec<&String> = ins.iter().filter(|i| i.starts_with("FROM ")).collect();
    assert_eq!(froms.len(), 2, "multi-stage: builder and runtime: {:?}", froms);
    assert!(
        froms[0].contains("rust:1-slim") && froms[0].contains(" AS build"),
        "{}",
        froms[0]
    );
    assert!(
        froms[1].contains("debian:") && froms[1].contains("-slim"),
        "{}",
        froms[1]
    );
    let run_build = ins
        .iter()
        .find(|i| i.starts_with("RUN cargo build"))
        .expect("a cargo build step");
    assert!(
        run_build.contains("--release") && run_build.contains("--locked") && run_build.contains("--bin killer"),
        "{}",
        run_build
    );
    // everything after the runtime FROM
    let rt_start = ins.iter().position(|i| std::ptr::eq(i, froms[1])).unwrap();
    let runtime = &ins[rt_start..];
    let user = runtime
        .iter()
        .find(|i| i.starts_with("USER "))
        .expect("a USER in the runtime stage");
    let who = user[5..].trim();
    assert!(
        who != "root" && !who.starts_with("0:") && who != "0",
        "runs as root: {}",
        user
    );
    assert!(runtime.iter().any(|i| i.starts_with("EXPOSE ")), "no EXPOSE");
    let hc = runtime
        .iter()
        .find(|i| i.starts_with("HEALTHCHECK "))
        .expect("a HEALTHCHECK");
    assert!(
        !hc.contains("curl") && !hc.contains("wget"),
        "the runtime image has no curl: {}",
        hc
    );
    assert!(hc.contains("/app/healthcheck.killer"), "{}", hc);
    assert!(
        runtime.iter().any(|i| i.starts_with("COPY ")
            && i.contains("docker/healthcheck.killer")
            && i.trim_end().ends_with("/app/")),
        "the healthcheck script is not copied to /app/"
    );
    assert!(
        runtime.iter().any(|i| i.starts_with("COPY --from=build")),
        "the runtime stage does not take the binary from the builder"
    );
}

fn free_port() -> u16 {
    let start = 20000 + (std::process::id() as u16).wrapping_mul(113).wrapping_add(9000) % 11000;
    for step in 0..12000u16 {
        let port = 20000 + (start - 20000 + step) % 12000;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in 20000..32000")
}

fn healthcheck(port: u16) -> bool {
    let script = crate_dir().join("docker").join("healthcheck.killer");
    let o = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&script)
        .env("PORT", port.to_string())
        .output()
        .unwrap();
    o.status.success()
}

#[test]
fn the_healthcheck_script_probes_healthz_without_curl() {
    let port = free_port();
    // the image's default program, on a test port (it reads PORT); it serves with health: true
    let main = crate_dir().join("docker").join("main.killer");
    let mut child = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&main)
        .env("PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    struct Kill<'a>(&'a mut std::process::Child);
    impl Drop for Kill<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let guard = Kill(&mut child);
    let started = Instant::now();
    while !healthcheck(port) {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "the healthcheck never passed against docker/main.killer"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(guard);
    // nothing listening: the check fails (non-zero exit), it does not hang
    let t = Instant::now();
    assert!(!healthcheck(port));
    assert!(t.elapsed() < Duration::from_secs(60));
}
