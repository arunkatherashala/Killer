# Ghost capsules that survive power loss

A Ghost VM capsule (`.ghst`) is bytecode, a linear RAM, a stack and a program counter. It runs in bounded
"touches" (at most `fuel` instructions each), and between touches its whole state can be written to disk. This page
covers the crash-safe checkpoint format, what survives a power cut, the clock demo and what is not built.

Code: `src/ghost_checkpoint.rs` (module `ghost_vm::checkpoint`), `src/ghost_vm.rs`, `src/ghost_world.rs`,
`src/bin/ghost_vm.rs`. Tests: `tests/ghost_power_loss.rs`.

## The honest part: who keeps the time

Software cannot keep time while the CPU has no power. A real device that "keeps the clock running" on very little
power does it with a real-time-clock (RTC) chip that has its own coin cell or supercapacitor; the main processor
reads that chip when it wakes up. A PC does the same with the battery-backed CMOS clock.

What a capsule can do, and what is shown here on a PC (no extra hardware):

* survive the power going away at **any instant**, including in the middle of writing its checkpoint;
* resume exactly where it stopped (same pc, stack, RAM) on the next power-on;
* read the current time on wake (`SYS_TIME_NOW`) and **catch up** the periodic work it missed, with a cap so a long
  outage cannot turn into an endless loop.

This is intermittent computing: progress is made in small steps, each step is committed, and the clock comes from
outside.

## What survives a power cut

| State | Survives? | Notes |
|---|---|---|
| pc, stack, RAM, extended pages, (self-modified) code | yes | in every snapshot |
| Work done since the last snapshot | no | redone from the last snapshot on the next start (at most one touch) |
| Output already printed, files already appended, HTTP calls made | not rolled back | may happen again after a crash, see below |
| Host-side state: spawned child capsules, RNG seed, open input | no | `durable` does not checkpoint the host |
| The time | not by software | comes from the OS clock / RTC on wake |

## `ghost_vm durable`

```text
ghost_vm assemble examples/clock_capsule.ghost clock.ghst
ghost_vm durable clock.ghst --wake-ms 1000
```

