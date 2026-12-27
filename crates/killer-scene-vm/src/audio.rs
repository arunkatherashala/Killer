//! Sound blocks of the language: generated sounds, audio tracks and the mix.
//!
//! ```text
//! sound "Laser" {
//!   duration 0.4
//!   tone 1800, to = 200, wave = "saw", gain = -6, attack = 0.005, release = 0.3
//!   noise "white", at = 0, for = 0.1, below = 6000, below_to = 800, above = 200, seed = 7, release = 0.1
//! }
//! audio "Battle" {
//!   bus effects
//!   gain -3
//!   pan -0.2
//!   play "Laser", shot = "Hello", at = 1.5, gain = -2, pan = 0.4
//!   play "whoosh", at = 3
//! }
//! audio "Score" {
//!   bus music
//!   play "music/theme.ogg", from = 2, for = 20, loop, fade_in = 1, fade_out = 3
//! }
//! mix {
//!   music -6
//!   effects 0
//!   voice 0
//!   master -1
//! }
//! ```
//!
//! Times are seconds, `gain` and the mix are decibels. `play` takes a sound, a
//! file below the project folder, or a name from `killer/studio/sounds.killer`.

use crate::stage::{number, quoted, Args};
use crate::timeline::Open;
use crate::{content, suggest, Expr, Interpreter, Result, ScriptError, Value};
use killer_core::audio::*;
use std::fmt::Write;

fn fail<T>(text: impl Into<String>) -> Result<T> {
    Err(ScriptError(text.into()))
}

/// The value of a list like [`WAVES`] with this name.
fn choice<T: Copy>(what: &str, name: &str, all: &[(&str, T)]) -> Result<T> {
    match all.iter().find(|(n, _)| *n == name) {
        Some((_, v)) => Ok(*v),
        None => {
            let known: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
            fail(format!("{what}: '{name}' is not one of {}", known.join(", ")))
        }
    }
}

