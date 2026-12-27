//! Particle recipes in Killer.
//!
//! ```text
//! studio.emitter("campfire", "flame", rate = 90, from = "cone", area = [0.25, 0, 0],
//!   life = [0.5, 1.1], speed = [0.8, 1.8], gravity = -1.5, drag = 1, turbulence = 0.3,
//!   size = [0.16, 0.22, 0.02], color = [[1, 0.8, 0.35], "orange", "red"], alpha = [0, 1, 0],
//!   glow = 6, blend = "add")
//! studio.emitter("campfire", "smoke", rate = 12, delay = 0.3, look = "smoke", lit = 1)
//! studio.effect("Fire", emitter = "campfire", at = [1, 0, 0], start = 0, for = 6, seed = 3, scale = 1.5)
//! ```
//!
//! Every call adds one layer to a recipe. Ranges (`life`, `speed`) are one number
//! or `[least, most]`; `size`, `alpha` and `color` are one value or a curve over
//! the life. Ready recipes are in `killer/studio/particles.killer`.

use crate::content::Recipes;
use crate::stage::{list, number, quoted, section, Args, Line};
use crate::{color_named, suggest, Result, ScriptError, Value};
use killer_core::particles::{Layer, FROM_NAMES, LOOK_NAMES, MAX_CURVE};

fn fail<T>(text: String) -> Result<T> {
    Err(ScriptError(format!("emitter: {text}")))
}

fn as_number(v: &Value) -> Option<f32> {
    if let Value::Num(n) = v {
        Some(*n as f32).filter(|v| v.is_finite())
    } else {
        None
    }
}

/// One number or a list of them.
fn numbers(a: &mut Args, name: &'static str) -> Result<Option<Vec<f32>>> {
    let Some(v) = a.get(name) else { return Ok(None) };
    let all: Option<Vec<f32>> = match v {
        Value::List(items) => items.iter().map(as_number).collect(),
        v => as_number(v).map(|n| vec![n]),
    };
    match all.filter(|l| (1..=MAX_CURVE).contains(&l.len())) {
        Some(l) => Ok(Some(l)),
        None => a.fail(name, "a number or a list of 1 to 16 numbers", v),
    }
}

/// One number or `[least, most]`.
fn range(a: &mut Args, name: &'static str, default: [f32; 2]) -> Result<[f32; 2]> {
    match numbers(a, name)?.as_deref() {
        None => Ok(default),
        Some([v]) => Ok([*v, *v]),
        Some([lo, hi]) => Ok([*lo, *hi]),
        Some(_) => fail(format!("'{name}' must be a number or [least, most]")),
    }
}

/// A colour, or a list of colours.
fn colors(a: &mut Args, name: &'static str) -> Result<Option<Vec<[f32; 3]>>> {
    let one = |v: &Value| match v {
        Value::Str(s) => {
            let c = color_named(s);
            Some([c.r, c.g, c.b])
        }
        Value::List(items) => {
            let l: Option<Vec<f32>> = items.iter().map(as_number).collect();
            l.and_then(|l| l.try_into().ok())
        }
        _ => None,
    };
    let Some(v) = a.get(name) else { return Ok(None) };
    let all: Option<Vec<[f32; 3]>> = match (one(v), v) {
        (Some(c), _) => Some(vec![c]),
        (None, Value::List(items)) => items.iter().map(one).collect(),
        _ => None,
    };
    match all.filter(|l| (1..=MAX_CURVE).contains(&l.len())) {
        Some(l) => Ok(Some(l)),
        None => a.fail(name, "a colour or a list of 1 to 16 colours", v),
    }
}

fn choice<T: Copy + PartialEq>(a: &mut Args, name: &'static str, all: &[(&str, T)], default: T) -> Result<T> {
    let Some(want) = a.text(name)? else { return Ok(default) };
    all.iter().find(|(n, _)| *n == want).map(|(_, v)| *v).ok_or_else(|| {
        let names: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
        let hint = suggest(want, names.iter().copied());
        ScriptError(format!("emitter: '{name}' is one of {}, got {want:?}{hint}", names.join(", ")))
    })
}

const BLENDS: [(&str, bool); 2] = [("alpha", false), ("add", true)];

