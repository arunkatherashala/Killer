"""Measure how many frames per second the webcam really delivers with different capture settings.

    python tools/camera_fps.py [seconds per setting]
"""

import sys
import time

import cv2

SECONDS = float(sys.argv[1]) if len(sys.argv) > 1 else 3.0


def measure(backend: int, fourcc: str | None, fps: int | None, auto_exposure: float | None = None) -> str:
    cap = cv2.VideoCapture(0, backend)
    if not cap.isOpened():
        return "cannot open"
    if fourcc:
        cap.set(cv2.CAP_PROP_FOURCC, cv2.VideoWriter_fourcc(*fourcc))
    cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
    cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 480)
    if fps:
        cap.set(cv2.CAP_PROP_FPS, fps)
    cap.set(cv2.CAP_PROP_BUFFERSIZE, 1)
    if auto_exposure is not None:
        cap.set(cv2.CAP_PROP_AUTO_EXPOSURE, auto_exposure)
    for _ in range(10):
        cap.read()
    frames, start = 0, time.perf_counter()
    while time.perf_counter() - start < SECONDS:
        ok, frame = cap.read()
        if ok:
            frames += 1
    elapsed = time.perf_counter() - start
    got = "".join(chr((int(cap.get(cv2.CAP_PROP_FOURCC)) >> (8 * i)) & 255) for i in range(4))
    exposure = cap.get(cv2.CAP_PROP_EXPOSURE)
    cap.release()
    return f"{frames / elapsed:5.1f} fps  (format {got!r}, driver fps {cap_fps_text(fps)}, exposure {exposure})"


def cap_fps_text(fps: int | None) -> str:
    return "default" if fps is None else str(fps)


for name, backend in (("DSHOW", cv2.CAP_DSHOW), ("MSMF", cv2.CAP_MSMF)):
    for fourcc in (None, "MJPG", "YUY2"):
        for fps in (None, 30):
            label = f"{name:5} fourcc={fourcc or 'default':7} fps={fps or 'default'}"
            print(f"{label:42} -> {measure(backend, fourcc, fps)}", flush=True)
