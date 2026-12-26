"""Refine the iris centre with MediaPipe's iris landmark model on a high-resolution crop of each eye.

The face landmark model sees the whole face at 256 x 256 pixels, so an iris is a handful of pixels and its
centre jitters. This crops each eye from the full-resolution frame (levelled along the eye corners) to 64 x 64,
runs the iris model, and maps the iris centre back to frame pixels.
"""

from __future__ import annotations

from pathlib import Path

import cv2
import numpy as np

from gaze import EYES
IRIS_MODEL = Path(__file__).resolve().parent.parent / "models" / "face" / "iris_landmark.tflite"
SIZE = 64
SCALE = 2.3   # crop side in eye widths

# The model was trained on one eye; the other is mirrored. Found by checking which orientation agrees with the face
# mesh's own iris on a real frame (agreement within 2 px at 1080p; the wrong orientation is off by 3-5 px).
EYE_FLIP = [(EYES["subject_right"], True), (EYES["subject_left"], False)]


class IrisRefiner:
    def __init__(self, path: Path | str = IRIS_MODEL) -> None:
        if not Path(path).is_file():
            raise FileNotFoundError(f"{path} is missing: run scripts/get_models.ps1")
        self._net = cv2.dnn.readNetFromTFLite(str(path))
        self._out = self._net.getUnconnectedOutLayersNames()

    def eye_matrix(self, corner_a: np.ndarray, corner_b: np.ndarray, flip: bool) -> tuple[np.ndarray, float]:
        """The 2x3 affine map from frame pixels to the 64 x 64 eye crop: levelled along the corners, scaled so the
        crop spans SCALE eye widths. `flip` mirrors it (the model expects one particular eye)."""
        left, right = (corner_a, corner_b) if corner_a[0] <= corner_b[0] else (corner_b, corner_a)
        centre = (left + right) / 2
        axis = right - left
        width = float(np.hypot(axis[0], axis[1]))
        angle = float(np.degrees(np.arctan2(axis[1], axis[0])))
        m = cv2.getRotationMatrix2D((float(centre[0]), float(centre[1])), angle, SIZE / (SCALE * width))
        m[0, 2] += SIZE / 2 - centre[0]
        m[1, 2] += SIZE / 2 - centre[1]
        if flip:
            m[0] = -m[0]
            m[0, 2] += SIZE
        return m, width

    def iris_centre(self, frame: np.ndarray, corner_a: np.ndarray, corner_b: np.ndarray, flip: bool) -> np.ndarray | None:
        """The iris centre in frame pixels, or None."""
        m, _ = self.eye_matrix(corner_a, corner_b, flip)
        crop = cv2.warpAffine(frame, m, (SIZE, SIZE), flags=cv2.INTER_AREA, borderMode=cv2.BORDER_REPLICATE)
        blob = cv2.cvtColor(crop, cv2.COLOR_BGR2RGB).astype(np.float32) / 255.0
        self._net.setInput(blob.transpose(2, 0, 1)[None])
        outputs = dict(zip(self._out, self._net.forward(self._out)))
        iris = outputs["output_iris"].reshape(-1, 3)
        if iris.shape[0] < 1:
            return None
        inverse = cv2.invertAffineTransform(m)
        x, y = float(iris[0][0]), float(iris[0][1])
        return np.array([inverse[0, 0] * x + inverse[0, 1] * y + inverse[0, 2],
                         inverse[1, 0] * x + inverse[1, 1] * y + inverse[1, 2]])

    def refine(self, frame: np.ndarray, landmarks: np.ndarray) -> np.ndarray:
        """A copy of the face landmarks with both iris centres (468, 473) replaced by the refined ones."""
        out = landmarks.copy()
        for spec, flip in EYE_FLIP:
            corner_a, corner_b, _, _, iris = spec
            centre = self.iris_centre(frame, landmarks[corner_a][:2], landmarks[corner_b][:2], flip)
            if centre is not None:
                out[iris][:2] = centre
        return out
