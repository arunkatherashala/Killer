//! Lamps, lenses and the film look: plain data, limits and formulas.
//!
//! Units: a scene value of 1.0 is a luminance of 100 cd/m2. Lamps are given in
//! lumens, the sun in lux, exposure in stops.

use std::f32::consts::PI;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightKind {
    /// Parallel light along the node's -Z axis.
    #[default]
    Directional,
    /// Light from the node's position in all directions.
    Point,
    /// A cone along the node's -Z axis.
    Spot,
    /// A glowing rectangle that faces along the node's -Z axis.
    Area,
}

/// Names in Killer text.
pub const LIGHT_KINDS: [(&str, LightKind); 4] = [
    ("sun", LightKind::Directional),
    ("point", LightKind::Point),
    ("spot", LightKind::Spot),
    ("area", LightKind::Area),
];

/// Settings of a light that only the physical units and shapes need.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lamp {
    /// `intensity` is in lumens (sun: lux), and light fades with the square of
    /// the distance. Spot and area lights are always physical.
    pub physical: bool,
    /// Colour temperature in kelvin, times the light's colour; 0 = colour alone.
    pub kelvin: f32,
    /// Distance at which the light has faded out; 0 = no limit.
    pub range: f32,
    /// Full angle of a spot in degrees.
    pub cone: f32,
    /// Part of the cone that is a soft edge.
    pub soft: f32,
    /// Width and height of an area light.
    pub size: [f32; 2],
    /// Shadow maps of a sun: 1 for the whole scene, up to 4 by distance.
    pub cascades: u32,
}

pub const LAMP: Lamp =
    Lamp { physical: false, kelvin: 0.0, range: 0.0, cone: 40.0, soft: 0.3, size: [1.0, 1.0], cascades: 1 };

pub const KELVIN: (f32, f32) = (1700.0, 25000.0);
pub const CONE: (f32, f32) = (1.0, 170.0);

impl Default for Lamp {
    fn default() -> Self {
        LAMP
    }
}

impl Lamp {
    pub fn check(&self, kind: LightKind) -> Result<(), String> {
        let within = |v: f32, (lo, hi): (f32, f32)| (lo..=hi).contains(&v);
        if self.kelvin != 0.0 && !within(self.kelvin, KELVIN) {
            return Err("kelvin must be 1700 to 25000 (or 0 for the colour alone)".into());
        }
        if !within(self.cone, CONE) || !within(self.soft, (0.0, 1.0)) {
            return Err("cone must be 1 to 170 degrees, soft 0 to 1".into());
        }
        if !(self.range >= 0.0 && self.range.is_finite()) {
            return Err("range must be 0 or more".into());
        }
        if !self.size.iter().all(|s| within(*s, (1e-3, 1e4))) {
            return Err("size must be two lengths of 0.001 to 10000".into());
        }
        if !(1..=4).contains(&self.cascades) {
            return Err("cascades must be 1 to 4".into());
        }
        if matches!(kind, LightKind::Spot | LightKind::Area) && !self.physical {
            return Err("spot and area lights are given in lumens".into());
        }
        Ok(())
    }

    /// Cosines of half the inner and the outer cone.
    pub fn cone_cosines(&self) -> (f32, f32) {
        let outer = self.cone.to_radians() * 0.5;
        ((outer * (1.0 - self.soft)).cos(), outer.cos())
    }

    /// Colour with the temperature applied.
    pub fn tint(&self, color: [f32; 3]) -> [f32; 3] {
        if self.kelvin == 0.0 {
            return color;
        }
        let k = kelvin_rgb(self.kelvin);
        std::array::from_fn(|i| color[i] * k[i])
    }

    /// Strength for the shader: candela (point, spot), cd/m2 (area) or lux
    /// (sun), in units of 100.
    pub fn strength(&self, kind: LightKind, intensity: f32) -> f32 {
        let v = match kind {
            LightKind::Directional => intensity,
            LightKind::Point => intensity / (4.0 * PI),
            // As if the lamp had a reflector: a narrower cone is not brighter.
            LightKind::Spot => intensity / PI,
            LightKind::Area => intensity / (PI * self.size[0] * self.size[1]),
        };
        v / 100.0
    }
}

