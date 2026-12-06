# Vector math: 400 vectors of dim 256 (~100k floats) scored against 10 queries
# (~1M multiply-adds per section). Section 1 mirrors the Killer dot/cosine/norm/top_k builtins
# with small helper functions, section 2 is the same plain-loop code as the Killer side.
# Plain Python on purpose: numpy would be much faster, but it is out of scope here
# (we compare interpreters, not a C extension).
# Element values are small whole numbers (+0.5 / +0.25) so f32 and f64 agree exactly.
import math

DIM = 256
N = 400
Q = 10
vecs = []
for i in range(N):
    vecs.append([((i * 31 + j * 17) % 21) - 10 + 0.5 for j in range(DIM)])
queries = []
for q in range(Q):
    queries.append([((q * 13 + j * 7) % 19) - 9 + 0.25 for j in range(DIM)])


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def norm(a):
    return math.sqrt(dot(a, a))


def cosine(a, b):
    na, nb = norm(a), norm(b)
    if na < 1e-12 or nb < 1e-12:
        return 0.0
    return dot(a, b) / (na * nb)


def top_k(scores, k):
    return sorted(range(len(scores)), key=lambda i: (-scores[i], i))[:k]


def fmt(x):
    return str(int(x)) if x == int(x) else repr(x)


# section 1: "builtins"
dsum = 0
nsum = 0
hits = 0
for q in queries:
    scores = []
    for v in vecs:
        dsum = dsum + dot(q, v)
        scores.append(cosine(q, v))
    nsum = nsum + norm(q)
    best = top_k(scores, 5)
    for b in best:
        hits = hits + b
print(fmt(dsum))
print(math.floor(nsum * 1000))
print(hits)


# section 2: interpreted loops
def dot_loop(a, b):
    s = 0
    for i in range(len(a)):
        s = s + a[i] * b[i]
    return s


def cos_loop(a, b):
    na = math.sqrt(dot_loop(a, a))
    nb = math.sqrt(dot_loop(b, b))
    if na < 0.000000000001 or nb < 0.000000000001:
        return 0
    return dot_loop(a, b) / (na * nb)


def top_loop(scores, k):
    taken = []
    for t in range(k):
        bi = -1
        for i in range(len(scores)):
            if not (i in taken):
                if bi < 0 or scores[i] > scores[bi]:
                    bi = i
        taken.append(bi)
    return taken


dsum2 = 0
hits2 = 0
for q in queries:
    scores = []
    for v in vecs:
        scores.append(cos_loop(q, v))
    dsum2 = dsum2 + dot_loop(q, vecs[0])
    best = top_loop(scores, 5)
    for b in best:
        hits2 = hits2 + b
print(fmt(dsum2))
print(hits2)
print("true" if hits == hits2 else "false")
