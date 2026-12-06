"""Run each benchmark in Killer, Python, Ruby, Java and Rust; check the outputs agree; print median wall times.

    javac bench/xlang/java/Bench.java
    rustc -C opt-level=3 -o bench/xlang/rs/bench.exe bench/xlang/rs/main.rs
    python bench/xlang/run.py <release killer.exe> bench [N]

The Killer and Python programs are the ones in bench/ (fib is in this directory); the Ruby, Java and Rust
programs are line-by-line ports. Java and Rust use their idiomatic string builder for str_concat (a naive
`+` loop is quadratic there). Whole-process wall time (startup included for every language), median of N
runs, languages alternated, outputs compared after a warm-up run."""
import os, statistics, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
KILLER, BENCH = sys.argv[1], sys.argv[2]
N = int(sys.argv[3]) if len(sys.argv) > 3 else 5
NAMES = ["fib", "closures", "dict_ops", "obj_methods", "str_concat", "sorted_key", "word_freq", "nested_data", "list_comp"]
RUST = os.path.join(HERE, "rs", "bench.exe")


def src(name, ext):
    p = os.path.join(BENCH, name + ext)
    return p if os.path.exists(p) else os.path.join(HERE, name + ext)


def cmds(name):
    return {
        "Killer": [KILLER, "run", src(name, ".killer")],
        "Python": [sys.executable, src(name, ".py")],
        "Ruby": ["ruby", os.path.join(HERE, "rb", name + ".rb")],
        "Java": ["java", "-cp", os.path.join(HERE, "java"), "Bench", name],
        "Rust": [RUST, name],
    }


def norm(out):
    return [l.strip().replace(".0", "") if l.strip().endswith(".0") else l.strip() for l in out.strip().splitlines()]


langs = list(cmds("fib"))
table = {}
for name in NAMES:
    c = cmds(name)
    ref = None
    for lang in langs:  # warm-up + output check
        out = subprocess.run(c[lang], capture_output=True, text=True).stdout
        if ref is None:
            ref = norm(out)
        elif norm(out) != ref:
            print("MISMATCH", name, lang, norm(out), "vs", ref, flush=True)
    times = {l: [] for l in langs}
    for i in range(N):
        order = langs if i % 2 == 0 else langs[::-1]
        for lang in order:
            t = time.perf_counter()
            subprocess.run(c[lang], capture_output=True)
            times[lang].append(time.perf_counter() - t)
    table[name] = {l: statistics.median(times[l]) for l in langs}
    print(name, " ".join("%s=%.3f" % (l, table[name][l]) for l in langs), flush=True)

print()
print("| benchmark | " + " | ".join(langs) + " |")
print("|---|" + "---:|" * len(langs))
for name in NAMES:
    print("| %s | " % name + " | ".join("%.3f" % table[name][l] for l in langs) + " |")
print()
print("Geometric mean of time relative to Python (lower is faster):")
for l in langs:
    g = statistics.geometric_mean([table[n][l] / table[n]["Python"] for n in NAMES])
    print("  %-7s %.2f" % (l, g))
