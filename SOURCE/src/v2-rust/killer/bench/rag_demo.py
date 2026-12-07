"""Python equivalent of examples/rag_demo.killer in one-shot mode (RAG_ASK), for bench/rag_demo_bench.py.

    EMBED_BASE=http://127.0.0.1:PORT/v1 RAG_ASK="q1|q2" RAG_PY_CACHE=dir python bench/rag_demo.py

Same corpus (read from the Killer file), same chunking (a port of chunk_text in src/rag_builtins.rs),
embeddings and the stub LLM answer from the same OpenAI-compatible server (bench/mock_embed_server.py)
through urllib, cosine top-k, the same grounded prompt (build_rag_prompt), and a content-addressed disk
cache like src/ai_cache.rs (one file per embedded text or completion request, SHA-256 key) so a warm
run sends no request. Prints exactly what the Killer demo prints.
"""

import hashlib
import json
import os
import re
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
DEMO = os.path.join(os.path.dirname(HERE), "examples", "rag_demo.killer")
BASE = os.environ["EMBED_BASE"].rstrip("/")
CACHE = os.environ.get("RAG_PY_CACHE") or os.path.join(HERE, ".rag_py_cache")
TOP_K = int(os.environ.get("RAG_TOP_K") or 2)
stats = {"hits": 0, "misses": 0}


def load_docs():
    src = open(DEMO, encoding="utf-8").read()
    return re.findall(r'\{"id": "([^"]+)", "text": "([^"]+)"\}', src)


def chunk_text(text, size, overlap):
    chars = list(text)
    total = len(chars)
    out = []
    start = 0
    while start < total:
        end = min(start + size, total)
        if end < total:
            floor = max(start + size // 2, end - max(size // 5, 1))
            lo = min(floor, end)
            for p in range(end - 1, lo - 1, -1):
                if chars[p].isspace():
                    end = p + 1
                    break
        piece = "".join(chars[start:end]).strip()
        if piece:
            out.append(piece)
        if end >= total:
            break
        start = max(end - overlap, start + 1)
        if start > 0 and not chars[start - 1].isspace() and not chars[start].isspace():
            for p in range(start, end):
                if chars[p].isspace():
                    start = p + 1
                    break
    return out


def cache_path(kind, *parts):
    h = hashlib.sha256()
    for part in (kind, BASE) + parts:
        b = part.encode("utf-8")
        h.update(len(b).to_bytes(8, "little") + b)
    d = h.hexdigest()
    return os.path.join(CACHE, d[:2], d[2:4], d + ".json")


def cache_get(path):
    try:
        with open(path, encoding="utf-8") as f:
            v = json.load(f)
        stats["hits"] += 1
        return v
    except (OSError, ValueError):
        stats["misses"] += 1
        return None


def cache_put(path, value):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".%d.tmp" % os.getpid()
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(value, f)
    os.replace(tmp, path)


def post(path, body):
    req = urllib.request.Request(BASE + path, data=json.dumps(body).encode(),
                                 headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def embed_batch(texts):
    paths = [cache_path("embed", "mock-embed-text-256", t) for t in texts]
    out = [cache_get(p) for p in paths]
    miss = [i for i, v in enumerate(out) if v is None]
    if miss:
        data = post("/embeddings", {"model": "mock-embed-text-256", "input": [texts[i] for i in miss]})["data"]
        for i, row in zip(miss, sorted(data, key=lambda r: r["index"])):
            out[i] = row["embedding"]
            cache_put(paths[i], out[i])
    return out


def complete(prompt):
    body = {"model": "mock-chat", "messages": [{"role": "user", "content": prompt}]}
    path = cache_path("complete", "mock-chat", json.dumps(body, sort_keys=True))
    v = cache_get(path)
    if v is None:
        v = post("/chat/completions", body)["choices"][0]["message"]["content"]
        cache_put(path, v)
    return v


def cosine(a, b):
    dot = sum(x * y for x, y in zip(a, b))
    na = sum(x * x for x in a) ** 0.5
    nb = sum(y * y for y in b) ** 0.5
    return dot / (na * nb) if na and nb else 0.0


def build_rag_prompt(question, chunks):
    p = ("Answer the question using only the context below. If the context does not contain the "
         "answer, say you do not know.\n\nContext:\n")
    for i, c in enumerate(chunks):
        p += "[%d] %s\n" % (i + 1, c.strip())
    return p + "\nQuestion: %s\nAnswer:" % question


def main():
    ids, texts = [], []
    for doc_id, text in load_docs():
        for i, c in enumerate(chunk_text(text, 120, 30)):
            ids.append("%s#%d" % (doc_id, i))
            texts.append(c)
    vectors = embed_batch(texts)
    print("chunks: %d" % len(ids))
    for q in os.environ["RAG_ASK"].split("|"):
        qv = embed_batch([q])[0]
        scored = sorted(((cosine(qv, v), j) for j, v in enumerate(vectors)), key=lambda s: -s[0])[:TOP_K]
        prompt = build_rag_prompt(q, [texts[j] for _, j in scored])
        print("Q: " + q)
        print("top: " + ", ".join(ids[j] for _, j in scored))
        print("A: " + complete(prompt))
    print("ai cache: hits %d, misses %d" % (stats["hits"], stats["misses"]))


if __name__ == "__main__":
    main()
