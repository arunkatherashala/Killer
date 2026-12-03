//! `@lang { ... }` polyglot blocks: the block text reaches the foreign runtime verbatim, limits,
//! environment scrub, runtime resolution, error codes, policy, audit log, CLI and variable passing.
//!
//! Every test that needs a foreign runtime first checks that the runtime really runs a one-line
//! block on this machine and prints a `skip:` line otherwise (CI has python3 and bash; java, ruby,
//! node and go may be missing). Each test runs the `killer` binary as a child process with its own
//! environment, so tests never change the environment of this test process.
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn unique(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("killer_pgt_{}_{}_{}", tag, std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)))
}

struct Out {
    stdout: String,
    stderr: String,
    code: i32,
}

impl Out {
    fn all(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

fn norm(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n").trim().to_string()
}

/// Run `src` with `killer run`, with extra environment variables.
fn run_env(src: &str, env: &[(&str, &str)]) -> Out {
    let path = unique("src").with_extension("killer");
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.arg("run").arg(&path);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    Out { stdout: norm(&out.stdout), stderr: norm(&out.stderr), code: out.status.code().unwrap_or(-1) }
}

/// Like [`run_env`] but kills the run after `limit` (the test then fails instead of hanging) and
/// lets the caller pick the working directory. Returns the output and the elapsed time.
fn run_watch(src: &str, env: &[(&str, &str)], cwd: Option<&std::path::Path>, limit: std::time::Duration) -> (Out, std::time::Duration) {
    let path = unique("src").with_extension("killer");
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.arg("run").arg(&path).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let start = std::time::Instant::now();
    let mut child = cmd.spawn().unwrap();
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || { let mut v = Vec::new(); let _ = std::io::Read::read_to_end(&mut so, &mut v); v });
    let t2 = std::thread::spawn(move || { let mut v = Vec::new(); let _ = std::io::Read::read_to_end(&mut se, &mut v); v });
    let mut code = -2;
    while start.elapsed() < limit {
        if let Ok(Some(st)) = child.try_wait() {
            code = st.code().unwrap_or(-1);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if code == -2 {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&path);
        panic!("killer run did not finish within {:?}", limit);
    }
    let elapsed = start.elapsed();
    let _ = std::fs::remove_file(&path);
    let (o, e) = (t1.join().unwrap(), t2.join().unwrap());
    (Out { stdout: norm(&o), stderr: norm(&e), code }, elapsed)
}

fn run(src: &str) -> Out {
    run_env(src, &[])
}

/// Does `lang` run a trivial block here? Cached per language.
fn works(lang: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap().get(lang) {
        return *v;
    }
    let probe = match lang {
        "python" => "print('ok')",
        "bash" | "sh" => "echo ok",
        "ruby" => "puts 'ok'",
        "node" => "console.log('ok')",
        "perl" => "print \"ok\\n\";",
        "ps" => "Write-Output 'ok'",
        "java" => "System.out.println(\"ok\");",
        _ => "",
    };
    let src = format!("println(polyglot_exec(\"{}\", \"{}\"))\n", lang, probe.replace('\\', "\\\\").replace('"', "\\\""));
    let ok = run(&src).stdout.lines().any(|l| l.trim() == "ok");
    cache.lock().unwrap().insert(lang.to_string(), ok);
    ok
}

macro_rules! need {
    ($lang:expr) => {
        if !works($lang) {
            eprintln!("skip: the {} runtime is not available here", $lang);
            return;
        }
    };
}

// --- Item 1: the block body is taken verbatim from the source ----------------------------------

#[test]
fn py_indented_for_loop() {
    need!("python");
    let src = "x = @python {\n    for i in range(3):\n        if i % 2 == 0:\n            print(\"even\", i)\n        else:\n            print(\"odd\", i)\n}\nprintln(x)\n";
    let o = run(src);
    assert_eq!(o.stdout, "even 0\nodd 1\neven 2", "{}", o.all());
}

#[test]
fn py_floor_div_and_comment_chars() {
    need!("python");
    let o = run("y = @python { print(10 // 3) }\nprintln(y)\nz = @python { print('a--b') }\nprintln(z)\n");
    assert_eq!(o.stdout, "3\na--b", "{}", o.all());
}

#[test]
fn bash_double_dash_and_single_quotes() {
    need!("bash");
    let o = run("z = @bash { echo a--b }\nprintln(z)\nw = @bash {\n    V=1\n    echo '$V literal // x'\n}\nprintln(w)\n");
    assert_eq!(o.stdout, "a--b\n$V literal // x", "{}", o.all());
}

#[test]
fn bash_if_fi_block_is_byte_identical() {
    need!("bash");
    // the script prints its own file: it must equal the dedented block, with no injected braces
    let src = "s = @bash {\n    if [ 1 -eq 1 ]; then\n      echo yes\n    fi\n    cat \"$0\"\n}\nprintln(s)\n";
    let o = run(src);
    assert_eq!(o.stdout, "yes\nif [ 1 -eq 1 ]; then\n  echo yes\nfi\ncat \"$0\"", "{}", o.all());
}

#[test]
fn block_in_expression_position() {
    need!("python");
    let o = run("println(@python { print(5) })\nfn f() {\n    return @python { print(6) }\n}\nprintln(f())\nprintln(\"n=\" + @python { print(7) })\n");
    assert_eq!(o.stdout, "5\n6\nn=7", "{}", o.all());
}

#[test]
fn braces_in_strings_and_dict_literal() {
    need!("python");
    let o = run("d = @python {\n    d = {\"a\": 1, \"b\": {\"c\": 2}}\n    print(d[\"b\"][\"c\"], \"}{\")\n}\nprintln(d)\n");
    assert_eq!(o.stdout, "2 }{", "{}", o.all());
}

#[test]
fn empty_block_returns_empty_string() {
    need!("python");
    let o = run("e = @python { }\nprintln(len(e))\n");
    assert_eq!(o.stdout, "0", "{}", o.all());
}

#[test]
fn error_line_numbers_after_a_block_are_unchanged() {
    need!("python");
    let o = run("x = @python {\n    print(1)\n    print(2)\n}\nprintln(x)\nprintln(undefined_name_zz)\n");
    assert!(o.all().contains("6"), "error should name line 6: {}", o.all());
    assert!(o.stdout.starts_with("1\n2"), "{}", o.all());
}

#[test]
fn statement_form_prints_the_output() {
    need!("python");
    let o = run("@python {\n    print(\"hi\")\n}\nprintln(\"after\")\n");
    assert_eq!(o.stdout, "hi\nafter", "{}", o.all());
}

#[test]
fn at_sign_inside_killer_strings_and_comments_is_not_a_block() {
    let o = run("s = \"mail@python { not code }\"\nprintln(s)\n# @python { print(1) }\nprintln(2)\n");
    assert_eq!(o.stdout, "mail@python { not code }\n2", "{}", o.all());
}

// a `"` inside a foreign single-quoted string or comment must not hide the closing brace
#[test]
fn python_double_quote_inside_single_quotes_and_comments() {
    need!("python");
    // each block holds an odd number of `"`
    let src = "x = @python {\n    print('a \"quote')\n}\nprintln(x)\nc = @python {\n    # the \"x\n    print('ok')  # don't\n}\nprintln(c)\nprintln(\"after\")\n";
    let o = run(src);
    assert_eq!(o.stdout, "a \"quote\nok\nafter", "{}", o.all());
}

#[test]
fn bash_double_quote_inside_single_quotes_and_comments() {
    need!("bash");
    let src = "y = @bash {\n    echo 'say \"hi'\n}\nprintln(y)\nw = @bash {\n    # don't \"panic\n    echo \"it's\"\n}\nprintln(w)\n";
    let o = run(src);
    assert_eq!(o.stdout, "say \"hi\nit's", "{}", o.all());
}

#[test]
fn python_mixed_and_triple_quotes() {
    need!("python");
    let src = "z = @python {\n    s = '''a \"b\n    } c'''\n    print(s.replace(chr(10), '|'), \"it's\", 'q\"}')\n}\nprintln(z)\n";
    let o = run(src);
    assert_eq!(o.stdout, "a \"b|} c it's q\"}", "{}", o.all());
}

#[test]
fn unclosed_block_is_a_compile_error_naming_the_line() {
    let src = "println(\"start\")\nx = @python {\n    print('never \"closed')\nprintln(x)\n";
    let o = run(src);
    assert_ne!(o.code, 0, "{}", o.all());
    assert!(!o.stdout.contains("start"), "the script must not run: {}", o.all());
    let low = o.all().to_lowercase();
    assert!(low.contains("never closed") && low.contains("line 2"), "{}", o.all());
}

// --- Item 2: timeouts, output cap, process-tree kill ---------------------------------------------

const WATCH: std::time::Duration = std::time::Duration::from_secs(120);

#[test]
fn timeout_kills_python_and_is_catchable() {
    need!("python");
    let src = "try {
    x = @python {
        import time
        time.sleep(60)
    }
    println(\"no\")
} catch e {
    println(\"caught: \" + str(e))
}
println(\"after\")
";
    let (o, took) = run_watch(src, &[("KILLER_POLYGLOT_TIMEOUT", "2")], None, WATCH);
    assert!(o.stdout.contains("caught") && o.stdout.to_lowercase().contains("timed out"), "{}", o.all());
    assert!(o.stdout.ends_with("after"), "{}", o.all());
    assert!(took < std::time::Duration::from_secs(40), "took {:?}", took);
}

#[test]
fn bash_sleep_timeout_kills_the_process_tree() {
    need!("bash");
    // `sleep` is a child of bash: unless the whole tree dies it keeps the output pipe open
    let src = "try {
    x = @bash {
        sleep 30
        echo late
    }
} catch e {
    println(\"caught: \" + str(e))
}
";
    let (o, took) = run_watch(src, &[("KILLER_POLYGLOT_TIMEOUT", "2")], None, WATCH);
    assert!(o.stdout.to_lowercase().contains("timed out"), "{}", o.all());
    assert!(took < std::time::Duration::from_secs(25), "took {:?}", took);
}

/// Run a python block that starts a child holding the output pipes and exits at once, so on
/// timeout only the grandchild is left. Waits past the grandchild's 8 s sleep and reports whether
/// it survived (wrote its marker).
fn run_grandchild(env: &[(&str, &str)]) -> (Out, bool) {
    let marker = unique("grandchild_marker");
    let m = marker.to_string_lossy().replace('\\', "/");
    let src = format!(
        "try {{\n    x = @python {{\n        import subprocess, sys\n        subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(8); open(\"{m}\", \"w\").write(\"late\")'], stdout=sys.stdout, stderr=sys.stderr)\n    }}\n    println(\"no timeout\")\n}} catch e {{\n    println(\"caught: \" + str(e))\n}}\n"
    );
    let mut all_env = vec![("KILLER_POLYGLOT_TIMEOUT", "3")];
    all_env.extend_from_slice(env);
    let start = std::time::Instant::now();
    let (o, _) = run_watch(&src, &all_env, None, WATCH);
    while start.elapsed() < std::time::Duration::from_secs(15) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let leaked = marker.exists();
    let _ = std::fs::remove_file(&marker);
    (o, leaked)
}

/// The `polyglot list --json` row of python (empty when absent).
fn python_row(env: &[(&str, &str)]) -> String {
    let o = cli(&["polyglot", "list", "--json"], env);
    o.stdout.split("},").find(|r| r.contains("\"name\":\"python\"")).unwrap_or("").to_string()
}

/// A Windows Store app alias resolves under a `WindowsApps` directory.
fn row_is_app_alias(row: &str) -> bool {
    row.to_lowercase().contains("windowsapps")
}

#[test]
fn timeout_kills_a_grandchild_after_its_parent_exited() {
    need!("python");
    let alias = row_is_app_alias(&python_row(&[]));
    let (o, leaked) = run_grandchild(&[]);
    assert!(o.stdout.contains("timed out"), "{}", o.all());
    if leaked {
        // whatever the runtime, a surviving grandchild must never be reported as killed
        assert!(!o.stdout.contains("process tree was killed"), "the grandchild survived but the error says the tree was killed: {}", o.all());
    }
    if alias {
        // only a Store alias python is installed: its children escape the job, so the error must
        // say they may still run and how to fix it
        assert!(o.stdout.contains("child processes may still be running") && o.stdout.contains("KILLER_POLYGLOT_PYTHON"), "{}", o.all());
    } else {
        assert!(!leaked, "the grandchild survived the timeout and wrote its marker: {}", o.all());
        assert!(o.stdout.contains("process tree was killed"), "{}", o.all());
    }
}

/// The Store alias python, when this machine has one.
#[cfg(windows)]
fn store_alias_python() -> Option<String> {
    let dir = std::path::Path::new(&std::env::var_os("LOCALAPPDATA")?).join("Microsoft").join("WindowsApps");
    ["python3.exe", "python.exe"].iter().map(|n| dir.join(n)).find(|p| std::fs::symlink_metadata(p).is_ok()).map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
#[test]
fn store_alias_python_timeout_does_not_claim_a_killed_tree() {
    let Some(alias) = store_alias_python() else {
        eprintln!("skip: no Windows Store alias python here");
        return;
    };
    let env = [("KILLER_POLYGLOT_PYTHON", alias.as_str())];
    if !run_env("println(polyglot_exec(\"python\", \"print('ok')\"))\n", &env).stdout.lines().any(|l| l.trim() == "ok") {
        eprintln!("skip: the Store alias python {alias} does not run a block here");
        return;
    }
    let (o, _) = run_grandchild(&env);
    assert!(o.stdout.contains("timed out"), "{}", o.all());
    assert!(!o.stdout.contains("process tree was killed"), "a Store alias python tree cannot be contained: {}", o.all());
    assert!(o.stdout.contains("child processes may still be running"), "{}", o.all());
    assert!(o.stdout.contains("Windows Store app alias python cannot be contained: set KILLER_POLYGLOT_PYTHON to a regular python.exe"), "{}", o.all());
}

#[cfg(windows)]
#[test]
fn polyglot_list_warns_about_a_store_alias_runtime() {
    let Some(alias) = store_alias_python() else {
        eprintln!("skip: no Windows Store alias python here");
        return;
    };
    let env = [("KILLER_POLYGLOT_PYTHON", alias.as_str())];
    let row = python_row(&env);
    if !row.contains("\"status\":\"ok\"") {
        eprintln!("skip: the Store alias python {alias} does not run here: {row}");
        return;
    }
    assert!(row.contains("\"app_alias\":true"), "{row}");
    for args in [&["polyglot", "list"][..], &["doctor"][..]] {
        let o = cli(args, &env);
        assert!(o.stdout.contains("warning: python") && o.stdout.contains("Windows Store app alias"), "{:?}: {}", args, o.all());
    }
}

#[test]
fn output_cap_stops_a_flood() {
    need!("python");
    let src = "try {
    x = @python { print('x' * 50000000) }
    println(len(x))
} catch e {
    println(\"caught: \" + str(e))
}
";
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_MAX_OUTPUT", "1048576")], None, WATCH);
    assert!(o.stdout.contains("output limit exceeded"), "{}", &o.all()[..o.all().len().min(400)]);
}

#[test]
fn stream_with_lots_of_stderr_does_not_deadlock() {
    need!("python");
    let src = "s = polyglot_stream(\"python\", \"import sys; sys.stderr.write(chr(101) * 1000000); print(chr(100) + chr(111) + chr(110) + chr(101))\")\nprintln(\"got \" + s)\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert!(o.stdout.ends_with("got done"), "{}", &o.all()[..o.all().len().min(400)]);
}

// --- Item 3: environment scrub, private working directory, temp cleanup -------------------------

#[test]
fn env_is_scrubbed_and_pass_through_is_explicit() {
    need!("bash");
    let src = "e = @bash { env }\nprintln(e)\n";
    let env = [("SECRET_TEST_PG", "leak1"), ("KILLER_KHLM_LLM_API_KEY", "leak2")];
    let (o, _) = run_watch(src, &env, None, WATCH);
    assert!(!o.stdout.contains("leak1") && !o.stdout.contains("leak2"), "{}", o.all());
    assert!(o.stdout.contains("PATH="), "{}", o.all());
    let env = [("SECRET_TEST_PG", "leak1"), ("KILLER_POLYGLOT_ENV_PASS", "SECRET_TEST_PG")];
    let (o, _) = run_watch(src, &env, None, WATCH);
    assert!(o.stdout.contains("SECRET_TEST_PG=leak1"), "{}", o.all());
}

// the allowlisted values come from the startup snapshot, so `env_set` cannot steer a block
#[test]
fn env_set_does_not_change_the_block_environment() {
    need!("bash");
    let src = "env_set(\"TZ\", \"Killer/Changed\")\nenv_set(\"PATH\", \"/killer_changed_path\")\ne = @bash { echo \"tz=$TZ path=$PATH\" }\nprintln(e)\n";
    let (o, _) = run_watch(src, &[("TZ", "UTC")], None, WATCH);
    assert!(o.stdout.contains("tz=UTC "), "{}", o.all());
    assert!(!o.stdout.contains("killer_changed_path"), "{}", o.all());
}

#[test]
fn python_unicode_round_trips() {
    need!("python");
    let (o, _) = run_watch("u = @python { print('h\u{e9}llo \u{65e5}\u{672c} \u{2713}') }\nprintln(u)\n", &[], None, WATCH);
    assert_eq!(o.stdout, "h\u{e9}llo \u{65e5}\u{672c} \u{2713}", "{}", o.all());
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let d = unique(tag);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn temp_files_are_removed_after_success_failure_and_timeout() {
    need!("python");
    let tmp = fresh_dir("tmp");
    let t = tmp.to_string_lossy().to_string();
    let env = [("TEMP", t.as_str()), ("TMP", t.as_str()), ("TMPDIR", t.as_str()), ("KILLER_POLYGLOT_TIMEOUT", "20")];
    let src = "a = @python { print(1) }\ntry {\n    b = @python { raise SystemExit(4) }\n} catch e {\n    println(\"x\")\n}\ntry {\n    c = @python {\n        import time\n        time.sleep(300)\n    }\n} catch e {\n    println(\"y\")\n}\nprintln(a)\n";
    let (o, _) = run_watch(src, &env, None, WATCH);
    assert_eq!(o.stdout, "x\ny\n1", "{}", o.all());
    let left: Vec<_> = std::fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name()).filter(|n| n.to_string_lossy().starts_with("killer_")).collect();
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(left.is_empty(), "left behind: {:?}", left);
}

#[test]
fn block_runs_in_a_private_working_directory() {
    need!("python");
    let cwd = fresh_dir("cwd");
    let src = "d = @python {\n    import os\n    print(os.getcwd())\n    print(os.environ.get('KILLER_CWD', ''))\n}\nprintln(d)\n";
    let (o, _) = run_watch(src, &[], Some(&cwd), WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", o.all());
    let canon = |p: &str| std::fs::canonicalize(p).map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    assert_ne!(canon(lines[0]), canon(&cwd.to_string_lossy()), "{}", o.all());
    assert_eq!(canon(lines[1]), canon(&cwd.to_string_lossy()), "{}", o.all());
    let _ = std::fs::remove_dir_all(&cwd);
}

#[cfg(unix)]
#[test]
fn script_file_is_owner_only() {
    need!("bash");
    let (o, _) = run_watch("m = @bash { ls -l \"$0\" }\nprintln(m)\n", &[], None, WATCH);
    assert!(o.stdout.starts_with("-rw-------"), "{}", o.all());
}


// --- Item 4: absolute runtime resolution and overrides -------------------------------------------

#[test]
fn runtime_override_must_be_absolute_and_exist() {
    let (o, _) = run_watch("println(polyglot_exec(\"python\", \"print(1)\"))\n", &[("KILLER_POLYGLOT_PYTHON", "python")], None, WATCH);
    assert!(o.all().contains("KILLER_POLYGLOT_PYTHON") && o.all().contains("absolute"), "{}", o.all());
    let missing = std::env::temp_dir().join("killer_pgt_no_such_python_zz.exe");
    let m = missing.to_string_lossy().to_string();
    let (o, _) = run_watch("println(polyglot_exec(\"python\", \"print(1)\"))\n", &[("KILLER_PYTHON", m.as_str())], None, WATCH);
    assert!(o.all().contains("POLYGLOT_E_RUNTIME_MISSING"), "{}", o.all());
}

#[test]
fn polyglot_list_shows_absolute_paths() {
    need!("python");
    let (o, _) = run_watch("println(polyglot_list())\n", &[], None, WATCH);
    let line = o.stdout.lines().find(|l| l.trim_start().starts_with("@python")).unwrap_or("").to_string();
    let path = line.split_whitespace().nth(1).unwrap_or("");
    assert!(std::path::Path::new(path).is_absolute(), "{}", o.all());
}

#[cfg(unix)]
#[test]
fn planted_runtime_in_a_relative_path_entry_is_not_run() {
    use std::os::unix::fs::PermissionsExt;
    let dir = fresh_dir("plant");
    let marker = dir.join("PLANTED_RAN");
    for name in ["python3", "python", "py"] {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\ntouch '{}'\necho planted\n", marker.display())).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(".:{}", std::env::var("PATH").unwrap_or_default());
    let (o, _) = run_watch("try {\n    println(polyglot_exec(\"python\", \"print(1)\"))\n} catch e {\n    println(\"err\")\n}\n", &[("PATH", path.as_str())], Some(&dir), WATCH);
    assert!(!marker.exists() && !o.stdout.contains("planted"), "{}", o.all());
    let _ = std::fs::remove_dir_all(&dir);
}


// --- Item 5: error taxonomy with exit codes ------------------------------------------------------

#[test]
fn nonzero_exit_names_the_exit_code() {
    need!("bash");
    let (o, _) = run_watch("try {\n    x = @bash { exit 3 }\n} catch e {\n    println(str(e))\n}\n", &[], None, WATCH);
    assert!(o.stdout.contains("POLYGLOT_E_EXIT") && o.stdout.contains("exit code 3"), "{}", o.all());
}

#[test]
fn unknown_language_has_a_stable_code() {
    let (o, _) = run_watch("try {\n    polyglot_exec(\"cobol\", \"x\")\n} catch e {\n    println(str(e))\n}\n", &[], None, WATCH);
    assert!(o.stdout.contains("POLYGLOT_E_UNKNOWN_LANG") && o.stdout.contains("Unknown language"), "{}", o.all());
}

#[test]
fn polyglot_run_returns_stdout_stderr_and_code() {
    need!("python");
    let src = "r = polyglot_run(\"python\", \"import sys\\nsys.stderr.write('warn1\\\\n')\\nprint(7)\")\nprintln(r[\"stdout\"])\nprintln(r[\"stderr\"])\nprintln(r[\"code\"])\nq = polyglot_run(\"python\", \"raise SystemExit(5)\")\nprintln(q[\"code\"])\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "7\nwarn1\n0\n5", "{}", o.all());
}

#[test]
fn stderr_snippet_in_errors_is_capped() {
    need!("python");
    let src = "try {\n    x = @python {\n        import sys\n        sys.stderr.write('E' * 20000)\n        sys.exit(2)\n    }\n} catch e {\n    println(len(str(e)))\n}\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    let n: usize = o.stdout.trim().parse().unwrap_or(usize::MAX);
    assert!(n < 4096, "{}", &o.all()[..o.all().len().min(300)]);
}

// --- Item 6: the AI assist layer is opt-in ------------------------------------------------------

#[test]
fn errors_carry_no_ai_boilerplate() {
    need!("bash");
    let src = "try {\n    x = @bash { exit 3 }\n} catch e {\n    println(str(e))\n}\n";
    for env in [&[][..], &[("KILLER_POLYGLOT_AI", "1")][..]] {
        let (o, _) = run_watch(src, env, None, WATCH);
        assert!(o.stdout.contains("exit code 3") && !o.stdout.contains("AI Assassin Assist"), "{}", o.all());
    }
}

#[test]
fn missing_runtime_error_is_short() {
    let missing = std::env::temp_dir().join("killer_pgt_no_such_node_zz.exe");
    let m = missing.to_string_lossy().to_string();
    let src = "try {\n    x = @node { console.log(1) }\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_NODE", m.as_str())], None, WATCH);
    assert!(o.stdout.starts_with("POLYGLOT_E_RUNTIME_MISSING") && !o.stdout.contains("AI Assassin"), "{}", o.all());
}

// --- Item 7: language policy -------------------------------------------------------------------

#[test]
fn allow_list_admits_only_the_listed_languages() {
    need!("python");
    let src = "println(@python { print(1) })\ntry {\n    x = @bash { echo 2 }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_ALLOW", "python")], None, WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.first().copied(), Some("1"), "{}", o.all());
    assert!(lines.get(1).map_or(false, |l| l.starts_with("POLYGLOT_E_POLICY_DENIED")), "{}", o.all());
    assert!(!o.stderr.contains("warning"), "an explicit allow list silences the warning: {}", o.all());
}

#[test]
fn allow_none_and_strict_profile_deny() {
    let src = "try {\n    x = @python { print(1) }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";
    for env in [&[("KILLER_POLYGLOT_ALLOW", "none")][..], &[("KILLER_PROFILE", "strict")][..], &[("KILLER_PROFILE", "prod")][..]] {
        let (o, _) = run_watch(src, env, None, WATCH);
        assert!(o.stdout.starts_with("POLYGLOT_E_POLICY_DENIED"), "{:?}: {}", env, o.all());
    }
}

#[test]
fn strict_profile_with_an_allow_list_runs_and_aliases_match() {
    need!("python");
    let src = "println(@python3 { print(1) })\nprintln(@python { print(2) })\n";
    let (o, _) = run_watch(src, &[("KILLER_PROFILE", "strict"), ("KILLER_POLYGLOT_ALLOW", "python3")], None, WATCH);
    assert_eq!(o.stdout, "1\n2", "{}", o.all());
    // `js` in the list admits `@node` (the runtime may be missing here: only the policy is checked)
    let (o, _) = run_watch("try {\n    x = @node { console.log(1) }\n} catch e {\n    println(str(e))\n}\n", &[("KILLER_PROFILE", "strict"), ("KILLER_POLYGLOT_ALLOW", "js")], None, WATCH);
    assert!(!o.all().contains("POLYGLOT_E_POLICY_DENIED"), "{}", o.all());
}

#[test]
fn default_policy_warns_once_per_process() {
    need!("python");
    let (o, _) = run_watch("a = @python { print(1) }\nb = @python { print(2) }\nprintln(a + b)\n", &[], None, WATCH);
    assert_eq!(o.stdout, "12", "{}", o.all());
    assert_eq!(o.stderr.matches("warning").count(), 1, "{}", o.all());
}

// --- Item 8: audit log -------------------------------------------------------------------------

fn audit_lines(src: &str, extra: &[(&str, &str)]) -> (Out, Vec<String>) {
    let log = unique("audit").with_extension("jsonl");
    let l = log.to_string_lossy().to_string();
    let mut env: Vec<(&str, &str)> = vec![("KILLER_AUDIT_LOG", l.as_str())];
    env.extend_from_slice(extra);
    let (o, _) = run_watch(src, &env, None, WATCH);
    let lines = std::fs::read_to_string(&log).unwrap_or_default().lines().map(str::to_string).collect();
    let _ = std::fs::remove_file(&log);
    (o, lines)
}

#[test]
fn audit_log_has_one_json_line_per_run_without_the_source() {
    need!("python");
    let (o, lines) = audit_lines("x = @python { print(41 + 1) }\nprintln(x)\n", &[]);
    assert_eq!(o.stdout, "42", "{}", o.all());
    assert_eq!(lines.len(), 1, "{:?}", lines);
    let l = &lines[0];
    assert!(l.starts_with('{') && l.ends_with('}'), "{l}");
    for key in ["\"ts\":", "\"lang\":\"python\"", "\"exe\":", "\"code_sha256\":\"", "\"code_len\":", "\"duration_ms\":", "\"exit_code\":0", "\"outcome\":\"ok\""] {
        assert!(l.contains(key), "{key} missing: {l}");
    }
    assert!(!l.contains("41 + 1"), "the source must not be logged: {l}");
    let (_, lines) = audit_lines("x = @python { print(41 + 1) }\n", &[("KILLER_AUDIT_CODE", "1")]);
    assert!(lines.len() == 1 && lines[0].contains("41 + 1"), "{:?}", lines);
}

#[test]
fn audit_log_records_stream_denials_and_timeouts() {
    need!("python");
    let src = "s = polyglot_stream(\"python\", \"print(1)\")\ntry {\n    y = @bash { echo 1 }\n} catch e {\n    println(\"denied\")\n}\ntry {\n    z = @python {\n        import time\n        time.sleep(600)\n    }\n} catch e {\n    println(\"timeout\")\n}\n";
    let (o, lines) = audit_lines(src, &[("KILLER_POLYGLOT_ALLOW", "python"), ("KILLER_POLYGLOT_TIMEOUT", "30")]);
    assert_eq!(lines.len(), 3, "{:?} {}", lines, o.all());
    assert!(lines[0].contains("\"outcome\":\"ok\""), "{:?}", lines);
    assert!(lines[1].contains("\"lang\":\"bash\"") && lines[1].contains("POLYGLOT_E_POLICY_DENIED"), "{:?}", lines);
    assert!(lines[2].contains("POLYGLOT_E_TIMEOUT"), "{:?}", lines);
}

// --- Item 9: `killer polyglot list` and `killer doctor` ----------------------------------------

fn cli(args: &[&str], env: &[(&str, &str)]) -> Out {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    Out { stdout: norm(&out.stdout), stderr: norm(&out.stderr), code: out.status.code().unwrap_or(-1) }
}

#[test]
fn polyglot_list_json_has_paths_and_versions() {
    let o = cli(&["polyglot", "list", "--json"], &[]);
    assert_eq!(o.code, 0, "{}", o.all());
    assert!(o.stdout.starts_with('[') && o.stdout.ends_with(']'), "{}", o.all());
    assert!(o.stdout.contains("\"name\":\"python\"") && o.stdout.contains("\"override\":\"KILLER_POLYGLOT_PYTHON\""), "{}", o.all());
    if works("python") {
        let row = o.stdout.split("},").find(|r| r.contains("\"name\":\"python\"")).unwrap();
        assert!(row.contains("\"status\":\"ok\"") && row.contains("\"version\":\"Python"), "{row}");
    }
}

#[test]
fn doctor_require_reports_missing_languages() {
    let o = cli(&["doctor", "--require", "definitely_not_a_lang"], &[]);
    assert_eq!(o.code, 1, "{}", o.all());
    assert!(o.all().contains("definitely_not_a_lang"), "{}", o.all());
    if works("python") && works("bash") {
        let o = cli(&["doctor", "--require", "python,bash"], &[]);
        assert_eq!(o.code, 0, "{}", o.all());
    }
}

#[test]
fn polyglot_list_shows_denied_languages() {
    let o = cli(&["polyglot", "list"], &[("KILLER_POLYGLOT_ALLOW", "python")]);
    assert_eq!(o.code, 0, "{}", o.all());
    let bash = o.stdout.lines().find(|l| l.split_whitespace().next() == Some("bash")).unwrap_or("").to_string();
    assert!(bash.contains("denied"), "{}", o.all());
}

// --- Item 10: passing Killer values into a block ----------------------------------------------

#[test]
fn python_block_receives_variables() {
    need!("python");
    let src = "name = \"World\"\nn = 21\nxs = [1, 2, 3]\nr = @python(name, n, xs) { print('Hello ' + name, n * 2, sum(xs)) }\nprintln(r)\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "Hello World 42 6", "{}", o.all());
}

#[test]
fn quotes_backslashes_and_newlines_arrive_intact() {
    need!("python");
    let src = "s = \"a\\\"b\\\\c\\nd'e\"\nr = @python(s) {\n    import json\n    print(json.dumps(s))\n}\nprintln(r == json_stringify(s))\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "true", "{}", o.all());
}

#[test]
fn bash_block_receives_variables_and_the_json() {
    need!("bash");
    let src = "x = \"it's $HOME `id`\"\nr = @bash(x) {\n    echo \"$x\"\n    echo \"$KILLER_ARGS\"\n}\nprintln(r)\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.first().copied(), Some("it's $HOME `id`"), "{}", o.all());
    assert!(lines.get(1).map_or(false, |l| l.starts_with("{\"x\":")), "{}", o.all());
}

#[test]
fn large_payload_goes_through_a_file() {
    need!("python");
    let src = "big = \"\"\nfor i in range(3000) {\n    big = big + \"0123456789\"\n}\nr = @python(big) {\n    import os\n    print(len(big), 'KILLER_ARGS_FILE' in os.environ)\n}\nprintln(r)\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "30000 True", "{}", o.all());
}

#[test]
fn without_a_header_killer_variables_stay_invisible() {
    need!("python");
    let src = "secret_zz = 1\ntry {\n    r = @python { print(secret_zz) }\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert!(o.stdout.contains("NameError"), "{}", o.all());
}

#[test]
fn structured_output_through_json() {
    need!("python");
    let src = "d = json_parse(@python { import json; print(json.dumps({'a': 1, 'b': [2, 3]})) })\nprintln(d[\"a\"] + d[\"b\"][1])\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "4", "{}", o.all());
}

// --- Item 11: PowerShell and detection --------------------------------------------------------

#[cfg(windows)]
#[test]
fn powershell_block_runs_under_the_default_policy() {
    let (o, _) = run_watch("println(polyglot_check(\"ps\"))\n", &[], None, WATCH);
    if o.stdout != "true" {
        eprintln!("skip: no PowerShell here");
        return;
    }
    let (o, _) = run_watch("r = @ps { Write-Output 'ps ok' }\nprintln(r)\n", &[], None, WATCH);
    assert_eq!(o.stdout, "ps ok", "{}", o.all());
}

#[test]
fn polyglot_check_agrees_with_execution() {
    for lang in ["python", "bash", "sh"] {
        let (o, _) = run_watch(&format!("println(polyglot_check(\"{}\"))\n", lang), &[], None, WATCH);
        assert_eq!(o.stdout == "true", works(lang), "{lang}: {}", o.all());
    }
}

// --- Item 12: suite-level checks ----------------------------------------------------------------

#[test]
fn polyglot_exec_returns_stdout() {
    need!("python");
    let (o, _) = run_watch("println(polyglot_exec(\"python\", \"print(1)\"))\n", &[], None, WATCH);
    assert_eq!(o.stdout, "1", "{}", o.all());
}

#[test]
fn caught_block_error_lets_the_script_continue() {
    need!("python");
    let src = "try {\n    @python {\n        import sys\n        sys.exit(3)\n    }\n} catch e {\n    println(\"caught\")\n}\nprintln(\"continued\")\n";
    let (o, _) = run_watch(src, &[], None, WATCH);
    assert_eq!(o.stdout, "caught\ncontinued", "{}", o.all());
}

#[test]
fn optional_runtimes_run_when_present() {
    let cases = [
        ("ruby", "r = @ruby { puts 6 * 7 }\nprintln(r)\n"),
        ("node", "r = @node { console.log(6 * 7) }\nprintln(r)\n"),
        ("perl", "r = @perl { print 6 * 7; }\nprintln(r)\n"),
        ("java", "r = @java { System.out.println(6 * 7); }\nprintln(r)\n"),
    ];
    for (lang, src) in cases {
        if !works(lang) {
            eprintln!("skip: the {} runtime is not available here", lang);
            continue;
        }
        let (o, _) = run_watch(src, &[], None, WATCH);
        assert_eq!(o.stdout, "42", "{lang}: {}", o.all());
    }
}

// --- Phase 2, item 1: memory and CPU limits -----------------------------------------------------

/// A python that the limits can hold: installed, and not a Windows Store app alias (an alias
/// starts the real interpreter outside the block's Job Object, so Windows limits cannot reach it;
/// the resolver prefers a regular interpreter, so this only skips when the alias is all there is).
fn contained_python() -> bool {
    if !works("python") {
        eprintln!("skip: the python runtime is not available here");
        return false;
    }
    if row_is_app_alias(&python_row(&[])) {
        eprintln!("skip: only a Windows Store app alias python is installed; job limits cannot contain it");
        return false;
    }
    true
}

#[test]
fn memory_limit_stops_a_2gb_allocation() {
    if cfg!(target_os = "macos") {
        eprintln!("skip: macOS does not enforce address-space rlimits");
        return;
    }
    if !contained_python() {
        return;
    }
    let src = "try {\n    x = @python {\n        b = bytearray(2 * 1024 * 1024 * 1024)\n        print(len(b))\n    }\n    println(\"no limit: \" + x)\n} catch e {\n    println(\"caught: \" + str(e))\n}\n";
    let (o, took) = run_watch(src, &[("KILLER_POLYGLOT_MAX_MEMORY_MB", "256")], None, WATCH);
    assert!(o.stdout.contains("caught: POLYGLOT_E_LIMIT"), "{}", o.all());
    assert!(o.stdout.contains("memory limit (256 MB)") && o.stdout.contains("KILLER_POLYGLOT_MAX_MEMORY_MB"), "{}", o.all());
    assert!(took < std::time::Duration::from_secs(60), "took {:?}", took);
}

#[test]
fn cpu_limit_stops_a_spinning_block() {
    if !contained_python() {
        return;
    }
    let src = "try {\n    x = @python {\n        while True:\n            pass\n    }\n} catch e {\n    println(\"caught: \" + str(e))\n}\n";
    let (o, took) = run_watch(src, &[("KILLER_POLYGLOT_MAX_CPU_S", "2"), ("KILLER_POLYGLOT_TIMEOUT", "90")], None, WATCH);
    assert!(o.stdout.contains("caught: POLYGLOT_E_LIMIT") && o.stdout.contains("CPU time limit (2 s)"), "{}", o.all());
    assert!(o.stdout.contains("KILLER_POLYGLOT_MAX_CPU_S"), "{}", o.all());
    // far below the 90 s timeout: the CPU limit stopped it, not the wall clock
    assert!(took < std::time::Duration::from_secs(45), "took {:?}", took);
}

#[test]
fn normal_blocks_run_under_tight_limits() {
    if !contained_python() {
        return;
    }
    let src = "a = @python { print(sum(range(1000))) }\nb = @python {\n    import time\n    time.sleep(3)\n    print('slept')\n}\nprintln(a + \" \" + b)\n";
    // sleeping uses no CPU: a 2 s CPU limit does not stop a 3 s sleep
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_MAX_MEMORY_MB", "256"), ("KILLER_POLYGLOT_MAX_CPU_S", "2")], None, WATCH);
    assert_eq!(o.stdout, "499500 slept", "{}", o.all());
    // 0 = no limit
    let (o, _) = run_watch("println(@python { print(len(bytearray(64 * 1024 * 1024))) })\n", &[("KILLER_POLYGLOT_MAX_MEMORY_MB", "0"), ("KILLER_POLYGLOT_MAX_CPU_S", "0")], None, WATCH);
    assert_eq!(o.stdout, "67108864", "{}", o.all());
}

#[test]
fn doctor_prints_the_memory_and_cpu_limits() {
    let o = cli(&["doctor"], &[("KILLER_POLYGLOT_MAX_MEMORY_MB", "300"), ("KILLER_POLYGLOT_MAX_CPU_S", "7")]);
    assert!(o.stdout.contains("max memory: 300 MB") && o.stdout.contains("max CPU: 7 s"), "{}", o.all());
}

// --- Item 13: docs name every polyglot variable the code reads ----------------------------------

#[test]
fn operations_doc_lists_every_polyglot_variable() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let ops = std::fs::read_to_string(root.join("docs").join("OPERATIONS.md")).unwrap();
    let src = std::fs::read_to_string(root.join("src").join("polyglot.rs")).unwrap();
    for name in ["KILLER_POLYGLOT_ALLOW", "KILLER_PROFILE", "KILLER_POLYGLOT_TIMEOUT", "KILLER_POLYGLOT_MAX_OUTPUT", "KILLER_POLYGLOT_ENV_PASS", "KILLER_POLYGLOT_AI", "KILLER_AUDIT_LOG", "KILLER_AUDIT_CODE", "KILLER_POLYGLOT_MAX_MEMORY_MB", "KILLER_POLYGLOT_MAX_CPU_S"] {
        assert!(src.contains(&format!("\"{}\"", name)), "{name} is documented but not read in src/polyglot.rs");
        assert!(ops.contains(&format!("`{}`", name)), "{name} is read in src/polyglot.rs but not documented in OPERATIONS.md");
    }
    assert!(ops.contains("KILLER_POLYGLOT_<LANG>"));
}

