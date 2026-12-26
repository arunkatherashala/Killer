"""Measure webcam frame delivery over time: interval statistics and stalls, with no tracking load.

    python tools/camera_stalls.py [seconds] [backend: msmf|dshow]
"""

import os
import statistics
import sys
import time

os.environ.setdefault("OPENCV_VIDEOIO_MSMF_ENABLE_HW_TRANSFORMS", "0")
import cv2

seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 20.0
backend = {"msmf": cv2.CAP_MSMF, "dshow": cv2.CAP_DSHOW}[sys.argv[2] if len(sys.argv) > 2 else "msmf"]

cap = cv2.VideoCapture(0, backend)
cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 480)
for _ in range(10):
    cap.read()

stamps, brightness = [], []
start = time.perf_counter()
while time.perf_counter() - start < seconds:
    ok, frame = cap.read()
    if ok:
        stamps.append(time.perf_counter())
        brightness.append(float(frame.mean()))
cap.release()

dts = [(b - a) * 1000 for a, b in zip(stamps, stamps[1:])]
print(f"{len(stamps)} frames in {seconds:.0f} s = {len(stamps) / seconds:.1f} fps")
print(f"interval ms: median {statistics.median(dts):.1f}  p95 {sorted(dts)[int(len(dts) * 0.95)]:.1f}  max {max(dts):.0f}")
print(f"intervals over 100 ms: {sum(d > 100 for d in dts)}; over 500 ms: {sum(d > 500 for d in dts)}")
slow = [i for i, d in enumerate(dts) if d > 100]
if slow:
    print("brightness around the first stalls:", [round(brightness[i], 0) for i in slow[:6]])
print(f"brightness: min {min(brightness):.0f}  max {max(brightness):.0f}")
