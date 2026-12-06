# The same 8 tasks as parallel_work.py on all cores with concurrent.futures.ProcessPoolExecutor
# (worker processes: CPython threads are GIL-bound). Results in input order via executor.map.
# Process start-up of the workers is part of the measured time, as thread start-up is for Killer.
import os
from concurrent.futures import ProcessPoolExecutor


def task(seed):
    x = seed
    acc = 0
    for i in range(300000):
        x = (x * 75 + 74) % 65537
        if x % 3 == 0:
            acc = acc + x % 101
        else:
            acc = acc - x % 7
    return acc


if __name__ == "__main__":
    seeds = [s * 1000 + 1 for s in range(8)]
    with ProcessPoolExecutor(max_workers=min(8, os.cpu_count() or 1)) as ex:
        results = list(ex.map(task, seeds))
    total = 0
    for r in results:
        total = total + r
        print(r)
    print(total)
