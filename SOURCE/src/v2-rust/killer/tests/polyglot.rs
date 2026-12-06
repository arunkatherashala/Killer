//! `@lang { ... }` polyglot blocks: the block text reaches the foreign runtime verbatim, limits,
//! environment scrub, runtime resolution, error codes, policy, audit log, CLI and variable passing.
//!
//! Every test that needs a foreign runtime first checks that the runtime really runs a one-line
//! block on this machine and prints a `skip:` line otherwise (CI has python3 and bash; java, ruby,
//! node and go may be missing). Each test runs the `killer` binary as a child process with its own
//! environment, so tests never change the environment of this test process.
mod common;
use std::collections::HashMap;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn unique(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!(
        "killer_pgt_{}_{}_{}",
        tag,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ))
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
    Out {
        stdout: norm(&out.stdout),
        stderr: norm(&out.stderr),
        code: out.status.code().unwrap_or(-1),
    }
}

/// Like [`run_env`] but kills the run after `limit` (the test then fails instead of hanging) and
/// lets the caller pick the working directory. Returns the output and the elapsed time.
fn run_watch(
    src: &str,
    env: &[(&str, &str)],
    cwd: Option<&std::path::Path>,
    limit: std::time::Duration,
) -> (Out, std::time::Duration) {
    let path = unique("src").with_extension("killer");
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.arg("run")
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let start = std::time::Instant::now();
    let mut child = common::proc::Proc::spawn(&mut cmd, "killer run");
    let mut code = -2;
    while start.elapsed() < limit {
        if let Some(st) = child.try_status() {
            code = st.code().unwrap_or(-1);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if code == -2 {
        let _ = std::fs::remove_file(&path);
        child.fail(&format!("killer run did not finish within {:?}", limit));
    }
    let elapsed = start.elapsed();
    let _ = std::fs::remove_file(&path);
    // bounded even when a foreign runtime the script started still holds the pipes
    let (_, o, e) = child.finish(std::time::Duration::from_secs(10));
    (
        Out {
            stdout: norm(o.as_bytes()),
            stderr: norm(e.as_bytes()),
            code,
        },
        elapsed,
    )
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
    let src = format!(
        "println(polyglot_exec(\"{}\", \"{}\"))\n",
        lang,
        probe.replace('\\', "\\\\").replace('"', "\\\"")
    );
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
    let o =
        run("z = @bash { echo a--b }\nprintln(z)\nw = @bash {\n    V=1\n    echo '$V literal // x'\n}\nprintln(w)\n");
    assert_eq!(o.stdout, "a--b\n$V literal // x", "{}", o.all());
}

#[test]
fn bash_if_fi_block_is_byte_identical() {
    need!("bash");
    // the script prints its own file: it must equal the dedented block, with no injected braces
    let src = "s = @bash {\n    if [ 1 -eq 1 ]; then\n      echo yes\n    fi\n    cat \"$0\"\n}\nprintln(s)\n";
    let o = run(src);
    assert_eq!(
        o.stdout,
        "yes\nif [ 1 -eq 1 ]; then\n  echo yes\nfi\ncat \"$0\"",
        "{}",
        o.all()
    );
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
    let o = run(
        "d = @python {\n    d = {\"a\": 1, \"b\": {\"c\": 2}}\n    print(d[\"b\"][\"c\"], \"}{\")\n}\nprintln(d)\n",
    );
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
    assert!(
        o.stdout.contains("caught") && o.stdout.to_lowercase().contains("timed out"),
        "{}",
        o.all()
    );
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
    o.stdout
        .split("},")
        .find(|r| r.contains("\"name\":\"python\""))
        .unwrap_or("")
        .to_string()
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
        assert!(
            !o.stdout.contains("process tree was killed"),
            "the grandchild survived but the error says the tree was killed: {}",
            o.all()
        );
    }
    if alias {
        // only a Store alias python is installed: its children escape the job, so the error must
        // say they may still run and how to fix it
        assert!(
            o.stdout.contains("child processes may still be running") && o.stdout.contains("KILLER_POLYGLOT_PYTHON"),
            "{}",
            o.all()
        );
    } else {
        assert!(
            !leaked,
            "the grandchild survived the timeout and wrote its marker: {}",
            o.all()
        );
        assert!(o.stdout.contains("process tree was killed"), "{}", o.all());
    }
}

/// The Store alias python, when this machine has one.
#[cfg(windows)]
fn store_alias_python() -> Option<String> {
    let dir = std::path::Path::new(&std::env::var_os("LOCALAPPDATA")?)
        .join("Microsoft")
        .join("WindowsApps");
    ["python3.exe", "python.exe"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| std::fs::symlink_metadata(p).is_ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
#[test]
fn store_alias_python_timeout_does_not_claim_a_killed_tree() {
    let Some(alias) = store_alias_python() else {
        eprintln!("skip: no Windows Store alias python here");
        return;
    };
    let env = [("KILLER_POLYGLOT_PYTHON", alias.as_str())];
    if !run_env("println(polyglot_exec(\"python\", \"print('ok')\"))\n", &env)
        .stdout
        .lines()
        .any(|l| l.trim() == "ok")
    {
        eprintln!("skip: the Store alias python {alias} does not run a block here");
        return;
    }
    let (o, _) = run_grandchild(&env);
    assert!(o.stdout.contains("timed out"), "{}", o.all());
    assert!(
        !o.stdout.contains("process tree was killed"),
        "a Store alias python tree cannot be contained: {}",
        o.all()
    );
    assert!(o.stdout.contains("child processes may still be running"), "{}", o.all());
    assert!(
        o.stdout.contains(
            "Windows Store app alias python cannot be contained: set KILLER_POLYGLOT_PYTHON to a regular python.exe"
        ),
        "{}",
        o.all()
    );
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
        assert!(
            o.stdout.contains("warning: python") && o.stdout.contains("Windows Store app alias"),
            "{:?}: {}",
            args,
            o.all()
        );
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
    assert!(
        o.stdout.contains("output limit exceeded"),
        "{}",
        &o.all()[..o.all().len().min(400)]
    );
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
    assert!(
        !o.stdout.contains("leak1") && !o.stdout.contains("leak2"),
        "{}",
        o.all()
    );
    assert!(o.stdout.contains("PATH="), "{}", o.all());
    let env = [
        ("SECRET_TEST_PG", "leak1"),
        ("KILLER_POLYGLOT_ENV_PASS", "SECRET_TEST_PG"),
    ];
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
    let (o, _) = run_watch(
        "u = @python { print('h\u{e9}llo \u{65e5}\u{672c} \u{2713}') }\nprintln(u)\n",
        &[],
        None,
        WATCH,
    );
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
    let env = [
        ("TEMP", t.as_str()),
        ("TMP", t.as_str()),
        ("TMPDIR", t.as_str()),
        ("KILLER_POLYGLOT_TIMEOUT", "20"),
    ];
    let src = "a = @python { print(1) }\ntry {\n    b = @python { raise SystemExit(4) }\n} catch e {\n    println(\"x\")\n}\ntry {\n    c = @python {\n        import time\n        time.sleep(300)\n    }\n} catch e {\n    println(\"y\")\n}\nprintln(a)\n";
    let (o, _) = run_watch(src, &env, None, WATCH);
    assert_eq!(o.stdout, "x\ny\n1", "{}", o.all());
    let left: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| n.to_string_lossy().starts_with("killer_"))
        .collect();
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
    let canon = |p: &str| {
        std::fs::canonicalize(p)
            .map(|x| x.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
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
    let (o, _) = run_watch(
        "println(polyglot_exec(\"python\", \"print(1)\"))\n",
        &[("KILLER_POLYGLOT_PYTHON", "python")],
        None,
        WATCH,
    );
    assert!(
        o.all().contains("KILLER_POLYGLOT_PYTHON") && o.all().contains("absolute"),
        "{}",
        o.all()
    );
    let missing = std::env::temp_dir().join("killer_pgt_no_such_python_zz.exe");
    let m = missing.to_string_lossy().to_string();
    let (o, _) = run_watch(
        "println(polyglot_exec(\"python\", \"print(1)\"))\n",
        &[("KILLER_PYTHON", m.as_str())],
        None,
        WATCH,
    );
    assert!(o.all().contains("POLYGLOT_E_RUNTIME_MISSING"), "{}", o.all());
}

#[test]
fn polyglot_list_shows_absolute_paths() {
    need!("python");
    let (o, _) = run_watch("println(polyglot_list())\n", &[], None, WATCH);
    let line = o
        .stdout
        .lines()
        .find(|l| l.trim_start().starts_with("@python"))
        .unwrap_or("")
        .to_string();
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
    let (o, _) = run_watch(
        "try {\n    println(polyglot_exec(\"python\", \"print(1)\"))\n} catch e {\n    println(\"err\")\n}\n",
        &[("PATH", path.as_str())],
        Some(&dir),
        WATCH,
    );
    assert!(!marker.exists() && !o.stdout.contains("planted"), "{}", o.all());
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Item 5: error taxonomy with exit codes ------------------------------------------------------

#[test]
fn nonzero_exit_names_the_exit_code() {
    need!("bash");
    let (o, _) = run_watch(
        "try {\n    x = @bash { exit 3 }\n} catch e {\n    println(str(e))\n}\n",
        &[],
        None,
        WATCH,
    );
    assert!(
        o.stdout.contains("POLYGLOT_E_EXIT") && o.stdout.contains("exit code 3"),
        "{}",
        o.all()
    );
}

#[test]
fn unknown_language_has_a_stable_code() {
    let (o, _) = run_watch(
        "try {\n    polyglot_exec(\"cobol\", \"x\")\n} catch e {\n    println(str(e))\n}\n",
        &[],
        None,
        WATCH,
    );
    assert!(
        o.stdout.contains("POLYGLOT_E_UNKNOWN_LANG") && o.stdout.contains("Unknown language"),
        "{}",
        o.all()
    );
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
        assert!(
            o.stdout.contains("exit code 3") && !o.stdout.contains("AI Assassin Assist"),
            "{}",
            o.all()
        );
    }
}

#[test]
fn missing_runtime_error_is_short() {
    let missing = std::env::temp_dir().join("killer_pgt_no_such_node_zz.exe");
    let m = missing.to_string_lossy().to_string();
    let src = "try {\n    x = @node { console.log(1) }\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_NODE", m.as_str())], None, WATCH);
    assert!(
        o.stdout.starts_with("POLYGLOT_E_RUNTIME_MISSING") && !o.stdout.contains("AI Assassin"),
        "{}",
        o.all()
    );
}

// --- Item 7: language policy -------------------------------------------------------------------

#[test]
fn allow_list_admits_only_the_listed_languages() {
    need!("python");
    let src = "println(@python { print(1) })\ntry {\n    x = @bash { echo 2 }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(src, &[("KILLER_POLYGLOT_ALLOW", "python")], None, WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.first().copied(), Some("1"), "{}", o.all());
    assert!(
        lines
            .get(1)
            .map_or(false, |l| l.starts_with("POLYGLOT_E_POLICY_DENIED")),
        "{}",
        o.all()
    );
    assert!(
        !o.stderr.contains("warning"),
        "an explicit allow list silences the warning: {}",
        o.all()
    );
}

#[test]
fn allow_none_and_strict_profile_deny() {
    let src = "try {\n    x = @python { print(1) }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";
    for env in [
        &[("KILLER_POLYGLOT_ALLOW", "none")][..],
        &[("KILLER_PROFILE", "strict")][..],
        &[("KILLER_PROFILE", "prod")][..],
    ] {
        let (o, _) = run_watch(src, env, None, WATCH);
        assert!(
            o.stdout.starts_with("POLYGLOT_E_POLICY_DENIED"),
            "{:?}: {}",
            env,
            o.all()
        );
    }
}

#[test]
fn strict_profile_needs_a_sandbox_and_aliases_match() {
    let src = "try {\n    x = @python3 { print(1) }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";
    // the allow list admits `python3` (an alias of python), but a strict profile also needs a sandbox
    let (o, _) = run_watch(
        src,
        &[("KILLER_PROFILE", "strict"), ("KILLER_POLYGLOT_ALLOW", "python3")],
        None,
        WATCH,
    );
    assert!(
        o.stdout.starts_with("POLYGLOT_E_POLICY_DENIED") && o.stdout.contains("KILLER_POLYGLOT_SANDBOX is none"),
        "{}",
        o.all()
    );
    assert!(
        !o.stdout.contains("KILLER_POLYGLOT_ALLOW does not list it"),
        "{}",
        o.all()
    );
    // with a sandbox the policy admits it; `js` in the list admits `@node`. The sandbox program is
    // missing here (an absolute path that does not exist), so the run stops at RUNTIME_MISSING.
    let missing = unique("no_docker").with_extension("exe");
    let m = missing.to_string_lossy().to_string();
    let env = [
        ("KILLER_PROFILE", "strict"),
        ("KILLER_POLYGLOT_ALLOW", "js"),
        ("KILLER_POLYGLOT_SANDBOX", "docker"),
        ("KILLER_POLYGLOT_DOCKER", m.as_str()),
    ];
    let (o, _) = run_watch(
        "try {\n    x = @node { console.log(1) }\n} catch e {\n    println(str(e))\n}\n",
        &env,
        None,
        WATCH,
    );
    assert!(o.stdout.starts_with("POLYGLOT_E_RUNTIME_MISSING"), "{}", o.all());
}

#[test]
fn default_policy_warns_once_per_process() {
    need!("python");
    let (o, _) = run_watch(
        "a = @python { print(1) }\nb = @python { print(2) }\nprintln(a + b)\n",
        &[],
        None,
        WATCH,
    );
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
    let lines = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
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
    for key in [
        "\"ts\":",
        "\"lang\":\"python\"",
        "\"exe\":",
        "\"code_sha256\":\"",
        "\"code_len\":",
        "\"duration_ms\":",
        "\"exit_code\":0",
        "\"outcome\":\"ok\"",
    ] {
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
    let (o, lines) = audit_lines(
        src,
        &[("KILLER_POLYGLOT_ALLOW", "python"), ("KILLER_POLYGLOT_TIMEOUT", "30")],
    );
    assert_eq!(lines.len(), 3, "{:?} {}", lines, o.all());
    assert!(lines[0].contains("\"outcome\":\"ok\""), "{:?}", lines);
    assert!(
        lines[1].contains("\"lang\":\"bash\"") && lines[1].contains("POLYGLOT_E_POLICY_DENIED"),
        "{:?}",
        lines
    );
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
    Out {
        stdout: norm(&out.stdout),
        stderr: norm(&out.stderr),
        code: out.status.code().unwrap_or(-1),
    }
}

#[test]
fn polyglot_list_json_has_paths_and_versions() {
    let o = cli(&["polyglot", "list", "--json"], &[]);
    assert_eq!(o.code, 0, "{}", o.all());
    assert!(o.stdout.starts_with('[') && o.stdout.ends_with(']'), "{}", o.all());
    assert!(
        o.stdout.contains("\"name\":\"python\"") && o.stdout.contains("\"override\":\"KILLER_POLYGLOT_PYTHON\""),
        "{}",
        o.all()
    );
    if works("python") {
        let row = o
            .stdout
            .split("},")
            .find(|r| r.contains("\"name\":\"python\""))
            .unwrap();
        assert!(
            row.contains("\"status\":\"ok\"") && row.contains("\"version\":\"Python"),
            "{row}"
        );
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
    let bash = o
        .stdout
        .lines()
        .find(|l| l.split_whitespace().next() == Some("bash"))
        .unwrap_or("")
        .to_string();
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
    // a GitHub Windows runner once needed more than the default 60 s to start PowerShell during the full suite:
    // give this one block more time (it still fails if PowerShell never answers)
    let slow = std::time::Duration::from_secs(240);
    let (o, _) = run_watch(
        "r = @ps { Write-Output 'ps ok' }\nprintln(r)\n",
        &[("KILLER_POLYGLOT_TIMEOUT", "200")],
        None,
        slow,
    );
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
    assert!(
        o.stdout.contains("memory limit (256 MB)") && o.stdout.contains("KILLER_POLYGLOT_MAX_MEMORY_MB"),
        "{}",
        o.all()
    );
    assert!(took < std::time::Duration::from_secs(60), "took {:?}", took);
}

#[test]
fn cpu_limit_stops_a_spinning_block() {
    if !contained_python() {
        return;
    }
    let src = "try {\n    x = @python {\n        while True:\n            pass\n    }\n} catch e {\n    println(\"caught: \" + str(e))\n}\n";
    let (o, took) = run_watch(
        src,
        &[("KILLER_POLYGLOT_MAX_CPU_S", "2"), ("KILLER_POLYGLOT_TIMEOUT", "90")],
        None,
        WATCH,
    );
    assert!(
        o.stdout.contains("caught: POLYGLOT_E_LIMIT") && o.stdout.contains("CPU time limit (2 s)"),
        "{}",
        o.all()
    );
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
    let (o, _) = run_watch(
        src,
        &[
            ("KILLER_POLYGLOT_MAX_MEMORY_MB", "256"),
            ("KILLER_POLYGLOT_MAX_CPU_S", "2"),
        ],
        None,
        WATCH,
    );
    assert_eq!(o.stdout, "499500 slept", "{}", o.all());
    // 0 = no limit
    let (o, _) = run_watch(
        "println(@python { print(len(bytearray(64 * 1024 * 1024))) })\n",
        &[
            ("KILLER_POLYGLOT_MAX_MEMORY_MB", "0"),
            ("KILLER_POLYGLOT_MAX_CPU_S", "0"),
        ],
        None,
        WATCH,
    );
    assert_eq!(o.stdout, "67108864", "{}", o.all());
}

#[test]
fn doctor_prints_the_memory_and_cpu_limits() {
    let o = cli(
        &["doctor"],
        &[
            ("KILLER_POLYGLOT_MAX_MEMORY_MB", "300"),
            ("KILLER_POLYGLOT_MAX_CPU_S", "7"),
        ],
    );
    assert!(
        o.stdout.contains("max memory: 300 MB") && o.stdout.contains("max CPU: 7 s"),
        "{}",
        o.all()
    );
}

// --- Phase 2, item 2: sandbox backends ---------------------------------------------------------

const TRY_PY: &str =
    "try {\n    x = @python { print('in sandbox') }\n    println(x)\n} catch e {\n    println(str(e))\n}\n";

#[test]
fn missing_sandbox_program_is_runtime_missing() {
    let missing = unique("no_engine").with_extension("exe");
    let m = missing.to_string_lossy().to_string();
    for (sb, var) in [
        ("docker", "KILLER_POLYGLOT_DOCKER"),
        ("podman", "KILLER_POLYGLOT_PODMAN"),
    ] {
        let (o, _) = run_watch(
            TRY_PY,
            &[("KILLER_POLYGLOT_SANDBOX", sb), (var, m.as_str())],
            None,
            WATCH,
        );
        assert!(
            o.stdout
                .starts_with(&format!("POLYGLOT_E_RUNTIME_MISSING: {sb} runtime not found")),
            "{sb}: {}",
            o.all()
        );
        assert!(
            o.stdout.contains(&format!("KILLER_POLYGLOT_SANDBOX={sb} for @python")) && o.stdout.contains(var),
            "{sb}: {}",
            o.all()
        );
        assert!(!o.stdout.contains("in sandbox"), "{}", o.all());
    }
    if !cfg!(target_os = "linux") {
        let (o, _) = run_watch(TRY_PY, &[("KILLER_POLYGLOT_SANDBOX", "bwrap")], None, WATCH);
        assert!(
            o.stdout
                .starts_with("POLYGLOT_E_RUNTIME_MISSING: bwrap runtime not found")
                && o.stdout.contains("Linux only"),
            "{}",
            o.all()
        );
    }
}

#[test]
fn unknown_sandbox_value_denies_every_block() {
    let (o, _) = run_watch(TRY_PY, &[("KILLER_POLYGLOT_SANDBOX", "chroot")], None, WATCH);
    assert!(
        o.stdout.starts_with("POLYGLOT_E_POLICY_DENIED")
            && o.stdout.contains("KILLER_POLYGLOT_SANDBOX=chroot is not one of"),
        "{}",
        o.all()
    );
}

#[test]
fn language_without_a_default_image_names_the_variable() {
    let Some(engine) = fake_engine() else { return };
    let e = engine.to_string_lossy().to_string();
    let src = "try {\n    x = @zig { const std = @import(\"std\"); }\n} catch e {\n    println(str(e))\n}\n";
    let (o, _) = run_watch(
        src,
        &[
            ("KILLER_POLYGLOT_SANDBOX", "docker"),
            ("KILLER_POLYGLOT_DOCKER", e.as_str()),
        ],
        None,
        WATCH,
    );
    assert!(
        o.stdout.starts_with("POLYGLOT_E_RUNTIME_MISSING") && o.stdout.contains("KILLER_POLYGLOT_IMAGE_ZIG"),
        "{}",
        o.all()
    );
}

/// A stand-in for `docker` / `podman`, compiled with the rustc on PATH: prints every argument it
/// got (one `ARG` line each), the `KILLER_ARGS` it sees, and the block file it finds through the
/// `-v` mount; appends its command line to `$FAKE_ENGINE_LOG`; sleeps when the block says
/// `FAKE_SLEEP`. `None` (with a `skip:` line) when rustc is missing.
fn fake_engine() -> Option<std::path::PathBuf> {
    static ENGINE: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("killer pgt fake engine {}", std::process::id()));
            std::fs::create_dir_all(&dir).ok()?;
            let src = dir.join("fake_engine.rs");
            std::fs::write(
                &src,
                r#"use std::io::Write;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s.as_str()) == Some("--version") {
        println!("Fake engine version 1.0");
        return;
    }
    if let Ok(log) = std::env::var("FAKE_ENGINE_LOG") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(f, "{}", args.join("\u{1f}"));
        }
    }
    if args.first().map(|s| s.as_str()) != Some("run") {
        return;
    }
    let mount = args.iter().position(|a| a == "-v").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
    let host_dir = mount.strip_suffix(":/work:rw").unwrap_or("").to_string();
    let last = args.last().cloned().unwrap_or_default();
    let code = std::fs::read_to_string(std::path::Path::new(&host_dir).join(last.trim_start_matches("/work/"))).unwrap_or_default();
    if code.contains("FAKE_SLEEP") {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
    for a in &args {
        println!("ARG {}", a);
    }
    println!("ENV KILLER_ARGS={}", std::env::var("KILLER_ARGS").unwrap_or_default());
    println!("CODE {}", code.trim());
}
"#,
            )
            .ok()?;
            let exe = dir.join(if cfg!(windows) { "fake engine.exe" } else { "fake engine" });
            let ok = Command::new("rustc").arg(&src).arg("-o").arg(&exe).arg("--edition").arg("2021").output().map(|o| o.status.success()).unwrap_or(false);
            if !ok {
                eprintln!("skip: rustc could not build the fake container engine");
                return None;
            }
            Some(exe)
        })
        .clone()
}

