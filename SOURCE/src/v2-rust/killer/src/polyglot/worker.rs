//! Persistent python worker (`KILLER_POLYGLOT_WORKER=1`): one long-lived interpreter per Killer
//! process runs every `@python { }` block, which saves the interpreter start (tens of ms on
//! Windows) per block.
//!
//! Protocol over the worker's stdin / stdout, one frame each way per block: a 4-byte big-endian
//! length and a UTF-8 payload. Request: a JSON object `{"dir", "file", "out", "err", "cpu", "env"}`;
//! reply: the exit code as decimal text (`ready` once at start). The shim keeps the protocol on
//! duplicated descriptors and points fd 0 at the null device and fds 1 and 2 at the block's own
//! files (`out`, `err` in the block's private directory) while it runs, so output of child
//! processes and C extensions is captured too, and Killer polls the files' sizes for the output cap.
//!
//! Each block runs in a fresh namespace (`{'__name__': '__main__'}`): variables, functions and
//! classes of one block are not visible in the next. `os.environ`, the working directory,
//! `sys.path`, `sys.argv` and `sys.stdout` / `sys.stderr` are reset before each block. Shared
//! between blocks: modules stay imported (`sys.modules`, so module-level state of an imported
//! module persists) and the process (its pid, open files a block leaves open, threads it starts).
//!
//! The same environment scrub, policy, audit, timeout and output cap apply. Limits: memory as for
//! a normal block (Windows Job Object, Unix rlimit set at spawn); CPU: Windows renews the per-job
//! budget before each block; Unix sets `RLIMIT_CPU` to the time used so far plus the limit from
//! inside the worker (a block could raise that soft limit again, unlike a normal block's hard
//! limit). A timeout, the output cap or a CPU limit kills the worker; the next block starts a new
//! one. Blocks of several threads take turns (one worker). `polyglot_stream` does not use it.

use super::*;
use std::process::{ChildStdin, ChildStdout};
use std::sync::mpsc;

/// The python side. Runs with `python -c`.
const SHIM: &str = r#"import builtins, json, os, struct, sys, traceback
_in = os.fdopen(os.dup(0), 'rb', buffering=0)
_out = os.fdopen(os.dup(1), 'wb', buffering=0)
_null = os.open(os.devnull, os.O_RDWR)
os.dup2(_null, 0)
os.dup2(_null, 1)
os.dup2(_null, 2)
_env = dict(os.environ)
_path = list(sys.path[1:])
_home = os.getcwd()
_stdout, _stderr = sys.stdout, sys.stderr
try:
    import resource as _res
except ImportError:
    _res = None

def _read(n):
    b = b''
    while len(b) < n:
        c = _in.read(n - len(b))
        if not c:
            return None
        b += c
    return b

def _send(text):
    data = text.encode('utf-8')
    _out.write(struct.pack('>I', len(data)) + data)
    _out.flush()

def _flush():
    for f in (sys.stdout, sys.stderr, _stdout, _stderr):
        try:
            f.flush()
        except Exception:
            pass

def _cpu(seconds):
    if _res is None or not seconds:
        return
    soft, hard = _res.getrlimit(_res.RLIMIT_CPU)
    u = _res.getrusage(_res.RUSAGE_SELF)
    want = int(u.ru_utime + u.ru_stime) + 1 + seconds
    if hard != _res.RLIM_INFINITY:
        want = min(want, hard)
    _res.setrlimit(_res.RLIMIT_CPU, (want, hard))

def _run(req):
    flags = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
    fo = os.open(req['out'], flags, 0o600)
    fe = os.open(req['err'], flags, 0o600)
    _flush()
    os.dup2(fo, 1)
    os.dup2(fe, 2)
    os.close(fo)
    os.close(fe)
    sys.stdout, sys.stderr = _stdout, _stderr
    os.environ.clear()
    os.environ.update(_env)
    os.environ.update(req['env'])
    os.chdir(req['dir'])
    sys.path[:] = [req['dir']] + _path
    sys.argv = [req['file']]
    _cpu(req['cpu'])
    code = 0
    g = {'__name__': '__main__', '__file__': req['file'], '__builtins__': builtins}
    try:
        with open(req['file'], encoding='utf-8') as f:
            src = f.read()
        exec(compile(src, req['file'], 'exec'), g)
    except SystemExit as e:
        c = e.code
        if c is None:
            code = 0
        elif isinstance(c, int):
            code = c
        else:
            print(c, file=sys.stderr)
            code = 1
    except BaseException:
        et, ev, tb = sys.exc_info()
        traceback.print_exception(et, ev, tb.tb_next if tb is not None else None)
        code = 1
    finally:
        _flush()
        g.clear()
    sys.stdout, sys.stderr = _stdout, _stderr
    os.dup2(_null, 1)
    os.dup2(_null, 2)
    os.chdir(_home)
    return code

