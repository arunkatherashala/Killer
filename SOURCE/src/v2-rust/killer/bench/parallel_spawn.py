# The same 8 tasks as parallel_work.py, submitted to a thread pool of 8 workers.
# CPython's GIL keeps this on one core; multiprocessing is out of scope (process start-up
# would dominate), so this is the honest "threads in Python" number.
from concurrent.futures import ThreadPoolExecutor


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


with ThreadPoolExecutor(max_workers=8) as ex:
    futs = [ex.submit(task, s * 1000 + 1) for s in range(8)]
    total = 0
    for f in futs:
        r = f.result()
        total = total + r
        print(r)
print(total)
