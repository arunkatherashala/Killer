"""Speed ladder experiment driver (bench/RESULTS.md, "Speed ladder experiment").

    python bench/ladder_bench.py                         # 9 rounds, every variant, table on stdout
    python bench/ladder_bench.py -n 11 --raw out.json    # more rounds, plus every measurement
    python bench/ladder_bench.py -n 1 --only S0 S4       # quick check of some variants
    KILLER_BIN=path/to/killer_super.exe python bench/ladder_bench.py
    python bench/ladder_bench.py --program bench/ladder_vec.killer   # the run-2 variant program

Runs bench/ladder.killer in cumulative steps S0..S4 (each adds one lever) and with each lever alone on
top of S0. Levers are environment switches, except parallel_map, which is the one source line marked
"LEVER: parallel_map" (the driver writes a copy with map -> parallel_map to the temp directory).
One untimed warm-up per variant, then N rounds; each round runs every variant once, forward on even
rounds and reversed on odd rounds. Every run's stdout must equal S0's. Measurement: run() of
bench/run.py (wall, CPU and QueryProcessCycleTime cycles of the child).
"""

import argparse
import json
import os
import statistics
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import run as runpy  # noqa: E402  (bench/run.py)

# every optimization switch of docs/OPERATIONS.md: the twelve of dd63f62 (run 1), plus, since run 2,
# KILLER_NO_LEAF_CALLS (#94b) and KILLER_NO_JIT (both JIT tiers, #96)
COMPILER_OFF = ["KILLER_NO_FUSION", "KILLER_NO_PARAM_SLOTS", "KILLER_NO_RO_CAPTURES", "KILLER_NO_CAP_SLOTS",
                "KILLER_NO_IC", "KILLER_NO_LOOP_SLOTS", "KILLER_NO_A3", "KILLER_NO_JIT_HOT",
                "KILLER_NO_FIELD_FLAGS", "KILLER_NO_GC_PACE", "KILLER_NO_FAST_EXIT", "KILLER_NO_FIELD_SIZING",
                "KILLER_NO_LEAF_CALLS", "KILLER_NO_JIT"]
JIT_OFF = "KILLER_NO_JIT"
MEMO_OFF = {"KILLER_MEMO": "0"}
SIMD_OFF = {"KILLER_NO_SIMD_SEARCH": "1"}
ALL_VARS = COMPILER_OFF + ["KILLER_MEMO", "KILLER_NO_SIMD_SEARCH", "KILLER_AI_CACHE", "KILLER_THREADS"]


def variant(fast, memo, par, simd, jit=None):
    env = {"KILLER_AI_CACHE": "0"}
    if not fast:
        env.update({k: "1" for k in COMPILER_OFF})
        if jit:
            del env[JIT_OFF]
    if not memo:
        env.update(MEMO_OFF)
    if not simd:
        env.update(SIMD_OFF)
    return env, par


VARIANTS = [
    # name, description, (fast, memo, parallel_map, simd[, JIT on in an otherwise "off" engine]), previous step
    ("S0", "every switch off", (0, 0, 0, 0), None),
    ("S1", "+ fast engine (JIT, IC, slots, A3, ...)", (1, 0, 0, 0), "S0"),
    ("S2", "+ memo", (1, 1, 0, 0), "S1"),
    ("S3", "+ parallel_map", (1, 1, 1, 0), "S2"),
    ("S4", "+ SIMD vec_search", (1, 1, 1, 1), "S3"),
    ("L_jit", "S0 + JIT alone", (0, 0, 0, 0, 1), "S0"),
    ("L_memo", "S0 + memo alone", (0, 1, 0, 0), "S0"),
    ("L_par", "S0 + parallel_map alone", (0, 0, 1, 0), "S0"),
    ("L_simd", "S0 + SIMD alone", (0, 0, 0, 1), "S0"),
]


def verdict(r):
    if r is None:
        return "-"
    return "pass" if r >= 5 else ("partial" if r >= 2 else "fail")


