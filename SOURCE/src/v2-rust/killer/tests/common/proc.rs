//! A child process whose output is read on helper threads, so a test never blocks on a pipe for ever.
//!
//! Reading a child's stdout to EOF (or `wait_with_output`) hangs when the child is gone but a grandchild still holds
//! the pipe open (the TLS helper processes of the default `openssl` backend inherit it), and a plain `read_line` hangs
//! when the child stops printing. Here every read and wait has a deadline: on a timeout the child the test started
//! is killed (only that process: helpers are left to exit by themselves) and the test fails with what the child
//! printed so far.
#![allow(dead_code)]
use std::io::Read;
use std::process::{Child, ChildStdin, Command, ExitStatus};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// After the child exited, how long to keep collecting output that is still in the pipe.
const DRAIN: Duration = Duration::from_secs(3);

pub struct Proc {
    child: Option<Child>,
    what: String,
    rx: Option<Receiver<Vec<u8>>>,
    /// stdout bytes received but not consumed by `line`/`exact` yet
    buf: Vec<u8>,
    /// everything the child printed on stdout so far (for failure messages)
    seen: Vec<u8>,
    err: Arc<Mutex<Vec<u8>>>,
    /// disconnects when the stderr reader reached EOF
    err_done: Option<Receiver<()>>,
    status: Option<ExitStatus>,
}

fn drain_into<R: Read + Send + 'static>(mut r: R, sink: Arc<Mutex<Vec<u8>>>) -> Receiver<()> {
    let (done_tx, done_rx) = channel::<()>();
    std::thread::spawn(move || {
        let _done = done_tx; // dropped at EOF
        let mut b = [0u8; 8192];
        while let Ok(n) = r.read(&mut b) {
            if n == 0 {
                break;
            }
            if let Ok(mut g) = sink.lock() {
                g.extend_from_slice(&b[..n]);
            }
        }
    });
    done_rx
}

impl Proc {
    /// Spawn `cmd` (its stdio as configured by the caller); piped stdout and stderr are read on threads.
    pub fn spawn(cmd: &mut Command, what: &str) -> Proc {
        let child = cmd.spawn().unwrap_or_else(|e| panic!("cannot start {what}: {e}"));
        Proc::from_child(child, what)
    }

