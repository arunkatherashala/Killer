"""Mock OpenAI-compatible embedding server for the AI cache benchmark (bench/ai_cache_rag.killer).

    python bench/mock_embed_server.py --bench                 # start server, run the benchmark, print
    python bench/mock_embed_server.py --bench --latency-ms 50
    python bench/mock_embed_server.py --port 8765             # only serve (Ctrl+C to stop)
    KILLER_BIN=path/to/killer_super.exe python bench/mock_embed_server.py --bench

POST /v1/embeddings answers {"data":[{"index":i,"embedding":[...]}]} after an artificial delay
per request (default 20 ms, roughly a fast hosted embedding API). Vectors are a deterministic
hashed bag of words (64 dims). GET /count returns the number of embedding requests served.
--bench runs the Killer pipeline with a fresh temporary KILLER_CACHE_DIR (never ~/.killer/cache).
Listens on 127.0.0.1 only.
"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)
DIM = 64


def embed(text):
    v = [0.0] * DIM
    for w in text.lower().split():
        h = int.from_bytes(hashlib.sha256(w.encode()).digest()[:8], "little")
        v[h % DIM] += 1.0 if (h >> 63) == 0 else -1.0
    n = sum(x * x for x in v) ** 0.5
    return [x / n for x in v] if n > 0 else v


class State:
    latency = 0.02
    count = 0
    lock = threading.Lock()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, code, obj):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if self.path == "/count":
            self.reply(200, {"count": State.count})
        else:
            self.reply(404, {"error": {"message": "not found"}})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        try:
            req = json.loads(self.rfile.read(n) or b"{}")
        except ValueError:
            return self.reply(400, {"error": {"message": "bad json"}})
        if not self.path.endswith("/embeddings"):
            return self.reply(404, {"error": {"message": "not found"}})
        inputs = req.get("input", [])
        if isinstance(inputs, str):
            inputs = [inputs]
        with State.lock:
            State.count += 1
        time.sleep(State.latency)
        data = [{"index": i, "embedding": embed(t)} for i, t in enumerate(inputs)]
        self.reply(200, {"object": "list", "data": data, "model": req.get("model", "")})


def default_bin():
    for name in ("killer_super.exe", "killer_super"):
        for prof in ("release", "debug"):
            p = os.path.join(CRATE, "target", prof, name)
            if os.path.exists(p):
                return p
    return "killer_super"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=0, help="0 = any free port (default)")
    ap.add_argument("--latency-ms", type=float, default=20.0)
    ap.add_argument("--bench", action="store_true", help="run bench/ai_cache_rag.killer against it")
    ap.add_argument("--bin", default=os.environ.get("KILLER_BIN") or default_bin())
    args = ap.parse_args()
    State.latency = args.latency_ms / 1000.0
    srv = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    base = "http://127.0.0.1:%d/v1" % srv.server_address[1]
    if not args.bench:
        print("mock embedding server on", base, "latency", args.latency_ms, "ms", flush=True)
        srv.serve_forever()
        return
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    cache = tempfile.mkdtemp(prefix="killer_ai_cache_bench_")
    try:
        env = dict(os.environ, EMBED_BASE=base, KILLER_CACHE_DIR=cache, KILLER_ALLOW_PRIVATE_NET="1")
        env.pop("KILLER_AI_CACHE", None)
        r = subprocess.run([args.bin, os.path.join(HERE, "ai_cache_rag.killer"), "--run"],
                           env=env, capture_output=True, timeout=600)
        sys.stdout.write(r.stdout.decode("utf-8", "replace"))
        sys.stderr.write(r.stderr.decode("utf-8", "replace"))
        print("server latency %.0f ms, embedding requests served: %d" % (args.latency_ms, State.count))
        sys.exit(r.returncode)
    finally:
        srv.shutdown()
        shutil.rmtree(cache, ignore_errors=True)


if __name__ == "__main__":
    main()
