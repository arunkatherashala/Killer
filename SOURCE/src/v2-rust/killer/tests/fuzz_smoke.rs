//! Deterministic, dependency-free fuzz smoke run of every entry point in
//! `killer_native::fuzz_targets` (the same functions the cargo-fuzz targets in `fuzz/` call):
//! seeded xorshift mutation of each target's seed corpus plus a few pathological inputs (deep
//! nesting, long runs, random bytes). Asserts no panic (`catch_unwind`), no hang (a watchdog per
//! input) and no native stack overflow (each target runs on a thread with the stack it gets in
//! production, `Target::stack`: 8 MB for the decoders, 128 MB for the compiler and SQL; an
//! overflow aborts the test binary).
//!
//! Related harnesses (not duplicated here): `tests/robustness.rs` mutates and RUNS whole Killer
//! programs, `tests/no_panics_decoders.rs` mutates `.kore` (through `fuzz_targets::kore`),
//! msgpack, TOML and package archives.
//!
//! Knobs: `KILLER_FUZZ_ITERS` (mutations per target, default 300), `KILLER_FUZZ_SEED`,
//! `KILLER_FUZZ_ONLY=json,csv` (subset of targets), `KILLER_FUZZ_TRACE=<dir>` (writes each
//! input to `<dir>/last_<target>.bin` before running it, to catch the one that aborts), and `KILLER_FUZZ_WRITE_CORPUS=<dir>` writes
//! the seed corpus to `<dir>/<target>/seed-N` for cargo-fuzz (see fuzz/README.md).
use killer_native::fuzz_targets::{target, Target, TARGETS};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

/// xorshift64*: deterministic, so a failure reproduces from the seed and the iteration number.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % (n.max(1) as u64)) as usize
    }
}

/// Tokens worth splicing in: structure characters of every format the targets decode.
const DICT: &[&[u8]] = &[
    b"{",
    b"}",
    b"[",
    b"]",
    b"(",
    b")",
    b"\"",
    b"'",
    b"'''",
    b"\"\"\"",
    b"\\",
    b"\\u",
    b"\\ud800",
    b",",
    b";",
    b":",
    b".",
    b"\n",
    b"\r\n",
    b"\r\n\r\n",
    b"\t",
    b" ",
    b"\0",
    b"\xff",
    b"\xc3",
    b"\xe2\x82",
    b"-",
    b"+",
    b"e",
    b"1e999",
    b"0x",
    b"9999999999999999999999",
    b"-0",
    b"NaN",
    b"null",
    b"true",
    b"fn ",
    b"if ",
    b"else",
    b"while ",
    b"for ",
    b" in ",
    b"return",
    b"class ",
    b"=>",
    b"|",
    b"&&",
    b"**",
    b"f\"",
    b"{x}",
    b"@python {",
    b"@js(a) {",
    b"#",
    b"//",
    b"/*",
    b"*/",
    b"%",
    b"%zz",
    b"%4",
    b"?",
    b"&",
    b"=",
    b"HTTP/1.1",
    b"GET / ",
    b"Content-Length: ",
    b"SELECT ",
    b"FROM ",
    b"WHERE ",
    b"JOIN ",
    b"GROUP BY ",
    b"ORDER BY ",
    b"LIMIT ",
    b"(SELECT ",
    b"?",
    b"\x7f",
    b"\x7e",
    b"\x88",
    b"\x89",
    b"\x81\xfe",
    b"\x81\xff\xff\xff\xff\xff\xff\xff\xff",
    b"GGUF",
    b"\x09\x00\x00\x00",
    b"\xff\xff\xff\xff\xff\xff\xff\xff",
    b"__kpoly_hex__",
    b"eyJ",
    b".",
    b"KILLERSQL 1\n",
    b"R\t",
    b"T\t",
];