/// Linear RGB of a black body with luminance 1 (Kim et al. 2002, cubic fit of
/// the Planckian locus).
pub fn kelvin_rgb(kelvin: f32) -> [f32; 3] {
    let t = f64::from(kelvin.clamp(KELVIN.0, KELVIN.1));
    let poly = |c: [f64; 4], v: f64| ((c[0] * v + c[1]) * v + c[2]) * v + c[3];
    let u = 1000.0 / t;
    let x = if t <= 4000.0 {
        poly([-0.2661239, -0.2343589, 0.8776956, 0.179910], u)
    } else {
        poly([-3.0258469, 2.1070379, 0.2226347, 0.240390], u)
    };
    let y = if t <= 2222.0 {
        poly([-1.1063814, -1.34811020, 2.18555832, -0.20219683], x)
    } else if t <= 4000.0 {
        poly([-0.9549476, -1.37418593, 2.09137015, -0.16748867], x)
    } else {
        poly([3.0817580, -5.87338670, 3.75112997, -0.37001483], x)
    };
    let (big_x, big_z) = (x / y, (1.0 - x - y) / y);
    let rgb = [
        3.2404542 * big_x - 1.5371385 - 0.4985314 * big_z,
        -0.9692660 * big_x + 1.8760108 + 0.0415560 * big_z,
        0.0556434 * big_x - 0.2040259 + 1.0572252 * big_z,
    ]
    .map(|v: f64| v.max(0.0));
    let luminance = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    rgb.map(|v| (v / luminance) as f32)
}

/// What a camera has besides its view angle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    /// Height of the sensor in mm.
    pub sensor: f32,
    /// Aperture; 0 = everything is sharp.
    pub f_stop: f32,
    /// Distance of the sharp plane in metres.
    pub focus: f32,
    /// Opening of the shutter in degrees of a frame; 0 = no motion blur.
    pub shutter: f32,
    /// 1 = the natural cos4 fall-off towards the corners.
    pub vignette: f32,
    /// In stops.
    pub exposure: f32,
}

pub const LENS: Lens = Lens { sensor: 24.0, f_stop: 0.0, focus: 5.0, shutter: 0.0, vignette: 0.0, exposure: 0.0 };

pub const SENSOR: (f32, f32) = (1.0, 200.0);
pub const F_STOP: (f32, f32) = (0.5, 128.0);
pub const FOCUS: (f32, f32) = (0.02, 1e6);
pub const EXPOSURE: (f32, f32) = (-20.0, 20.0);

impl Default for Lens {
    fn default() -> Self {
        LENS
    }
}

impl Lens {
    pub fn check(&self) -> Result<(), String> {
        let within = |v: f32, (lo, hi): (f32, f32)| (lo..=hi).contains(&v);
        let rules = [
            (within(self.sensor, SENSOR), "sensor must be 1 to 200 mm"),
            (self.f_stop == 0.0 || within(self.f_stop, F_STOP), "fstop must be 0.5 to 128 (or 0 for all sharp)"),
            (within(self.focus, FOCUS), "focus must be a distance of 0.02 or more"),
            (within(self.shutter, (0.0, 360.0)), "shutter must be 0 to 360 degrees"),
            (within(self.vignette, (0.0, 1.0)), "vignette must be 0 to 1"),
            (within(self.exposure, EXPOSURE), "exposure must be -20 to 20 stops"),
        ];
        rules.iter().find(|(ok, _)| !ok).map_or(Ok(()), |(_, m)| Err(m.to_string()))
    }

    /// Focal length in mm that gives this vertical view angle.
    pub fn focal(&self, fov_degrees: f32) -> f32 {
        self.sensor * 0.5 / (fov_degrees.to_radians() * 0.5).tan()
    }

    /// Vertical view angle in degrees of a focal length in mm.
    pub fn fov(&self, focal: f32) -> f32 {
        2.0 * (self.sensor * 0.5 / focal).atan().to_degrees()
    }