/// `studio.emitter("recipe", "layer", ...)`.
pub(crate) fn layer(a: &mut Args, recipes: &mut Recipes) -> Result<()> {
    let recipe = a.name()?;
    let name = match a.positional.next() {
        Some(Value::Str(s)) => s.clone(),
        _ => return fail("give the recipe and the layer, as in emitter(\"fire\", \"flame\", rate = 80)".into()),
    };
    let d = Layer::default();
    let l = Layer {
        name,
        from: choice(a, "from", &FROM_NAMES, d.from)?,
        area: a.vector("area")?.unwrap_or(d.area),
        burst: a.count("burst", d.burst)?,
        rate: a.number("rate", d.rate)?,
        delay: a.number("delay", d.delay)?,
        stream: a.number("stream", d.stream)?,
        life: range(a, "life", d.life)?,
        speed: range(a, "speed", d.speed)?,
        direction: a.vector("direction")?.unwrap_or(d.direction),
        spread: a.number("spread", d.spread)?,
        gravity: a.number("gravity", d.gravity)?,
        wind: a.vector("wind")?.unwrap_or(d.wind),
        drag: a.number("drag", d.drag)?,
        turbulence: a.number("turbulence", d.turbulence)?,
        swirl: a.number("swirl", d.swirl)?,
        floor: a.optional("floor")?,
        bounce: a.number("bounce", d.bounce)?,
        size: numbers(a, "size")?.unwrap_or(d.size),
        vary: a.number("vary", d.vary)?,
        color: colors(a, "color")?.unwrap_or(d.color),
        alpha: numbers(a, "alpha")?.unwrap_or(d.alpha),
        glow: a.number("glow", d.glow)?,
        add: choice(a, "blend", &BLENDS, d.add)?,
        look: choice(a, "look", &LOOK_NAMES, d.look)?,
        stretch: a.number("stretch", d.stretch)?,
        spin: a.number("spin", d.spin)?,
        lit: a.number("lit", d.lit)?,
    };
    a.no_unknown()?;
    let mut layers = recipes.get(&recipe).cloned().unwrap_or_default();
    layers.push(l);
    killer_core::timeline::check_recipe(&layers).map_err(|m| ScriptError(format!("emitter: {m}")))?;
    recipes.insert(recipe, layers);
    Ok(())
}