fn mutate(rng: &mut Rng, seeds: &[Vec<u8>], base: &[u8]) -> Vec<u8> {
    let mut b = base.to_vec();
    for _ in 0..1 + rng.below(4) {
        let n = b.len();
        match rng.below(10) {
            0 if n > 0 => {
                let i = rng.below(n);
                b[i] = rng.next() as u8;
            }
            1 if n > 0 => {
                let i = rng.below(n);
                b[i] ^= 1 << rng.below(8);
            }
            2 => {
                let i = rng.below(n + 1);
                b.insert(i, rng.next() as u8);
            }
            3 if n > 0 => {
                let i = rng.below(n);
                let j = (i + 1 + rng.below(16)).min(n);
                b.drain(i..j);
            }
            4 => b.truncate(rng.below(n + 1)),
            5 if n > 0 => {
                // duplicate a slice in place, sometimes many times (grows nesting and runs)
                let i = rng.below(n);
                let j = (i + 1 + rng.below(32)).min(n);
                let piece = b[i..j].to_vec();
                let times = if rng.below(8) == 0 { 1 + rng.below(200) } else { 1 };
                for _ in 0..times {
                    b.splice(i..i, piece.iter().copied());
                }
            }
            6 if !seeds.is_empty() => {
                // splice in part of another seed
                let o = &seeds[rng.below(seeds.len())];
                if !o.is_empty() {
                    let s = rng.below(o.len());
                    let e = (s + 1 + rng.below(64)).min(o.len());
                    let at = rng.below(n + 1);
                    b.splice(at..at, o[s..e].iter().copied());
                }
            }
            7 if n > 0 => {
                // overwrite a window with an "interesting" byte
                let v = [0x00, 0xFF, 0x7F, 0x80, b'9', b'"', b'{'][rng.below(7)];
                let i = rng.below(n);
                for x in b.iter_mut().skip(i).take(1 + rng.below(8)) {
                    *x = v;
                }
            }
            _ => {
                let t = DICT[rng.below(DICT.len())];
                let at = rng.below(n + 1);
                b.splice(at..at, t.iter().copied());
            }
        }
    }
    b.truncate(64 * 1024);
    b
}

/// Inputs that historically break recursive-descent parsers and quadratic loops.
fn pathological(rng: &mut Rng) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    for open in [
        &b"["[..],
        b"{",
        b"(",
        b"{\"a\":",
        b"[1,",
        b"@python {\n",
        b"if x {\n",
        b"f(",
        b"-",
        b"!",
        b"\"",
        b"'''",
        b"(SELECT ",
    ] {
        v.push(open.repeat(20_000));
    }
    v.push(
        b"(((((((((("
            .repeat(5_000)
            .into_iter()
            .chain(b"1".iter().copied())
            .chain(b"))))))))))".repeat(5_000))
            .collect(),
    );
    v.push(b"a,".repeat(30_000));
    v.push(b"\"".repeat(30_000));
    v.push(b"\n".repeat(50_000));
    v.push(b"x = 1\n".repeat(5_000));
    v.push(
        b"GET /?"
            .iter()
            .copied()
            .chain(b"a=%41&".repeat(10_000))
            .chain(b" HTTP/1.1\r\n\r\n".iter().copied())
            .collect(),
    );
    v.push(b"\x01\x7e\xff\xff".repeat(1000));
    // many distinct names: header / key / column checks must not be quadratic
    let names: Vec<String> = (0..20_000).map(|i| format!("c{i}")).collect();
    v.push(format!("{}\n{}\n", names.join(","), "1,".repeat(20_000)).into_bytes());
    v.push(
        format!(
            "{{{}}}",
            names
                .iter()
                .map(|n| format!("\"{n}\": 1"))
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into_bytes(),
    );
    v.push(
        format!(
            "GET / HTTP/1.1\r\n{}\r\n",
            names.iter().map(|n| format!("{n}: v\r\n")).collect::<String>()
        )
        .into_bytes(),
    );
    v.push(
        format!(
            "CREATE TABLE t ({})\nSELECT {} FROM t\n",
            names[..2000].join(", "),
            names[..2000].join(", ")
        )
        .into_bytes(),
    );
    v.push(format!("SELECT * FROM t WHERE name LIKE '{}'\n", "%a".repeat(5000)).into_bytes());
    v.push((0..50_000).map(|_| rng.next() as u8).collect());
    v.push(Vec::new());
    v
}

