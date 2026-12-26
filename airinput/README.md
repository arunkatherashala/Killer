# airinput: a virtual mouse and keyboard for your hands

Point at the screen with a fingertip to move the cursor, pinch to click, and type on an on-screen keyboard by
pinching keys in the air. The logic is written in **Killer** (the language in `..\..\asistand_ki\SOURCE\src\v2-rust\killer`);
only the camera and the hand-landmark model run in Python.

```
camera -> tracker\tracker.py (OpenCV + ONNX hand models) --UDP JSON, port 47000--> airmouse.killer (Killer)
                                                                                    |-- lib\input.killer     mouse / keys through user32.dll (FFI)
                                                                                    |-- lib\core.killer      gestures, pinch, dwell, key presses
                                                                                    |-- lib\keyboard.killer  layout and drawing (overlay_* builtins)
```

## Setup and run (Windows)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\setup.ps1   # conda env (conda-forge) + models, once
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\run.ps1     # tracker + air mouse
#   options: -Seconds 60  -Log logs\session.jsonl  -Hands 2  -Camera 0  -NoPreview  -Killer <path to killer.exe>
```

PyPI may be blocked on a company network: the environment comes from conda-forge on purpose. You need a
`killer.exe` release build (`cargo build --release --bin killer` in the Killer folder).

## Using it

- **Mouse mode.** Point with your index finger: the cursor follows. Pinch thumb to index finger = left click
  (hold and move = drag); thumb to middle finger = right click; index and middle fingers moving up or down = scroll.
  With two hands the right hand points and the left hand's pinch clicks, so the pointer does not move while you click.
- **Keyboard mode.** Hold the pointer on the big **Keyboard** panel at the right screen edge for 1.2 s (or pinch it).
  Hover a key and pinch to type it; both hands can type at once; Shift is sticky for one key. Hold the pointer on the
  **Mouse** key for 2.5 s (a bar fills) to go back. The longer hold is deliberate: a resting hand drifts onto that key.
- No hand *pose* switches modes: poses were measured to be unreliable (an open hand was detected in about 56 % of frames).
- If the tracker stops sending frames for 400 ms the mouse button is released and hands are forgotten (a watchdog),
  so a stalled camera can never leave a button stuck down.

Tuning lives in `default_config()` in `lib\core.killer` (`pinch_down`, `pinch_up`, `dwell_ms`, `leave_dwell_ms`,
`key_refractory_ms`, `slop`, the active area of the camera image, filter `min_cutoff` / `beta`).

## Tests

```powershell
killer test tests                                   # 62 Killer tests: geometry, input, gestures, keyboard, watchdog logic
.\.conda\python.exe -m unittest tests.test_hand_tracker tests.test_gaze
powershell -File tests\watchdog_check.ps1           # end to end: a frozen tracker must release the button
```

## Debug logs and tools

`run.ps1 -Log logs\x.jsonl` writes one JSON line per frame (hands, pointer, hover, actions). Tools in `tools\`:
`analyze_log.py`, `analyze_modes.py` (what happened around each mode switch), `analyze_keys.py` (steadiness of the
hovered key before each key press), `dwell_before_switch.py`, `pinch_attempts.py`, `tune_filter.py`,
`camera_fps.py` / `camera_stalls.py`, `record_poses.py` / `analyze_poses.py` / `fit_open_hand.py`.

## Eye gaze (experimental)

`tracker\face_tracker.py`, `iris.py`, `gaze.py` and `tools\gaze_calibrate.py` estimate where you look from the iris
position (MediaPipe face landmarks and iris model through OpenCV). Models are downloaded by `scripts\get_models.ps1`.
Status: the first calibration round was **worse than guessing the screen centre** (mean error 994 px against 644 px),
so it is not wired into the air mouse. A second round at 1080p with iris refinement has not been run yet; expect
coarse accuracy at best, a helper for the hand rather than a replacement.

## Known limits

- Needs light: with the room dark the camera frame is black (one RGB camera, no infrared).
- Typing accuracy depends on how steady your pointing hand is; logs from real sessions drove the thresholds, but they
  came from one person and one camera.
- Windows only (`user32.dll` through Killer's FFI); the screen is assumed DPI-aware (the code calls `SetProcessDPIAware`).
- Hand models are the MediaPipe palm and handpose ONNX files from the OpenCV Zoo (Apache-2.0), vendored under `vendor\`.
