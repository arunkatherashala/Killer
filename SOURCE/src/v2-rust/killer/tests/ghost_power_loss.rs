//! Power-loss tests for Ghost VM capsules: crash-safe checkpoints (`GRC2`), random process kills, torn writes,
//! wrong-capsule / tampered recovery files, and the clock capsule (examples/clock_capsule.ghost) with a fake clock.
//! See docs/GHOST_CAPSULES.md.

use killer_native::ghost_vm::checkpoint::{
    capsule_binding_id, checkpoint_paths, decode_checkpoint, encode_checkpoint, load_checkpoint, run_durable_touch,
    CheckpointError, CheckpointSource, CheckpointState, Checkpointer, DurableHost,
};
use killer_native::ghost_vm::{assemble_capsule, load_recovery, save_recovery, sign_capsule, Capsule, RunStatus};
use killer_native::ghost_world::WorldHost;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const GHOST_VM: &str = env!("CARGO_BIN_EXE_ghost_vm");
const CLOCK_SRC: &str = include_str!("../examples/clock_capsule.ghost");
const PERIOD: i64 = 60;
const CAP: i64 = 100;
const T0: i64 = 1_765_000_000; // 2025-12-06 05:46:40 UTC

/// Work capsule: h = (h * 31 + i * i) mod 1000003 for i in 0..ITERS, result on the stack. Order-sensitive, so a
/// skipped or repeated iteration changes the answer.
const ITERS: i64 = 3000;
const WORK_SRC: &str = "
.ram 64
.fuel 200
    push 0
    store 0
    push 0
    store 8
loop:
    load 0
    push 3000
    lt
    jmpif body
    jmp done
body:
    load 8
    push 31
    mul
    load 0
    dup
    mul
    add
    push 1000003
    mod
    store 8
    load 0
    push 1
    add
    store 0
    jmp loop
done:
    load 8
    halt
";

fn expected_work_result() -> i64 {
    let mut h: i64 = 0;
    for i in 0..ITERS {
        h = (h * 31 + i * i) % 1_000_003;
    }
    h
}

/// Temp dir removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "ghost_power_loss_{}_{}_{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Kills and reaps a child when dropped (also on a failed assertion), so no helper process outlives a test.
struct Reaper(Option<Child>);

