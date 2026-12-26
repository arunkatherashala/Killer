"""Compare open-hand detection rules on labelled poses (logs/poses.jsonl from tools/record_poses.py).

    python tools/analyze_poses.py [logs/poses.jsonl]

For each rule it prints, per pose, the share of hand-frames it calls "open hand". A good rule is high for `open`
(and `open_side`) and near zero for everything else.
"""

from __future__ import annotations

import json
import math
import sys
from collections import defaultdict
from pathlib import Path

FINGERS = {"index": (5, 6, 7, 8), "middle": (9, 10, 11, 12), "ring": (13, 14, 15, 16), "pinky": (17, 18, 19, 20)}


def d2(a, b, w, h):
    return math.hypot((a[0] - b[0]) * w, (a[1] - b[1]) * h)


def d3(a, b, w, h):
    return math.sqrt(((a[0] - b[0]) * w) ** 2 + ((a[1] - b[1]) * h) ** 2 + ((a[2] - b[2]) * w) ** 2)


def size(lm, w, h):
    return d2(lm[0], lm[9], w, h)


def angle_pip(lm, f, w, h):
    mcp, pip, dip, tip = (lm[i] for i in FINGERS[f])
    a = [(mcp[0] - pip[0]) * w, (mcp[1] - pip[1]) * h, (mcp[2] - pip[2]) * w]
    b = [(tip[0] - pip[0]) * w, (tip[1] - pip[1]) * h, (tip[2] - pip[2]) * w]
    na, nb = math.sqrt(sum(v * v for v in a)), math.sqrt(sum(v * v for v in b))
    if na < 1e-6 or nb < 1e-6:
        return 0.0
    return math.degrees(math.acos(max(-1, min(1, sum(x * y for x, y in zip(a, b)) / (na * nb)))))


def finger_feats(lm, f, w, h):
    mcp, pip, dip, tip = (lm[i] for i in FINGERS[f])
    s = max(size(lm, w, h), 1)
    return {
        "cur": d2(tip, lm[0], w, h) / max(d2(pip, lm[0], w, h), 1),          # current rule: > 1.1
        "tip_wrist": d2(tip, lm[0], w, h) / s,                                  # reach in hand sizes
        "tip_mcp": d2(tip, mcp, w, h) / s,                                      # curl: tip far from knuckle
        "tip_mcp3": d3(tip, mcp, w, h) / s,
        "angle": angle_pip(lm, f, w, h),                                        # 180 = straight
    }


def main() -> int:
    path = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "logs" / "poses.jsonl")
    rows = defaultdict(list)  # pose -> list of per-hand dict(finger -> feats)
    for line in path.read_text(encoding="utf-8").splitlines():
        rec = json.loads(line)
        for hd in rec["hands"]:
            lm = hd["lm"]
            rows[rec["pose"]].append({f: finger_feats(lm, f, rec["w"], rec["h"]) for f in FINGERS})
    print("hand-frames per pose:", {p: len(v) for p, v in rows.items()})

    print("\nper-finger feature medians (index finger) by pose:")
    for pose, v in rows.items():
        med = lambda k: sorted(x["index"][k] for x in v)[len(v) // 2]
        print(f"  {pose:10} cur {med('cur'):.2f}  tip_wrist {med('tip_wrist'):.2f}  tip_mcp {med('tip_mcp'):.2f}  "
              f"tip_mcp3 {med('tip_mcp3'):.2f}  angle {med('angle'):.0f}")

    rules = {}
    rules["current (tip/pip dist from wrist > 1.1), 4 fingers"] = lambda r: all(r[f]["cur"] > 1.1 for f in FINGERS)
    for t in (0.6, 0.7, 0.8, 0.9, 1.0):
        rules[f"tip_mcp > {t}, 4 fingers"] = (lambda t: lambda r: all(r[f]["tip_mcp"] > t for f in FINGERS))(t)
    for a in (140, 150, 160):
        rules[f"pip angle > {a}, 4 fingers"] = (lambda a: lambda r: all(r[f]["angle"] > a for f in FINGERS))(a)
    for a in (140, 150):
        rules[f"pip angle > {a}, >=3 of 4 fingers"] = (lambda a: lambda r: sum(r[f]["angle"] > a for f in FINGERS) >= 3)(a)
    for t in (0.55, 0.65):
        rules[f"tip_mcp > {t}, >=3 of 4 fingers"] = (lambda t: lambda r: sum(r[f]["tip_mcp"] > t for f in FINGERS) >= 3)(t)

    print("\nshare of hand-frames called an open hand (want: high for open/open_side, ~0 for the rest):")
    poses = list(rows)
    print(f"  {'rule':52}" + "".join(f"{p:>10}" for p in poses))
    for name, fn in rules.items():
        print(f"  {name:52}" + "".join(f"{100 * sum(fn(r) for r in rows[p]) / max(len(rows[p]), 1):9.0f}%" for p in poses))
    return 0


if __name__ == "__main__":
    sys.exit(main())