/// `ARG` lines of a fake engine run, in order.
fn engine_args(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| l.strip_prefix("ARG "))
        .map(str::to_string)
        .collect()
}

#[test]
fn docker_sandbox_runs_the_block_through_an_argument_vector() {
    let Some(engine) = fake_engine() else { return };
    let e = engine.to_string_lossy().to_string();
    // a temp directory with a space: the work directory (and so the -v source) contains one
    let tmp = std::env::temp_dir().join(format!("killer pgt tmp {}", NEXT.fetch_add(1, Ordering::SeqCst)));
    std::fs::create_dir_all(&tmp).unwrap();
    let t = tmp.to_string_lossy().to_string();
    let src = "v = \"it's \\\"q\\\" $HOME `id`\"\nr = @python(v) { print('hello from the block') }\nprintln(r)\n";
    let env = [
        ("KILLER_POLYGLOT_SANDBOX", "docker"),
        ("KILLER_POLYGLOT_DOCKER", e.as_str()),
        ("KILLER_POLYGLOT_MAX_MEMORY_MB", "300"),
        ("KILLER_POLYGLOT_MAX_CPU_S", "7"),
        ("TMP", t.as_str()),
        ("TEMP", t.as_str()),
        ("TMPDIR", t.as_str()),
    ];
    let (o, _) = run_watch(src, &env, None, WATCH);
    let args = engine_args(&o.stdout);
    assert!(args.len() > 20, "{}", o.all());
    assert_eq!(args[0], "run", "{}", o.all());
    for pair in [
        ["--network", "none"],
        ["--memory", "300m"],
        ["--memory-swap", "300m"],
        ["--ulimit", "cpu=7:8"],
        ["--pids-limit", "256"],
        ["--cpus", "1"],
        ["--pull", "never"],
        ["-w", "/work"],
        ["-e", "KILLER_ARGS"],
    ] {
        assert!(
            args.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1]),
            "{:?} missing: {:?}",
            pair,
            args
        );
    }
    for flag in ["--rm", "--read-only"] {
        assert!(args.iter().any(|a| a == flag), "{flag}: {:?}", args);
    }
    let mount = args
        .iter()
        .position(|a| a == "-v")
        .map(|i| args[i + 1].clone())
        .unwrap_or_default();
    assert!(
        mount.starts_with(&t) && mount.ends_with(":/work:rw"),
        "the private work directory under the spaced temp dir is one argument: {mount}"
    );
    assert_eq!(
        &args[args.len() - 3..],
        &[
            "python:3-slim".to_string(),
            "python3".to_string(),
            "/work/block.py".to_string()
        ],
        "{:?}",
        args
    );
    // the value reaches the block through the environment, not the command line
    assert!(
        o.stdout
            .contains("ENV KILLER_ARGS={\"v\":\"it's \\\"q\\\" $HOME `id`\"}"),
        "{}",
        o.all()
    );
    assert!(!args.iter().any(|a| a.contains("$HOME")), "{:?}", args);
    assert!(
        o.stdout.contains("CODE ") && o.stdout.contains("print('hello from the block')"),
        "the block file is in the mounted directory: {}",
        o.all()
    );
    // the work directory is removed afterwards
    let left: Vec<_> = std::fs::read_dir(&tmp)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(left.is_empty(), "{:?}", left);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn docker_sandbox_compiles_inside_the_image() {
    let Some(engine) = fake_engine() else { return };
    let e = engine.to_string_lossy().to_string();
    let log = unique("engine_log");
    let l = log.to_string_lossy().to_string();
    let env = [
        ("KILLER_POLYGLOT_SANDBOX", "podman"),
        ("KILLER_POLYGLOT_PODMAN", e.as_str()),
        ("KILLER_POLYGLOT_IMAGE_C", "my registry/gcc:13"),
        ("KILLER_POLYGLOT_ENV_PASS", "FAKE_ENGINE_LOG"),
        ("FAKE_ENGINE_LOG", l.as_str()),
    ];
    let (o, _) = run_watch("r = @c { printf(\"%d\\n\", 6 * 7); }\nprintln(r)\n", &env, None, WATCH);
    let calls: Vec<Vec<String>> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\u{1f}').map(str::to_string).collect())
        .collect();
    let _ = std::fs::remove_file(&log);
    assert_eq!(calls.len(), 2, "compile and run: {:?} {}", calls, o.all());
    let at = |c: &Vec<String>| {
        c.iter()
            .position(|a| a == "my registry/gcc:13")
            .map(|i| c[i + 1..].to_vec())
            .unwrap_or_default()
    };
    assert_eq!(
        at(&calls[0]),
        ["gcc", "/work/block.c", "-o", "/work/block_bin", "-Wall"],
        "{:?}",
        calls[0]
    );
    assert_eq!(at(&calls[1]), ["/work/block_bin"], "{:?}", calls[1]);
    // podman gets no --user (rootless podman maps the container root to the caller)
    assert!(!calls[0].iter().any(|a| a == "--user"), "{:?}", calls[0]);
    assert!(
        calls[0].windows(2).any(|w| w[0] == "-e" && w[1] == "FAKE_ENGINE_LOG"),
        "{:?}",
        calls[0]
    );
}

