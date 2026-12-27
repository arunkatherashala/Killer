//! Killer standard library, layer 2: numbers, lists, seeded randomness.
//!
//! No Studio types appear here, so any program that embeds Killer can reuse it.
//! Use it from a [`crate::Host`]: `StdLib::call(name, args)` answers `None` for names it does not own.

use crate::{Result, ScriptError, Value};

const NAMES: &[&str] = &[
    "floor",
    "ceil",
    "round",
    "min",
    "max",
    "pow",
    "clamp",
    "lerp",
    "pi",
    "radians",
    "len",
    "seed",
    "rand",
    "rand_range",
];

/// Deterministic random numbers (splitmix64): the same seed gives the same sequence on every machine.
#[derive(Clone, Debug)]
pub struct StdLib {
    state: u64,
}

impl Default for StdLib {
    fn default() -> Self {
        StdLib { state: 0x9E37_79B9_7F4A_7C15 }
    }
}

fn num(args: &[Value], i: usize, f: &str) -> Result<f64> {
    match args.get(i) {
        Some(Value::Num(n)) => Ok(*n),
        other => Err(ScriptError(format!("{f}: argument {} must be a number, got {other:?}", i + 1))),
    }
}

impl StdLib {
    pub fn seed(&mut self, seed: u64) {
        self.state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
        self.next_u64();
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>> {
        if !NAMES.contains(&name) {
            return None;
        }
        let n = |i| num(args, i, name);
        let r: Result<Value> = (|| {
            Ok(match name {
                "floor" => Value::Num(n(0)?.floor()),
                "ceil" => Value::Num(n(0)?.ceil()),
                "round" => Value::Num(n(0)?.round()),
                "min" => Value::Num(n(0)?.min(n(1)?)),
                "max" => Value::Num(n(0)?.max(n(1)?)),
                "pow" => Value::Num(n(0)?.powf(n(1)?)),
                "clamp" => Value::Num(n(0)?.clamp(n(1)?, n(2)?.max(n(1)?))),
                "lerp" => Value::Num(n(0)? + (n(1)? - n(0)?) * n(2)?),
                "pi" => Value::Num(std::f64::consts::PI),
                "radians" => Value::Num(n(0)?.to_radians()),
                "len" => match args.first() {
                    Some(Value::List(l)) => Value::Num(l.len() as f64),
                    Some(Value::Str(s)) => Value::Num(s.chars().count() as f64),
                    other => return Err(ScriptError(format!("len: expected a list or text, got {other:?}"))),
                },
                "seed" => {
                    self.seed(n(0)? as i64 as u64);
                    Value::None
                }
                "rand" => Value::Num(self.next_f64()),
                "rand_range" => {
                    let (a, b) = (n(0)?, n(1)?);
                    Value::Num(a + (b - a) * self.next_f64())
                }
                _ => unreachable!("listed in NAMES"),
            })
        })();
        Some(r)
    }
}