    /// Take over a child spawned elsewhere (its piped stdout and stderr are read on threads from now on).
    pub fn from_child(mut child: Child, what: &str) -> Proc {
        let rx = child.stdout.take().map(|mut o| {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let mut b = [0u8; 8192];
                while let Ok(n) = o.read(&mut b) {
                    if n == 0 || tx.send(b[..n].to_vec()).is_err() {
                        break;
                    }
                }
            });
            rx
        });
        let err = Arc::new(Mutex::new(Vec::new()));
        let err_done = child.stderr.take().map(|e| drain_into(e, err.clone()));
        Proc {
            child: Some(child),
            what: what.to_string(),
            rx,
            buf: Vec::new(),
            seen: Vec::new(),
            err,
            err_done,
            status: None,
        }
    }

    pub fn id(&self) -> u32 {
        self.child.as_ref().map(|c| c.id()).unwrap_or(0)
    }

    pub fn stdin(&mut self) -> &mut ChildStdin {
        self.child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .expect("stdin was not piped")
    }

    /// Close the child's stdin (EOF for it).
    pub fn close_stdin(&mut self) {
        if let Some(c) = self.child.as_mut() {
            drop(c.stdin.take());
        }
    }

    pub fn try_status(&mut self) -> Option<ExitStatus> {
        if self.status.is_none() {
            if let Some(c) = self.child.as_mut() {
                if let Ok(Some(st)) = c.try_wait() {
                    self.status = Some(st);
                }
            }
        }
        self.status
    }

    /// Take one chunk of stdout into `buf`, waiting until `deadline`. Ok(false) = stdout closed, or the child
    /// exited and the pipe stayed quiet for `DRAIN` (a helper may hold it open). Err(reason) = timed out.
    fn fill(&mut self, deadline: Instant) -> Result<bool, String> {
        let mut exited_at: Option<Instant> = None;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err("timed out".to_string());
            }
            let Some(rx) = self.rx.as_ref() else { return Ok(false) };
            match rx.recv_timeout((deadline - now).min(Duration::from_millis(200))) {
                Ok(chunk) => {
                    self.seen.extend_from_slice(&chunk);
                    self.buf.extend_from_slice(&chunk);
                    return Ok(true);
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(false),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if exited_at.is_none() && self.try_status().is_some() {
                exited_at = Some(Instant::now());
            }
            if exited_at.map_or(false, |t| t.elapsed() >= DRAIN) {
                return Ok(false);
            }
        }
    }

    /// The next stdout line (without its line ending); fails the test when none arrives within `limit`.
    pub fn line(&mut self, limit: Duration) -> String {
        match self.try_line(limit) {
            Ok(Some(l)) => l,
            Ok(None) => self.fail("the output ended before the next line"),
            Err(why) => self.fail(&format!("{why} after {limit:?} waiting for a line")),
        }
    }

    /// Ok(None) = the output ended (EOF, or the child exited); Err = timed out.
    pub fn try_line(&mut self, limit: Duration) -> Result<Option<String>, String> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let rest = self.buf.split_off(i + 1);
                let mut l = std::mem::replace(&mut self.buf, rest);
                l.pop();
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&l).into_owned()));
            }
            if !self.fill(deadline)? {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let l = std::mem::take(&mut self.buf);
                return Ok(Some(String::from_utf8_lossy(&l).trim_end_matches('\r').to_string()));
            }
        }
    }

    /// Exactly `n` stdout bytes; fails the test when they do not arrive within `limit`.
    pub fn exact(&mut self, n: usize, limit: Duration) -> Vec<u8> {
        let deadline = Instant::now() + limit;
        while self.buf.len() < n {
            match self.fill(deadline) {
                Ok(true) => {}
                Ok(false) => self.fail(&format!("the output ended after {} of {n} bytes", self.buf.len())),
                Err(why) => self.fail(&format!("{why} after {limit:?} waiting for {n} bytes")),
            }
        }
        let rest = self.buf.split_off(n);
        std::mem::replace(&mut self.buf, rest)
    }

    /// Wait up to `limit` for the child to exit (kill it and fail the test otherwise).
    pub fn wait(&mut self, limit: Duration) -> ExitStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(st) = self.try_status() {
                return st;
            }
            if Instant::now() >= deadline {
                self.fail(&format!("did not exit within {limit:?}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Wait up to `limit` for the child to exit; returns (status, the stdout not read yet, all of stderr).
    pub fn finish(&mut self, limit: Duration) -> (ExitStatus, String, String) {
        let st = self.wait(limit);
        // the output is complete once the pipe closes; a helper process holding it open is given `DRAIN`
        while let Ok(true) = self.fill(Instant::now() + DRAIN) {}
        self.wait_stderr(DRAIN);
        let out = String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned();
        (st, out, self.stderr())
    }

    /// Give the stderr reader up to `limit` to reach EOF (it does as soon as no process holds the pipe any more).
    fn wait_stderr(&self, limit: Duration) {
        if let Some(rx) = self.err_done.as_ref() {
            let _ = rx.recv_timeout(limit);
        }
    }

    /// Everything the child wrote to stderr so far.
    pub fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.err.lock().map(|g| g.clone()).unwrap_or_default()).into_owned()
    }

    /// Everything the child wrote to stdout so far (read lines included).
    pub fn stdout_so_far(&self) -> String {
        String::from_utf8_lossy(&self.seen).into_owned()
    }

    /// Kill the child (if it still runs) and reap it.
    pub fn kill(&mut self) {
        if let Some(c) = self.child.as_mut() {
            if self.status.is_none() {
                let _ = c.kill();
                self.status = c.wait().ok();
            }
        }
    }

    /// Kill the child and fail the test with `why` and everything the child printed.
    pub fn fail(&mut self, why: &str) -> ! {
        let running = self.try_status().is_none();
        self.kill();
        // pick up output still in flight
        if let Some(rx) = self.rx.as_ref() {
            let end = Instant::now() + Duration::from_millis(500);
            while let Ok(chunk) = rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
                self.seen.extend_from_slice(&chunk);
            }
        }
        self.wait_stderr(Duration::from_millis(500));
        panic!(
            "{}: {why} ({})\n--- stdout ---\n{}\n--- stderr ---\n{}",
            self.what,
            if running {
                "killed it".to_string()
            } else {
                format!("it exited: {:?}", self.status)
            },
            self.stdout_so_far(),
            self.stderr()
        );
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

/// `cmd` with piped stdout and stderr, run to the end with a deadline: (status, stdout, stderr).
pub fn output(cmd: &mut Command, what: &str, limit: Duration) -> (ExitStatus, String, String) {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut p = Proc::spawn(cmd, what);
    p.finish(limit)
}

/// A bounded `child.wait_with_output()`: waits up to `limit` for the child to exit (killing it and failing the
/// test otherwise), then collects its output without waiting for a pipe a grandchild may still hold open.
pub fn wait_output(child: Child, limit: Duration) -> std::process::Output {
    let mut p = Proc::from_child(child, "child process");
    let (status, out, err) = p.finish(limit);
    std::process::Output {
        status,
        stdout: out.into_bytes(),
        stderr: err.into_bytes(),
    }
}
