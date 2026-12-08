"""vec_search cost per call, old binary vs new binary (#80), in CPU cycles of the child process.

    python bench/vec_search_bench.py --old OLD.exe --new NEW.exe [--rounds 9] [--data DIR] [CASES...]
    CASES: COUNTxDIM, default 10000x384 10000x1536 100000x384 100000x1536 (k = 10)

For every case a KVEC1 store file is written once (pseudo-random f32 in [-1, 1), deterministic),
then every round runs, for each binary in alternating order (old first on even rounds):
  * the script with R searches and the same script with 0 searches;
  * cycles per search = (cycles(R) - cycles(0)) / R  (process start, vec_load and the query
    build cancel out).
Cycles come from QueryProcessCycleTime (Windows only). Reports median and min per binary and the
spread of the rounds. Before timing, both binaries print the top-10 ids of one query; they must agree.
Extra environment for the new binary: --new-env KEY=VALUE (for example KILLER_NO_SIMD_SEARCH=1).
"""

import argparse
import ctypes
import os
import statistics
import struct
import subprocess
import sys
from ctypes import wintypes

_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.QueryProcessCycleTime.argtypes = [wintypes.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]


def cycles_of(cmd, env):
    p = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    out, err = p.communicate()
    if p.returncode != 0:
        sys.exit("failed: %s\n%s" % (cmd, err.decode(errors="replace")))
    n = ctypes.c_ulonglong()
    _k32.QueryProcessCycleTime(wintypes.HANDLE(int(p._handle)), ctypes.byref(n))
    return n.value, out.decode(errors="replace")


def make_store(path, count, dim):
    """KVEC1 file: ids "v<i>", metadata null, rows cut from one block of LCG floats."""
    if os.path.exists(path):
        return
    block_len = 1 << 20
    x = 12345
    block = []
    for _ in range(block_len):
        x = (x * 6364136223846793005 + 1442695040888963407) & ((1 << 64) - 1)
        block.append(((x >> 40) / float(1 << 24)) * 2.0 - 1.0)
    raw = struct.pack("<%df" % block_len, *block)
    with open(path + ".part", "wb") as f:
        f.write(b"KVEC1\n" + struct.pack("<IQ", dim, count))
        for i in range(count):
            vid = ("v%d" % i).encode()
            f.write(struct.pack("<I", len(vid)) + vid + struct.pack("<I", 4) + b"null")
            off = (i * 7919) % (block_len - dim)
            f.write(raw[off * 4:(off + dim) * 4])
    os.replace(path + ".part", path)


SCRIPT = """st = vec_load("%(path)s")
q = []
for j in range(%(dim)d) {
  push(q, ((j * 7) %% 19) - 9 + 0.25)
}
s = 0
for r in range(%(reps)d) {
  h = vec_search(st, q, 10)
  s = s + len(h)
}
if %(show)d == 1 {
  h = vec_search(st, q, 10)
  for x in h {
    println(x["id"])
  }
}
println(s)
"""


def write_script(d, path, dim, reps, show):
    name = os.path.join(d, "vs_%d_%d_%d_%d.killer" % (dim, reps, show, abs(hash(path)) % 10000))
    with open(name, "w") as f:
        f.write(SCRIPT % {"path": path.replace("\\", "/"), "dim": dim, "reps": reps, "show": show})
    return name


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--old", required=True)
    ap.add_argument("--new", required=True)
    ap.add_argument("--rounds", type=int, default=9)
    ap.add_argument("--data", default=os.path.join(os.environ.get("TEMP", "."), "killer_vec80"))
    ap.add_argument("--new-env", action="append", default=[])
    ap.add_argument("cases", nargs="*", default=["10000x384", "10000x1536", "100000x384", "100000x1536"])
    a = ap.parse_args()
    os.makedirs(a.data, exist_ok=True)
    env_old = dict(os.environ)
    env_new = dict(os.environ)
    for kv in a.new_env:
        k, v = kv.split("=", 1)
        env_new[k] = v
    bins = [("old", a.old, env_old), ("new", a.new, env_new)]
    for case in a.cases:
        count, dim = (int(t) for t in case.split("x"))
        path = os.path.join(a.data, "s_%d_%d.kvec" % (count, dim))
        make_store(path, count, dim)
        # about 2 G old-binary cycles of searching per run
        reps = max(3, int(2.0e9 / (count * dim * 12)))
        show = write_script(a.data, path, dim, 0, 1)
        ids = {name: cycles_of([b, show, "--run"], env)[1] for name, b, env in bins}
        same = ids["old"] == ids["new"]
        full = write_script(a.data, path, dim, reps, 0)
        empty = write_script(a.data, path, dim, 0, 0)
        per = {"old": [], "new": []}
        for r in range(a.rounds):
            order = bins if r % 2 == 0 else bins[::-1]
            for name, b, env in order:
                c_full = cycles_of([b, full, "--run"], env)[0]
                c_empty = cycles_of([b, empty, "--run"], env)[0]
                per[name].append((c_full - c_empty) / reps)
        o, n = per["old"], per["new"]
        mo, mn = statistics.median(o), statistics.median(n)
        print("%-12s k=10 reps=%d ids_equal=%s  Mcyc/search old med %.2f min %.2f (spread %.0f%%) | "
              "new med %.2f min %.2f (spread %.0f%%) | old/new med %.2fx min %.2fx"
              % (case, reps, same, mo / 1e6, min(o) / 1e6, 100 * (max(o) - min(o)) / mo,
                 mn / 1e6, min(n) / 1e6, 100 * (max(n) - min(n)) / mn, mo / mn, min(o) / min(n)))
        sys.stdout.flush()
        if not same:
            print("  top-10 ids differ:\n  old %r\n  new %r" % (ids["old"].split(), ids["new"].split()))


if __name__ == "__main__":
    main()
