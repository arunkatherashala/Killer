"""Record labelled hand poses from the webcam, to tune the finger and gesture detectors on real data.

    python tools/record_poses.py [--seconds 6] [--out logs/poses.jsonl]

The preview window tells you which pose to hold (with a countdown, then a recording phase). Hold the pose with
BOTH hands in view, as the on-screen text says. Every recorded frame is one JSON line:
    {"pose": "open", "w": 640, "h": 480, "hands": [{"lm": [[x, y, z] * 21], "score": 0.99}]}
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import time
from pathlib import Path

os.environ.setdefault("OPENCV_VIDEOIO_MSMF_ENABLE_HW_TRANSFORMS", "0")
import cv2

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tracker"))
from hand_tracker import HandTracker  # noqa: E402

POSES = [
    ("open", "OPEN: both hands, all fingers spread, palms to the camera"),
    ("fist", "FIST: both hands closed"),
    ("point", "POINT: both hands, only the index finger up"),
    ("pinch", "PINCH: both hands, thumb touching the index fingertip"),
    ("open_side", "OPEN, edge-on: both hands flat, palms facing each other"),
    ("relaxed", "RELAXED: both hands raised, fingers loosely curled, like resting"),
]
COUNTDOWN = 3.0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--seconds", type=float, default=6.0)
    ap.add_argument("--out", default=str(Path(__file__).resolve().parent.parent / "logs" / "poses.jsonl"))
    args = ap.parse_args()
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)

    cap = cv2.VideoCapture(0, cv2.CAP_MSMF)
    cap.set(cv2.CAP_PROP_FRAME_WIDTH, 640)
    cap.set(cv2.CAP_PROP_FRAME_HEIGHT, 480)
    tracker = HandTracker(max_hands=2)
    counts: dict[str, int] = {}

    with open(args.out, "w", encoding="utf-8") as out:
        for pose, text in POSES:
            start = time.perf_counter()
            while time.perf_counter() - start < COUNTDOWN + args.seconds:
                ok, frame = cap.read()
                if not ok:
                    return 1
                frame = cv2.flip(frame, 1)
                hands = tracker.process(frame)
                elapsed = time.perf_counter() - start
                recording = elapsed >= COUNTDOWN
                if recording:
                    h, w = frame.shape[:2]
                    out.write(json.dumps({
                        "pose": pose, "w": w, "h": h,
                        "hands": [{"lm": [[round(v, 4) for v in p] for p in hd.landmarks.tolist()],
                                   "score": round(hd.score, 3)} for hd in hands],
                    }, separators=(",", ":")) + "\n")
                    counts[pose] = counts.get(pose, 0) + 1
                label = f"{text}   [{'REC' if recording else 'get ready'} {abs(COUNTDOWN - elapsed):.0f}s]  hands: {len(hands)}"
                cv2.rectangle(frame, (0, 0), (frame.shape[1], 34), (0, 0, 160) if recording else (60, 60, 60), -1)
                cv2.putText(frame, label[:78], (6, 23), cv2.FONT_HERSHEY_SIMPLEX, 0.5, (255, 255, 255), 1, cv2.LINE_AA)
                cv2.imshow("record poses", frame)
                if cv2.waitKey(1) & 0xFF in (27, ord("q")):
                    return 1
    cap.release()
    cv2.destroyAllWindows()
    print("recorded frames per pose:", counts, "->", args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
