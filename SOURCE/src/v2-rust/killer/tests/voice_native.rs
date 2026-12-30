//! `voice_*` on a synthesized WAV file (no microphone needed): the Windows speech synthesizer reads a few
//! commands into a WAV, the Windows recognizer must hear them back through the hand-written SAPI bindings.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "killer_voice_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A 16 kHz mono WAV of `sentences` spoken with a pause between them; None when the synthesizer is unavailable.
fn speak(dir: &Path, sentences: &[&str]) -> Option<PathBuf> {
    let wav = dir.join("speech.wav");
    let appends: String = sentences
        .iter()
        .map(|s| format!("$pb.AppendText('{s}'); $pb.AppendBreak([TimeSpan]::FromMilliseconds(900)); "))
        .collect();
    let script = format!(
        "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $f = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); \
         $s.SetOutputToWaveFile('{}', $f); $pb = New-Object System.Speech.Synthesis.PromptBuilder; {appends} $s.Speak($pb); $s.Dispose()",
        wav.display()
    );
    let ok = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    (ok && wav.exists()).then_some(wav)
}

fn run(dir: &Path, src: &str) -> (bool, String, String) {
    let file = dir.join("t.killer");
    std::fs::write(&file, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&file)
        .current_dir(dir)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"),
        String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n"),
    )
}

#[test]
fn the_recognizer_hears_commands_from_a_wav_file() {
    let dir = fresh_dir();
    let Some(wav) = speak(&dir, &["scroll down", "click", "press enter"]) else {
        eprintln!("skipped: no speech synthesizer");
        return;
    };
    let wav = wav.display().to_string().replace('\\', "/");
    let src = format!(
        r#"h = voice_open({{"phrases": ["click", "double click", "scroll up", "scroll down", "press enter", "open notepad"], "wav": "{wav}"}})
heard = []
while true {{
  t = voice_listen(h, 5000)
  if t == false {{ break }}
  if t == null {{ break }}
  push(heard, t)
}}
voice_close(h)
println(heard)
"#
    );
    let (ok, out, err) = run(&dir, &src);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(ok, "{err}\n{out}");
    assert_eq!(out.trim(), "[scroll down, click, press enter]", "{err}");
}

#[test]
fn bad_calls_are_errors() {
    let dir = fresh_dir();
    for (src, want) in [
        ("voice_open(5)", "must be a dict"),
        ("voice_open({\"phrases\": \"click\"})", "array of strings"),
        ("voice_open({})", "phrases"),
        ("voice_listen(99, 10)", "closed"),
        (
            "voice_open({\"phrases\": [\"a\"], \"wav\": \"missing.wav\"})",
            "opening",
        ),
    ] {
        let (ok, _, err) = run(&dir, src);
        assert!(!ok, "{src}");
        assert!(err.contains(want), "{src}: {err}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
