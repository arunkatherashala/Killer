"""#95: http_download and the llm.rs web lookups, before (curl) and after (in-process), back to back.

  python bench/http95_bench.py --before OLD_killer_super --after NEW_killer_super [--rounds 5]

- download: one `http_download` of a 5 MB file from a local HTTP server (Content-Length);
- web: 20 `native_think("Who is ...?")` calls, each one DuckDuckGo lookup (`search_ddg`), answered by a local
  HTTPS mock behind a local CONNECT proxy (HTTPS_PROXY), with a test CA in CURL_CA_BUNDLE. The old code ran
  curl for each lookup; the new code sends it in-process through the same proxy. curl gets the CA from a
  `.curlrc` in CURL_HOME (schannel curl ignores CURL_CA_BUNDLE).

Per run: wall seconds, CPU seconds of the whole process tree and the number of processes (a Windows job object, so
curl children are counted; Windows CPU time moves in 15.6 ms steps). Rounds alternate before/after.
Needs Windows (job object) and openssl on PATH (the test CA).
"""
import argparse
import os
import shutil
import socket
import ssl
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import ctypes
from ctypes import wintypes

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateJobObjectW.restype = wintypes.HANDLE
k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
k32.QueryInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p,
                                          wintypes.DWORD, ctypes.c_void_p]
k32.CloseHandle.argtypes = [wintypes.HANDLE]


class Accounting(ctypes.Structure):
    _fields_ = [("TotalUserTime", ctypes.c_longlong), ("TotalKernelTime", ctypes.c_longlong),
                ("ThisPeriodTotalUserTime", ctypes.c_longlong),
                ("ThisPeriodTotalKernelTime", ctypes.c_longlong),
                ("TotalPageFaultCount", wintypes.DWORD), ("TotalProcesses", wintypes.DWORD),
                ("ActiveProcesses", wintypes.DWORD), ("TotalTerminatedProcesses", wintypes.DWORD)]


def run(cmd, env):
    """(wall s, stdout, CPU s of the process tree, processes)"""
    job = k32.CreateJobObjectW(None, None)
    t = time.perf_counter()
    proc = subprocess.Popen(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    k32.AssignProcessToJobObject(job, int(proc._handle))
    out, err = proc.communicate(timeout=300)
    wall = time.perf_counter() - t
    acc = Accounting()
    k32.QueryInformationJobObject(job, 1, ctypes.byref(acc), ctypes.sizeof(acc), None)
    k32.CloseHandle(job)
    if proc.returncode != 0:
        sys.exit("FAILED: %s\n%s" % (cmd, err.decode("utf-8", "replace")))
    out = out.decode("utf-8", "replace").replace("\r\n", "\n").strip()
    return wall, out, (acc.TotalUserTime + acc.TotalKernelTime) / 1e7, acc.TotalProcesses


BIG = bytes(i % 251 for i in range(5 * 1024 * 1024))
HITS = {"web": 0}


class FileHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(BIG)))
        self.end_headers()
        self.wfile.write(BIG)

    def log_message(self, *a):
        pass


class DdgHandler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        HITS["web"] += 1
        body = b'{"AbstractText":"Zorblax Quentin is a test person. Nothing more is known."}'
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


def make_pki(d):
    cnf = os.path.join(d, "o.cnf")
    with open(cnf, "w") as f:
        f.write("[req]\ndistinguished_name = dn\nprompt = no\n[dn]\nCN = unused\n[leaf]\n"
                "basicConstraints = CA:FALSE\nkeyUsage = critical,digitalSignature,keyEncipherment\n"
                "extendedKeyUsage = serverAuth\nsubjectAltName = DNS:api.duckduckgo.com\n")
    env = dict(os.environ, OPENSSL_CONF=cnf, MSYS_NO_PATHCONV="1")
    ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes"]

    def ossl(*a):
        subprocess.run(["openssl", *a], cwd=d, env=env, check=True, capture_output=True)
    ossl("req", "-x509", *ec, "-keyout", "ca.key", "-out", "ca.pem", "-days", "30", "-subj", "/CN=Bench CA",
         "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")
    ossl("req", *ec, "-keyout", "leaf.key", "-out", "leaf.csr", "-subj", "/CN=api.duckduckgo.com")
    ossl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial",
         "-out", "leaf.pem", "-days", "30", "-extfile", "o.cnf", "-extensions", "leaf")
    # schannel curl ignores CURL_CA_BUNDLE but reads cacert from the .curlrc in CURL_HOME
    for rc in (".curlrc", "_curlrc"):
        with open(os.path.join(d, rc), "w") as f:
            f.write('cacert = "%s"\n' % os.path.join(d, "ca.pem").replace("\\", "/"))


