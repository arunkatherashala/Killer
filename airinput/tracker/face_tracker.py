"""Face and iris landmarks: a YuNet face detector plus the MediaPipe face landmark model (478 points, the last ten
are the irises), both run through OpenCV's dnn module. Once a face is found its landmarks seed the next frame's
crop, so the detector only runs when the face is lost.

Landmark numbering is MediaPipe's. Coordinates returned are in frame pixels.
"""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path

import cv2
import numpy as np

_ROOT = Path(__file__).resolve().parent.parent
FACE_DIR = _ROOT / "models" / "face"
DETECTOR = "face_detection_yunet_2023mar.onnx"
LANDMARKS = "face_landmarks_detector.tflite"
LANDMARKS_TASK_DIR = FACE_DIR / "task"

SIZE = 256
CROP_MARGIN = 1.5      # crop side = this many face sizes, as the landmark model expects a loose crop
PRESENCE_LOGIT = 0.0   # face-presence output below this means the crop holds no face


@dataclass(frozen=True)
class Face:
    """478 landmarks as (x, y, z) in frame pixels (z in the same scale), and the model's confidence."""

    landmarks: np.ndarray
    presence: float


def crop_square(frame: np.ndarray, cx: float, cy: float, side: float) -> tuple[np.ndarray, float, float]:
    """A square crop centred on (cx, cy) with the given side, padded with black where it leaves the frame.
    Returns the crop and the frame position of its top-left corner."""
    side = max(int(round(side)), 8)
    x0, y0 = int(round(cx - side / 2)), int(round(cy - side / 2))
    h, w = frame.shape[:2]
    out = np.zeros((side, side, 3), dtype=frame.dtype)
    sx0, sy0 = max(x0, 0), max(y0, 0)
    sx1, sy1 = min(x0 + side, w), min(y0 + side, h)
    if sx1 > sx0 and sy1 > sy0:
        out[sy0 - y0:sy1 - y0, sx0 - x0:sx1 - x0] = frame[sy0:sy1, sx0:sx1]
    return out, float(x0), float(y0)


def to_frame(raw: np.ndarray, x0: float, y0: float, side: float) -> np.ndarray:
    """Model output (x, y, z in 256-pixel crop units) to frame pixels."""
    scale = side / SIZE
    lm = raw.reshape(-1, 3).astype(np.float64).copy()
    lm[:, 0] = x0 + lm[:, 0] * scale
    lm[:, 1] = y0 + lm[:, 1] * scale
    lm[:, 2] = lm[:, 2] * scale
    return lm


class FaceTracker:
    def __init__(self, face_dir: Path | str = FACE_DIR) -> None:
        face_dir = Path(face_dir)
        for path in (face_dir / DETECTOR, face_dir / "task" / LANDMARKS):
            if not path.is_file():
                raise FileNotFoundError(f"{path} is missing: run scripts/get_models.ps1")
        self._detector = cv2.FaceDetectorYN.create(str(face_dir / DETECTOR), "", (640, 480), 0.7)
        self._net = cv2.dnn.readNetFromTFLite(str(face_dir / "task" / LANDMARKS))
        self._out = self._net.getUnconnectedOutLayersNames()
        self._box: tuple[float, float, float] | None = None  # cx, cy, side of the last good face

    def process(self, frame_bgr: np.ndarray) -> Face | None:
        """The face in the frame, or None."""
        if self._box is None:
            self._box = self._detect(frame_bgr)
            if self._box is None:
                return None
        face = self._landmarks(frame_bgr, *self._box)
        if face is None:
            self._box = None
            return None
        lm = face.landmarks
        xs, ys = lm[:468, 0], lm[:468, 1]
        side = max(xs.max() - xs.min(), ys.max() - ys.min())
        self._box = ((xs.max() + xs.min()) / 2, (ys.max() + ys.min()) / 2, side * CROP_MARGIN)
        return face

    def _detect(self, frame: np.ndarray) -> tuple[float, float, float] | None:
        h, w = frame.shape[:2]
        self._detector.setInputSize((w, h))
        _, faces = self._detector.detect(frame)
        if faces is None or len(faces) == 0:
            return None
        x, y, fw, fh = faces[int(np.argmax(faces[:, -1]))][:4]
        return x + fw / 2, y + fh / 2, max(fw, fh) * CROP_MARGIN * 1.1

    def _landmarks(self, frame: np.ndarray, cx: float, cy: float, side: float) -> Face | None:
        crop, x0, y0 = crop_square(frame, cx, cy, side)
        blob = cv2.cvtColor(cv2.resize(crop, (SIZE, SIZE)), cv2.COLOR_BGR2RGB).astype(np.float32) / 255.0
        self._net.setInput(blob.transpose(2, 0, 1)[None])
        out = self._net.forward(self._out)
        presence = float(out[1].reshape(-1)[0])
        if presence < PRESENCE_LOGIT:
            return None
        return Face(landmarks=to_frame(out[0], x0, y0, crop.shape[0]), presence=presence)
