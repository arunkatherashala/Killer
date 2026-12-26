"""Manual live check (needs a webcam and a hand): python tests/live_check.py [seconds]

Reports how fast the tracker runs and how often it sees a hand. Hold a hand up to the camera.
"""

import sys
import time
from pathlib import Path

import cv2
import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tracker"))
from hand_tracker import HandTracker  # noqa: E402

seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 10.0
cap = cv2.VideoCapture(0, cv2.CAP_DSHOW)
cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 480)
tracker = HandTracker(max_hands=2)
print("hold a hand up to the camera: starting in 3 seconds", flush=True)
time.sleep(3)
frames = with_hand = 0
scores, latencies, spans = [], [], []
start = time.perf_counter()
while time.perf_counter() - start < seconds:
    ok, frame = cap.read()
    if not ok:
        break
    frame = cv2.flip(frame, 1)
    t0 = time.perf_counter()
    hands = tracker.process(frame)
    latencies.append((time.perf_counter() - t0) * 1000)
    frames += 1
    if hands:
        with_hand += 1
        scores.append(hands[0].score)
        lm = hands[0].landmarks
        spans.append(float(np.linalg.norm(lm[8, :2] - lm[0, :2])))  # wrist to index tip, fraction of frame
cap.release()

elapsed = time.perf_counter() - start
print(f"frames: {frames}  fps: {frames / elapsed:.1f}  tracker latency: median {np.median(latencies):.1f} ms, "
      f"p95 {np.percentile(latencies, 95):.1f} ms")
print(f"frames with a hand: {with_hand}/{frames} ({100 * with_hand / max(frames, 1):.0f}%)")
if scores:
    print(f"mean confidence: {np.mean(scores):.2f}; wrist-to-index-tip span: {np.min(spans):.2f}..{np.max(spans):.2f} of the frame")
