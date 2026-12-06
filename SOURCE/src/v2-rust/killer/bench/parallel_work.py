# 8 independent CPU-heavy tasks run one after another on a single core.
# Baseline that parallel_map(f, list) (plan A2) should later beat.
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


results = []
for s in range(8):
    results.append(task(s * 1000 + 1))
total = 0
for r in results:
    total = total + r
    print(r)
print(total)