#[test]
fn docker_sandbox_timeout_removes_the_container() {
    let Some(engine) = fake_engine() else { return };
    let e = engine.to_string_lossy().to_string();
    let log = unique("engine_log");
    let l = log.to_string_lossy().to_string();
    let env = [
        ("KILLER_POLYGLOT_SANDBOX", "docker"),
        ("KILLER_POLYGLOT_DOCKER", e.as_str()),
        ("KILLER_POLYGLOT_TIMEOUT", "2"),
        ("KILLER_POLYGLOT_ENV_PASS", "FAKE_ENGINE_LOG"),
        ("FAKE_ENGINE_LOG", l.as_str()),
    ];
    let (o, took) = run_watch(
        "try {\n    x = @python { print('FAKE_SLEEP') }\n} catch e {\n    println(str(e))\n}\n",
        &env,
        None,
        WATCH,
    );
    assert!(o.stdout.starts_with("POLYGLOT_E_TIMEOUT"), "{}", o.all());
    assert!(took < std::time::Duration::from_secs(40), "took {:?}", took);
    let calls: Vec<Vec<String>> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\u{1f}').map(str::to_string).collect())
        .collect();
    let _ = std::fs::remove_file(&log);
    assert_eq!(calls.len(), 2, "{:?}", calls);
    let name = calls[0]
        .iter()
        .position(|a| a == "--name")
        .map(|i| calls[0][i + 1].clone())
        .unwrap_or_default();
    assert!(name.starts_with("killer_"), "{:?}", calls[0]);
    assert_eq!(
        calls[1],
        vec!["rm".to_string(), "-f".to_string(), name],
        "the container is removed after the client is killed"
    );
}

