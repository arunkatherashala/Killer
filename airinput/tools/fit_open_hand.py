"""Fit a small open-hand classifier on logs/poses.jsonl and report honest (time-split) accuracy.

    python tools/fit_open_hand.py [logs/poses.jsonl]

Positive = `open`; negative = fist, point, pinch, relaxed (open_side is reported but not trained on). Prints the
weights to paste into lib/geometry.killer, and per-pose firing rates on the held-out half of every pose.
"""

from __future__ import annotations

import json
import math
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from analyze_poses import FINGERS, angle_pip, d2, size  # noqa: E402

NAMES = ["mean_angle", "min_angle", "mean_reach", "mean_curl", "spread", "thumb_out"]


def features(lm, w, h) -> list[float]:
    s = max(size(lm, w, h), 1)
    angles = [angle_pip(lm, f, w, h) for f in FINGERS]
    reach = [d2(lm[FINGERS[f][3]], lm[0], w, h) / s for f in FINGERS]
    curl = [d2(lm[FINGERS[f][3]], lm[FINGERS[f][0]], w, h) / s for f in FINGERS]
    spread = d2(lm[8], lm[20], w, h) / s
    thumb_out = d2(lm[4], lm[17], w, h) / s
    return [sum(angles) / 4 / 180, min(angles) / 180, sum(reach) / 4, sum(curl) / 4, spread, thumb_out]


def sigmoid(z):
    return 1 / (1 + np.exp(-z))


def fit(x, y, steps=4000, lr=0.5, l2=1e-3):
    w = np.zeros(x.shape[1])
    b = 0.0
    for _ in range(steps):
        p = sigmoid((x * w).sum(axis=1) + b)
        g = p - y
        w -= lr * ((x * g[:, None]).sum(axis=0) / len(y) + l2 * w)
        b -= lr * g.mean()
    return w, b


def main() -> int:
    path = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent / "logs" / "poses.jsonl")
    per_pose: dict[str, list[list[float]]] = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        rec = json.loads(line)
        for hd in rec["hands"]:
            per_pose.setdefault(rec["pose"], []).append(features(hd["lm"], rec["w"], rec["h"]))
    train, test = {}, {}
    for pose, rows in per_pose.items():
        half = len(rows) // 2
        train[pose], test[pose] = np.array(rows[:half]), np.array(rows[half:])

    pos = ["open"]
    neg = ["fist", "point", "pinch", "relaxed"]
    xt = np.vstack([train[p] for p in pos + neg])
    yt = np.concatenate([np.ones(len(train[p])) if p in pos else np.zeros(len(train[p])) for p in pos + neg])
    mu, sd = xt.mean(axis=0), xt.std(axis=0) + 1e-9
    w, b = fit((xt - mu) / sd, yt)
    print("features:", NAMES)
    print("weights (on standardised features):", np.round(w, 2), "bias", round(b, 2))
    print("means:", np.round(mu, 3).tolist(), "\nstds: ", np.round(sd, 3).tolist())

    def score(rows):
        return sigmoid((((rows - mu) / sd) * w).sum(axis=1) + b)

    print("\nheld-out share of hand-frames called open, by threshold on the score:")
    thresholds = (0.5, 0.7, 0.8, 0.9)
    print(f"  {'pose':10}" + "".join(f"{t:>8}" for t in thresholds))
    for pose in per_pose:
        s = score(test[pose])
        print(f"  {pose:10}" + "".join(f"{100 * (s > t).mean():7.0f}%" for t in thresholds))

    print("\nwindowed rule (1 s = 30 frames, needs >=70% of frames above the threshold, both hands imagined equal):")
    for t in (0.5, 0.7, 0.8):
        row = []
        for pose in per_pose:
            s = score(test[pose]) > t
            wins = [s[i:i + 30].mean() >= 0.7 for i in range(0, max(len(s) - 30, 1), 5)]
            row.append(f"{pose} {100 * np.mean(wins):.0f}%")
        print(f"  thr {t}: " + "  ".join(row))
    return 0


if __name__ == "__main__":
    sys.exit(main())
