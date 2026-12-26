"""Webcam hand tracker: sends hand landmarks to a Killer program over UDP and shows a preview.

    python tracker/tracker.py [--camera 0] [--port 47000] [--no-preview] [--no-mirror]

Each frame produces one UDP datagram (JSON, one line):
    {"v": 1, "t": <unix ms the frame was captured>, "lat": <ms spent tracking>, "rd": <ms waiting for the camera>,
     "w": 640, "h": 480,
     "hands": [{"score": 0.97, "handed": 0.1, "lm": [[x, y, z] * 21]}]}
x and y are 0..1 of the frame (mirrored unless --no-mirror, so moving a hand right moves right on
screen), z is relative to the wrist. `hands` is empty when no hand is visible.
"""

from __future__ import annotations

import argparse
import json
import os
import socket
import sys
import threading
import time
from pathlib import Path

# Must be set before OpenCV loads: the Media Foundation backend otherwise spends seconds opening some webcams.
os.environ.setdefault("OPENCV_VIDEOIO_MSMF_ENABLE_HW_TRANSFORMS", "0")

import cv2
import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from hand_tracker import Hand, HandTracker  # noqa: E402

PROTOCOL_VERSION = 1
BACKENDS = {"dshow": cv2.CAP_DSHOW, "msmf": cv2.CAP_MSMF, "any": cv2.CAP_ANY}

# Bones of the hand skeleton, for the preview.
_BONES = [
    (0, 1), (1, 2), (2, 3), (3, 4), (0, 5), (5, 6), (6, 7), (7, 8), (5, 9), (9, 10), (10, 11), (11, 12),
    (9, 13), (13, 14), (14, 15), (15, 16), (13, 17), (17, 18), (18, 19), (19, 20), (0, 17),
]


def encode_packet(hands: list[Hand], width: int, height: int, captured_ms: int, latency_ms: float = 0.0,
                  read_ms: float = 0.0) -> bytes:
    """One datagram for a frame. `captured_ms` is when the frame was read from the camera; `latency_ms` is how
    long tracking it took and `read_ms` how long the camera made us wait for it."""
    payload = {
        "v": PROTOCOL_VERSION,
        "t": captured_ms,
        "lat": round(latency_ms, 1),
        "rd": round(read_ms, 1),
        "w": width,
        "h": height,
        "hands": [
            {
                "score": round(h.score, 3),
                "handed": round(h.handedness, 3),
                "lm": np.round(h.landmarks, 4).tolist(),
            }
            for h in hands
        ],
    }
    return (json.dumps(payload, separators=(",", ":")) + "\n").encode("utf-8")


def draw_hands(frame: np.ndarray, hands: list[Hand], fps: float) -> None:
    height, width = frame.shape[:2]
    for hand in hands:
        pts = (hand.landmarks[:, :2] * [width, height]).astype(int)
        for a, b in _BONES:
            cv2.line(frame, tuple(pts[a]), tuple(pts[b]), (80, 200, 120), 2, cv2.LINE_AA)
        for i, p in enumerate(pts):
            cv2.circle(frame, tuple(p), 5 if i in (4, 8, 12) else 3, (40, 120, 255), -1, cv2.LINE_AA)
    cv2.putText(frame, f"{fps:4.1f} fps  hands: {len(hands)}", (10, 24), cv2.FONT_HERSHEY_SIMPLEX, 0.7,
                (255, 255, 255), 2, cv2.LINE_AA)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--camera", type=int, default=0, help="camera index (default 0)")
    p.add_argument("--backend", choices=sorted(BACKENDS), default="msmf",
                   help="capture backend (default msmf: DirectShow delivers only 15 fps on many webcams)")
    p.add_argument("--port", type=int, default=47000, help="UDP port on 127.0.0.1 (default 47000)")
    p.add_argument("--max-hands", type=int, default=2, choices=(1, 2))
    p.add_argument("--no-preview", action="store_true", help="do not open the preview window")
    p.add_argument("--no-mirror", action="store_true", help="send the image as the camera sees it")
    p.add_argument("--seconds", type=float, default=0, help="stop after this many seconds (0 = until q/Esc)")
    return p.parse_args(argv)


