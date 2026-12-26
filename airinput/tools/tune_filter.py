"""Tune the pointer filter offline from a debug log: replay the logged raw pointer through the One Euro filter with
many settings and report how steady the cursor is at rest against how far it lags in motion.

    python tools/tune_filter.py logs/mouse2.jsonl [max_lag_ms]

The filter here is the same maths as lib/oneeuro.killer. "Rest jitter" is the spread of the output while the hand is
nearly still; "lag" is how far behind the raw pointer the output runs while it moves, as a time (error / speed).
"""

from __future__ import annotations

import json
import math
import statistics
import sys
from pathlib import Path


class OneEuro:
    def __init__(self, min_cutoff: float, beta: float, d_cutoff: float = 1.0) -> None:
        self.min_cutoff, self.beta, self.d_cutoff = min_cutoff, beta, d_cutoff
        self.x = None
        self.dx = 0.0
        self.t = 0.0

    @staticmethod
    def _alpha(cutoff: float, dt: float) -> float:
        tau = 1 / (2 * math.pi * cutoff)
        return 1 / (1 + tau / dt)

    def step(self, x: float, t_ms: float) -> float:
        if self.x is None:
            self.x, self.t = x, t_ms
            return x
        dt = max((t_ms - self.t) / 1000, 0.001)
        ad = self._alpha(self.d_cutoff, dt)
        dxh = ad * (x - self.x) / dt + (1 - ad) * self.dx
        a = self._alpha(self.min_cutoff + self.beta * abs(dxh), dt)
        self.x = a * x + (1 - a) * self.x
        self.dx, self.t = dxh, t_ms
        return self.x


def load_track(path: Path, key: str = "raw") -> list[tuple[float, float, float]]:
    """(t_ms, x, y) for every mouse-mode frame that has the point, hand pointing, thumb not closing."""
    out = []
    for line in path.read_text(encoding="utf-8").splitlines():
        rec = json.loads(line)
        if "event" in rec or not rec["hand"] or rec["mode"] != "mouse":
            continue
        dbg = rec["dbg"]
        if key not in dbg or dbg.get("fingers", "-----")[1] != "I" or dbg.get("ri", 9) < 0.42:
            continue
        out.append((rec["t"], dbg[key][0], dbg[key][1]))
    return out


def segments(track: list[tuple[float, float, float]], max_gap_ms: float = 100) -> list[list[tuple[float, float, float]]]:
    """Runs of consecutive frames with no stall in between."""
    runs, current = [], [track[0]] if track else []
    for prev, cur in zip(track, track[1:]):
        if cur[0] - prev[0] > max_gap_ms:
            runs.append(current)
            current = []
        current.append(cur)
    if current:
        runs.append(current)
    return [r for r in runs if len(r) >= 15]


def still_windows(runs, size: int = 15, limit: float = 60):
    for run in runs:
        for i in range(0, len(run) - size, size):
            w = run[i:i + size]
            xs, ys = [p[1] for p in w], [p[2] for p in w]
            if max(xs) - min(xs) < limit and max(ys) - min(ys) < limit:
                yield i, run


def jitter(values: list[tuple[float, float]]) -> float:
    return statistics.pstdev([v[0] for v in values]) + statistics.pstdev([v[1] for v in values])


def evaluate(runs, min_cutoff: float, beta: float) -> tuple[float, float, float]:
    """(rest jitter of the raw point, of the filtered point, lag ms in motion)."""
    raw_j, out_j, lags = [], [], []
    for run in runs:
        fx, fy = OneEuro(min_cutoff, beta), OneEuro(min_cutoff, beta)
        out = [(fx.step(x, t), fy.step(y, t)) for t, x, y in run]
        for i in range(0, len(run) - 15, 15):
            w = run[i:i + 15]
            xs, ys = [p[1] for p in w], [p[2] for p in w]
            if max(xs) - min(xs) < 60 and max(ys) - min(ys) < 60:
                raw_j.append(jitter([(p[1], p[2]) for p in w]))
                out_j.append(jitter(out[i:i + 15]))
        for i in range(2, len(run) - 2):
            dt = (run[i + 2][0] - run[i - 2][0]) / 1000
            if dt <= 0:
                continue
            vx, vy = (run[i + 2][1] - run[i - 2][1]) / dt, (run[i + 2][2] - run[i - 2][2]) / dt
            speed = math.hypot(vx, vy)
            if speed > 400:
                err = math.hypot(out[i][0] - run[i][1], out[i][1] - run[i][2])
                lags.append(err / speed * 1000)
    return (statistics.mean(raw_j) if raw_j else float("nan"),
            statistics.mean(out_j) if out_j else float("nan"),
            statistics.median(lags) if lags else float("nan"))


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    path = Path(sys.argv[1])
    max_lag = float(sys.argv[2]) if len(sys.argv) > 2 else 60.0

    print("how steady is each point on the index finger? (rest jitter of the RAW point, px, lower is better)")
    for key, name in (("raw", "fingertip (8)"), ("raw7", "upper joint (7)"), ("raw5", "base joint (5)")):
        runs = segments(load_track(path, key))
        windows = [jitter([(p[1], p[2]) for p in run[i:i + 15]]) for i, run in still_windows(runs)]
        print(f"  {name:16} {statistics.mean(windows):6.1f} px over {len(windows)} still windows" if windows
              else f"  {name:16} no still windows")

    runs = segments(load_track(path, "raw"))
    if not runs:
        print("no usable pointing frames in the log")
        return 1
    n = sum(len(r) for r in runs)
    print(f"\n{n} frames in {len(runs)} stall-free runs. current setting: min_cutoff 1.5, beta 0.02")
    cur = evaluate(runs, 1.5, 0.02)
    print(f"  current: rest jitter {cur[0]:.1f} -> {cur[1]:.1f} px, lag {cur[2]:.0f} ms")

    rows = []
    for mc in (0.3, 0.5, 0.7, 1.0, 1.5, 2.0):
        for beta in (0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.4):
            raw_j, out_j, lag = evaluate(runs, mc, beta)
            rows.append((out_j, lag, mc, beta))
    ok = sorted((r for r in rows if r[1] <= max_lag), key=lambda r: r[0])
    print(f"\nbest settings with lag <= {max_lag:.0f} ms (rest jitter, lag):")
    for out_j, lag, mc, beta in ok[:8]:
        print(f"  min_cutoff {mc:<4} beta {beta:<6} rest jitter {out_j:5.1f} px   lag {lag:4.0f} ms")
    return 0


if __name__ == "__main__":
    sys.exit(main())
