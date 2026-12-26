//! The ONNX engine against OpenCV: runs the MediaPipe palm and hand models on fixed inputs and compares every output
//! with what OpenCV's dnn module produced (tools/make_onnx_fixtures.py in airinput writes the reference files).
//!
//!   KILLER_ONNX_MODELS   directory with the two .onnx files
//!   KILLER_ONNX_FIXTURES directory written by make_onnx_fixtures.py
//!
//! Without both variables the test is skipped. Run with `--release -- --nocapture` to see the timings.

use killer_native::onnx_native::{parse_model, Tensor};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

fn dirs() -> Option<(PathBuf, PathBuf)> {
    let models = std::env::var_os("KILLER_ONNX_MODELS")?;
    let fixtures = std::env::var_os("KILLER_ONNX_FIXTURES")?;
    Some((PathBuf::from(models), PathBuf::from(fixtures)))
}

fn read_f32(path: &PathBuf) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn check(case: &str, model_file: &str, in_shape: &[usize], outputs: &[(&str, &[usize], &str)]) {
    let Some((models, fixtures)) = dirs() else {
        eprintln!("onnx_models: KILLER_ONNX_MODELS / KILLER_ONNX_FIXTURES not set, skipping");
        return;
    };
    let bytes = std::fs::read(models.join(model_file)).expect("model file");
    let model = parse_model(&bytes).expect("model parses");
    let x = read_f32(&fixtures.join(format!("{case}_in.f32")));
    let input_name = model.inputs()[0].0.clone();

    let run = || {
        let mut feeds = HashMap::new();
        feeds.insert(
            input_name.clone(),
            Tensor {
                shape: in_shape.to_vec(),
                f: x.clone(),
                i: Vec::new(),
            },
        );
        model.run(feeds).expect("model runs")
    };
    let got = run();
    for (name, shape, file) in outputs {
        let want = read_f32(&fixtures.join(file));
        let (_, t) = got
            .iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("output {name} missing"));
        assert_eq!(&t.shape, shape, "{case}/{name} shape");
        let scale = want.iter().fold(1.0f32, |m, v| m.max(v.abs()));
        let worst = t.f.iter().zip(&want).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        eprintln!("{case}/{name}: max abs error {worst:.6} (values up to {scale:.2})");
        assert!(
            worst <= 1e-3 * scale,
            "{case}/{name}: error {worst} against a scale of {scale}"
        );
    }

    if cfg!(debug_assertions) {
        return; // timings only mean something in a release build
    }
    let mut times: Vec<f64> = (0..10)
        .map(|_| {
            let t0 = Instant::now();
            run();
            t0.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    times.sort_by(|a, b| a.total_cmp(b));
    eprintln!("{case}: median {:.1} ms, best {:.1} ms", times[5], times[0]);
}

#[test]
fn palm_detector_matches_opencv() {
    check(
        "palm",
        "palm_detection_mediapipe_2023feb.onnx",
        &[1, 192, 192, 3],
        &[
            ("Identity", &[1, 2016, 18], "palm_out0.f32"),
            ("Identity_1", &[1, 2016, 1], "palm_out1.f32"),
        ],
    );
}

#[test]
fn hand_landmarks_match_opencv() {
    check(
        "hand",
        "handpose_estimation_mediapipe_2023feb.onnx",
        &[1, 224, 224, 3],
        &[
            ("Identity", &[1, 63], "hand_out0.f32"),
            ("Identity_1", &[1, 1], "hand_out1.f32"),
            ("Identity_2", &[1, 1], "hand_out2.f32"),
            ("Identity_3", &[1, 63], "hand_out3.f32"),
        ],
    );
}