/// A long-lived worker per target on the target's stack size; a hang shows up as a receive timeout.
struct Worker {
    tx: Sender<Vec<u8>>,
    rx: Receiver<Result<(), String>>,
}

impl Worker {
    fn new(t: &'static Target) -> Worker {
        let (tx, job_rx) = channel::<Vec<u8>>();
        let (out_tx, rx) = channel();
        std::thread::Builder::new()
            .name(format!("fuzz-{}", t.name))
            .stack_size(t.stack.max(1024 * 1024))
            .spawn(move || {
                while let Ok(data) = job_rx.recv() {
                    let r = catch_unwind(AssertUnwindSafe(|| (t.run)(&data))).map_err(|p| {
                        p.downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_default()
                    });
                    if out_tx.send(r).is_err() {
                        break;
                    }
                }
            })
            .unwrap();
        Worker { tx, rx }
    }
}

fn env_num(k: &str, d: u64) -> u64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn save_repro(name: &str, case: u64, data: &[u8]) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "killer_fuzz_smoke_{}_{}_{}.bin",
        name,
        case,
        std::process::id()
    ));
    let _ = std::fs::write(&p, data);
    p
}

/// Run `t` over its seeds, the pathological inputs and `iters` mutations. Returns failures.
fn run_target(t: &'static Target, iters: u64, seed: u64) -> Vec<String> {
    let seeds = (t.seeds)();
    let mut rng = Rng(seed
        ^ (t.name.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ t.name
            .bytes()
            .fold(0u64, |h, c| h.wrapping_mul(31).wrapping_add(c as u64)));
    let mut inputs: Vec<Vec<u8>> = seeds.clone();
    inputs.extend(pathological(&mut rng));
    let mut w = Worker::new(t);
    let mut failures = Vec::new();
    let started = Instant::now();
    let total = inputs.len() as u64 + iters;
    let trace = std::env::var_os("KILLER_FUZZ_TRACE").map(std::path::PathBuf::from);
    for i in 0..total {
        let data = if (i as usize) < inputs.len() {
            inputs[i as usize].clone()
        } else if seeds.is_empty() {
            mutate(&mut rng, &seeds, &[])
        } else {
            let base = seeds[rng.below(seeds.len())].clone();
            mutate(&mut rng, &seeds, &base)
        };
        if let Some(dir) = &trace {
            // a native stack overflow aborts the process: leave the input behind first
            let _ = std::fs::write(dir.join(format!("last_{}.bin", t.name)), &data);
        }
        w.tx.send(data.clone()).unwrap();
        let t0 = Instant::now();
        match w.rx.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(())) => {
                if t0.elapsed() > Duration::from_secs(3) {
                    eprintln!(
                        "fuzz_smoke {} case {}: slow ({:.1?}, {} bytes)",
                        t.name,
                        i,
                        t0.elapsed(),
                        data.len()
                    );
                }
            }
            Ok(Err(msg)) => {
                failures.push(format!(
                    "{} case {}: panic: {} (input saved to {})",
                    t.name,
                    i,
                    msg,
                    save_repro(t.name, i, &data).display()
                ));
            }
            Err(_) => {
                failures.push(format!(
                    "{} case {}: hang over 30 s (input saved to {})",
                    t.name,
                    i,
                    save_repro(t.name, i, &data).display()
                ));
                w = Worker::new(t); // the old thread is stuck; abandon it
            }
        }
        if failures.len() >= 5 {
            break;
        }
    }
    eprintln!("fuzz_smoke {}: {} cases in {:.1?}", t.name, total, started.elapsed());
    failures
}

