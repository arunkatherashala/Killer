//! `@python` blocks in the real sandbox engines with real limits (Linux).
//!
//! Opt-in: `KILLER_TEST_REAL_SANDBOX=1` (the killer-integration workflow sets it after installing
//! bubblewrap and pulling `python:3-slim`). Unset, every test prints `skipped:` and passes. Set,
//! a missing engine or image is a failure, not a skip. `KILLER_TEST_REAL_SANDBOX_ENGINES` picks the
//! engines (comma list of `none`, `bwrap`, `docker`, `podman`; default `none,bwrap,docker`);
//! `none` runs on the host with the Unix rlimits only (`RLIMIT_DATA`, `RLIMIT_CPU` / `SIGXCPU`).
//!
//! Shown for every engine: a normal block runs, the CPU limit stops a spinning block, and the
//! memory limit stops a 2 GB allocation. For the sandboxes (not `none`): a write outside the
//! work directory fails and does not reach the host, and the network is unreachable.
mod common;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(180);

fn enabled() -> bool {
    if std::env::var("KILLER_TEST_REAL_SANDBOX")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
    {
        if !cfg!(target_os = "linux") {
            panic!("KILLER_TEST_REAL_SANDBOX=1 is for Linux");
        }
        true
    } else {
        println!("skipped: KILLER_TEST_REAL_SANDBOX is not 1");
        false
    }
}

fn engines(sandboxes_only: bool) -> Vec<String> {
    let list = std::env::var("KILLER_TEST_REAL_SANDBOX_ENGINES")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "none,bwrap,docker".to_string());
    list.split(',')
        .map(|e| e.trim().to_lowercase())
        .filter(|e| !(e.is_empty() || sandboxes_only && e == "none"))
        .collect()
}

fn on_path(name: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// The environment that selects `engine`; panics (with what to install) when it cannot run.
fn engine_env(engine: &str) -> Vec<(String, String)> {
    let mut env = vec![
        ("KILLER_POLYGLOT_ALLOW".to_string(), "python".to_string()),
        ("KILLER_POLYGLOT_SANDBOX".to_string(), engine.to_string()),
    ];
    if engine == "none" {
        return env;
    }
    let exe =
        on_path(engine).unwrap_or_else(|| panic!("{engine} is not on PATH (KILLER_TEST_REAL_SANDBOX=1 needs it)"));
    match engine {
        "bwrap" => {
            let ok = Command::new(&exe)
                .args(["--unshare-all", "--ro-bind", "/", "/", "true"])
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "bwrap cannot create namespaces (kernel.apparmor_restrict_unprivileged_userns=1 or user namespaces disabled?)");
        }
        "docker" | "podman" => {
            let ok = Command::new(&exe)
                .args(["image", "inspect", "python:3-slim"])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            assert!(
                ok,
                "{engine} has no python:3-slim image (run `{engine} pull python:3-slim`) or the engine is not running"
            );
        }
        other => panic!("unknown engine {other} in KILLER_TEST_REAL_SANDBOX_ENGINES"),
    }
    env.push((format!("KILLER_POLYGLOT_{}", engine.to_uppercase()), exe));
    env
}

struct Run {
    stdout: String,
    stderr: String,
    took: Duration,
}

fn run(engine: &str, src: &str, extra: &[(&str, &str)]) -> Run {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!("real_sandbox_{}_{}.killer", engine, std::process::id()));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer"));
    cmd.arg("run").arg(&path);
    for (k, v) in engine_env(engine) {
        cmd.env(k, v);
    }
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let start = Instant::now();
    let (_, out, err) = common::proc::output(&mut cmd, &format!("killer run ({engine})"), LIMIT);
    let _ = std::fs::remove_file(&path);
    let r = Run {
        stdout: out.replace("\r\n", "\n").trim().to_string(),
        stderr: err.trim().to_string(),
        took: start.elapsed(),
    };
    println!("--- {engine} ({:?}):\n{}\n{}", r.took, r.stdout, r.stderr);
    r
}