`durable <file>` only reads the capsule file. Progress goes to `<file>.recover` (override with `--checkpoint PATH`).
On start it restores the newest good snapshot; then it runs touches of `--fuel N` instructions (default: the
capsule's `.fuel`) through `WorldHost` (time, plus files / HTTP / env when `--allow-*` is given) and writes a snapshot
after **every** touch and on every `SYS_CHECKPOINT` (syscall 2). `SYS_YIELD` (syscall 8) ends a "wake": the host
sleeps `--wake-ms` and wakes the capsule again; `--wakes N` exits after N wakes. On `halt` it writes a final snapshot
flagged *halted* and prints `result: halted seq=… stack=[…] ram_sha256=…`; starting it again just prints that line.
`--fresh` ignores existing checkpoints and starts over.

Exit code 3 means "refusing to resume": the checkpoint belongs to another capsule, failed its HMAC, or could not be
read. Nothing is overwritten in that case; inspect it, delete it, or pass `--fresh`.

`ghost_vm run` (one touch, state saved back into the `.ghst` file) now also replaces the capsule file atomically, and
`recover` reads the new format and the old one.

## Checkpoint format (`GRC2`)

All integers little-endian.

| Field | Size | |
|---|---|---|
| magic `GRC2` | 4 | |
| version | 2 | 2 |
| flags | 2 | bit 0 halted, bit 1 HMAC trailer present; other bits must be 0 |
| seq | 8 | snapshot number, +1 per save |
| capsule id | 32 | SHA-256 over a domain tag, GHST format version, VM revision, capabilities, RAM size, code length and code |
| pc, stack | 4 + 4 + 8n | at most 4096 entries |
| RAM | 4 + n | must equal the capsule's RAM size |
| code | 4 + n | the current code (a self-modifying capsule resumes with its modified code) |
| pages | 2 + n × (1 + 4096) | allocated extended pages |
| SHA-256 | 32 | over everything above |
| HMAC-SHA256 | 32 | over everything above, only with flag bit 1 |

Decoding is strict: unknown version or flags, any length running past the end, trailing bytes, pc past the code, or a
wrong checksum reject the file. A rejected file never changes the capsule.

## Write protocol and guarantees

Three names per checkpoint: `<p>` (newest), `<p>.prev` (the one before it), `<p>.tmp` (a write in progress, never
read). A save:

1. writes the snapshot to `<p>.tmp`, flushes and calls `sync_all` (the bytes are on the disk, not in a cache);
2. renames `<p>` to `<p>.prev` (skipped when `<p>` is known to be bad, so a good `.prev` is not replaced by it);
3. renames `<p>.tmp` to `<p>`; on Unix the directory is then synced so the renames are durable too.

A crash before step 2 leaves `<p>` as it was; between 2 and 3, `<p>` is missing and `<p>.prev` is the newest; after 3
both are good. A torn temp file is ignored. Restore takes `<p>` if it passes every check, else `<p>.prev`, else starts
fresh when the only problems were torn or corrupt files. Every snapshot is taken at an instruction boundary, so any
older snapshot is also a consistent state: falling back to `.prev` repeats some work but never mixes two states.

Renames are atomic on POSIX file systems; on Windows `std::fs::rename` uses `MoveFileExW` with replace, which NTFS
performs as one journaled operation on the same volume. The random-kill test runs on Windows.

## Ticks: exactly-once in state, at-least-once outside

The clock capsule keeps `last` (the last tick boundary), `ticks`, `skipped` and `wakes` in RAM. Each wake does:
read now → compute `due = (now - last) / PERIOD` → advance `last` by `due × PERIOD` → cap `due` at `CAP` and add the
rest to `skipped` → run `due` ticks → print → `SYS_CHECKPOINT` → `SYS_YIELD`.

There is no window between "tick done" and "tick recorded" in which a crash could double-count, because a tick is
only ever recorded together with everything else: the counters and the schedule live in the same RAM and reach the
disk in one atomic snapshot. If the power dies after the capsule counted a tick but before the snapshot that contains
it is on disk, the restart resumes from the earlier snapshot, where that tick was not counted yet and `last` was not
advanced yet, and counts it again exactly once. A snapshot taken in the middle of a wake also holds the `now` that
wake read, so the resumed wake finishes with the same time.

So the guarantee is **exactly-once for capsule state** (tick count, schedule, wake count) and **at-least-once for side
effects outside the capsule**: a line printed or a file appended after the last snapshot may be printed or appended
again after a crash. A capsule that needs an outside effect exactly once must make it idempotent (for example write
the tick number with the data, and let the reader drop duplicates).

If the clock goes backwards (RTC reset), the capsule re-anchors at the new time and counts nothing for that wake.

## Threat model

* **Torn writes and bit rot**: caught by the SHA-256; the file is skipped and the previous snapshot used.
* **A checkpoint of a different program at this path**: caught by the capsule id; `durable` refuses (exit 3).
* **Deliberate edits**: whoever can write the checkpoint can change RAM, stack, pc and code, i.e. make the capsule do
  anything its capabilities allow. Without a key the SHA-256 is no protection (it can be recomputed). With a key
  (`--key-file` or `GHOST_VM_SECRET`, always with `--require-sig`) every snapshot gets an HMAC-SHA256 with the same
  key that signs the capsule, and a snapshot without a valid HMAC, or an old `GRCV` file, is refused. A signed
  capsule therefore cannot be bypassed through its recovery file.
* **Not covered**: rollback. Someone who can delete files can remove the newest snapshot and make the capsule resume
  from `.prev` or from the start; preventing that needs a trusted monotonic counter (hardware). Reading the file
  (confidentiality) is not prevented either; RAM is stored in plain form.

## The fake clock (tests only)

`KILLER_GHOST_FAKE_TIME=<unix seconds>` makes `SYS_TIME_NOW` return that value in `ghost_vm durable` and
`ghost_vm world`; a value that is not an integer is an error. In the library it is `WorldHost::fake_time`. It exists
so tests can move time by 0, 1, 10 periods or a year between restarts. Real runs leave it unset and use the system
clock.

```text
KILLER_GHOST_FAKE_TIME=1765000000 ghost_vm durable clock.ghst --wakes 1   # 2025-12-06 05:46:40 ticks=0 …
KILLER_GHOST_FAKE_TIME=1765000660 ghost_vm durable clock.ghst --wakes 1   # 2025-12-06 05:57:40 ticks=11 (+11) …
```

## Old recovery files

The previous layout (`GRCV`: pc, stack, RAM, no checksum, no binding) is still read by `recover`, `durable` and
`load_recovery` when no key is configured, with strict length checks and the RAM size compared against the capsule.
With a key it is refused. New files are always `GRC2`.

## Not built

* A `no_std` port of the VM for a microcontroller, and real hardware tests (RTC, brown-out, flash wear). Everything
  here is proven on a PC with process kills and simulated torn writes.
* Wear levelling: every touch rewrites the whole snapshot; on flash you would checkpoint less often.
* Checkpointing of host-side state (child capsules, RNG seed).
