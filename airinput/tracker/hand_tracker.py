"""Hand landmark tracking with the MediaPipe palm detector and hand landmark models.

The models run through OpenCV's dnn module (`vendor/opencv_zoo`). A palm detector finds hands; once a
hand is found its landmarks seed the next frame's crop, so the (more expensive) detector only runs when
a hand is missing or every `detect_every` frames to pick up a second hand.
"""

from __future__ import annotations

import sys
from dataclasses import dataclass
from pathlib import Path

import cv2
import numpy as np

_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(_ROOT / "vendor" / "opencv_zoo"))

from mp_handpose import MPHandPose  # noqa: E402
from mp_palmdet import MPPalmDet  # noqa: E402

PALM_MODEL = "palm_detection_mediapipe_2023feb.onnx"
HAND_MODEL = "handpose_estimation_mediapipe_2023feb.onnx"

# The 7 hand landmarks the palm detector also predicts: wrist, the five finger bases (thumb cmc/mcp,
# index, middle, ring, pinky). The order matches what MPHandPose expects.
PALM_LANDMARK_IDS = [0, 5, 9, 13, 17, 1, 2]

# Layout of the vector MPHandPose.infer returns.
_BBOX = slice(0, 4)
_LANDMARKS = slice(4, 67)
_HANDEDNESS = 130
_CONFIDENCE = 131

# A detected palm that overlaps an already tracked hand by more than this is the same hand.
_SAME_HAND_IOU = 0.3


@dataclass(frozen=True)
class Hand:
    """One tracked hand. `landmarks` is (21, 3): x and y in 0..1 of the frame, z relative to the wrist
    on the same scale as x (negative is toward the camera)."""

    landmarks: np.ndarray
    score: float
    handedness: float  # 0 = left .. 1 = right, as the model sees the image


def iou(a: np.ndarray, b: np.ndarray) -> float:
    """Intersection over union of two [x1, y1, x2, y2] boxes."""
    w = min(a[2], b[2]) - max(a[0], b[0])
    h = min(a[3], b[3]) - max(a[1], b[1])
    if w <= 0 or h <= 0:
        return 0.0
    inter = w * h
    union = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - inter
    return float(inter / union) if union > 0 else 0.0


def palm_from_result(result: np.ndarray) -> np.ndarray:
    """Turn a hand-landmark result into the palm row (bbox, 7 palm points, score) that seeds the next frame."""
    landmarks = result[_LANDMARKS].reshape(21, 3)[PALM_LANDMARK_IDS, :2]
    bbox = np.r_[landmarks.min(axis=0), landmarks.max(axis=0)]
    return np.r_[bbox, landmarks.reshape(-1), result[_CONFIDENCE]]


def hand_from_result(result: np.ndarray, width: int, height: int) -> Hand:
    """Normalise a pixel-space hand-landmark result to a `Hand`."""
    lm = result[_LANDMARKS].reshape(21, 3).astype(np.float64)
    lm[:, 0] /= width
    lm[:, 1] /= height
    lm[:, 2] /= width
    return Hand(landmarks=lm, score=float(result[_CONFIDENCE]), handedness=float(result[_HANDEDNESS]))


def _usable(palm: np.ndarray, width: int, height: int) -> bool:
    """A palm box that lies on the frame and is big enough to crop."""
    x1, y1, x2, y2 = palm[:4]
    return x2 - x1 >= 8 and y2 - y1 >= 8 and x2 > 0 and y2 > 0 and x1 < width and y1 < height


class HandTracker:
    def __init__(
        self,
        model_dir: Path | str = _ROOT / "models",
        max_hands: int = 2,
        detect_every: int = 5,
        palm_score: float = 0.6,
        hand_confidence: float = 0.8,
    ) -> None:
        model_dir = Path(model_dir)
        for name in (PALM_MODEL, HAND_MODEL):
            if not (model_dir / name).is_file():
                raise FileNotFoundError(f"{model_dir / name} is missing: run scripts/get_models.ps1")
        self._palm = MPPalmDet(str(model_dir / PALM_MODEL), scoreThreshold=palm_score)
        self._hand = MPHandPose(str(model_dir / HAND_MODEL), confThreshold=hand_confidence)
        self.max_hands = max_hands
        self.detect_every = max(1, detect_every)
        self._tracks: list[np.ndarray] = []
        self._frames = 0

    def process(self, frame_bgr: np.ndarray) -> list[Hand]:
        """Find the hands in a BGR frame. Returns at most `max_hands`, left-most first."""
        height, width = frame_bgr.shape[:2]
        results: list[np.ndarray] = []

        for palm in self._tracks:
            self._add(results, self._infer_hand(frame_bgr, palm, width, height))

        self._frames += 1
        if len(results) < self.max_hands and (not results or self._frames % self.detect_every == 0):
            palms = self._palm.infer(frame_bgr)
            for palm in palms[np.argsort(-palms[:, -1])]:
                if len(results) >= self.max_hands:
                    break
                if any(iou(palm[:4], r[_BBOX]) > _SAME_HAND_IOU for r in results):
                    continue
                self._add(results, self._infer_hand(frame_bgr, palm, width, height))

        self._tracks = [palm_from_result(r) for r in results]
        results.sort(key=lambda r: r[_LANDMARKS].reshape(21, 3)[0, 0])
        return [hand_from_result(r, width, height) for r in results]

    def _infer_hand(self, frame: np.ndarray, palm: np.ndarray, width: int, height: int) -> np.ndarray | None:
        if not _usable(palm, width, height):
            return None
        try:
            return self._hand.infer(frame, palm)
        except cv2.error:
            # a box that clips down to nothing at the frame edge: treat it as no hand
            return None

    @staticmethod
    def _add(results: list[np.ndarray], result: np.ndarray | None) -> None:
        if result is None:
            return
        if any(iou(result[_BBOX], r[_BBOX]) > 0.5 for r in results):
            return
        results.append(result)
