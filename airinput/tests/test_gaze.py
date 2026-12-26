"""Tests for the gaze features and the calibration regression, on synthetic faces (no camera, no models)."""

import random
import sys
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tracker"))
import gaze  # noqa: E402


def synthetic_face(iris_h=0.0, iris_v=0.0, yaw=0.0, open_=0.3, cx=320.0, cy=240.0, scale=1.0) -> np.ndarray:
    """478 landmarks: a face of about 200 px at scale 1 with both eyes' corners, lids and irises placed.
    iris_h / iris_v shift both irises (fractions of the eye width); yaw shifts the nose."""
    lm = np.zeros((478, 3))
    lm[:468, 0], lm[:468, 1] = cx, cy
    half = 100 * scale
    lm[234] = [cx - half, cy, 0]
    lm[454] = [cx + half, cy, 0]
    lm[1] = [cx + yaw * 2 * half, cy + 30 * scale, 0]
    ew = 40 * scale
    for (a, b, up, low, iris), centre in zip(gaze.EYES.values(), (cx - 55 * scale, cx + 55 * scale)):
        ey = cy - 40 * scale
        lm[a] = [centre - ew / 2, ey, 0]
        lm[b] = [centre + ew / 2, ey, 0]
        lm[up] = [centre, ey - open_ * ew / 2, 0]
        lm[low] = [centre, ey + open_ * ew / 2, 0]
        lm[iris] = [centre + iris_h * ew, ey + iris_v * ew, 0]
    # spread the face outline so the bounding box is meaningful
    lm[0, :2] = [cx - half, cy - 110 * scale]
    lm[2, :2] = [cx + half, cy + 110 * scale]
    return lm


class FeatureTests(unittest.TestCase):
    def test_iris_position_is_read_in_eye_widths_and_the_same_for_both_eyes(self):
        f = gaze.gaze_features(synthetic_face(iris_h=0.2, iris_v=-0.1), 640, 480)
        self.assertAlmostEqual(f[0], 0.2, places=3)
        self.assertAlmostEqual(f[2], 0.2, places=3)
        self.assertAlmostEqual(f[1], -0.1, places=3)
        self.assertAlmostEqual(f[3], -0.1, places=3)

    def test_features_do_not_depend_on_the_face_size_or_position_in_the_eye_terms(self):
        a = gaze.gaze_features(synthetic_face(iris_h=0.15), 640, 480)
        b = gaze.gaze_features(synthetic_face(iris_h=0.15, scale=1.7, cx=200, cy=300), 640, 480)
        for i in range(4):
            self.assertAlmostEqual(a[i], b[i], places=3)
        self.assertGreater(b[9], a[9])  # but the scale feature grows when the face is closer

    def test_head_turn_shows_in_yaw(self):
        left = gaze.gaze_features(synthetic_face(yaw=-0.1), 640, 480)[4]
        right = gaze.gaze_features(synthetic_face(yaw=0.1), 640, 480)[4]
        self.assertLess(left, 0)
        self.assertGreater(right, 0)

    def test_a_blink_gives_no_reading(self):
        self.assertIsNone(gaze.gaze_features(synthetic_face(open_=0.05), 640, 480))
        self.assertIsNotNone(gaze.gaze_features(synthetic_face(open_=0.3), 640, 480))


class SolverTests(unittest.TestCase):
    def test_solve_matches_a_known_answer(self):
        x = gaze.solve([[2.0, 1.0, 0.0], [1.0, 3.0, 1.0], [0.0, 1.0, 4.0]], [3.0, 8.0, 11.0])
        for got, want in zip(x, (2 / 3, 5 / 3, 7 / 3)):
            self.assertAlmostEqual(got, want, places=9)

    def test_solve_needs_pivoting(self):
        x = gaze.solve([[0.0, 1.0], [1.0, 0.0]], [2.0, 3.0])
        self.assertEqual([round(v, 9) for v in x], [3.0, 2.0])

    def test_singular_systems_are_reported(self):
        with self.assertRaises(ValueError):
            gaze.solve([[1.0, 2.0], [2.0, 4.0]], [1.0, 2.0])


class ModelTests(unittest.TestCase):
    def setUp(self):
        rng = random.Random(7)
        self.feats, self.targets = [], []
        for _ in range(40):
            f = [rng.uniform(-0.3, 0.3), rng.uniform(-0.2, 0.2), rng.uniform(-0.3, 0.3), rng.uniform(-0.2, 0.2),
                 rng.uniform(-0.1, 0.1), rng.uniform(0.1, 0.3), rng.uniform(-0.05, 0.05),
                 rng.uniform(0.4, 0.6), rng.uniform(0.4, 0.6), rng.uniform(0.25, 0.35)]
            self.feats.append(f)
            self.targets.append((0.5 + 1.2 * (f[0] + f[2]) / 2 + 0.8 * f[4], 0.5 + 1.5 * (f[1] + f[3]) / 2 - 0.4 * f[5] + 0.2))

    def test_fit_recovers_a_linear_mapping(self):
        model = gaze.GazeModel.fit(self.feats, self.targets, ridge=1e-6)
        for f, t in zip(self.feats, self.targets):
            px, py = model.predict(f)
            self.assertAlmostEqual(px, t[0], places=3)
            self.assertAlmostEqual(py, t[1], places=3)

    def test_too_few_points_are_refused(self):
        with self.assertRaisesRegex(ValueError, "at least"):
            gaze.GazeModel.fit(self.feats[:5], self.targets[:5])

    def test_save_and_load_round_trip(self):
        model = gaze.GazeModel.fit(self.feats, self.targets)
        path = Path(__file__).with_name("_model_tmp.json")
        try:
            model.save(path)
            again = gaze.GazeModel.load(path)
        finally:
            path.unlink(missing_ok=True)
        self.assertEqual(model.predict(self.feats[0]), again.predict(self.feats[0]))

    def test_ridge_keeps_a_constant_feature_harmless(self):
        feats = [f[:] for f in self.feats]
        for f in feats:
            f[6] = 0.0
        model = gaze.GazeModel.fit(feats, self.targets, ridge=0.05)
        px, py = model.predict(feats[0])
        self.assertTrue(abs(px - self.targets[0][0]) < 0.1 and abs(py - self.targets[0][1]) < 0.1)


if __name__ == "__main__":
    unittest.main()
