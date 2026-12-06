# Naive pure recursion: no globals, no side effects, every call recomputes.
# Baseline for B1 (automatic memoization of pure functions).
import sys

sys.setrecursionlimit(10000)


def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)


def paths(r, c):
    if r == 0:
        return 1
    if c == 0:
        return 1
    return paths(r - 1, c) + paths(r, c - 1)


def ack(m, n):
    if m == 0:
        return n + 1
    if n == 0:
        return ack(m - 1, 1)
    return ack(m - 1, ack(m, n - 1))


print(fib(29))
print(paths(11, 11))
print(ack(2, 300))
