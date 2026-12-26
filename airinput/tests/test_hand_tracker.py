"""Pure-logic tests for the hand tracker, plus a model smoke test that skips when the models are absent."""

import json
import sys
import unittest
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tracker"))
import hand_tracker as ht  # noqa: E402
import tracker as tk  # noqa: E402

MODELS = Path(__file__).resolve().parent.parent / "models"


def fake_result(offset: float = 0.0, conf: float = 0.95) -> np.ndarray:
    """A 132-long MPHandPose result with landmarks on a diagonal starting at `offset` pixels."""
    lm = np.zeros((21, 3))
    lm[:, 0] = offset + np.arange(21) * 4
    lm[:, 1] = offset + np.arange(21) * 2
    r = np.zeros(132)
    r[0:4] = [lm[:, 0].min(), lm[:, 1].min(), lm[:, 0].max(), lm[:, 1].max()]
    r[4:67] = lm.reshape(-1)
    r[130] = 0.25
    r[131] = conf
    return r


class GeometryTests(unittest.TestCase):
    def test_iou(self):
        a = np.array([0, 0, 10, 10.0])
        self.assertAlmostEqual(ht.iou(a, a), 1.0)
        self.assertAlmostEqual(ht.iou(a, np.array([5, 0, 15, 10.0])), 50 / 150)
        self.assertEqual(ht.iou(a, np.array([20, 20, 30, 30.0])), 0.0)
        self.assertEqual(ht.iou(a, np.array([10, 0, 20, 10.0])), 0.0)  # touching only

    def test_palm_row_layout_matches_what_the_hand_model_expects(self):
        row = ht.palm_from_result(fake_result())
        self.assertEqual(row.shape, (19,))
        lm = fake_result()[4:67].reshape(21, 3)[:, :2]
        pts = row[4:18].reshape(7, 2)
        np.testing.assert_array_equal(pts, lm[ht.PALM_LANDMARK_IDS])
        np.testing.assert_array_equal(row[:2], pts.min(axis=0))
        np.testing.assert_array_equal(row[2:4], pts.max(axis=0))
        self.assertEqual(row[18], 0.95)

    def test_hand_is_normalised_to_the_frame(self):
        hand = ht.hand_from_result(fake_result(), 640, 480)
        self.assertEqual(hand.landmarks.shape, (21, 3))
        self.assertAlmostEqual(hand.landmarks[20, 0], 80 / 640)
        self.assertAlmostEqual(hand.landmarks[20, 1], 40 / 480)
        self.assertEqual(hand.handedness, 0.25)
        self.assertEqual(hand.score, 0.95)

    def test_unusable_palm_boxes_are_rejected(self):
        ok = np.array([100, 100, 160, 160.0])
        self.assertTrue(ht._usable(ok, 640, 480))
        self.assertFalse(ht._usable(np.array([100, 100, 104, 160.0]), 640, 480))  # too thin
        self.assertFalse(ht._usable(np.array([-50, -50, -10, -10.0]), 640, 480))  # off the frame
        self.assertFalse(ht._usable(np.array([700, 100, 760, 160.0]), 640, 480))


class PacketTests(unittest.TestCase):
    def test_packet_round_trips_and_is_one_line(self):
        hand = ht.hand_from_result(fake_result(), 640, 480)
        raw = tk.encode_packet([hand], 640, 480, 1234)
        self.assertTrue(raw.endswith(b"\n"))
        self.assertEqual(raw.count(b"\n"), 1)
        msg = json.loads(raw)
        self.assertEqual((msg["v"], msg["t"], msg["w"], msg["h"]), (1, 1234, 640, 480))
        self.assertEqual(len(msg["hands"]), 1)
        self.assertEqual(len(msg["hands"][0]["lm"]), 21)
        self.assertEqual(len(msg["hands"][0]["lm"][0]), 3)

    def test_no_hands_is_an_empty_list(self):
        self.assertEqual(json.loads(tk.encode_packet([], 640, 480, 1))["hands"], [])


@unittest.skipUnless((MODELS / ht.PALM_MODEL).is_file() and (MODELS / ht.HAND_MODEL).is_file(), "models not downloaded")
class ModelSmokeTests(unittest.TestCase):
    def test_blank_and_noise_frames_find_no_hand_and_do_not_raise(self):
        tracker = ht.HandTracker(MODELS)
        rng = np.random.default_rng(1)
        for frame in (np.zeros((480, 640, 3), np.uint8), rng.integers(0, 255, (480, 640, 3), dtype=np.uint8)):
            for _ in range(3):
                self.assertEqual(tracker.process(frame), [])

    def test_missing_models_are_reported_clearly(self):
        with self.assertRaisesRegex(FileNotFoundError, "get_models"):
            ht.HandTracker(MODELS / "does-not-exist")


if __name__ == "__main__":
    unittest.main()
