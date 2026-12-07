"""Memoization curve: naive fib(n) for n = 30, 35, 40 in Killer (automatic memoization on, the default,
and off with KILLER_MEMO=0) and in CPython (naive, and with functools.lru_cache).

    python bench/memo_curve.py                 # 5 rounds (3 for the slow naive runs)
    python bench/memo_curve.py -n 9 30 35      # only some sizes
    KILLER_BIN=path/to/killer_super.exe python bench/memo_curve.py

The four variants of one size run in alternating order each round; the table shows the median process
cycles (QueryProcessCycleTime, start-up included) and wall seconds. Every variant must print the same
number. The Killer source is the same with and without the cache: only the environment differs.
"""

import argparse
import os
import statistics
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # no bench/__pycache__
sys.path.insert(0, HERE)
import run as R  # noqa: E402

KILLER = "fn fib(n) {\n  if n < 2 {\n    return n\n  }\n  return fib(n - 1) + fib(n - 2)\n}\nprintln(fib(%d))\n"
NAIVE = "def fib(n):\n    return n if n < 2 else fib(n - 1) + fib(n - 2)\nprint(fib(%d))\n"
LRU = ("import functools\n@functools.lru_cache(maxsize=None)\n"
       "def fib(n):\n    return n if n < 2 else fib(n - 1) + fib(n - 2)\nprint(fib(%d))\n")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("sizes", nargs="*", type=int, default=[30, 35, 40])
    ap.add_argument("-n", "--runs", type=int, default=5)
    ap.add_argument("--slow-runs", type=int, default=3, help="rounds for runs over 5 s (naive n >= 35)")
    ap.add_argument("--bin", default=os.environ.get("KILLER_BIN") or R.default_bin())
    args = ap.parse_args()
    tmp = tempfile.mkdtemp(prefix="killer_memo_curve_")
    rows = []
    for n in args.sizes:
        files = {}
        for name, text, ext in (("k", KILLER, "killer"), ("pn", NAIVE, "py"), ("pl", LRU, "py")):
            files[name] = os.path.join(tmp, "fib%d_%s.%s" % (n, name, ext))
            with open(files[name], "w") as f:
                f.write(text % n)
        variants = [
            ("Killer (memo, default)", [args.bin, files["k"], "--run"], {}),
            ("Killer KILLER_MEMO=0", [args.bin, files["k"], "--run"], {"KILLER_MEMO": "0"}),
            ("Python naive", [sys.executable, files["pn"]], {}),
            ("Python lru_cache", [sys.executable, files["pl"]], {}),
        ]
        res = {v[0]: [] for v in variants}
        outs = {}
        rounds = args.runs
        for r in range(rounds):  # variants slower than 5 s stop after --slow-runs rounds
            order = variants if r % 2 == 0 else list(reversed(variants))
            for label, cmd, env in order:
                done = res[label]
                slow = len(done) >= args.slow_runs and min(w for _, w in done) > 5
                if len(done) >= rounds or slow:
                    continue
                saved = dict(os.environ)
                os.environ.update(env)
                try:
                    dt, out, rc, err, cpu, cyc = R.run(cmd, tmp)
                finally:
                    os.environ.clear()
                    os.environ.update(saved)
                if rc != 0:
                    sys.exit("FAILED %s n=%d: %s" % (label, n, err[:200]))
                outs[label] = out
                res[label].append((cyc, dt))
        same = len(set(outs.values())) == 1
        for label, _, _ in variants:
            xs = res[label]
            cy = statistics.median([c for c, _ in xs if c is not None]) if xs else float("nan")
            wa = statistics.median([w for _, w in xs])
            rows.append((n, label, cy / 1e6, wa, len(xs), same))
    print("| n | variant | Mcyc (median) | wall s | rounds | same output |")
    print("|---|---------|--------------:|-------:|-------:|-------------|")
    for n, label, cy, wa, k, same in rows:
        print("| %d | %s | %.1f | %.3f | %d | %s |" % (n, label, cy, wa, k, "yes" if same else "NO"))


if __name__ == "__main__":
    main()
