"""Calibrate gaze tracking and measure how accurate it is.

    python tools/gaze_calibrate.py [--cols 5 --rows 4] [--tests 9]

A full-screen window shows a dot at a time; look at it without moving your head. 20 dots (default) calibrate
the model, then 9 different dots, never used for fitting, measure the real error. Prints the error in pixels,
as a share of the screen width, and how steady the estimate is, and saves models/gaze_calib.json.
Esc quits.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import math
import os
import random
import statistics
import sys
import time
from pathlib import Path

os.environ.setdefault("OPENCV_VIDEOIO_MSMF_ENABLE_HW_TRANSFORMS", "0")
import cv2
import numpy as np

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tracker"))
from face_tracker import FaceTracker  # noqa: E402
from gaze import GazeModel, gaze_features  # noqa: E402
from iris import IrisRefiner  # noqa: E402

SETTLE, COLLECT = 0.9, 1.2          # seconds: eyes travel to the dot, then the readings that count
WINDOW = "gaze calibration"


def screen_size() -> tuple[int, int]:
    user32 = ctypes.windll.user32
    user32.SetProcessDPIAware()
    return user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)


def median_point(points: list[tuple[float, float]]) -> tuple[float, float]:
    return statistics.median(p[0] for p in points), statistics.median(p[1] for p in points)


class Session:
    def __init__(self, camera: int, width: int, height: int) -> None:
        self.sw, self.sh = screen_size()
        self.cap = cv2.VideoCapture(camera, cv2.CAP_MSMF)
        self.cap.set(cv2.CAP_PROP_FRAME_WIDTH, width)
        self.cap.set(cv2.CAP_PROP_FRAME_HEIGHT, height)
        self.tracker = FaceTracker()
        self.refiner = IrisRefiner()
        cv2.namedWindow(WINDOW, cv2.WINDOW_NORMAL)
        cv2.setWindowProperty(WINDOW, cv2.WND_PROP_FULLSCREEN, cv2.WINDOW_FULLSCREEN)

    def read_features(self) -> list[float] | None:
        ok, frame = self.cap.read()
        if not ok:
            raise RuntimeError("camera stopped delivering frames")
        frame = cv2.flip(frame, 1)
        face = self.tracker.process(frame)
        if face is None:
            return None
        landmarks = self.refiner.refine(frame, face.landmarks)
        return gaze_features(landmarks, frame.shape[1], frame.shape[0])

    def draw(self, text: str, dot: tuple[float, float] | None = None, t: float = 0.0) -> bool:
        canvas = np.full((self.sh, self.sw, 3), 24, np.uint8)
        if dot is not None:
            x, y = int(dot[0] * self.sw), int(dot[1] * self.sh)
            radius = int(26 - 10 * min(t / SETTLE, 1.0))
            cv2.circle(canvas, (x, y), radius + 8, (255, 255, 255), 2, cv2.LINE_AA)
            cv2.circle(canvas, (x, y), radius, (0, 220, 255), -1, cv2.LINE_AA)
            cv2.circle(canvas, (x, y), 3, (0, 0, 0), -1, cv2.LINE_AA)
        cv2.putText(canvas, text, (40, self.sh - 40), cv2.FONT_HERSHEY_SIMPLEX, 0.9, (200, 200, 200), 2, cv2.LINE_AA)
        cv2.imshow(WINDOW, canvas)
        return cv2.waitKey(1) & 0xFF != 27

    def countdown(self, seconds: int, message: str) -> bool:
        end = time.perf_counter() + seconds
        while time.perf_counter() < end:
            self.read_features()
            if not self.draw(f"{message}  {end - time.perf_counter():.0f}"):
                return False
        return True

    def look_at(self, dot: tuple[float, float], label: str) -> list[list[float]] | None:
        """Show a dot and return the feature vectors read while the user looks at it (None on Esc)."""
        start = time.perf_counter()
        samples: list[list[float]] = []
        while (t := time.perf_counter() - start) < SETTLE + COLLECT:
            f = self.read_features()
            if t >= SETTLE and f is not None:
                samples.append(f)
            if not self.draw(label, dot, t):
                return None
        return samples


def grid(cols: int, rows: int) -> list[tuple[float, float]]:
    xs = [0.06 + 0.88 * i / (cols - 1) for i in range(cols)]
    ys = [0.08 + 0.84 * j / (rows - 1) for j in range(rows)]
    points = []
    for j, y in enumerate(ys):
        row = [(x, y) for x in xs]
        points.extend(row if j % 2 == 0 else row[::-1])
    return points


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cols", type=int, default=5)
    ap.add_argument("--rows", type=int, default=4)
    ap.add_argument("--tests", type=int, default=9)
    ap.add_argument("--camera", type=int, default=0)
    ap.add_argument("--width", type=int, default=1920)
    ap.add_argument("--height", type=int, default=1080)
    ap.add_argument("--ridge", type=float, default=0.05)
    args = ap.parse_args()

    s = Session(args.camera, args.width, args.height)
    if not s.countdown(6, "Sit as you will when using it. Keep your head still, look at each dot."):
        return 1

    feats, targets = [], []
    recorded = {"screen": [s.sw, s.sh], "calibration": [], "test": []}
    points = grid(args.cols, args.rows)
    for i, dot in enumerate(points):
        samples = s.look_at(dot, f"calibration {i + 1}/{len(points)}")
        if samples is None:
            return 1
        recorded["calibration"].append({"dot": dot, "samples": samples})
        if len(samples) < 8:
            print(f"point {i + 1}: only {len(samples)} usable frames (face lost or blinking), skipped")
            continue
        feats += samples
        targets += [dot] * len(samples)
    print(f"calibration: {len(targets)} frames from {len(points)} points")
    model = GazeModel.fit(feats, targets, args.ridge)
    model.save(ROOT / "models" / "gaze_calib.json")

    if not s.countdown(3, "Now accuracy test: keep looking at the dots."):
        return 1
    rng = random.Random(3)
    results = []
    for i in range(args.tests):
        dot = (rng.uniform(0.1, 0.9), rng.uniform(0.12, 0.88))
        samples = s.look_at(dot, f"test {i + 1}/{args.tests}")
        if samples is None:
            return 1
        recorded["test"].append({"dot": dot, "samples": samples})
        if len(samples) < 8:
            print(f"test {i + 1}: only {len(samples)} usable frames, skipped")
            continue
        preds = [model.predict(f) for f in samples]
        mx, my = median_point(preds)
        results.append({
            "target": dot, "estimate": (mx, my), "frames": len(samples),
            "error_px": math.hypot((mx - dot[0]) * s.sw, (my - dot[1]) * s.sh),
            "jitter_px": math.hypot(statistics.pstdev(p[0] for p in preds) * s.sw, statistics.pstdev(p[1] for p in preds) * s.sh),
            "centre_guess_px": math.hypot((0.5 - dot[0]) * s.sw, (0.5 - dot[1]) * s.sh),
        })
    cv2.destroyAllWindows()
    s.cap.release()
    (ROOT / "logs").mkdir(exist_ok=True)
    (ROOT / "logs" / "gaze_samples.json").write_text(json.dumps(recorded), encoding="utf-8")
    if not results:
        print("no usable test points")
        return 1

    errs = [r["error_px"] for r in results]
    print(f"\nscreen {s.sw}x{s.sh}; {len(results)} held-out test points")
    for r in results:
        print(f"  target ({r['target'][0] * s.sw:5.0f},{r['target'][1] * s.sh:5.0f})  est ({r['estimate'][0] * s.sw:5.0f},{r['estimate'][1] * s.sh:5.0f})"
              f"  error {r['error_px']:5.0f}px  jitter {r['jitter_px']:4.0f}px")
    print(f"mean error {statistics.mean(errs):.0f} px ({100 * statistics.mean(errs) / s.sw:.1f}% of the screen width), "
          f"median {statistics.median(errs):.0f} px, worst {max(errs):.0f} px")
    print(f"guessing the centre would be off by {statistics.mean(r['centre_guess_px'] for r in results):.0f} px on average")
    print(f"typical frame-to-frame jitter within a dot: {statistics.mean(r['jitter_px'] for r in results):.0f} px")
    (ROOT / "logs").mkdir(exist_ok=True)
    (ROOT / "logs" / "gaze_eval.json").write_text(json.dumps({"screen": [s.sw, s.sh], "results": results}, indent=1), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
