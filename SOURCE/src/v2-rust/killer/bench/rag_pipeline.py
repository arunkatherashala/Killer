# Offline mock RAG pipeline: build a corpus in code, chunk it, count tokens, embed every chunk
# with a deterministic hashed bag-of-words embedder, store the vectors, then answer 50 queries
# by cosine + top_k. chunk_text / count_tokens / cosine / top_k are ports of the Killer builtins
# (src/rag_builtins.rs, src/vec_builtins.rs) so both sides print the same output.
# No model, no network. Baseline for B2 (embedding cache + incremental RAG).
import math

WORDS = ["vector", "memory", "kernel", "thread", "cache", "token", "model", "query", "index", "graph",
         "river", "mountain", "forest", "ocean", "desert", "city", "harbor", "bridge", "garden", "valley",
         "engine", "signal", "packet", "socket", "buffer", "parser", "lexer", "compiler", "runtime", "closure",
         "apple", "orange", "lemon", "mango", "cherry", "grape", "melon", "peach", "plum", "berry",
         "quick", "silent", "bright", "heavy", "gentle", "rapid", "narrow", "golden", "hidden", "ancient"]
DIM = 64


def chunk_text(text, size, overlap):
    chars = text
    total = len(chars)
    out = []
    start = 0
    while start < total:
        end = min(start + size, total)
        if end < total:
            floor = max(start + size // 2, end - max(size // 5, 1))
            lo = min(floor, end)
            seg = chars[lo:end]
            p = max((i for i, c in enumerate(seg) if c.isspace()), default=None)
            if p is not None:
                end = lo + p + 1
        piece = chars[start:end].strip()
        if piece:
            out.append(piece)
        if end >= total:
            break
        start = max(end - overlap, start + 1) if end >= overlap else start + 1
        if start > 0 and not chars[start - 1].isspace() and not chars[start].isspace():
            seg = chars[start:end]
            p = next((i for i, c in enumerate(seg) if c.isspace()), None)
            if p is not None:
                start += p + 1
    return out


def count_tokens(text):
    n = letters = digits = 0
    for c in text:
        if c.isascii() and c.isalpha():
            if digits:
                n += -(-letters // 4) + -(-digits // 3)
                letters = digits = 0
            letters += 1
        elif c.isascii() and c.isdigit():
            if letters:
                n += -(-letters // 4) + -(-digits // 3)
                letters = digits = 0
            digits += 1
        else:
            n += -(-letters // 4) + -(-digits // 3)
            letters = digits = 0
            if not c.isspace():
                n += 1
    n += -(-letters // 4) + -(-digits // 3)
    return n


def cosine(a, b):
    na = math.sqrt(sum(x * x for x in a))
    nb = math.sqrt(sum(x * x for x in b))
    if na < 1e-12 or nb < 1e-12:
        return 0.0
    return sum(x * y for x, y in zip(a, b)) / (na * nb)


def top_k(scores, k):
    return sorted(range(len(scores)), key=lambda i: (-scores[i], i))[:k]


seed = 12345


def next_rand(s):
    return (s * 1103 + 12345) % 1048576


docs = []
for d in range(120):
    parts = []
    for w in range(90):
        seed = next_rand(seed)
        parts.append(WORDS[seed % len(WORDS)])
        if w % 12 == 11:
            parts.append("and")
    docs.append(" ".join(parts))


def embed(text):
    v = [0] * DIM
    for w in text.lower().split(" "):
        if len(w) > 0:
            h = 7
            for ch in w:
                h = (h * 31 + ord(ch)) % 1000003
            v[h % DIM] = v[h % DIM] + 1
    return v


chunks = []
tokens = 0
for doc in docs:
    for c in chunk_text(doc, 160, 32):
        chunks.append(c)
        tokens = tokens + count_tokens(c)
store = []
for c in chunks:
    store.append(embed(c))
print(len(chunks))
print(tokens)

checksum = 0
first = ""
for q in range(50):
    qs = WORDS[(q * 7) % len(WORDS)] + " " + WORDS[(q * 11 + 3) % len(WORDS)] + " " + WORDS[(q * 17 + 5) % len(WORDS)]
    qv = embed(qs)
    scores = []
    for v in store:
        scores.append(cosine(qv, v))
    best = top_k(scores, 3)
    checksum = (checksum * 31 + best[0] * 7 + best[1] * 3 + best[2]) % 1000000007
    if q == 0:
        first = chunks[best[0]]
print(checksum)
print(len(first))