_send('ready')
while True:
    h = _read(4)
    if h is None:
        break
    body = _read(struct.unpack('>I', h)[0])
    if body is None:
        break
    _send(str(_run(json.loads(body.decode('utf-8')))))
"#;

enum Msg {
    Ready,
    Done(i32),
    /// The worker closed its protocol pipe (it exited or crashed).
    Gone,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Msg>,
    job: Option<job::Job>,
    app_alias: bool,
    path: PathBuf,
    /// The worker's own private working directory between blocks.
    _home: WorkDir,
}

static WORKER: Mutex<Option<Worker>> = Mutex::new(None);
static STARTS: AtomicUsize = AtomicUsize::new(0);

/// How many workers this process started (a restart after a timeout counts again).
#[doc(hidden)]
pub fn starts() -> usize {
    STARTS.load(Ordering::SeqCst)
}

fn reader(mut r: ChildStdout, tx: mpsc::Sender<Msg>) {
    let mut read_frame = || -> Option<Vec<u8>> {
        let mut len = [0u8; 4];
        r.read_exact(&mut len).ok()?;
        let n = u32::from_be_bytes(len) as usize;
        if n > 1024 {
            return None; // the shim only sends short replies
        }
        let mut body = vec![0u8; n];
        r.read_exact(&mut body).ok()?;
        Some(body)
    };
    loop {
        let msg = match read_frame() {
            None => Msg::Gone,
            Some(b) if b == b"ready" => Msg::Ready,
            Some(b) => match String::from_utf8_lossy(&b).trim().parse::<i32>() {
                Ok(c) => Msg::Done(c),
                Err(_) => Msg::Gone,
            },
        };
        let gone = matches!(msg, Msg::Gone);
        if tx.send(msg).is_err() || gone {
            return;
        }
    }
}

fn spawn(exe: &Resolved, s: &Settings) -> Result<Worker, String> {
    let home = WorkDir::new("python").map_err(|e| e.to_string())?;
    let mut cmd = Command::new(&exe.path);
    cmd.arg("-c").arg(SHIM);
    scrub_env(&mut cmd, s);
    cmd.current_dir(&home.0);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
        // the CPU limit is set per block from inside the worker
        apply_rlimits(
            &mut cmd,
            Limits {
                memory_mb: s.max_memory_mb,
                cpu: None,
            },
        );
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start the python worker: {}", e))?;
    STARTS.fetch_add(1, Ordering::SeqCst);
    let job = job::Job::for_child(&child, s.run_limits());
    let app_alias = exe.app_alias;
    let (stdin, stdout) = match (child.stdin.take(), child.stdout.take()) {
        (Some(i), Some(o)) => (i, o),
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("the python worker's pipes were not created".to_string());
        }
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || reader(stdout, tx));
    let mut w = Worker {
        child,
        stdin,
        rx,
        job,
        app_alias,
        path: exe.path.clone(),
        _home: home,
    };
    match w.rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Msg::Ready) => Ok(w),
        _ => {
            kill_tree(&mut w.child, w.job.as_ref(), w.app_alias);
            Err("the python worker did not start".to_string())
        }
    }
}

fn send(w: &mut Worker, payload: &[u8]) -> std::io::Result<()> {
    let n = u32::try_from(payload.len())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "request too large"))?;
    w.stdin.write_all(&n.to_be_bytes())?;
    w.stdin.write_all(payload)?;
    w.stdin.flush()
}

fn file_len(p: &Path) -> usize {
    fs::metadata(p).map(|m| m.len() as usize).unwrap_or(0)
}