/// A real engine with the python image pulled, or `None` (with a `skip:` line).
fn real_engine(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let exe = std::env::split_paths(&path)
        .map(|d| {
            d.join(if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_string()
            })
        })
        .find(|p| p.is_file())?;
    let ok = Command::new(&exe)
        .args(["image", "inspect", "python:3-slim"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("skip: {name} is installed but the python:3-slim image is not pulled (or the engine is not running)");
        return None;
    }
    Some(exe.to_string_lossy().into_owned())
}

#[test]
fn real_container_sandbox_has_no_network_and_a_read_only_root() {
    let mut ran = false;
    for name in ["docker", "podman"] {
        let Some(exe) = real_engine(name) else { continue };
        ran = true;
        let src = "r = @python {\n    import os, socket\n    try:\n        socket.create_connection(('1.1.1.1', 53), timeout=3)\n        print('network: yes')\n    except OSError:\n        print('network: no')\n    try:\n        open('/etc/killer_probe', 'w')\n        print('root: writable')\n    except OSError:\n        print('root: read-only')\n    open('/work/out.txt', 'w').write('x')\n    print('cwd:', os.getcwd())\n}\nprintln(r)\n";
        let var = format!("KILLER_POLYGLOT_{}", name.to_uppercase());
        let (o, _) = run_watch(
            src,
            &[("KILLER_POLYGLOT_SANDBOX", name), (var.as_str(), exe.as_str())],
            None,
            WATCH,
        );
        assert_eq!(
            o.stdout,
            "network: no\nroot: read-only\ncwd: /work",
            "{name}: {}",
            o.all()
        );
    }
    if !ran {
        eprintln!("skip: neither docker nor podman (with python:3-slim) is available here");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn bwrap_sandbox_has_no_network_and_works_in_work() {
    if !works("python") {
        eprintln!("skip: the python runtime is not available here");
        return;
    }
    let Some(bwrap) =
        std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("bwrap")).find(|p| p.is_file()))
    else {
        eprintln!("skip: bwrap is not installed here");
        return;
    };
    let b = bwrap.to_string_lossy().to_string();
    if !Command::new(&bwrap)
        .args(["--unshare-all", "--ro-bind", "/", "/", "true"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        eprintln!("skip: bwrap cannot create namespaces here (unprivileged user namespaces disabled?)");
        return;
    }
    // a file in the host's /tmp: the sandbox has its own /tmp
    let marker = unique("bwrap_marker");
    std::fs::write(&marker, b"x").unwrap();
    let src = format!("r = @python {{\n    import os, socket\n    try:\n        socket.create_connection(('1.1.1.1', 53), timeout=3)\n        print('network: yes')\n    except OSError:\n        print('network: no')\n    print('cwd:', os.getcwd())\n    print('host tmp visible:', os.path.exists('{}'))\n}}\nprintln(r)\n", marker.display());
    let (o, _) = run_watch(
        &src,
        &[
            ("KILLER_POLYGLOT_SANDBOX", "bwrap"),
            ("KILLER_POLYGLOT_BWRAP", b.as_str()),
        ],
        None,
        WATCH,
    );
    let _ = std::fs::remove_file(&marker);
    assert_eq!(
        o.stdout,
        "network: no\ncwd: /work\nhost tmp visible: False",
        "{}",
        o.all()
    );
}

// --- Phase 2, item 3: persistent python worker -------------------------------------------------

const WORKER_ON: (&str, &str) = ("KILLER_POLYGLOT_WORKER", "1");

#[test]
fn worker_runs_blocks_in_one_process_with_fresh_namespaces() {
    need!("python");
    let src = "a = @python {\n    import os\n    secret_var = 5\n    os.environ['KILLER_PGT_LEAK'] = '1'\n    os.chdir('..')\n    print(os.getpid())\n}\nb = @python {\n    import os\n    print(os.getpid(), 'secret_var' in globals(), 'KILLER_PGT_LEAK' in os.environ, os.path.basename(os.getcwd()).startswith('killer_nova_galaxy'))\n}\nprintln(a)\nprintln(b)\n";
    let (o, _) = run_watch(src, &[WORKER_ON], None, WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", o.all());
    // same interpreter; no variable, environment change or working directory carried over
    assert_eq!(lines[1], format!("{} False False True", lines[0]), "{}", o.all());
    // without the worker every block is a new process
    let (o, _) = run_watch(src, &[], None, WATCH);
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert!(
        lines.len() == 2 && !lines[1].starts_with(&format!("{} ", lines[0])),
        "{}",
        o.all()
    );
}

#[test]
fn worker_errors_values_and_child_output_match_normal_blocks() {
    need!("python");
    let src = "n = \"it's \\\"x\\\"\"\nprintln(@python(n) { print('got ' + n) })\ntry {\n    @python {\n        raise ValueError('boom')\n    }\n} catch e {\n    println(str(e))\n}\ntry {\n    @python {\n        import sys\n        sys.exit(3)\n    }\n} catch e {\n    println(str(e))\n}\ntry {\n    @python {\n        import os\n        os._exit(4)\n    }\n} catch e {\n    println(str(e))\n}\nprintln(@python {\n    import subprocess, sys\n    subprocess.run([sys.executable, '-c', 'print(42)'])\n    sys.stderr.write('to stderr')\n    print('still here')\n})\nr = polyglot_run(\"python\", \"import sys; sys.stderr.write('e'); print('o'); sys.exit(2)\")\nprintln(r[\"stdout\"] + \" \" + r[\"stderr\"] + \" \" + str(r[\"code\"]))\n";
    for env in [&[WORKER_ON][..], &[][..]] {
        let (o, _) = run_watch(src, env, None, WATCH);
        let all = o.all();
        assert!(o.stdout.starts_with("got it's \"x\""), "{env:?}: {all}");
        assert!(
            o.stdout
                .contains("POLYGLOT_E_EXIT: @python failed with exit code 1:\nTraceback (most recent call last):"),
            "{env:?}: {all}"
        );
        assert!(
            o.stdout.contains("block.py\", line 1, in <module>") && o.stdout.contains("ValueError: boom"),
            "{env:?}: {all}"
        );
        assert!(
            !o.stdout.contains("<string>"),
            "the worker's own frame is not in the traceback: {all}"
        );
        assert!(
            o.stdout.contains("POLYGLOT_E_EXIT: @python failed with exit code 3"),
            "{env:?}: {all}"
        );
        assert!(
            o.stdout.contains("POLYGLOT_E_EXIT: @python failed with exit code 4"),
            "{env:?}: {all}"
        );
        assert!(
            o.stdout.contains("42\nstill here"),
            "output of a child process is captured: {env:?}: {all}"
        );
        assert!(o.stdout.ends_with("o e 2"), "{env:?}: {all}");
    }
}

#[test]
fn worker_timeout_kills_it_and_the_next_block_gets_a_new_one() {
    need!("python");
    let src = "a = @python { import os; print(os.getpid()) }\ntry {\n    @python {\n        import time\n        time.sleep(60)\n    }\n} catch e {\n    println(str(e))\n}\nb = @python { import os; print(os.getpid()) }\nprintln(a == b)\n";
    let (o, took) = run_watch(src, &[WORKER_ON, ("KILLER_POLYGLOT_TIMEOUT", "2")], None, WATCH);
    assert!(
        o.stdout.starts_with("POLYGLOT_E_TIMEOUT: @python timed out after 2 s"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout.ends_with("false"),
        "a new worker after the timeout: {}",
        o.all()
    );
    assert!(took < std::time::Duration::from_secs(40), "took {:?}", took);
}

#[test]
fn worker_output_cap_env_scrub_and_audit() {
    need!("python");
    let src = "try {\n    x = @python { print('x' * 50000000) }\n} catch e {\n    println(str(e))\n}\nprintln(@python {\n    import os\n    print('SECRET_TEST_PG' in os.environ, 'KILLER_CWD' in os.environ)\n})\n";
    let log = unique("audit").with_extension("jsonl");
    let l = log.to_string_lossy().to_string();
    let (o, _) = run_watch(
        src,
        &[
            WORKER_ON,
            ("KILLER_POLYGLOT_MAX_OUTPUT", "1048576"),
            ("SECRET_TEST_PG", "leak"),
            ("KILLER_AUDIT_LOG", l.as_str()),
        ],
        None,
        WATCH,
    );
    assert!(
        o.stdout.starts_with("POLYGLOT_E_OUTPUT_LIMIT"),
        "{}",
        &o.all()[..o.all().len().min(400)]
    );
    assert!(
        o.stdout.ends_with("False True"),
        "{}",
        &o.all()[..o.all().len().min(400)]
    );
    let lines: Vec<String> = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let _ = std::fs::remove_file(&log);
    assert_eq!(lines.len(), 2, "{:?}", lines);
    assert!(
        lines[0].contains("POLYGLOT_E_OUTPUT_LIMIT") && lines[1].contains("\"outcome\":\"ok\""),
        "{:?}",
        lines
    );
}

#[test]
fn worker_obeys_the_policy() {
    let (o, _) = run_watch(TRY_PY, &[WORKER_ON, ("KILLER_POLYGLOT_ALLOW", "bash")], None, WATCH);
    assert!(o.stdout.starts_with("POLYGLOT_E_POLICY_DENIED"), "{}", o.all());
}

#[test]
fn worker_memory_and_cpu_limits() {
    if cfg!(target_os = "macos") {
        eprintln!("skip: macOS does not enforce address-space rlimits");
        return;
    }
    if !contained_python() {
        return;
    }
    let src = "try {\n    x = @python {\n        b = bytearray(2 * 1024 * 1024 * 1024)\n        print(len(b))\n    }\n} catch e {\n    println(str(e))\n}\ntry {\n    x = @python {\n        while True:\n            pass\n    }\n} catch e {\n    println(str(e))\n}\nprintln(@python { print('after') })\n";
    let (o, took) = run_watch(
        src,
        &[
            WORKER_ON,
            ("KILLER_POLYGLOT_MAX_MEMORY_MB", "256"),
            ("KILLER_POLYGLOT_MAX_CPU_S", "2"),
            ("KILLER_POLYGLOT_TIMEOUT", "90"),
        ],
        None,
        WATCH,
    );
    assert!(
        o.stdout
            .contains("POLYGLOT_E_LIMIT: @python exceeded its memory limit (256 MB)"),
        "{}",
        o.all()
    );
    assert!(
        o.stdout
            .contains("POLYGLOT_E_LIMIT: @python exceeded its CPU time limit (2 s)"),
        "{}",
        o.all()
    );
    assert!(o.stdout.ends_with("after"), "{}", o.all());
    assert!(took < std::time::Duration::from_secs(60), "took {:?}", took);
}

/// 50 trivial python blocks; returns the wall time of the whole `killer run`.
fn fifty_blocks(env: &[(&str, &str)]) -> std::time::Duration {
    let mut src = String::new();
    for i in 0..50 {
        src.push_str(&format!("x{} = @python {{ print({}) }}\n", i, i));
    }
    src.push_str("println(x49)\n");
    let (o, took) = run_watch(&src, env, None, WATCH);
    assert_eq!(o.stdout, "49", "{}", o.all());
    took
}

#[test]
fn worker_makes_python_blocks_faster() {
    need!("python");
    // warm-up (file cache, the first interpreter start), then pairs in alternating order: this
    // machine's speed changes during a run, so a fixed order would favour one side
    fifty_blocks(&[]);
    fifty_blocks(&[WORKER_ON]);
    let mut pairs = Vec::new();
    for round in 0..3 {
        let (spawn, worker) = if round % 2 == 0 {
            let s = fifty_blocks(&[]);
            (s, fifty_blocks(&[WORKER_ON]))
        } else {
            let w = fifty_blocks(&[WORKER_ON]);
            (fifty_blocks(&[]), w)
        };
        eprintln!(
            "50 python blocks, pair {}: {:?} one process per block, {:?} worker",
            round + 1,
            spawn,
            worker
        );
        pairs.push((spawn, worker));
        if worker < spawn {
            return;
        }
    }
    panic!(
        "the worker was not faster in any pair (one process per block, worker): {:?}",
        pairs
    );
}

// --- Item 13: docs name every polyglot variable the code reads ----------------------------------

#[test]
fn operations_doc_lists_every_polyglot_variable() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let ops = std::fs::read_to_string(root.join("docs").join("OPERATIONS.md")).unwrap();
    let src = std::fs::read_to_string(root.join("src").join("polyglot.rs")).unwrap();
    for name in [
        "KILLER_POLYGLOT_ALLOW",
        "KILLER_PROFILE",
        "KILLER_POLYGLOT_TIMEOUT",
        "KILLER_POLYGLOT_MAX_OUTPUT",
        "KILLER_POLYGLOT_ENV_PASS",
        "KILLER_POLYGLOT_AI",
        "KILLER_AUDIT_LOG",
        "KILLER_AUDIT_CODE",
        "KILLER_POLYGLOT_MAX_MEMORY_MB",
        "KILLER_POLYGLOT_MAX_CPU_S",
        "KILLER_POLYGLOT_SANDBOX",
        "KILLER_POLYGLOT_WORKER",
    ] {
        assert!(
            src.contains(&format!("\"{}\"", name)),
            "{name} is documented but not read in src/polyglot.rs"
        );
        assert!(
            ops.contains(&format!("`{}`", name)),
            "{name} is read in src/polyglot.rs but not documented in OPERATIONS.md"
        );
    }
    assert!(ops.contains("KILLER_POLYGLOT_<LANG>") && ops.contains("KILLER_POLYGLOT_IMAGE_<LANG>"));
}

// --- Review: the block pre-pass is linear in the file size ---------------------------------------

#[test]
fn at_signs_in_strings_do_not_make_compiling_quadratic() {
    fn source(at: bool) -> String {
        let (mail, mention) = if at {
            ("user@example.com", "ping @team")
        } else {
            ("user_example.com", "ping _team")
        };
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
        eprintln!(
            "60k lines, pair {}: {:?} with '@', {:?} without (bound {:?})",
            round + 1,
            at,
            base,
            bound
        );
        pairs.push((at, base, bound));
        if at <= bound {
            return;
        }
    }
    panic!("60k lines: '@' in strings over 1.5x + 1 s of the same text without '@' in every pair (with '@', without, bound): {:?}", pairs);
}