impl Drop for Reaper {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Small deterministic RNG (xorshift64*), so a failing run can be replayed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn write_capsule(path: &Path, c: &Capsule) {
    std::fs::write(path, c.encode().unwrap()).unwrap();
}

fn ghost_vm(args: &[&str], fake_time: Option<i64>) -> Command {
    let mut cmd = Command::new(GHOST_VM);
    cmd.args(args).stdin(Stdio::null());
    cmd.env_remove("KILLER_GHOST_FAKE_TIME").env_remove("GHOST_VM_SECRET");
    if let Some(t) = fake_time {
        cmd.env("KILLER_GHOST_FAKE_TIME", t.to_string());
    }
    cmd
}

fn run_to_end(args: &[&str], fake_time: Option<i64>) -> (i32, String, String) {
    let out = ghost_vm(args, fake_time).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// "result: halted seq=N stack=[..] ram_sha256=.." without the seq (which counts checkpoints, not work).
fn result_line(stdout: &str) -> String {
    let line = stdout
        .lines()
        .find(|l| l.starts_with("result: halted"))
        .unwrap_or_else(|| panic!("no result line in {stdout:?}"));
    line.split_whitespace()
        .filter(|w| !w.starts_with("seq="))
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------------------------------------------
// 1. Random process kills (the closest a PC test gets to pulling the plug)
// ---------------------------------------------------------------------------------------------------------------

const KILL_ITERATIONS: usize = 100;

#[test]
fn random_kills_never_change_the_result() {
    let work = assemble_capsule(WORK_SRC).unwrap();

    // Reference: one uninterrupted durable run in its own directory.
    let ref_dir = TempDir::new("ref");
    let ref_path = ref_dir.path("work.ghst");
    write_capsule(&ref_path, &work);
    let started = std::time::Instant::now();
    let (code, out, err) = run_to_end(&["durable", ref_path.to_str().unwrap(), "--quiet"], None);
    let ref_ms = started.elapsed().as_millis() as u64;
    assert_eq!(code, 0, "{err}");
    let reference = result_line(&out);
    let ref_seq: u64 = out
        .split_whitespace()
        .find_map(|w| w.strip_prefix("seq="))
        .and_then(|n| n.parse().ok())
        .unwrap();
    assert!(
        reference.contains(&format!("stack=[{}]", expected_work_result())),
        "{reference}"
    );

    let dir = TempDir::new("kill");
    let path = dir.path("work.ghst");
    write_capsule(&path, &work);
    let p = path.to_str().unwrap();
    let ckpt = dir.path("work.ghst.recover");
    // Each iteration waits until the child has written a random number of new snapshots (on average 0.8 of the
    // run is spread over all iterations), then a further random 0-7 ms, so the kill lands at a random point of a
    // touch or of a save, and the kills cover the whole computation. Timing-only delays were too noisy.
    let read_seq = || -> Option<u64> {
        let bytes = std::fs::read(&ckpt).ok()?;
        // Read while the child may be renaming: we must still only ever see a complete snapshot.
        Some(decode_checkpoint(&bytes, None).expect("torn checkpoint observed").seq)
    };
    let max_step = (ref_seq * 8 / 5 / KILL_ITERATIONS as u64).max(1);
    let mut rng = Rng(0x6A09_E667_F3BC_C908);
    let mut killed_mid_run = 0;
    let mut seqs = Vec::new();
    let mut max_reached = 0u64;
    let mut rounds = 0usize;
    let check_monotonic = |seqs: &[u64]| {
        assert!(
            seqs.windows(2).all(|w| w[0] <= w[1]),
            "checkpoint sequence went backwards: {seqs:?}"
        );
    };
    for i in 0..KILL_ITERATIONS {
        let start_seq = read_seq().unwrap_or(0);
        let target = start_seq + rng.below(max_step + 1);
        let child = ghost_vm(&["durable", p, "--quiet"], None)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut reaper = Reaper(Some(child));
        let child = reaper.0.as_mut().unwrap();
        let begun = std::time::Instant::now();
        while child.try_wait().unwrap().is_none()
            && read_seq().unwrap_or(0) < target
            && begun.elapsed() < Duration::from_secs(20)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(rng.below(8)));
        let finished = match child.try_wait().unwrap() {
            Some(st) => {
                assert!(st.success(), "iteration {i}: run failed on its own: {st:?}");
                true
            }
            None => {
                let _ = child.kill();
                killed_mid_run += 1;
                false
            }
        };
        let _ = child.wait();
        reaper.0 = None;
        // Whatever instant the kill hit, the newest checkpoint must decode (atomic rename: never torn).
        if let Some(seq) = read_seq() {
            seqs.push(seq);
            max_reached = max_reached.max(seq);
        }
        if finished {
            // On a fast disk (Linux, macOS) the whole run can finish between two polls. The run that survived
            // the earlier kills must hold the right answer; then start a new round so later kills still land
            // on a running process.
            let (code, out, err) = run_to_end(&["durable", p, "--quiet"], None);
            assert_eq!(code, 0, "iteration {i}: {err}");
            assert_eq!(
                result_line(&out),
                reference,
                "iteration {i}: round finished with a wrong result"
            );
            rounds += 1;
            check_monotonic(&seqs);
            seqs.clear();
            for f in [ckpt.clone(), dir.path("work.ghst.recover.prev")] {
                let _ = std::fs::remove_file(f);
            }
            write_capsule(&path, &work);
        }
    }
    check_monotonic(&seqs);
    assert!(
        killed_mid_run >= KILL_ITERATIONS / 2,
        "only {killed_mid_run} kills hit a running process"
    );
    let reached = max_reached;
    assert!(
        reached * 4 >= ref_seq,
        "kills did not spread over the run: seq {reached} of {ref_seq}"
    );

    // Finish without interruption; the answer must match the uninterrupted run exactly.
    let (code, out, err) = run_to_end(&["durable", p, "--quiet"], None);
    assert_eq!(code, 0, "{err}");
    assert_eq!(result_line(&out), reference);
    // Running again after the halt just reports the stored result.
    let (code, out2, _) = run_to_end(&["durable", p, "--quiet"], None);
    assert_eq!(code, 0);
    assert_eq!(result_line(&out2), reference);
    eprintln!(
        "random kills: {KILL_ITERATIONS} iterations, {killed_mid_run} mid-run, {rounds} rounds finished early, \
         max seq {reached} of {ref_seq} (reference run {ref_ms} ms)"
    );
}

// ---------------------------------------------------------------------------------------------------------------
// 2. Crash during save (library level)
// ---------------------------------------------------------------------------------------------------------------

fn small_capsule(code_tag: i32) -> Capsule {
    assemble_capsule(&format!(".ram 64\n.fuel 10\npush {code_tag}\nstore 0\nhalt\n")).unwrap()
}

/// Saves states with ram[8] = 1, 2, 3 and returns the checkpointer.
fn three_saves(path: &Path, c: &Capsule, key: Option<Vec<u8>>) -> Checkpointer {
    let mut ck = Checkpointer::new(path, c, key);
    for v in 1..=3u8 {
        let mut s = c.clone();
        s.ram[8] = v;
        ck.save(&s, false).unwrap();
    }
    ck
}

fn restore_ram8(path: &Path, c: &Capsule, key: Option<&[u8]>) -> (Option<(CheckpointSource, u8)>, usize) {
    let mut fresh = c.clone();
    let r = load_checkpoint(&mut fresh, path, &capsule_binding_id(c), key).unwrap();
    (r.restored.map(|x| (x.source, fresh.ram[8])), r.rejected.len())
}

#[test]
fn torn_temp_file_is_ignored() {
    let d = TempDir::new("tmp");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    three_saves(&path, &c, None);
    let (_, _, tmp) = checkpoint_paths(&path);
    // A crash while writing the next snapshot leaves half a temp file; it is never read.
    let full = std::fs::read(&path).unwrap();
    std::fs::write(&tmp, &full[..full.len() / 2]).unwrap();
    assert_eq!(restore_ram8(&path, &c, None), (Some((CheckpointSource::Primary, 3)), 0));
}

#[test]
fn half_written_target_falls_back_to_previous() {
    let d = TempDir::new("half");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    three_saves(&path, &c, None);
    let full = std::fs::read(&path).unwrap();
    for cut in [0, 1, 4, 47, full.len() / 2, full.len() - 33, full.len() - 1] {
        std::fs::write(&path, &full[..cut]).unwrap();
        assert_eq!(
            restore_ram8(&path, &c, None),
            (Some((CheckpointSource::Previous, 2)), 1),
            "cut {cut}"
        );
    }
}

#[test]
fn crash_between_the_two_renames_uses_previous() {
    let d = TempDir::new("renames");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    three_saves(&path, &c, None);
    let (primary, prev, tmp) = checkpoint_paths(&path);
    // Next save got as far as: temp written and synced, newest moved to .prev; then the power died.
    std::fs::rename(&primary, &prev).unwrap();
    std::fs::write(&tmp, b"GRC2 not finished").unwrap();
    assert_eq!(
        restore_ram8(&path, &c, None),
        (Some((CheckpointSource::Previous, 3)), 0)
    );
    // The next save must not lose that state: it writes the newest file without rotating the good .prev away.
    let mut ck = Checkpointer::new(&path, &c, None);
    let mut s = c.clone();
    ck.restore(&mut s).unwrap();
    s.ram[8] = 4;
    ck.save(&s, false).unwrap();
    assert_eq!(restore_ram8(&path, &c, None), (Some((CheckpointSource::Primary, 4)), 0));
    std::fs::write(&path, b"junk").unwrap();
    assert_eq!(
        restore_ram8(&path, &c, None),
        (Some((CheckpointSource::Previous, 3)), 1)
    );
}

#[test]
fn bit_flips_are_detected_and_never_resumed() {
    let d = TempDir::new("flip");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    three_saves(&path, &c, None);
    let full = std::fs::read(&path).unwrap();
    let mut rng = Rng(42);
    for _ in 0..200 {
        let mut bad = full.clone();
        let i = rng.below(bad.len() as u64) as usize;
        bad[i] ^= 1 << rng.below(8);
        assert!(decode_checkpoint(&bad, None).is_err(), "flip at {i} accepted");
        std::fs::write(&path, &bad).unwrap();
        assert_eq!(restore_ram8(&path, &c, None).0, Some((CheckpointSource::Previous, 2)));
    }
    // Every truncation is rejected without a panic.
    for cut in 0..full.len() {
        assert!(decode_checkpoint(&full[..cut], None).is_err(), "cut {cut} accepted");
    }
}

#[test]
fn both_files_corrupt_means_fresh_start_and_capsule_untouched() {
    let d = TempDir::new("both");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    three_saves(&path, &c, None);
    let (primary, prev, _) = checkpoint_paths(&path);
    std::fs::write(&primary, b"GRC2").unwrap();
    std::fs::write(&prev, b"").unwrap();
    let mut fresh = c.clone();
    fresh.ram[8] = 99;
    let r = load_checkpoint(&mut fresh, &path, &capsule_binding_id(&c), None).unwrap();
    assert!(r.restored.is_none());
    assert_eq!(r.rejected.len(), 2);
    assert!(r.rejected.iter().all(|(_, e)| matches!(e, CheckpointError::Corrupt(_))));
    assert_eq!(fresh.ram[8], 99, "a rejected checkpoint must not change the capsule");
    // No files at all: also a fresh start, nothing rejected.
    let empty = d.path("none.recover");
    let r = load_checkpoint(&mut fresh, &empty, &capsule_binding_id(&c), None).unwrap();
    assert!(r.restored.is_none() && r.rejected.is_empty());
}

// ---------------------------------------------------------------------------------------------------------------
// 3. Wrong capsule, tampering, HMAC, legacy files
// ---------------------------------------------------------------------------------------------------------------

#[test]
fn recovery_file_of_another_capsule_is_rejected() {
    let d = TempDir::new("foreign");
    let path = d.path("c.recover");
    let a = small_capsule(1);
    let b = small_capsule(2); // different code
    three_saves(&path, &a, None);
    let mut target = b.clone();
    let e = load_checkpoint(&mut target, &path, &capsule_binding_id(&b), None).unwrap_err();
    assert_eq!(e, CheckpointError::WrongCapsule);
    assert_eq!(target.ram, b.ram);
    // Same code, different RAM size: also another capsule.
    let mut bigger = a.clone();
    bigger.ram = vec![0; 128];
    let bigger_id = capsule_binding_id(&bigger);
    let e = load_checkpoint(&mut bigger, &path, &bigger_id, None).unwrap_err();
    assert_eq!(e, CheckpointError::WrongCapsule);
    // The legacy API reports it too.
    let mut t2 = b.clone();
    assert!(load_recovery(&mut t2, path.to_str().unwrap())
        .unwrap_err()
        .contains("different capsule"));
}

/// Re-encodes a checkpoint after editing it, as an attacker who knows the format (but not the key) would.
fn forge(bytes: &[u8], edit: impl Fn(&mut CheckpointState)) -> Vec<u8> {
    let mut st = decode_checkpoint(bytes, None).unwrap();
    edit(&mut st);
    encode_checkpoint(&st, None)
}

#[test]
fn signed_capsule_rejects_tampered_or_unsigned_recovery() {
    let d = TempDir::new("hmac");
    let path = d.path("c.recover");
    let key = b"ghost-secret".to_vec();
    let mut c = small_capsule(1);
    sign_capsule(&mut c, &key).unwrap();
    three_saves(&path, &c, Some(key.clone()));
    assert_eq!(
        restore_ram8(&path, &c, Some(&key)),
        (Some((CheckpointSource::Primary, 3)), 0)
    );

    let good = std::fs::read(&path).unwrap();
    let (_, prev, _) = checkpoint_paths(&path);
    std::fs::remove_file(&prev).unwrap();
    let id = capsule_binding_id(&c);
    type Case<'a> = (&'a str, Vec<u8>, Option<&'a [u8]>);
    let cases: Vec<Case> = vec![
        (
            "RAM edited, checksum recomputed",
            forge(&good, |s| s.ram[8] = 200),
            Some(&key),
        ),
        ("pc edited, checksum recomputed", forge(&good, |s| s.pc = 0), Some(&key)),
        ("valid file, wrong key", good.clone(), Some(b"other key".as_slice())),
    ];
    for (what, bytes, k) in cases {
        std::fs::write(&path, &bytes).unwrap();
        let mut t = c.clone();
        let e = load_checkpoint(&mut t, &path, &id, k).unwrap_err();
        assert!(matches!(e, CheckpointError::Untrusted(_)), "{what}: {e:?}");
        assert!(e.blocks_fresh_start(), "{what}");
        assert_eq!(t.ram, c.ram, "{what}: capsule changed");
    }
    // Without a key only the checksum protects the file: the forged file would load. That is the documented limit.
    std::fs::write(&path, forge(&good, |s| s.ram[8] = 200)).unwrap();
    assert_eq!(restore_ram8(&path, &c, None).0, Some((CheckpointSource::Primary, 200)));
}

fn legacy_grcv(pc: u32, stack: &[i64], ram: &[u8]) -> Vec<u8> {
    let mut out = b"GRCV".to_vec();
    out.extend_from_slice(&pc.to_le_bytes());
    out.extend_from_slice(&(stack.len() as u32).to_le_bytes());
    for v in stack {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&(ram.len() as u32).to_le_bytes());
    out.extend_from_slice(ram);
    out
}

#[test]
fn legacy_grcv_files_still_load_without_a_key() {
    let d = TempDir::new("legacy");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    let mut ram = vec![0u8; 64];
    ram[8] = 7;
    std::fs::write(&path, legacy_grcv(6, &[5, -1], &ram)).unwrap();
    let mut t = c.clone();
    load_recovery(&mut t, path.to_str().unwrap()).unwrap();
    assert_eq!((t.pc, t.stack.clone(), t.ram[8]), (6, vec![5, -1], 7));
    assert_eq!(restore_ram8(&path, &c, None).0, Some((CheckpointSource::Legacy, 7)));

    // With a key a legacy file is not trusted (it has no MAC).
    let e = load_checkpoint(&mut t.clone(), &path, &capsule_binding_id(&c), Some(b"k")).unwrap_err();
    assert!(matches!(e, CheckpointError::Untrusted(_)));
    // Truncated, oversized RAM, pc past the code, trailing bytes: rejected without a panic.
    let full = legacy_grcv(6, &[5, -1], &ram);
    let mut bad: Vec<Vec<u8>> = (0..full.len()).map(|n| full[..n].to_vec()).collect();
    bad.push(legacy_grcv(6, &[], &[0u8; 65]));
    bad.push(legacy_grcv(10_000, &[], &ram));
    bad.push([full.clone(), vec![0]].concat());
    for b in bad {
        std::fs::write(&path, &b).unwrap();
        let mut t = c.clone();
        assert!(
            load_recovery(&mut t, path.to_str().unwrap()).is_err(),
            "accepted {} bytes",
            b.len()
        );
        assert_eq!(t.ram, c.ram);
    }
}

#[test]
fn save_recovery_writes_grc2_and_keeps_the_previous_snapshot() {
    let d = TempDir::new("legacyapi");
    let path = d.path("c.recover");
    let p = path.to_str().unwrap();
    let mut c = small_capsule(1);
    c.ram[8] = 1;
    save_recovery(&c, p).unwrap();
    c.ram[8] = 2;
    save_recovery(&c, p).unwrap();
    let newest = decode_checkpoint(&std::fs::read(&path).unwrap(), None).unwrap();
    assert_eq!((newest.seq, newest.ram[8]), (2, 2));
    let (_, prev, _) = checkpoint_paths(&path);
    let older = decode_checkpoint(&std::fs::read(prev).unwrap(), None).unwrap();
    assert_eq!((older.seq, older.ram[8]), (1, 1));
    let mut t = small_capsule(1);
    load_recovery(&mut t, p).unwrap();
    assert_eq!(t.ram[8], 2);
}

#[test]
fn checkpoint_keeps_pages_and_self_modified_code() {
    let d = TempDir::new("pages");
    let path = d.path("c.recover");
    let c = small_capsule(1);
    let mut s = c.clone();
    s.pages = vec![None, Some(vec![9u8; 4096])];
    s.code[1] = 3; // the program rewrote its own code
    s.stack = vec![i64::MIN, 0, i64::MAX];
    let mut ck = Checkpointer::new(&path, &c, None);
    ck.save(&s, true).unwrap();
    let mut t = c.clone();
    let r = load_checkpoint(&mut t, &path, &capsule_binding_id(&c), None).unwrap();
    assert!(r.restored.unwrap().halted);
    assert_eq!(
        (t.pages.clone(), t.code.clone(), t.stack.clone()),
        (s.pages, s.code, s.stack)
    );
}

// ---------------------------------------------------------------------------------------------------------------
// 4. Clock capsule with a fake clock
// ---------------------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct ClockState {
    last: i64,
    ticks: i64,
    skipped: i64,
    wakes: i64,
}

/// What the clock capsule must have stored after waking at each of `times` exactly once.
fn clock_model(times: &[i64]) -> ClockState {
    let mut s = ClockState::default();
    for &t in times {
        s.wakes += 1;
        if s.last == 0 || t < s.last {
            s.last = t;
            continue;
        }
        let mut due = (t - s.last) / PERIOD;
        s.last += due * PERIOD;
        if due > CAP {
            s.skipped += due - CAP;
            due = CAP;
        }
        s.ticks += due;
    }
    s
}

fn ram_i64(ram: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(ram[at..at + 8].try_into().unwrap())
}

fn stored_clock(ckpt: &Path) -> ClockState {
    let st = decode_checkpoint(&std::fs::read(ckpt).unwrap(), None).unwrap();
    ClockState {
        last: ram_i64(&st.ram, 0),
        ticks: ram_i64(&st.ram, 8),
        skipped: ram_i64(&st.ram, 16),
        wakes: ram_i64(&st.ram, 24),
    }
}

/// One power-on of the clock at fake time `now`: restore, run touches of `fuel` instructions until the capsule
/// yields. With `crash_after = Some(k)` the power dies after k saved touches, in the middle of touch k + 1: that
/// touch runs (RAM updated, ticks maybe counted) but its snapshot, and any SYS_CHECKPOINT inside it, never reaches
/// the disk. Returns whether the wake completed and what it printed.
fn clock_power_on(pristine: &Capsule, ckpt: &Path, now: i64, fuel: u32, crash_after: Option<usize>) -> (bool, String) {
    let mut c = pristine.clone();
    let mut ck = Checkpointer::new(ckpt, pristine, None);
    let report = ck.restore(&mut c).unwrap();
    assert!(report.rejected.is_empty(), "{:?}", report.rejected);
    let mut world = WorldHost::new();
    world.fake_time = Some(now);
    let mut host = DurableHost::new(world, ck);
    let mut touches = 0;
    loop {
        if crash_after == Some(touches) {
            let _ = killer_native::ghost_vm::run(&mut c, &mut host.inner, Some(fuel)).unwrap();
            let out = String::from_utf8_lossy(&host.inner.inner.output_buffer).into_owned();
            return (false, out); // `c` and `host` are dropped: the uncommitted touch is lost
        }
        let st = run_durable_touch(&mut c, &mut host, Some(fuel)).unwrap();
        touches += 1;
        match st {
            RunStatus::Yielded => {
                return (
                    true,
                    String::from_utf8_lossy(&host.inner.inner.output_buffer).into_owned(),
                );
            }
            RunStatus::FuelExhausted => {}
            other => panic!("clock capsule stopped: {other:?}"),
        }
    }
}

fn clock_times() -> Vec<i64> {
    let mut t = vec![T0, T0]; // 0 elapsed
    t.push(T0 + PERIOD - 1); // not yet one period
    t.push(T0 + PERIOD); // exactly one period
    t.push(T0 + 11 * PERIOD + 7); // 10 periods (+7 s of phase)
    t.push(T0 + 11 * PERIOD + 7 + 1_000_000); // ~11.5 days: capped
    t.push(T0 + 11 * PERIOD + 7 + 1_000_000 + 2 * PERIOD); // back to normal
    t
}

#[test]
fn clock_catches_up_missed_ticks_with_a_cap() {
    let d = TempDir::new("clock");
    let ckpt = d.path("clock.recover");
    let clock = assemble_capsule(CLOCK_SRC).unwrap();
    let times = clock_times();
    let mut outputs = Vec::new();
    for i in 0..times.len() {
        let (done, out) = clock_power_on(&clock, &ckpt, times[i], 100_000, None);
        assert!(done);
        assert_eq!(stored_clock(&ckpt), clock_model(&times[..=i]), "after wake {i}");
        outputs.push(out);
    }
    let fin = clock_model(&times);
    assert_eq!((fin.ticks, fin.skipped), (1 + 10 + CAP + 2, 1_000_000 / PERIOD - CAP));
    assert_eq!(outputs[0], "2025-12-06 05:46:40 ticks=0 (+0) skipped=0 wakes=1\n");
    assert_eq!(outputs[3], "2025-12-06 05:47:40 ticks=1 (+1) skipped=0 wakes=4\n");
    assert_eq!(outputs[4], "2025-12-06 05:57:47 ticks=11 (+10) skipped=0 wakes=5\n");
    assert!(
        outputs[5].ends_with(&format!(" ticks=111 (+100) skipped={} wakes=6\n", fin.skipped)),
        "{}",
        outputs[5]
    );
    // A clock that jumps backwards (RTC reset) re-anchors and counts nothing.
    let back = T0 - 3600;
    clock_power_on(&clock, &ckpt, back, 100_000, None);
    let s = stored_clock(&ckpt);
    assert_eq!((s.last, s.ticks), (back, fin.ticks));
}

#[test]
fn clock_never_double_counts_a_tick_after_a_crash() {
    let clock = assemble_capsule(CLOCK_SRC).unwrap();
    let times = clock_times();
    let mut rng = Rng(0xBB67_AE85_84CA_A73B);
    let mut crashes = 0;
    for round in 0..12 {
        let d = TempDir::new("clockcrash");
        let ckpt = d.path("clock.recover");
        let fuel = 3 + rng.below(40) as u32; // tiny touches: crashes land inside the tick loop and the printing
        let mut printed = 0;
        for i in 0..times.len() {
            // Up to three power cuts at random points of this wake, then a power-on that lasts.
            // (A power-on whose cut point comes after the yield simply completes the wake.)
            let mut done = false;
            for _ in 0..rng.below(4) {
                let k = rng.below(60) as usize;
                let (d, out) = clock_power_on(&clock, &ckpt, times[i], fuel, Some(k));
                printed += out.lines().count();
                if d {
                    done = true;
                    break;
                }
                crashes += 1;
            }
            if !done {
                let (d, out) = clock_power_on(&clock, &ckpt, times[i], fuel, None);
                assert!(d);
                printed += out.lines().count();
            }
            assert_eq!(
                stored_clock(&ckpt),
                clock_model(&times[..=i]),
                "round {round} fuel {fuel} wake {i}"
            );
        }
        // Stored state: exactly once. Printed lines (an outside effect): at least once per wake.
        assert!(printed >= times.len(), "round {round}: {printed} lines");
    }
    assert!(crashes > 20, "only {crashes} simulated crashes");
}

#[test]
fn clock_invariant_holds_when_reboots_take_time() {
    // The power comes back later than it went away: every power-on sees a later time, crashes anywhere.
    let clock = assemble_capsule(CLOCK_SRC).unwrap();
    let d = TempDir::new("clockdrift");
    let ckpt = d.path("clock.recover");
    let mut rng = Rng(7);
    let mut t = T0;
    assert!(clock_power_on(&clock, &ckpt, t, 11, None).0); // anchors the schedule at T0
    let mut completed = 1i64;
    for _ in 0..150 {
        t += rng.below(400) as i64 + if rng.below(20) == 0 { 50_000 } else { 0 };
        let crash = if rng.below(2) == 0 {
            Some(rng.below(30) as usize)
        } else {
            None
        };
        if clock_power_on(&clock, &ckpt, t, 11, crash).0 {
            completed += 1;
        }
    }
    // The first of these may only finish a wake that a crash interrupted (it keeps that wake's `now`);
    // the second is a whole wake at time t.
    for _ in 0..2 {
        assert!(clock_power_on(&clock, &ckpt, t, 11, None).0);
        completed += 1;
    }
    let s = stored_clock(&ckpt);
    assert_eq!(s.ticks + s.skipped, (s.last - T0) / PERIOD, "{s:?}");
    assert!(s.last <= t && t < s.last + PERIOD, "{s:?} t={t}");
    assert_eq!(s.wakes, completed, "every wake counted exactly once: {s:?}");
    assert!(s.ticks <= s.wakes * CAP, "{s:?}");
}

// ---------------------------------------------------------------------------------------------------------------
// 5. The CLI: `ghost_vm durable` with KILLER_GHOST_FAKE_TIME, signed capsules, foreign checkpoints
// ---------------------------------------------------------------------------------------------------------------

fn clock_line(stdout: &str) -> String {
    stdout
        .lines()
        .find(|l| l.contains(" ticks="))
        .unwrap_or_default()
        .to_string()
}

#[test]
fn cli_clock_resumes_across_process_restarts() {
    let d = TempDir::new("cliclock");
    let path = d.path("clock.ghst");
    write_capsule(&path, &assemble_capsule(CLOCK_SRC).unwrap());
    let p = path.to_str().unwrap();
    let year = 365 * 86_400;
    let steps = [
        (T0, "2025-12-06 05:46:40 ticks=0 (+0) skipped=0 wakes=1".to_string()),
        (T0, "2025-12-06 05:46:40 ticks=0 (+0) skipped=0 wakes=2".to_string()),
        (
            T0 + 60,
            "2025-12-06 05:47:40 ticks=1 (+1) skipped=0 wakes=3".to_string(),
        ),
        (
            T0 + 660,
            "2025-12-06 05:57:40 ticks=11 (+10) skipped=0 wakes=4".to_string(),
        ),
        (
            T0 + 660 + year,
            format!(
                "2026-12-06 05:57:40 ticks=111 (+100) skipped={} wakes=5",
                year / 60 - 100
            ),
        ),
    ];
    for (t, want) in steps {
        let (code, out, err) = run_to_end(&["durable", p, "--wakes", "1"], Some(t));
        assert_eq!(code, 0, "{err}");
        assert_eq!(clock_line(&out), want, "stderr: {err}");
    }
    // The capsule file itself is never rewritten by `durable`; all progress is in the checkpoint.
    assert_eq!(
        std::fs::read(&path).unwrap(),
        assemble_capsule(CLOCK_SRC).unwrap().encode().unwrap()
    );
    // Without the fake clock the real system time is used (any date after 2026 will do).
    let (code, out, err) = run_to_end(&["durable", p, "--wakes", "1"], None);
    assert_eq!(code, 0, "real clock run failed: {err}");
    assert!(clock_line(&out).starts_with("20"), "{out}");
    // A malformed fake time is an error, not a silent fallback to the real clock.
    let out = ghost_vm(&["durable", p, "--wakes", "1"], None)
        .env("KILLER_GHOST_FAKE_TIME", "yesterday")
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn cli_refuses_foreign_or_tampered_checkpoints() {
    let d = TempDir::new("clisec");
    let key_file = d.path("key");
    std::fs::write(&key_file, b"ghost-secret").unwrap();
    let kf = key_file.to_str().unwrap();
    let mut clock = assemble_capsule(CLOCK_SRC).unwrap();
    sign_capsule(&mut clock, b"ghost-secret").unwrap();
    let path = d.path("clock.ghst");
    write_capsule(&path, &clock);
    let p = path.to_str().unwrap();
    let args = ["durable", p, "--wakes", "1", "--require-sig", "--key-file", kf];
    let (code, _, err) = run_to_end(&args, Some(T0));
    assert_eq!(code, 0, "{err}");
    let (code, out, err) = run_to_end(&args, Some(T0 + 60));
    assert_eq!(code, 0, "{err}");
    assert!(clock_line(&out).contains("ticks=1 "), "{out}");

    // Someone edits the tick counter and recomputes the SHA-256 (no key): refused, exit code 3.
    let ckpt = d.path("clock.ghst.recover");
    let good = std::fs::read(&ckpt).unwrap();
    let (_, prev, _) = checkpoint_paths(&ckpt);
    let good_prev = std::fs::read(&prev).unwrap();
    std::fs::write(&ckpt, forge(&good, |s| s.ram[8] = 99)).unwrap();
    std::fs::write(&prev, forge(&good_prev, |s| s.ram[8] = 99)).unwrap();
    let (code, _, err) = run_to_end(&args, Some(T0 + 120));
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("refusing") && err.contains("HMAC"), "{err}");

    // A checkpoint of another capsule at this path: refused as well.
    let work = d.path("work.ghst");
    write_capsule(&work, &assemble_capsule(WORK_SRC).unwrap());
    let (code, _, err) = run_to_end(&["durable", work.to_str().unwrap(), "--quiet"], None);
    assert_eq!(code, 0, "{err}");
    std::fs::copy(d.path("work.ghst.recover"), &ckpt).unwrap();
    std::fs::remove_file(&prev).unwrap();
    let (code, _, err) = run_to_end(&["durable", p, "--wakes", "1"], Some(T0));
    assert_eq!(code, 3, "{err}");
    assert!(err.contains("different capsule"), "{err}");
    // --fresh starts over explicitly.
    let (code, out, err) = run_to_end(&["durable", p, "--wakes", "1", "--fresh"], Some(T0));
    assert_eq!(code, 0, "{err}");
    assert!(clock_line(&out).contains("wakes=1"), "{out}");
}
