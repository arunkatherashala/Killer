"""Cold vs warm runs of the RAG demo: examples/rag_demo.killer against its Python twin bench/rag_demo.py.

    python bench/rag_demo_bench.py                       # 9 rounds, 20 ms server latency
    python bench/rag_demo_bench.py -n 5 --latency-ms 50
    KILLER_BIN=path/to/killer_super.exe python bench/rag_demo_bench.py

Starts the mock OpenAI-compatible server of bench/mock_embed_server.py (embeddings + stub chat answer)
on 127.0.0.1. Every round runs each side twice with a fresh temporary cache directory: "cold" (empty
cache: one batch request for the chunks, then one embedding and one completion request per question)
and "warm" (same corpus and questions: everything comes from the disk cache, no request). Rounds
alternate which side goes first. Both sides must print the same thing.

Reported per run, median over the rounds:
- wall seconds;
- cycles of the main process (QueryProcessCycleTime, Windows);
- CPU seconds of the whole process tree (a Windows job object, so the curl processes Killer starts for
  HTTP are counted; Python's urllib runs in-process). Windows CPU time moves in 15.6 ms steps.
"""

import argparse
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
sys.dont_write_bytecode = True  # no bench/__pycache__
sys.path.insert(0, HERE)
import mock_embed_server as mock  # noqa: E402

QUESTIONS = "|".join([
    "How do I reset my password?",
    "When does express delivery arrive?",
    "How many API requests can I send per minute?",
    "How do I return an item?",
    "What does the Team plan include?",
])

if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateJobObjectW.restype = wintypes.HANDLE
    k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    k32.QueryInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                              wintypes.DWORD, ctypes.c_void_p]
    k32.QueryProcessCycleTime.argtypes = [wintypes.HANDLE, ctypes.POINTER(ctypes.c_ulonglong)]
    k32.CloseHandle.argtypes = [wintypes.HANDLE]

    class Accounting(ctypes.Structure):
        _fields_ = [("TotalUserTime", ctypes.c_longlong), ("TotalKernelTime", ctypes.c_longlong),
                    ("ThisPeriodTotalUserTime", ctypes.c_longlong),
                    ("ThisPeriodTotalKernelTime", ctypes.c_longlong),
                    ("TotalPageFaultCount", wintypes.DWORD), ("TotalProcesses", wintypes.DWORD),
                    ("ActiveProcesses", wintypes.DWORD), ("TotalTerminatedProcesses", wintypes.DWORD)]


def default_bin():
    for name in ("killer_super.exe", "killer_super"):
        p = os.path.join(CRATE, "target", "release", name)
        if os.path.exists(p):
            return p
    return "killer_super"


def run(cmd, env):
    """(wall s, stdout, cycles of the main process, CPU s of the process tree, processes)"""
    job = k32.CreateJobObjectW(None, None) if os.name == "nt" else None
    t = time.perf_counter()
    proc = subprocess.Popen(cmd, cwd=CRATE, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if job:
        k32.AssignProcessToJobObject(job, int(proc._handle))
    out, err = proc.communicate(timeout=300)
    wall = time.perf_counter() - t
    cycles = tree_cpu = nproc = None
    if job:
        n = ctypes.c_ulonglong()
        if k32.QueryProcessCycleTime(int(proc._handle), ctypes.byref(n)):
            cycles = n.value
        acc = Accounting()
        if k32.QueryInformationJobObject(job, 1, ctypes.byref(acc), ctypes.sizeof(acc), None):
            tree_cpu = (acc.TotalUserTime + acc.TotalKernelTime) / 1e7
            nproc = acc.TotalProcesses
        k32.CloseHandle(job)
    if proc.returncode != 0:
        sys.exit("FAILED: %s\n%s" % (cmd, err.decode("utf-8", "replace")))
    return wall, out.decode("utf-8", "replace").replace("\r\n", "\n").strip(), cycles, tree_cpu, nproc


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-n", "--runs", type=int, default=9)
    ap.add_argument("--latency-ms", type=float, default=20.0)
    ap.add_argument("--bin", default=os.environ.get("KILLER_BIN") or default_bin())
    args = ap.parse_args()
    mock.State.latency = args.latency_ms / 1000.0
    srv = ThreadingHTTPServer(("127.0.0.1", 0), mock.Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    base = "http://127.0.0.1:%d/v1" % srv.server_address[1]
    env = dict(os.environ, EMBED_BASE=base, RAG_ASK=QUESTIONS, KILLER_ALLOW_PRIVATE_NET="1",
               PYTHONIOENCODING="utf-8", PYTHONDONTWRITEBYTECODE="1")
    env.pop("KILLER_AI_CACHE", None)
    env.pop("OPENAI_API_KEY", None)
    sides = {
        "killer": lambda e: run([args.bin, os.path.join("examples", "rag_demo.killer"), "--run"], e),
        "python": lambda e: run([sys.executable, os.path.join("bench", "rag_demo.py")], e),
    }
    res = {(s, m): [] for s in sides for m in ("cold", "warm")}
    outs = {}
    requests = {}
    try:
        for r in range(args.runs + 1):  # round 0 is a warm-up and is not counted
            order = ["killer", "python"] if r % 2 == 0 else ["python", "killer"]
            for side in order:
                cache = tempfile.mkdtemp(prefix="killer_rag_bench_")
                e = dict(env, KILLER_CACHE_DIR=cache, RAG_PY_CACHE=cache)
                try:
                    for mode in ("cold", "warm"):
                        before = mock.State.count
                        m = sides[side](e)
                        requests[(side, mode)] = mock.State.count - before
                        outs[(side, mode)] = m[1]
                        if r > 0:
                            res[(side, mode)].append(m)
                finally:
                    shutil.rmtree(cache, ignore_errors=True)
    finally:
        srv.shutdown()
    for mode in ("cold", "warm"):
        if outs[("killer", mode)] != outs[("python", mode)]:
            print("MISMATCH (%s):\n--- killer\n%s\n--- python\n%s" % (mode, outs[("killer", mode)],
                                                                       outs[("python", mode)]))
    print(outs[("killer", "cold")])
    print()
    print("server latency %.0f ms, %d rounds, medians" % (args.latency_ms, args.runs))
    print("%-7s %-5s %8s %9s %12s %10s %9s" % ("side", "run", "requests", "wall s", "main Mcyc",
                                               "tree CPU s", "processes"))
    med = lambda xs: statistics.median([x for x in xs if x is not None]) if any(
        x is not None for x in xs) else float("nan")
    for side in sides:
        for mode in ("cold", "warm"):
            ms = res[(side, mode)]
            print("%-7s %-5s %8d %9.3f %12.1f %10.3f %9d" % (
                side, mode, requests[(side, mode)], med([m[0] for m in ms]),
                med([m[2] for m in ms]) / 1e6, med([m[3] for m in ms]), med([m[4] for m in ms])))


if __name__ == "__main__":
    main()
