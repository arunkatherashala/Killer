"""From face landmarks to a point on the screen.

`gaze_features` turns the 478 landmarks into a short vector (where each iris sits in its eye, which way the head
is turned, where the face is in the frame). `GazeModel` is a ridge regression from that vector to a screen position,
fitted on a calibration where the user looks at known points. The solver is plain Python: the matrices are about
10 x 10, and it keeps the module free of BLAS.
"""

from __future__ import annotations

import json
import math
from dataclasses import dataclass
from pathlib import Path

import numpy as np

# MediaPipe face mesh indices. "Image left / right" are as they appear in the (mirrored) frame.
EYES = {
    # name: (corner a, corner b, upper lid, lower lid, iris centre)
    "subject_right": (33, 133, 159, 145, 468),
    "subject_left": (263, 362, 386, 374, 473),
}
NOSE_TIP, CHEEK_A, CHEEK_B = 1, 234, 454
FEATURE_NAMES = ["h_a", "v_a", "h_b", "v_b", "yaw", "pitch", "yaw_z", "face_x", "face_y", "scale"]
BLINK_OPENNESS = 0.14   # lid gap / eye width below this is a blink or a squint: no usable reading


def _eye(lm: np.ndarray, spec: tuple[int, int, int, int, int]) -> tuple[float, float, float] | None:
    """(horizontal, vertical, openness) of one iris within its eye, all in eye widths."""
    a, b, up, low, iris = spec
    ca, cb = lm[a][:2], lm[b][:2]
    left, right = (ca, cb) if ca[0] <= cb[0] else (cb, ca)
    axis = right - left
    width = float(np.hypot(axis[0], axis[1]))
    if width < 1e-6:
        return None
    ux = axis / width
    perp = np.array([-ux[1], ux[0]])
    d = lm[iris][:2] - (left + right) / 2
    openness = abs(float(lm[up][1] - lm[low][1])) / width
    horizontal = float(d[0] * ux[0] + d[1] * ux[1]) / width
    vertical = float(d[0] * perp[0] + d[1] * perp[1]) / width
    return horizontal, vertical, openness


def gaze_features(lm: np.ndarray, frame_w: int, frame_h: int) -> list[float] | None:
    """The feature vector for one frame, or None when the reading is unusable (blink, degenerate face)."""
    eyes = []
    for spec in EYES.values():
        e = _eye(lm, spec)
        if e is None or e[2] < BLINK_OPENNESS:
            return None
        eyes.append(e)
    face_w = float(abs(lm[CHEEK_B][0] - lm[CHEEK_A][0]))
    if face_w < 1e-6:
        return None
    mid_cheek_x = (lm[CHEEK_A][0] + lm[CHEEK_B][0]) / 2
    eye_mid_y = (lm[33][1] + lm[263][1]) / 2
    yaw = float(lm[NOSE_TIP][0] - mid_cheek_x) / face_w
    pitch = float(lm[NOSE_TIP][1] - eye_mid_y) / face_w
    yaw_z = float(lm[CHEEK_B][2] - lm[CHEEK_A][2]) / face_w
    xs, ys = lm[:468, 0], lm[:468, 1]
    return [
        eyes[0][0], eyes[0][1], eyes[1][0], eyes[1][1],
        yaw, pitch, yaw_z,
        float((xs.min() + xs.max()) / 2) / frame_w, float((ys.min() + ys.max()) / 2) / frame_h,
        face_w / frame_w,
    ]


def solve(a: list[list[float]], b: list[float]) -> list[float]:
    """Solve a x = b by Gaussian elimination with partial pivoting."""
    n = len(b)
    m = [row[:] + [b[i]] for i, row in enumerate(a)]
    for col in range(n):
        pivot = max(range(col, n), key=lambda r: abs(m[r][col]))
        if abs(m[pivot][col]) < 1e-12:
            raise ValueError("singular system")
        m[col], m[pivot] = m[pivot], m[col]
        for r in range(col + 1, n):
            f = m[r][col] / m[col][col]
            for c in range(col, n + 1):
                m[r][c] -= f * m[col][c]
    x = [0.0] * n
    for r in range(n - 1, -1, -1):
        x[r] = (m[r][n] - sum(m[r][c] * x[c] for c in range(r + 1, n))) / m[r][r]
    return x


@dataclass
class GazeModel:
    """A linear map from standardised features to a screen position in 0..1 of each axis."""

    mean: list[float]
    std: list[float]
    wx: list[float]   # weights, the last entry is the bias
    wy: list[float]

    @staticmethod
    def fit(features: list[list[float]], targets: list[tuple[float, float]], ridge: float = 0.05) -> "GazeModel":
        n, k = len(features), len(features[0])
        if n < k + 1:
            raise ValueError(f"need at least {k + 1} calibration points, got {n}")
        mean = [sum(f[j] for f in features) / n for j in range(k)]
        std = [max(math.sqrt(sum((f[j] - mean[j]) ** 2 for f in features) / n), 1e-9) for j in range(k)]
        rows = [[(f[j] - mean[j]) / std[j] for j in range(k)] + [1.0] for f in features]
        k1 = k + 1

        def ridge_solve(y: list[float]) -> list[float]:
            ata = [[sum(r[i] * r[j] for r in rows) + (ridge * n if i == j and i < k else 0.0) for j in range(k1)] for i in range(k1)]
            aty = [sum(r[i] * yy for r, yy in zip(rows, y)) for i in range(k1)]
            return solve(ata, aty)

        return GazeModel(mean, std, ridge_solve([t[0] for t in targets]), ridge_solve([t[1] for t in targets]))

    def predict(self, f: list[float]) -> tuple[float, float]:
        z = [(f[j] - self.mean[j]) / self.std[j] for j in range(len(self.mean))] + [1.0]
        return sum(w * v for w, v in zip(self.wx, z)), sum(w * v for w, v in zip(self.wy, z))

    def save(self, path: Path | str) -> None:
        Path(path).write_text(json.dumps(self.__dict__), encoding="utf-8")

    @staticmethod
    def load(path: Path | str) -> "GazeModel":
        return GazeModel(**json.loads(Path(path).read_text(encoding="utf-8")))