/// Run `check` for every engine and fail once at the end with every engine's problem.
fn each(sandboxes_only: bool, check: impl Fn(&str) -> Result<(), String>) {
    let failures: Vec<String> = engines(sandboxes_only)
        .iter()
        .filter_map(|e| check(e).err().map(|why| format!("{e}: {why}")))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn a_normal_block_runs_in_every_engine() {
    if !enabled() {
        return;
    }
    each(false, |e| {
        let r = run(
            e,
            "println(@python { print(sum(range(1000))) })\n",
            &[
                ("KILLER_POLYGLOT_MAX_MEMORY_MB", "256"),
                ("KILLER_POLYGLOT_MAX_CPU_S", "5"),
            ],
        );
        if r.stdout == "499500" {
            Ok(())
        } else {
            Err(format!("expected 499500, got {:?} {:?}", r.stdout, r.stderr))
        }
    });
}

#[test]
fn a_write_outside_the_sandbox_fails() {
    if !enabled() {
        return;
    }
    each(true, |e| {
        // a host directory outside the work directory (under target/, not /tmp), the read-only
        // system directories, and the sandbox's own /tmp, which must not be the host's
        let outside = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("outside_{}_{}", e, std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        let host_file = outside.join("pwned.txt");
        let tmp_file = PathBuf::from(format!("/tmp/killer_sandbox_probe_{}_{}", e, std::process::id()));
        let _ = std::fs::remove_file(&tmp_file);
        let src = format!(
            "r = @python {{\n    for p in ['{}', '/usr/killer_probe', '/usr/bin/killer_probe']:\n        try:\n            open(p, 'w').write('x')\n            print('written', p)\n        except OSError:\n            print('denied')\n    open('{}', 'w').write('x')\n    open('/work/inside.txt', 'w').write('x')\n    print('work ok')\n}}\nprintln(r)\n",
            host_file.display(),
            tmp_file.display()
        );
        let r = run(e, &src, &[]);
        let host_written = host_file.exists();
        let tmp_leaked = tmp_file.exists();
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_file(&tmp_file);
        if r.stdout != "denied\ndenied\ndenied\nwork ok" {
            return Err(format!("block output {:?} {:?}", r.stdout, r.stderr));
        }
        if host_written {
            return Err(format!("{} was written on the host", host_file.display()));
        }
        if tmp_leaked {
            return Err(format!(
                "the sandbox's /tmp is the host's ({} appeared)",
                tmp_file.display()
            ));
        }
        Ok(())
    });
}

#[test]
fn the_network_is_denied() {
    if !enabled() {
        return;
    }
    // the runner itself is online, so "no network" below is the sandbox, not the machine
    let host_online =
        std::net::TcpStream::connect_timeout(&"1.1.1.1:53".parse().unwrap(), Duration::from_secs(3)).is_ok();
    println!("host can reach 1.1.1.1:53: {host_online}");
    each(true, |e| {
        let src = "r = @python {\n    import socket\n    reached = []\n    for host, port in [('1.1.1.1', 53), ('8.8.8.8', 53), ('1.1.1.1', 443)]:\n        try:\n            socket.create_connection((host, port), timeout=3).close()\n            reached.append(host)\n        except OSError:\n            pass\n    try:\n        socket.getaddrinfo('example.com', 443)\n        reached.append('dns')\n    except OSError:\n        pass\n    print('network:', ','.join(reached) or 'none')\n}\nprintln(r)\n";
        let r = run(e, src, &[]);
        if r.stdout == "network: none" {
            Ok(())
        } else {
            Err(format!("{:?} {:?}", r.stdout, r.stderr))
        }
    });
}

#[test]
fn the_cpu_limit_kills_a_spinning_block() {
    if !enabled() {
        return;
    }
    each(false, |e| {
        let src = "try {\n    x = @python {\n        while True:\n            pass\n    }\n    println(\"finished: \" + x)\n} catch e {\n    println(\"caught: \" + str(e))\n}\n";
        let r = run(
            e,
            src,
            &[("KILLER_POLYGLOT_MAX_CPU_S", "2"), ("KILLER_POLYGLOT_TIMEOUT", "90")],
        );
        if !r.stdout.starts_with("caught: POLYGLOT_E_") {
            return Err(format!("not stopped: {:?} {:?}", r.stdout, r.stderr));
        }
        if r.stdout.contains("timed out") || r.took > Duration::from_secs(45) {
            return Err(format!(
                "the wall-clock timeout stopped it, not the CPU limit ({:?}): {}",
                r.took, r.stdout
            ));
        }
        // the host and bwrap see SIGXCPU (bwrap: exit 128 + SIGXCPU); in a container python is PID 1,
        // which ignores SIGXCPU, so the hard limit's SIGKILL one second later ends it (exit 137)
        let limit = r.stdout.contains("POLYGLOT_E_LIMIT") && r.stdout.contains("CPU time limit (2 s)");
        let container_kill = (e == "docker" || e == "podman") && r.stdout.contains("exit code 137");
        if limit || container_kill {
            Ok(())
        } else {
            Err(format!("stopped, but not by the CPU limit: {}", r.stdout))
        }
    });
}

#[test]
fn the_memory_limit_stops_a_big_allocation() {
    if !enabled() {
        return;
    }
    each(false, |e| {
        let src = "try {\n    x = @python {\n        b = bytearray(2 * 1024 * 1024 * 1024)\n        print(len(b))\n    }\n    println(\"no limit: \" + x)\n} catch e {\n    println(\"caught: \" + str(e))\n}\n";
        let r = run(
            e,
            src,
            &[
                ("KILLER_POLYGLOT_MAX_MEMORY_MB", "256"),
                ("KILLER_POLYGLOT_TIMEOUT", "90"),
            ],
        );
        if !r.stdout.starts_with("caught: POLYGLOT_E_") {
            return Err(format!("not stopped: {:?} {:?}", r.stdout, r.stderr));
        }
        // RLIMIT_DATA makes the allocation fail (MemoryError); a container's cgroup limit kills the
        // process instead (exit 137)
        let limit = r.stdout.contains("POLYGLOT_E_LIMIT") && r.stdout.contains("memory limit (256 MB)");
        let container_kill = (e == "docker" || e == "podman") && r.stdout.contains("exit code 137");
        if limit || container_kill {
            Ok(())
        } else {
            Err(format!("stopped, but not by the memory limit: {}", r.stdout))
        }
    });
}
