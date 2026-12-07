# Naive tree recursion, the shape automatic memoization (speed plan B1) targets: every call
# recomputes. Killer caches these pure functions by itself (see docs/PURITY_RULES.md); this Python
# side is the same naive code on purpose. Python's fair manual equivalent is functools.lru_cache
# (run `python memo_recursion.py --lru` for that variant; it prints the same output).
import sys

if "--lru" in sys.argv:
    from functools import lru_cache

    memo = lru_cache(maxsize=None)
else:

    def memo(f):
        return f


@memo
def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)


@memo
def paths(r, c):
    if r == 0:
        return 1
    if c == 0:
        return 1
    return paths(r - 1, c) + paths(r, c - 1)


@memo
def parts(n, k):
    # partitions of n into parts of size at most k
    if n == 0:
        return 1
    if n < 0 or k == 0:
        return 0
    return parts(n - k, k) + parts(n, k - 1)


print(fib(32))
print(paths(12, 12))
print(parts(60, 60))