def serve_tls(pki):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(os.path.join(pki, "leaf.pem"), os.path.join(pki, "leaf.key"))
    srv = ThreadingHTTPServer(("127.0.0.1", 0), DdgHandler)
    srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def pipe(a, b):
    try:
        while True:
            d = a.recv(65536)
            if not d:
                break
            b.sendall(d)
    except OSError:
        pass
    try:
        b.shutdown(socket.SHUT_WR)
    except OSError:
        pass


def serve_proxy(tls_port):
    """CONNECT host:443 is tunnelled to the TLS mock, whatever host it names."""
    ls = socket.socket()
    ls.bind(("127.0.0.1", 0))
    ls.listen(64)

    def conn(c):
        head = b""
        while b"\r\n\r\n" not in head:
            d = c.recv(4096)
            if not d:
                c.close()
                return
            head += d
        if not head.startswith(b"CONNECT "):
            c.close()
            return
        up = socket.create_connection(("127.0.0.1", tls_port))
        c.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
        threading.Thread(target=pipe, args=(c, up), daemon=True).start()
        pipe(up, c)

    def accept():
        while True:
            try:
                c, _ = ls.accept()
            except OSError:
                return
            threading.Thread(target=conn, args=(c,), daemon=True).start()
    threading.Thread(target=accept, daemon=True).start()
    return ls


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--before", required=True)
    ap.add_argument("--after", required=True)
    ap.add_argument("--rounds", type=int, default=5)
    a = ap.parse_args()
    work = tempfile.mkdtemp(prefix="killer_http95_")
    try:
        files = ThreadingHTTPServer(("127.0.0.1", 0), FileHandler)
        threading.Thread(target=files.serve_forever, daemon=True).start()
        make_pki(work)
        tls = serve_tls(work)
        proxy = serve_proxy(tls.server_address[1])
        dest = os.path.join(work, "big.bin").replace("\\", "/")
        dl = os.path.join(work, "dl.killer")
        with open(dl, "w") as f:
            f.write('println(http_download("http://127.0.0.1:%d/big", "%s"))\n' % (files.server_address[1], dest))
        web = os.path.join(work, "web.killer")
        with open(web, "w") as f:
            f.write('n = 0\nfor i in range(20) {\n  r = native_think("Who is Zorblax Quentin" + str(i) + "?")\n'
                    '  if contains(r, "Zorblax Quentin is a test person") {\n    n = n + 1\n  }\n}\nprintln(n)\n')
        base = {k: v for k, v in os.environ.items()
                if k.upper() not in ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY", "KILLER_HTTP_CURL")}
        env_dl = dict(base, KILLER_ALLOW_PRIVATE_NET="1")
        env_web = dict(base, HTTPS_PROXY="http://127.0.0.1:%d" % proxy.getsockname()[1],
                       CURL_CA_BUNDLE=os.path.join(work, "ca.pem"), CURL_HOME=work)
        res = {}
        for r in range(a.rounds):
            for label, exe in (("before", a.before), ("after", a.after)):
                if os.path.exists(dest):
                    os.remove(dest)
                w, out, cpu, n = run([exe, dl, "--run"], env_dl)
                ok = out.startswith("Downloaded to:") and os.path.getsize(dest) == len(BIG)
                res.setdefault(("download", label), []).append((w, cpu, n, ok))
                HITS["web"] = 0
                w, out, cpu, n = run([exe, web, "--run"], env_web)
                res.setdefault(("web x20", label), []).append((w, cpu, n, out == "20" and HITS["web"] == 20))
        print("%-9s %-7s %-19s %-19s %-9s %s" % ("case", "build", "wall s med (range)", "tree CPU s med",
                                                 "processes", "all ok"))
        for (case, label), rows in res.items():
            ws, cs = [x[0] for x in rows], [x[1] for x in rows]
            print("%-9s %-7s %.3f (%.3f-%.3f)  %.3f (%.3f-%.3f)  %-9s %s" % (
                case, label, statistics.median(ws), min(ws), max(ws), statistics.median(cs), min(cs), max(cs),
                "/".join(sorted({str(x[2]) for x in rows})), all(x[3] for x in rows)))
        files.shutdown()
        tls.shutdown()
        proxy.close()
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