def spread(xs):
    return (max(xs) - min(xs)) / statistics.median(xs)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-n", "--rounds", type=int, default=9)
    ap.add_argument("--warmup", type=int, default=1)
    ap.add_argument("--bin", default=os.environ.get("KILLER_BIN") or runpy.default_bin())
    ap.add_argument("--only", nargs="*", help="only these variants")
    ap.add_argument("--raw", help="write every measurement to this JSON file")
    ap.add_argument("--timeout", type=float, default=3600,
                    help="seconds before a run is killed (run 2: S0 with KILLER_NO_JIT=1 takes minutes)")
    ap.add_argument("--program", default=os.path.join(HERE, "ladder.killer"),
                    help="the program to run (default bench/ladder.killer)")
    a = ap.parse_args()

    src = os.path.abspath(a.program)
    text = open(src, encoding="utf-8").read()
    marker = "scored = map(items, work) // LEVER: parallel_map"
    if text.count(marker) != 1:
        sys.exit("%s: the LEVER line is missing or not unique" % src)
    par_src = os.path.join(tempfile.gettempdir(), "killer_ladder_par_%d.killer" % os.getpid())
    with open(par_src, "w", encoding="utf-8", newline="\n") as f:
        f.write(text.replace(marker, "scored = parallel_map(work, items) // LEVER: parallel_map"))

    base = {k: v for k, v in os.environ.items() if k not in ALL_VARS}
    vs = [v for v in VARIANTS if not a.only or v[0] in a.only]
    cmds = {}
    for name, _, flags, _ in vs:
        extra, par = variant(*flags)
        cmds[name] = ([a.bin, par_src if par else src, "--run"], extra)

    ref = None
    data = {name: {"wall": [], "cpu": [], "cycles": []} for name, *_ in vs}
    saved_env = dict(os.environ)

    def one(name):
        nonlocal ref
        cmd, extra = cmds[name]
        os.environ.clear()
        os.environ.update(base)
        os.environ.update(extra)
        try:
            dt, out, rc, err, cpu, cyc = runpy.run(cmd, HERE, timeout=a.timeout)
        finally:
            os.environ.clear()
            os.environ.update(saved_env)
        if rc != 0 or "ERROR" in err:
            sys.exit("%s failed (rc %d): %s" % (name, rc, err.strip()[:300]))
        if ref is None:
            ref = out
        elif out != ref:
            sys.exit("%s printed different output:\n%s\n--- expected ---\n%s" % (name, out, ref))
        return dt, cpu, cyc

    try:
        for _ in range(a.warmup):
            for name, *_ in vs:
                one(name)
        for i in range(a.rounds):
            order = vs if i % 2 == 0 else list(reversed(vs))
            for name, *_ in order:
                dt, cpu, cyc = one(name)
                data[name]["wall"].append(dt)
                data[name]["cpu"].append(cpu)
                data[name]["cycles"].append(cyc)
                print("  round %d %-7s %7.0f Mcyc %6.2f s" % (i, name, cyc / 1e6, dt), file=sys.stderr, flush=True)
    finally:
        os.remove(par_src)
    report(vs, data, ref, a)


def report(vs, data, ref, a):
    print("bin: %s, program: %s, logical CPUs: %d, rounds: %d, warm-up: %d" % (
        a.bin, a.program, os.cpu_count(), a.rounds, a.warmup))
    print("output (identical in every run):")
    for line in ref.splitlines():
        print("    " + line)
    print()
    print("| Variant | What | cycles median (Mcyc) | min | spread | wall median (s) | min | spread |")
    print("|---------|------|---------------------:|----:|-------:|----------------:|----:|-------:|")
    med = {}
    for name, desc, _, _ in vs:
        c, w = data[name]["cycles"], data[name]["wall"]
        med[name] = (statistics.median(c), min(c), statistics.median(w), min(w))
        print("| %s | %s | %.0f | %.0f | %.0f%% | %.2f | %.2f | %.0f%% |" % (
            name, desc, med[name][0] / 1e6, med[name][1] / 1e6, 100 * spread(c),
            med[name][2], med[name][3], 100 * spread(w)))
    print()
    print("| Step | vs | cycles ratio (median) | verdict | (min) | wall ratio (median) | verdict | (min) |")
    print("|------|----|----------------------:|---------|------:|--------------------:|---------|------:|")
    for name, _, _, prev in vs:
        if prev is None or prev not in med:
            continue
        p, t = med[prev], med[name]
        rc, rw = p[0] / t[0], p[2] / t[2]
        print("| %s | %s | %.2f | %s | %.2f | %.2f | %s | %.2f |" % (
            name, prev, rc, verdict(rc), p[1] / t[1], rw, verdict(rw), p[3] / t[3]))
    if "S0" in med and "S4" in med:
        p, t = med["S0"], med["S4"]
        print()
        print("cumulative S0 -> S4: cycles %.2fx (min %.2fx), wall %.2fx (min %.2fx)" % (
            p[0] / t[0], p[1] / t[1], p[2] / t[2], p[3] / t[3]))
    if a.raw:
        with open(a.raw, "w") as f:
            json.dump({"bin": a.bin, "cpus": os.cpu_count(), "rounds": a.rounds, "output": ref,
                       "variants": data}, f, indent=1)


if __name__ == "__main__":
    main()
