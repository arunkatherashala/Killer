# Vendored: OpenCV Zoo MediaPipe hand models, pre/post-processing

`mp_palmdet.py` and `mp_handpose.py` are unmodified copies from
<https://github.com/opencv/opencv_zoo> (`models/palm_detection_mediapipe` and
`models/handpose_estimation_mediapipe`), licensed under Apache-2.0 (see `LICENSE`).
They hold the exact anchor table and the crop/rotate/de-rotate maths the MediaPipe models need, so
they are kept as they are. The ONNX weights themselves are not committed: run
`scripts/get_models.ps1` to download them into `models/`.