def run_at_full_speed() -> None:
    """Keep Windows from slowing this process down. Windows 11 puts background and minimised processes on
    efficiency cores at low clocks (EcoQoS), which shows up as seconds-long stalls in a real-time tracker."""
    if sys.platform != "win32":
        return
    import ctypes

    class PowerThrottlingState(ctypes.Structure):
        _fields_ = [("Version", ctypes.c_ulong), ("ControlMask", ctypes.c_ulong), ("StateMask", ctypes.c_ulong)]

    kernel32 = ctypes.windll.kernel32
    kernel32.GetCurrentProcess.restype = ctypes.c_void_p
    process = kernel32.GetCurrentProcess()
    state = PowerThrottlingState(Version=1, ControlMask=1, StateMask=0)  # execution speed: throttling off
    kernel32.SetProcessInformation(ctypes.c_void_p(process), 4, ctypes.byref(state), ctypes.sizeof(state))
    kernel32.SetPriorityClass(ctypes.c_void_p(process), 0x00008000)  # ABOVE_NORMAL_PRIORITY_CLASS


class Preview:
    """The preview window, on its own thread. Windows runs a modal loop while a window is being dragged or a
    mouse button is held on its title bar, which blocks the thread that owns the window. The air mouse presses
    the real mouse button wherever the cursor is, so if that is on this window the owning thread freezes until
    the button is released. Keeping the window off the tracking thread means tracking (and so the release) goes on."""

    def __init__(self) -> None:
        self._frame: np.ndarray | None = None
        self._lock = threading.Lock()
        self.quit = threading.Event()
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, name="preview", daemon=True)
        self._thread.start()

    def show(self, frame: np.ndarray, hands: list[Hand], fps: float) -> None:
        drawn = frame.copy()
        draw_hands(drawn, hands, fps)
        with self._lock:
            self._frame = drawn

    def _run(self) -> None:
        name = "airinput tracker"
        while not self._stop.is_set():
            with self._lock:
                frame, self._frame = self._frame, None
            if frame is not None:
                cv2.imshow(name, frame)
            if cv2.waitKey(15) & 0xFF in (27, ord("q")):
                self.quit.set()
        cv2.destroyAllWindows()

    def close(self) -> None:
        self._stop.set()
        self._thread.join(timeout=2)


def run(args: argparse.Namespace) -> int:
    run_at_full_speed()
    tracker = HandTracker(max_hands=args.max_hands)
    cap = cv2.VideoCapture(args.camera, BACKENDS[args.backend])
    if not cap.isOpened():
        print(f"cannot open camera {args.camera}", file=sys.stderr)
        return 1
    cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
    cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 480)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    target = ("127.0.0.1", args.port)
    print(f"tracking: camera {args.camera} -> udp://127.0.0.1:{args.port}"
          f"{'' if args.no_preview else '  (q or Esc in the preview window quits)'}")

    preview = None if args.no_preview else Preview()
    started = last = time.perf_counter()
    fps = 0.0
    frames = with_hand = 0
    try:
        while (args.seconds <= 0 or time.perf_counter() - started < args.seconds) and not (preview and preview.quit.is_set()):
            before_read = time.perf_counter()
            ok, frame = cap.read()
            captured_ms = int(time.time() * 1000)
            read_ms = (time.perf_counter() - before_read) * 1000
            if read_ms > 1000:
                print(f"tracker: camera read took {read_ms:.0f} ms at {time.perf_counter() - started:.1f} s", flush=True)
            if not ok:
                print("camera stopped delivering frames", file=sys.stderr)
                return 1
            if not args.no_mirror:
                frame = cv2.flip(frame, 1)
            started_track = time.perf_counter()
            hands = tracker.process(frame)
            latency_ms = (time.perf_counter() - started_track) * 1000
            height, width = frame.shape[:2]
            sock.sendto(encode_packet(hands, width, height, captured_ms, latency_ms, read_ms), target)
            frames += 1
            with_hand += bool(hands)

            now = time.perf_counter()
            fps = 0.9 * fps + 0.1 / max(now - last, 1e-6) if fps else 1 / max(now - last, 1e-6)
            last = now
            if preview:
                preview.show(frame, hands, fps)
    except KeyboardInterrupt:
        pass
    finally:
        cap.release()
        sock.close()
        if preview:
            preview.close()
        elapsed = max(time.perf_counter() - started, 1e-6)
        print(f"tracker: {frames} frames, {frames / elapsed:.1f} fps, hand in {with_hand} ({100 * with_hand / max(frames, 1):.0f}%)")
    return 0


if __name__ == "__main__":
    sys.exit(run(parse_args()))