    /// The circle of confusion at distance d is `scale x |1/focus - 1/d|`,
    /// a diameter in heights of the picture.
    pub fn blur_scale(&self, fov_degrees: f32) -> f32 {
        if self.f_stop <= 0.0 {
            return 0.0;
        }
        let f = self.focal(fov_degrees) / 1000.0;
        // f2 / (N (s - f)) x |d - s| / d, with |d - s| / d = s |1/s - 1/d|.
        let s = self.focus.max(f * 1.01);
        f * f * s / (self.f_stop * (s - f)) / (self.sensor / 1000.0)
    }

    /// Diameter of the blur of a point `distance` metres away, in heights of
    /// the picture.
    pub fn blur(&self, fov_degrees: f32, distance: f32) -> f32 {
        let s = self.focus.max(self.focal(fov_degrees) / 1000.0 * 1.01);
        self.blur_scale(fov_degrees) * (1.0 / s - 1.0 / distance.max(1e-4)).abs()
    }
}

/// Settings of the finished picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilmLook {
    /// Glow around bright places, 0 to 1.
    pub bloom: f32,
    /// Scene value (after exposure) from which places glow.
    pub threshold: f32,
    /// The world light is taken as a glowing sky that lights by direction and
    /// roughness. Otherwise `ambient` and simple reflections are used.
    pub sky_light: bool,
}

pub const LOOK: FilmLook = FilmLook { bloom: 0.0, threshold: 1.0, sky_light: false };

impl Default for FilmLook {
    fn default() -> Self {
        LOOK
    }
}

impl FilmLook {
    pub fn check(&self) -> Result<(), String> {
        if (0.0..=1.0).contains(&self.bloom) && self.threshold >= 0.0 && self.threshold.is_finite() {
            Ok(())
        } else {
            Err("bloom must be 0 to 1 and threshold 0 or more".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l5_temperature_has_luminance_one_and_gets_bluer() {
        let mut last = f32::INFINITY;
        for i in 0..=233 {
            let [r, g, b] = kelvin_rgb(1700.0 + 100.0 * i as f32);
            assert!((0.2126 * r + 0.7152 * g + 0.0722 * b - 1.0).abs() < 1e-3);
            let ratio = r / b.max(1e-6);
            // Blue is outside the screen's colours below about 1,900 K.
            assert!(ratio < last || b == 0.0, "{i}");
            last = ratio;
        }
        assert!(kelvin_rgb(6500.0).iter().all(|v| (v - 1.0).abs() < 0.05), "{:?}", kelvin_rgb(6500.0));
    }

    #[test]
    fn d1_blur_and_view_angle_follow_the_thin_lens() {
        let mut x = 7u64;
        let mut unit = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (x >> 40) as f64 / (1u64 << 24) as f64
        };
        for _ in 0..1000 {
            let (sensor, focal) = (10.0 + 30.0 * unit(), 15.0 + 185.0 * unit());
            let (n, s, d) = (1.0 + 15.0 * unit(), 0.5 + 40.0 * unit(), 0.3 + 100.0 * unit());
            let lens = Lens { sensor: sensor as f32, f_stop: n as f32, focus: s as f32, ..LENS };
            let fov = lens.fov(focal as f32);
            assert!((f64::from(fov) - 2.0 * (sensor * 0.5 / focal).atan().to_degrees()).abs() / f64::from(fov) < 1e-4);
            assert!((f64::from(lens.focal(fov)) - focal).abs() / focal < 1e-4);
            // Thin lens: image distances of the sharp plane and of the point.
            let f = focal / 1000.0;
            let (vs, vd) = (1.0 / (1.0 / f - 1.0 / s), 1.0 / (1.0 / f - 1.0 / d));
            let want = (f / n) * (vd - vs).abs() / vd / (sensor / 1000.0);
            let got = f64::from(lens.blur(fov, d as f32));
            // Next to the sharp plane both are nearly 0: compare absolutely there.
            assert!((got - want).abs() <= 1e-4 * want + 1e-6, "{got} {want}");
        }
        assert_eq!(LENS.blur(30.0, 2.0), 0.0);
    }
}