/// Run the block in `file` (inside its private directory `dir`) in the worker. Same contract as
/// [`run_limited`]: `Err` for a timeout or the output cap (the worker is killed), `Captured::limit`
/// when a memory or CPU limit ended it.
pub(super) fn run(
    exe: &Resolved,
    s: &Settings,
    dir: &Path,
    file: &Path,
    env: &[(String, String)],
) -> Result<Captured, LimitFail> {
    let limits = s.run_limits();
    let out = dir.join("killer_worker_stdout");
    let err = dir.join("killer_worker_stderr");
    let env_json = env
        .iter()
        .map(|(k, v)| format!("{}:{}", js(k), js(v)))
        .collect::<Vec<_>>()
        .join(",");
    let req = format!(
        "{{\"dir\":{},\"file\":{},\"out\":{},\"err\":{},\"cpu\":{},\"env\":{{{}}}}}",
        js(&dir.to_string_lossy()),
        js(&file.to_string_lossy()),
        js(&out.to_string_lossy()),
        js(&err.to_string_lossy()),
        limits.cpu_secs().unwrap_or(0),
        env_json
    );
    // one block at a time; a poisoned lock only means an earlier block panicked
    let mut slot = WORKER.lock().unwrap_or_else(|e| e.into_inner());
    let mut w = None;
    for _ in 0..2 {
        let mut cur = match slot.take() {
            Some(c) if c.path == exe.path => c,
            other => {
                if let Some(mut old) = other {
                    kill_tree(&mut old.child, old.job.as_ref(), old.app_alias);
                }
                spawn(exe, s).map_err(|e| LimitFail::Spawn(std::io::Error::new(std::io::ErrorKind::Other, e)))?
            }
        };
        #[cfg(windows)]
        if let Some(j) = &cur.job {
            // a fresh CPU budget, and no memory message of an earlier block
            j.renew();
            j.drain();
        }
        match send(&mut cur, req.as_bytes()) {
            Ok(()) => {
                w = Some(cur);
                break;
            }
            // the worker died between blocks: start a new one and send again
            Err(_) => {
                kill_tree(&mut cur.child, cur.job.as_ref(), cur.app_alias);
            }
        }
    }
    let Some(mut w) = w else {
        return Err(LimitFail::Spawn(std::io::Error::new(
            std::io::ErrorKind::BrokenPipe,
            "the python worker does not accept blocks",
        )));
    };
    #[cfg(windows)]
    let cpu_base = w.job.as_ref().map_or(0, |j| j.cpu_used());
    let start = Instant::now();
    let reply = loop {
        match w.rx.recv_timeout(Duration::from_millis(5)) {
            Ok(Msg::Done(code)) => break Some(code),
            Ok(Msg::Gone) | Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            Ok(Msg::Ready) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if file_len(&out) + file_len(&err) > s.max_output {
            return Err(LimitFail::Overflow(
                s.max_output,
                kill_tree(&mut w.child, w.job.as_ref(), w.app_alias),
            ));
        }
        if let Some(t) = s.timeout {
            if start.elapsed() >= t {
                return Err(LimitFail::Timeout(
                    t,
                    kill_tree(&mut w.child, w.job.as_ref(), w.app_alias),
                ));
            }
        }
    };
    let stdout = fs::read(&out).unwrap_or_default();
    let stderr = fs::read(&err).unwrap_or_default();
    let (code, status) = match reply {
        Some(c) => (Some(c), None),
        None => {
            // the worker exited during the block (`os._exit`, a crash, a CPU limit), or the block
            // closed the protocol pipe: then it is killed after a grace period
            let grace = Instant::now();
            let st = loop {
                match w.child.try_wait() {
                    Ok(Some(st)) => break Some(st),
                    Ok(None) if grace.elapsed() < Duration::from_secs(5) => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    _ => {
                        kill_tree(&mut w.child, w.job.as_ref(), w.app_alias);
                        break None;
                    }
                }
            };
            (st.and_then(|s| s.code()), st)
        }
    };
    #[cfg(windows)]
    let limit = if code == Some(0) {
        None
    } else {
        w.job.as_ref().and_then(|j| j.hit(code, cpu_base))
    };
    #[cfg(unix)]
    let limit = match status {
        Some(st) => unix_limit_hit(Some(st), &stderr, limits),
        None if code != Some(0)
            && limits.memory_mb.is_some()
            && looks_out_of_memory(&String::from_utf8_lossy(&stderr)) =>
        {
            limits.memory_mb.map(Resource::Memory)
        }
        None => None,
    };
    #[cfg(not(any(windows, unix)))]
    let limit = None;
    #[cfg(windows)]
    let _ = &status;
    let alive = reply.is_some() && !matches!(limit, Some(Resource::Cpu(_)));
    if stdout.len() + stderr.len() > s.max_output {
        // the block finished; only its output is too large
        if alive {
            *slot = Some(w);
        }
        return Err(LimitFail::Overflow(
            s.max_output,
            Killed {
                tree: true,
                app_alias: false,
            },
        ));
    }
    if alive {
        *slot = Some(w);
    } else {
        kill_tree(&mut w.child, w.job.as_ref(), w.app_alias);
    }
    Ok(Captured {
        code,
        stdout,
        stderr,
        limit,
    })
}
