"""Killer-vs-Python benchmark runner for non-numeric (non-JIT) workloads.

    python bench/run.py                 # all benchmarks, 5 runs each, median wall time
    python bench/run.py -n 3 str_ dict  # only benchmarks whose name contains str_ or dict
    python bench/run.py -n 9 --warmup 1 --alternate   # the Phase 0 baseline method (phase0_baseline.md)
    python bench/run.py -n 9 --warmup 1 --alternate --raw out.json   # plus every single measurement
    KILLER_BIN=path/to/killer_super.exe python bench/run.py

For every NAME there is bench/NAME.killer and bench/NAME.py. Both must print identical stdout,
otherwise the row is flagged MISMATCH. Wall time includes process start-up for both sides.

Also measured per run: CPU time of the child (user + system) and, on Windows, its CPU cycles
(QueryProcessCycleTime). On a busy machine process launch can cost far more wall time than CPU
(#87: 0.1-1.4 s wall for ~0.05 s CPU), so compare the CPU / cycle ratios when wall times are noisy.
Windows CPU time moves in 15.6 ms steps; the cycle count is the fine-grained one.
"""

import argparse
import os
import statistics
import subprocess
import sys
import time

if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    _k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    _k32.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
    _k32.QueryProcessCycleTime.argtypes = [wintypes.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]

    def _child_usage(proc):
        """(cpu seconds, cycles) of an exited child; its handle stays open until the Popen is dropped."""
        h = wintypes.HANDLE(int(proc._handle))
        c, e, k, u = (wintypes.FILETIME() for _ in range(4))
        cpu = cycles = None
        if _k32.GetProcessTimes(h, ctypes.byref(c), ctypes.byref(e), ctypes.byref(k), ctypes.byref(u)):
            ft = lambda f: (f.dwHighDateTime << 32 | f.dwLowDateTime) / 1e7
            cpu = ft(k) + ft(u)
        n = ctypes.c_ulonglong()
        if _k32.QueryProcessCycleTime(h, ctypes.byref(n)):
            cycles = n.value
        return cpu, cycles

else:
    import resource

    def _children_cpu():
        r = resource.getrusage(resource.RUSAGE_CHILDREN)
        return r.ru_utime + r.ru_stime

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)


def default_bin():
    for name in ("killer_super.exe", "killer_super"):
        p = os.path.join(CRATE, "target", "release", name)
        if os.path.exists(p):
            return p
    return "killer_super"


def run(cmd, cwd, timeout=300):
    """(wall s, stdout, returncode, stderr, cpu s or None, cycles or None); the child is killed after `timeout` s"""
    env = dict(os.environ, PYTHONIOENCODING="utf-8")  # CPython's stdout must not use the Windows code page
    before = None if os.name == "nt" else _children_cpu()
    t = time.perf_counter()
    proc = subprocess.Popen(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env)
    try:
        so, se = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        so, se = proc.communicate()
    dt = time.perf_counter() - t
    if os.name == "nt":
        cpu, cycles = _child_usage(proc)
    else:
        cpu, cycles = _children_cpu() - before, None
    out = so.decode("utf-8", "replace").replace("\r\n", "\n").strip()
    return dt, out, proc.returncode, se.decode("utf-8", "replace"), cpu, cycles


def _median(xs):
    xs = [x for x in xs if x is not None]
    return statistics.median(xs) if xs else None


def _ratio(a, b):
    return a / b if a is not None and b else None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("filters", nargs="*")
    ap.add_argument("-n", "--runs", type=int, default=5)
    ap.add_argument("--bin", default=os.environ.get("KILLER_BIN") or default_bin())
    ap.add_argument("--warmup", type=int, default=0, help="untimed runs of each side before timing")
    ap.add_argument("--alternate", action="store_true", help="run Python first on every other round")
    ap.add_argument("--raw", help="also write every measurement (per run: wall, CPU, cycles) to this JSON file")
    args = ap.parse_args()

    names = sorted(f[:-7] for f in os.listdir(HERE) if f.endswith(".killer"))
    # only Killer/Python pairs (ai_cache_rag.killer is driven by mock_embed_server.py instead)
    names = [n for n in names if os.path.exists(os.path.join(HERE, n + ".py"))]
    if args.filters:
        names = [n for n in names if any(f in n for f in args.filters)]

    rows = []
    raw = {}
    for name in names:
        kfile = os.path.join(HERE, name + ".killer")
        pfile = os.path.join(HERE, name + ".py")
        kt, pt = [], []
        kc, pc, ky, py = [], [], [], []
        kout = pout = None
        status = "ok"
        for _ in range(args.warmup):
            run([args.bin, kfile, "--run"], HERE)
            run([sys.executable, pfile], HERE)
        for i in range(args.runs):
            sides = ["k", "p"]
            if args.alternate and i % 2 == 1:
                sides.reverse()
            for side in sides:
                if side == "k":
                    dt, out, rc, err, cpu, cyc = run([args.bin, kfile, "--run"], HERE)
                    if rc != 0 or "ERROR" in err:
                        status = "KILLER-FAIL: " + (err.strip().splitlines() or ["rc=%d" % rc])[0][:70]
                    kt.append(dt)
                    kc.append(cpu)
                    ky.append(cyc)
                    kout = out
                else:
                    dt, out, rc, err, cpu, cyc = run([sys.executable, pfile], HERE)
                    if rc != 0:
                        status = "PY-FAIL"
                    pt.append(dt)
                    pc.append(cpu)
                    py.append(cyc)
                    pout = out
        if status == "ok" and kout != pout:
            status = "MISMATCH"
        km, pm = statistics.median(kt), statistics.median(pt)
        cpu_r = _ratio(_median(kc), _median(pc))
        cyc_r = _ratio(_median(ky), _median(py))
        rows.append((name, km, pm, km / pm, status, cpu_r, cyc_r))
        raw[name] = {"status": status, "killer": {"wall": kt, "cpu": kc, "cycles": ky},
                     "python": {"wall": pt, "cpu": pc, "cycles": py}}
        print("  done %-18s killer %.3fs python %.3fs %s" % (name, km, pm, status), file=sys.stderr)

    fmt = lambda r: "%.2f" % r if r is not None else "-"
    print()
    print("| Benchmark | Killer (s) | Python (s) | Killer/Python wall | CPU | cycles | Verdict |")
    print("|-----------|-----------:|-----------:|-------------------:|----:|-------:|---------|")
    for name, km, pm, ratio, status, cpu_r, cyc_r in sorted(rows, key=lambda r: -r[3]):
        if status != "ok":
            verdict = status
        elif ratio < 0.95:
            verdict = "Killer %.1fx faster" % (1 / ratio)
        elif ratio > 1.05:
            verdict = "Killer %.1fx slower" % ratio
        else:
            verdict = "level"
        print("| %s | %.3f | %.3f | %.2f | %s | %s | %s |" % (name, km, pm, ratio, fmt(cpu_r), fmt(cyc_r), verdict))
    print()
    for label, idx in (("wall", 3), ("CPU", 5), ("cycles", 6)):
        vals = [r[idx] for r in rows if r[idx]]
        if vals and len(vals) == len(rows):
            print("Geometric mean Killer/Python (%s): %.2f" % (label, statistics.geometric_mean(vals)))
    print("(lower is better; >1 means Killer slower; the verdict uses wall time)")
    if args.raw:
        import json

        with open(args.raw, "w") as f:
            json.dump({"bin": args.bin, "runs": args.runs, "benchmarks": raw}, f, indent=1)
    return 1 if any(r[4] != "ok" for r in rows) else 0


if __name__ == "__main__":
    sys.exit(main())