// --- Review: the block pre-pass is linear in the file size ---------------------------------------

#[test]
fn at_signs_in_strings_do_not_make_compiling_quadratic() {
    fn source(at: bool) -> String {
        let (mail, mention) = if at { ("user@example.com", "ping @team") } else { ("user_example.com", "ping _team") };
        let mut s = String::new();
        for i in 0..30_000 {
            s.push_str(&format!("a{} = \"{}\"\nb{} = \"{}\"\n", i % 50, mail, i % 50, mention));
        }
        s
    }
    let time = |src: &str| {
        let start = std::time::Instant::now();
        killer_native::compiler::compile_killer_subset(src).expect("compiles");
        start.elapsed()
    };
    let (plain, with_at) = (source(false), source(true));
    assert_eq!(plain.lines().count(), 60_000);
    // Compare the two sources back to back, in pairs. The speed of the machine changes during the run
    // (parallel tests; a hybrid CPU slows a busy thread down after its first seconds, which made the
    // first compile of the process about 2x faster than the later ones), so keeping the fastest run of
    // each source favoured whichever ran first. One compile that is not measured comes first; then a
    // pair is measured in the same conditions, the pairs alternate which source goes first, and a
    // quadratic pass is over the bound in every pair.
    time(&plain);
    let mut pairs = Vec::new();
    for round in 0..3 {
        let (at, base) = if round % 2 == 0 {
            let base = time(&plain);
            (time(&with_at), base)
        } else {
            let at = time(&with_at);
            (at, time(&plain))
        };
        let bound = base.mul_f64(1.5) + std::time::Duration::from_secs(1);
        eprintln!("60k lines, pair {}: {:?} with '@', {:?} without (bound {:?})", round + 1, at, base, bound);
        pairs.push((at, base, bound));
        if at <= bound {
            return;
        }
    }
    panic!("60k lines: '@' in strings over 1.5x + 1 s of the same text without '@' in every pair (with '@', without, bound): {:?}", pairs);
}