fn selected() -> Vec<&'static Target> {
    let only = std::env::var("KILLER_FUZZ_ONLY").unwrap_or_default();
    TARGETS
        .iter()
        // `.kore` mutation is covered by tests/no_panics_decoders.rs through the same entry point
        .filter(|t| {
            if only.is_empty() {
                t.name != "kore"
            } else {
                only.split(',').any(|o| o.trim() == t.name)
            }
        })
        .collect()
}

#[test]
fn fuzz_smoke_all_targets() {
    let iters = env_num("KILLER_FUZZ_ITERS", 300);
    let seed = env_num("KILLER_FUZZ_SEED", 0x5EED_F00D);
    let handles: Vec<_> = selected()
        .into_iter()
        .map(|t| std::thread::spawn(move || run_target(t, iters, seed)))
        .collect();
    let failures: Vec<String> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
    assert!(
        failures.is_empty(),
        "fuzzing found problems (seed {seed:#x}):\n{}",
        failures.join("\n")
    );
}

#[test]
fn every_target_has_seeds_that_run_clean() {
    for t in TARGETS {
        let seeds = (t.seeds)();
        assert!(!seeds.is_empty(), "{} has no seeds", t.name);
        for s in &seeds {
            (t.run)(s);
        }
    }
}

#[test]
fn write_seed_corpus_when_asked() {
    let Ok(dir) = std::env::var("KILLER_FUZZ_WRITE_CORPUS") else {
        return;
    };
    for t in TARGETS {
        let d = std::path::Path::new(&dir).join(t.name);
        std::fs::create_dir_all(&d).unwrap();
        for (i, s) in (t.seeds)().iter().enumerate() {
            std::fs::write(d.join(format!("seed-{i}")), s).unwrap();
        }
    }
}

/// Run one entry point on one input the way the cargo-fuzz targets do, failing on a panic.
fn run_on(name: &str, data: &[u8]) {
    killer_native::fuzz_targets::run_target(target(name).unwrap(), data);
}

// ------------------------------------------------------------------------------------------------
// Regression tests for crashes the fuzzer found (one per root cause)

#[test]
fn smoke_runs_targets_by_name() {
    run_on("json", b"[1]");
}

/// `polyglot_front::decode` sliced the hex text by byte index, so a non-ASCII character right after
/// the `__kpoly_hex__` prefix (reachable from a script: `polyglot_exec("python", "__kpoly_hex__a€")`)
/// panicked with "byte index is not a char boundary".
#[test]
fn polyglot_decode_survives_non_ascii_after_the_prefix() {
    use killer_native::polyglot_front::decode;
    run_on("polyglot", "__kpoly_hex__a\u{20ac}".as_bytes());
    assert_eq!(decode("__kpoly_hex__a\u{20ac}"), "__kpoly_hex__a\u{20ac}");
    assert_eq!(decode("__kpoly_hex__\u{e9}\u{e9}"), "__kpoly_hex__\u{e9}\u{e9}");
    assert_eq!(decode("__kpoly_hex__+f"), "__kpoly_hex__+f");
    assert_eq!(decode("__kpoly_hex__6869"), "hi");
}