fn name_of<T: PartialEq>(v: T, all: &[(&'static str, T)]) -> &'static str {
    all.iter().find(|(_, x)| *x == v).map_or("", |(n, _)| n)
}

/// A line inside a `sound`, `audio` or `mix` block. The word is known to fit.
pub(crate) fn line(i: &mut Interpreter, word: &str, args: &[Expr]) -> Result<()> {
    if word == "bus" {
        let [Expr::Var(name)] = args else { return fail("bus: expected music, effects or voice") };
        let bus = choice("bus", name, &BUSES)?;
        if let Some(Open::Audio(t)) = i.api.stage.open.last_mut() {
            t.bus = bus;
        }
        return Ok(());
    }
    let mut values = Vec::new();
    for a in args {
        values.push(match a {
            Expr::Var(n) if n == "loop" && word == "play" => Value::Named(n.clone(), Box::new(Value::Num(1.0))),
            a => i.expr(a)?,
        });
    }
    let mut a = Args::new(word, &values)?;
    let fits = |r: std::result::Result<(), String>| r.map_err(|e| ScriptError(format!("{word}: {e}")));
    match word {
        "tone" | "noise" => {
            let layer = if word == "tone" { tone(&mut a)? } else { noise(&mut a)? };
            a.finish()?;
            fits(check_layer(&layer))?;
            if let Some(Open::Sound(s)) = i.api.stage.open.last_mut() {
                s.layers.push(layer);
            }
        }
        "play" => {
            let clip = play(&mut a)?;
            a.finish()?;
            place(i, clip)?;
        }
        _ => {
            let v = match values.as_slice() {
                [Value::Num(n)] if (*n as f32).is_finite() => *n as f32,
                _ => return fail(format!("{word}: expected a number")),
            };
            fits(if word == "pan" { check_level(0.0, v) } else { check_level(v, 0.0) })?;
            match (i.api.stage.open.last_mut(), word) {
                (Some(Open::Audio(t)), "gain") => t.gain = v,
                (Some(Open::Audio(t)), "pan") => t.pan = v,
                (Some(Open::Mix(m)), "music") => m.music = v,
                (Some(Open::Mix(m)), "effects") => m.effects = v,
                (Some(Open::Mix(m)), "voice") => m.voice = v,
                (Some(Open::Mix(m)), "master") => m.master = v,
                _ => unreachable!("the word was checked"),
            }
        }
    }
    Ok(())
}

fn tone(a: &mut Args) -> Result<Layer> {
    let from = match a.positional.next() {
        Some(Value::Num(n)) => *n as f32,
        _ => return fail("tone: expected a pitch in hertz, like 'tone 440'"),
    };
    let to = a.number("to", from)?;
    let wave = choice("wave", a.text("wave")?.unwrap_or("sine"), &WAVES)?;
    layer(a, Source::Tone { wave, from, to })
}

fn noise(a: &mut Args) -> Result<Layer> {
    let color = match a.positional.next() {
        None => Noise::White,
        Some(Value::Str(s)) => choice("noise", s, &NOISES)?,
        Some(_) => return fail("noise: expected \"white\", \"pink\" or \"brown\""),
    };
    let source = Source::Noise {
        color,
        seed: a.count("seed", 1)?,
        above: a.optional("above")?,
        below: a.optional("below")?,
        below_to: a.optional("below_to")?,
    };
    layer(a, source)
}

fn layer(a: &mut Args, source: Source) -> Result<Layer> {
    Ok(Layer {
        source,
        at: a.number("at", 0.0)?,
        seconds: a.optional("for")?,
        gain: a.number("gain", 0.0)?,
        attack: a.number("attack", 0.0)?,
        decay: a.number("decay", 0.0)?,
        sustain: a.number("sustain", 1.0)?,
        release: a.number("release", 0.0)?,
    })
}

fn play(a: &mut Args) -> Result<AudioClip> {
    Ok(AudioClip {
        source: a.name()?,
        shot: a.text("shot")?.map(String::from),
        at: a.number("at", 0.0)?,
        from: a.number("from", 0.0)?,
        seconds: a.optional("for")?,
        looped: a.flag("loop", false)?,
        gain: a.number("gain", 0.0)?,
        pan: a.number("pan", 0.0)?,
        fade_in: a.number("fade_in", 0.0)?,
        fade_out: a.number("fade_out", 0.0)?,
    })
}

fn place(i: &mut Interpreter, clip: AudioClip) -> Result<()> {
    // Shots made by studio.play get their names later, from their captions.
    let play_shots = !i.api.plan.segments.is_empty();
    let t = &mut i.api.stage.stage.timeline;
    if !is_file(&clip.source) && !t.audio.sounds.contains_key(&clip.source) {
        let library = content::sounds()?;
        let Some(s) = library.get(&clip.source) else {
            let known = t.audio.sounds.keys().chain(library.keys()).map(String::as_str);
            let hint = suggest(&clip.source, known);
            return fail(format!("play: there is no sound {:?}{hint}", clip.source));
        };
        t.audio.sounds.insert(clip.source.clone(), s.clone());
    }
    if let Some(s) = clip.shot.as_ref().filter(|s| !play_shots && !t.shots.contains_key(*s)) {
        let hint = suggest(s, t.shots.keys().map(String::as_str));
        return fail(format!("play: shot {s:?} does not exist{hint}"));
    }
    t.audio.check_clip(&clip).map_err(|e| ScriptError(format!("play: {e}")))?;
    if let Some(Open::Audio(track)) = i.api.stage.open.last_mut() {
        track.clips.push(clip);
    }
    Ok(())
}

/// Ends a `sound`: without a duration it lasts until its last layer ends.
pub(crate) fn close_sound(i: &mut Interpreter, name: String, mut s: Sound) -> Result<()> {
    if s.seconds == 0.0 {
        if s.layers.iter().any(|l| l.seconds.is_none()) {
            return fail(format!("sound {name:?}: duration is missing"));
        }
        s.seconds = s.layers.iter().map(|l| l.at + l.seconds.unwrap_or(0.0)).fold(0.0, f32::max);
    }
    let audio = &mut i.api.stage.stage.timeline.audio;
    let one = Audio { sounds: [(name.clone(), s.clone())].into(), ..Audio::default() };
    one.check().map_err(ScriptError)?;
    audio.sounds.insert(name, s);
    Ok(())
}

// --------------------------------------------------------------- audio -> Killer

/// Text that runs to equal sound. Settings at their default are left out.
pub(crate) fn write(o: &mut String, a: &Audio) {
    fn set(o: &mut String, name: &str, v: f32, default: f32) {
        if v.to_bits() != default.to_bits() {
            let _ = write!(o, ", {name} = {}", number(v));
        }
    }
    fn maybe(o: &mut String, name: &str, v: Option<f32>) {
        if let Some(v) = v {
            let _ = write!(o, ", {name} = {}", number(v));
        }
    }
    fn own(o: &mut String, name: &str, v: f32) {
        if v.to_bits() != 0 {
            let _ = writeln!(o, "  {name} {}", number(v));
        }
    }
    crate::stage::section(o, "Sound", a.is_empty());
    for (name, s) in &a.sounds {
        let _ = writeln!(o, "sound {} {{\n  duration {}", quoted(name), number(s.seconds));
        for l in &s.layers {
            match l.source {
                Source::Tone { wave, from, to } => {
                    let _ = write!(o, "  tone {}", number(from));
                    set(o, "to", to, from);
                    if wave != Wave::Sine {
                        let _ = write!(o, ", wave = {}", quoted(name_of(wave, &WAVES)));
                    }
                }
                Source::Noise { color, seed, above, below, below_to } => {
                    let _ = write!(o, "  noise {}, seed = {seed}", quoted(name_of(color, &NOISES)));
                    maybe(o, "above", above);
                    maybe(o, "below", below);
                    maybe(o, "below_to", below_to);
                }
            }
            set(o, "at", l.at, 0.0);
            maybe(o, "for", l.seconds);
            set(o, "gain", l.gain, 0.0);
            set(o, "attack", l.attack, 0.0);
            set(o, "decay", l.decay, 0.0);
            set(o, "sustain", l.sustain, 1.0);
            set(o, "release", l.release, 0.0);
            o.push('\n');
        }
        o.push_str("}\n");
    }
    for (name, t) in &a.tracks {
        let _ = writeln!(o, "audio {} {{\n  bus {}", quoted(name), name_of(t.bus, &BUSES));
        own(o, "gain", t.gain);
        own(o, "pan", t.pan);
        for c in &t.clips {
            let _ = write!(o, "  play {}", quoted(&c.source));
            if let Some(s) = &c.shot {
                let _ = write!(o, ", shot = {}", quoted(s));
            }
            set(o, "at", c.at, 0.0);
            set(o, "from", c.from, 0.0);
            maybe(o, "for", c.seconds);
            o.push_str(if c.looped { ", loop" } else { "" });
            set(o, "gain", c.gain, 0.0);
            set(o, "pan", c.pan, 0.0);
            set(o, "fade_in", c.fade_in, 0.0);
            set(o, "fade_out", c.fade_out, 0.0);
            o.push('\n');
        }
        o.push_str("}\n");
    }
    if a.mix != Mix::default() {
        o.push_str("mix {\n");
        own(o, "music", a.mix.music);
        own(o, "effects", a.mix.effects);
        own(o, "voice", a.mix.voice);
        own(o, "master", a.mix.master);
        o.push_str("}\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_killer_stage;

    const FILM: &str = r#"shot "Hello" { duration 4 }
sound "Laser" {
  duration 0.4
  tone 1800, to = 200, wave = "saw", gain = -6, attack = 0.005, release = 0.3
  noise "pink", at = 0.1, for = 0.1, below = 6000, below_to = 800, above = 200, seed = 7, sustain = 0.5, decay = 0.1
}
sound "Beeps" { for i in range(3) { tone 400 + i * 100, at = i * 0.5, for = 0.25 } }
audio "Battle" {
  gain -3
  pan -0.25
  play "Laser", shot = "Hello", at = 1.5, gain = -2, pan = 0.5
  for i in range(2) { play "click", at = i }
}
audio "Score" {
  bus music
  play "music/theme.ogg", from = 2, for = 20, loop, fade_in = 1, fade_out = 3
}
mix { music -6  master -1 }
"#;

    #[test]
    fn d1_blocks_become_sound_and_text_goes_both_ways() {
        let s = run_killer_stage(FILM).unwrap();
        let a = &s.timeline.audio;
        assert_eq!(a.sounds.keys().collect::<Vec<_>>(), ["Beeps", "Laser", "click"], "used library sounds are kept");
        assert_eq!(a.sounds["Beeps"].seconds, 1.25);
        assert_eq!(a.sounds["Laser"].layers[0].source, Source::Tone { wave: Wave::Saw, from: 1800.0, to: 200.0 });
        let battle = &a.tracks["Battle"];
        assert_eq!((battle.bus, battle.gain, battle.pan, battle.clips.len()), (Bus::Effects, -3.0, -0.25, 3));
        let laser =
            AudioClip { shot: Some("Hello".into()), at: 1.5, gain: -2.0, pan: 0.5, ..AudioClip::new("Laser") };
        assert_eq!(battle.clips[0], laser);
        assert_eq!(a.files(), ["music/theme.ogg"]);
        assert_eq!(a.mix, Mix { music: -6.0, master: -1.0, ..Mix::default() });

        let text = s.to_killer();
        let back = run_killer_stage(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.to_killer(), text);
        assert!(text.contains("  play \"music/theme.ogg\", from = 2, for = 20, loop, fade_in = 1, fade_out = 3\n"));
    }

    fn error(script: &str) -> String {
        run_killer_stage(script).expect_err(script).0
    }

    #[test]
    fn d1_mistakes_name_their_line() {
        let sound = |l: &str| error(&format!("sound \"a\" {{\n duration 1\n {l}\n}}"));
        assert_eq!(sound("tone 440, wave = \"sinus\""), "line 3: wave: 'sinus' is not one of sine, square, saw, triangle");
        assert_eq!(sound("tone 440, atack = 1"), "line 3: tone: unknown setting 'atack', did you mean 'attack'?");
        assert!(sound("tone 0").contains("line 3: tone: a pitch must be"));
        assert!(sound("tone").contains("expected a pitch"));
        assert!(sound("noise \"red\"").contains("not one of white, pink, brown"));
        assert!(sound("noise below_to = 300").contains("needs 'below'"));
        assert!(sound("tone 440, gain = 90").contains("decibels"));
        assert!(sound("play \"x\"").contains("line 3: 'play' has no place in a sound"));
        assert!(error("sound \"a\" { tone 5 }").contains("duration is missing"));
        assert!(error("sound \"a.wav\" { duration 1 }").contains("name of a file"));
        assert!(error("sound \"a\" { duration 1 }\nsound \"a\" { duration 1 }").starts_with("line 2: sound \"a\" is defined"));

        let track = |l: &str| error(&format!("audio \"a\" {{\n {l}\n}}"));
        assert_eq!(track("play \"clik\""), "line 2: play: there is no sound \"clik\", did you mean 'click'?");
        assert!(track("play \"click\", shot = \"s\"").contains("line 2: play: shot \"s\" does not exist"));
        assert!(track("play \"click\", at = -1").contains("times must be 0 or more"));
        assert!(track("bus drums").contains("not one of music, effects, voice"));
        assert!(track("pan 3").contains("line 2: pan: pan must be within"));
        for path in ["../a.wav", "/a.wav", "C:/a.wav", "a\\\\b.wav", "a//b.wav", "./a.wav"] {
            assert!(track(&format!("play \"{path}\"")).contains("inside the folder of the project"), "{path}");
        }
        assert!(error("mix { drums 3 }").contains("'drums' has no place in a mix"));
        assert!(error("mix { master \"loud\" }").contains("expected a number"));
        assert!(error("audio \"a\" { gain -3").contains("unterminated"));
    }

    #[test]
    fn d1_cut_and_shuffled_text_never_panics() {
        for cut in (0..FILM.len()).filter(|c| FILM.is_char_boundary(*c)) {
            let _ = run_killer_stage(&FILM[..cut]);
            let _ = run_killer_stage(&FILM[cut..]);
        }
        let words: Vec<&str> = FILM.split_whitespace().collect();
        let mut x = 11usize;
        for _ in 0..3000 {
            let shuffled: Vec<&str> = (0..25)
                .map(|_| {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    words[(x >> 33) % words.len()]
                })
                .collect();
            let _ = run_killer_stage(&shuffled.join(" "));
        }
    }

    #[test]
    fn audio_words_stay_free_for_scripts() {
        let s = run_killer_stage(
            "let sound = 1\nlet audio = sound + 1\nlet mix = audio + 1\nstudio.group(\"G\", at = [sound, audio, mix])",
        );
        assert_eq!(s.unwrap().nodes[0].position, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn every_library_sound_is_usable() {
        let all = content::sounds().unwrap();
        assert!(all.len() >= 12, "{:?}", all.keys());
        let audio = Audio { sounds: all.clone(), ..Audio::default() };
        audio.check().unwrap();
    }
}