/// Text that gives the same recipes. Settings at their default are left out.
pub(crate) fn write(o: &mut String, recipes: &Recipes) {
    section(o, "Particle recipes", recipes.is_empty());
    let same = |a: &[f32], b: &[f32]| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits());
    let d = Layer::default();
    for (recipe, layers) in recipes {
        for l in layers {
            let mut c = Line(format!("studio.emitter({}, {}", quoted(recipe), quoted(&l.name)));
            let name = |i: Option<&str>| quoted(i.unwrap_or("point"));
            if l.from != d.from {
                c.set("from", &name(FROM_NAMES.iter().find(|(_, v)| *v == l.from).map(|(n, _)| *n)));
            }
            c.list("area", &l.area, &d.area);
            if l.burst != d.burst {
                c.set("burst", &l.burst.to_string());
            }
            c.number("rate", l.rate, d.rate);
            c.number("delay", l.delay, d.delay);
            c.number("stream", l.stream, d.stream);
            c.list("life", &l.life, &d.life);
            c.list("speed", &l.speed, &d.speed);
            c.list("direction", &l.direction, &d.direction);
            c.number("spread", l.spread, d.spread);
            c.number("gravity", l.gravity, d.gravity);
            c.list("wind", &l.wind, &d.wind);
            c.number("drag", l.drag, d.drag);
            c.number("turbulence", l.turbulence, d.turbulence);
            c.number("swirl", l.swirl, d.swirl);
            if let Some(f) = l.floor {
                c.set("floor", &number(f));
            }
            c.number("bounce", l.bounce, d.bounce);
            if !same(&l.size, &d.size) {
                c.set("size", &list(&l.size));
            }
            c.number("vary", l.vary, d.vary);
            if !same(l.color.as_flattened(), d.color.as_flattened()) {
                let all: Vec<String> = l.color.iter().map(|c| list(c)).collect();
                c.set("color", &format!("[{}]", all.join(", ")));
            }
            if !same(&l.alpha, &d.alpha) {
                c.set("alpha", &list(&l.alpha));
            }
            c.number("glow", l.glow, d.glow);
            if l.add {
                c.set("blend", "\"add\"");
            }
            if l.look != d.look {
                c.set("look", &name(LOOK_NAMES.iter().find(|(_, v)| *v == l.look).map(|(n, _)| *n)));
            }
            c.number("stretch", l.stretch, d.stretch);
            c.number("spin", l.spin, d.spin);
            c.number("lit", l.lit, d.lit);
            c.end(o, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::run_killer_stage;
    use killer_core::particles::{emit, tail, Place};
    use killer_core::timeline::EffectKind;

    const DEMO: &str = r#"
        studio.emitter("camp \"1\"", "flame", rate = 90, from = "cone", area = [0.25, 0, 0], life = [0.5, 1.1],
            speed = 2, gravity = -1.5, size = [0.16, 0.22, 0.02], color = [[1, 0.8, 0.35], "orange", "red"],
            alpha = [0, 1, 0], glow = 6, blend = "add", floor = 0)
        studio.emitter("camp \"1\"", "smoke", burst = 5, rate = 12, look = "smoke", lit = 1, color = "stone", wind = [1, 0, 0])
        studio.effect("Fire", emitter = "camp \"1\"", at = [1, 0, 0], for = 6, seed = 3, scale = 1.5, strength = 0.5)
        studio.effect("Boom", emitter = "explosion", start = 2)
    "#;

    #[test]
    fn recipes_are_text_and_come_back_unchanged() {
        let s = run_killer_stage(DEMO).unwrap();
        let layers = &s.timeline.recipes["camp \"1\""];
        assert_eq!((layers.len(), layers[0].speed, layers[0].color.len()), (2, [2.0, 2.0], 3));
        let EffectKind::Emitter { scale, strength, .. } = &s.timeline.effects[0].kind else { panic!() };
        assert_eq!((*scale, *strength), (1.5, 0.5));
        let text = s.to_killer();
        let back = run_killer_stage(&text).unwrap();
        assert_eq!((&back, back.to_killer()), (&s, text));
    }

    #[test]
    fn p3_the_built_in_recipes_show_particles() {
        let all = crate::content::recipes().unwrap();
        for name in ["fire", "smoke", "sparks", "magic_burst", "dust", "rain", "explosion"] {
            let layers = all.get(name).unwrap_or_else(|| panic!("no recipe {name}"));
            let place = Place { at: [0.0, 0.5, 0.0], scale: 1.0, strength: 1.0, surface: None };
            let count = |t: f32| {
                let mut out = Vec::new();
                emit(layers, 1, t, 2.0, &place, &mut out);
                assert!(out.iter().flatten().flatten().all(|v| v.is_finite()), "{name}");
                out.len()
            };
            assert!((1..40).any(|i| count(i as f32 * 0.05) >= 20), "{name}");
            assert_eq!(count(2.01 + tail(layers) + 3.0), 0, "{name} ends");
        }
        assert!(all["explosion"].len() >= 3);
    }

    #[test]
    fn mistakes_in_recipes_are_explained() {
        for (src, want) in [
            ("studio.emitter(\"a\")", "the recipe and the layer"),
            ("studio.emitter(\"a\", \"b\")", "burst = count or rate"),
            ("studio.emitter(\"a\", \"b\", rat = 3)", "did you mean 'rate'?"),
            ("studio.emitter(\"a\", \"b\", rate = 3, from = \"bal\")", "did you mean 'ball'?"),
            ("studio.emitter(\"a\", \"b\", rate = 3, look = \"x\")", "one of soft, smoke, spark, chip"),
            ("studio.emitter(\"a\", \"b\", rate = 3, blend = \"ad\")", "did you mean 'add'?"),
            ("studio.emitter(\"a\", \"b\", rate = 3, life = [2, 1])", "the shortest first"),
            ("studio.emitter(\"a\", \"b\", rate = 3, life = [1, 2, 3])", "[least, most]"),
            ("studio.emitter(\"a\", \"b\", rate = 3, alpha = [2])", "alpha must be 0 to 1"),
            ("studio.emitter(\"a\", \"b\", rate = 3, size = [])", "1 to 16 numbers"),
            ("studio.emitter(\"a\", \"b\", rate = 3, color = [1, 2])", "a colour or a list"),
            ("studio.emitter(\"a\", \"b\", rate = 1000000)", "200000"),
            ("studio.emitter(\"a\", \"b\", rate = 1) studio.emitter(\"a\", \"b\", rate = 1)", "given twice"),
            ("studio.effect(\"x\", emitter = \"fre\")", "did you mean 'fire'?"),
            ("studio.effect(\"x\", emitter = \"fire\", debris = 3)", "goes alone"),
            ("studio.effect(\"x\", emitter = \"fire\", scale = 0)", "scale must be"),
        ] {
            let got = run_killer_stage(&format!("\n{src}")).unwrap_err().0;
            assert!(got.starts_with("line 2: ") && got.contains(want), "{src}: {got}");
        }
    }
}