/// The expression compiler recursed once per `not` / `await` word, per inline conditional and per
/// lambda nested in a lambda body, none of which counts as a bracket for `limits::MAX_NESTING`:
/// `x = |a| x = |a| ...` (from a mutated seed) overflowed an 8 MB stack at 80 levels, and
/// `not not ... 1` or `await await ... 1` grew the stack without bound (20,000 words took 9 s and
/// 68 s before failing in a debug build, and more stack than any thread has). Now prefix-word runs
/// are limited up front, inline `else` counts as an operator, and `limits::ExprDepth` bounds the
/// recursion itself.
#[test]
fn compiler_bounds_recursion_without_brackets() {
    let cases = [
        "f = |a, = |a, ".repeat(300),
        format!("x = {}1\n", "|a| x = ".repeat(5000)),
        format!("x = {}1\n", "not ".repeat(20000)),
        format!("x = {}1\n", "await ".repeat(20000)),
        format!("x = {}1\n", "1 if c else ".repeat(20000)),
        format!("x = {}1\n", "|a| ".repeat(2000)),
    ];
    for src in &cases {
        let t = std::time::Instant::now();
        run_on("compiler", src.as_bytes());
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "{:?} took {:?}",
            &src[..40],
            t.elapsed()
        );
    }
    // a lambda nested 600 deep: refused with a clear error instead of a crash
    let src = format!("x = {}1\n", "|a| x = ".repeat(600));
    let e = std::thread::Builder::new()
        .stack_size(killer_native::fuzz_targets::SCRIPT_STACK)
        .spawn(move || {
            killer_native::compiler::compile_killer_subset(&src)
                .err()
                .map(|e| e.to_string())
        })
        .unwrap()
        .join()
        .unwrap()
        .unwrap_or_default();
    assert!(
        e.contains("nested too deeply") || e.contains("too long") || e.contains("unsupported"),
        "{e}"
    );
    // what real code does still compiles: 199 brackets inside an operator, 150 `not`s
    for src in [
        format!("x = {}1{}\n", "1 + (".repeat(199), ")".repeat(199)),
        format!("x = {}true\n", "not ".repeat(150)),
    ] {
        let ok = std::thread::Builder::new()
            .stack_size(killer_native::fuzz_targets::SCRIPT_STACK)
            .spawn(move || {
                killer_native::compiler::compile_killer_subset(&src)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(ok.is_ok(), "{ok:?}");
    }
}

/// `normalize_lines` joined a second multi-line literal on an already joined line starting from the
/// statement's FIRST source line again, re-appending lines whose `}` closed the new `{` each time:
/// the text grew forever (found by fuzz_smoke, seed 1). Now the join continues after the last line.
#[test]
fn compiler_second_multiline_literal_on_a_joined_line_terminates() {
    let src = "d = {\"a\": 1, \"{\"\"bad\"\n} catch if : [1, 2, {\"c\":";
    let t = std::time::Instant::now();
    run_on("compiler", src.as_bytes());
    assert!(t.elapsed() < Duration::from_secs(10), "took {:?}", t.elapsed());
    // the valid shape of the same thing: two literals, the second opened on the line that closes the first
    let ok = "d = {\"a\": 1,\n\"b\": 2}; e = [1, {\"c\":\n3}]\nprint(d[\"b\"] + e[1][\"c\"])\n";
    let ok = ok.to_string();
    let r = std::thread::Builder::new()
        .stack_size(killer_native::fuzz_targets::SCRIPT_STACK)
        .spawn(move || {
            killer_native::compiler::compile_killer_subset(&ok)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(r.is_ok(), "{r:?}");
}

/// `parse_csv` checked duplicate headers with `headers[..i].contains(h)` and `to_csv` collected
/// the keys of every row with `headers.contains(&k)`: both quadratic in the number of columns
/// (20,000 columns took about 4 s in a debug build). Both use a set now.
#[test]
fn csv_many_columns_is_not_quadratic() {
    let names: Vec<String> = (0..20_000).map(|i| format!("c{i}")).collect();
    let src = format!("{}\n{}\n", names.join(","), "1,".repeat(20_000));
    let t = std::time::Instant::now();
    run_on("csv", src.as_bytes());
    assert!(t.elapsed() < Duration::from_secs(2), "took {:?}", t.elapsed());
    // duplicates are still refused
    use killer_native::value::Value;
    let e = killer_native::csv_builtins::parse_csv(&[Value::Str("a,b,a\n1,2,3\n".into())]).unwrap_err();
    assert!(format!("{e}").contains("duplicate header name 'a'"), "{e}");
}
