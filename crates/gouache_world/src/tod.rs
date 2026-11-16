//! Time of day: art-directed keyframes + astronomical sun direction + moon swap.
//!
//! Structure follows docs/STUDY/CLEANROOM/LIGHTING_AND_TIME.md §2 (behaviour only): a day is a sequence of
//! keyframes holding colours (sun/moon tint, sky low/high, fog) and a speed bias, blended by time; only the
//! sun *direction* is physical. All keyframe values here are our own art data (ADR-013).

use serde::{Deserialize, Serialize};

/// One keyframe of the day. Colours are sRGB.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodKey {
    /// Time of day in [0, 1) (0 = midnight, 0.5 = noon).
    pub t: f32,
    /// Sun light tint.
    pub sun_tint: [f32; 3],
    /// Moon light tint.
    pub moon_tint: [f32; 3],
    /// Sky colour at the horizon.
    pub sky_low: [f32; 3],
    /// Sky colour at the zenith.
    pub sky_high: [f32; 3],
    /// Aerial haze density (1/m).
    pub haze_density: f32,
    /// Clock speed bias around this key: time advances 2^bias times faster (negative = linger).
    pub speed_bias: f32,
    /// Exposure offset in stops (lifts dusk and night so they read as dark-blue, not black).
    #[serde(default)]
    pub exposure_stops: f32,
}

/// Blended values at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TodSnapshot {
    /// Sun light tint (sRGB).
    pub sun_tint: [f32; 3],
    /// Moon light tint (sRGB).
    pub moon_tint: [f32; 3],
    /// Horizon colour (sRGB).
    pub sky_low: [f32; 3],
    /// Zenith colour (sRGB).
    pub sky_high: [f32; 3],
    /// Haze density (1/m).
    pub haze_density: f32,
    /// Speed bias.
    pub speed_bias: f32,
    /// Exposure offset (stops).
    pub exposure_stops: f32,
}

/// A day of keyframes, sorted by `t`, wrapping at 1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodSequence {
    /// Keyframes (any order in JSON; sorted on use).
    pub keys: Vec<TodKey>,
}

fn srgb_to_lin(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { libm::powf((x + 0.055) / 1.055, 2.4) }
}

fn lin_to_srgb(x: f32) -> f32 {
    let x = x.max(0.0);
    if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * libm::powf(x, 1.0 / 2.4) - 0.055 }
}

/// Blend two sRGB colours in linear light.
fn mix_srgb(a: [f32; 3], b: [f32; 3], f: f32) -> [f32; 3] {
    let m = |x: f32, y: f32| lin_to_srgb(srgb_to_lin(x) + (srgb_to_lin(y) - srgb_to_lin(x)) * f);
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

impl TodSequence {
    /// Blended snapshot at time `t` (wraps to [0, 1)). Returns `None` for an empty sequence.
    pub fn sample(&self, t: f32) -> Option<TodSnapshot> {
        let mut keys = self.keys.clone();
        keys.sort_by(|a, b| a.t.total_cmp(&b.t));
        let first = *keys.first()?;
        let t = t - libm::floorf(t);
        // Find the keys around t, wrapping from the last key to the first (+1 day).
        let i = keys.iter().position(|k| k.t > t).unwrap_or(keys.len());
        let (a, b) = if i == 0 {
            (*keys.last()?, first)
        } else if i == keys.len() {
            (keys[i - 1], first)
        } else {
            (keys[i - 1], keys[i])
        };
        let span = (b.t - a.t).rem_euclid(1.0);
        let f = if span <= f32::EPSILON { 0.0 } else { ((t - a.t).rem_euclid(1.0) / span).clamp(0.0, 1.0) };
        // Smoothstep keeps colour changes from kinking at keys.
        let f = f * f * (3.0 - 2.0 * f);
        let lerp = |x: f32, y: f32| x + (y - x) * f;
        Some(TodSnapshot {
            sun_tint: mix_srgb(a.sun_tint, b.sun_tint, f),
            moon_tint: mix_srgb(a.moon_tint, b.moon_tint, f),
            sky_low: mix_srgb(a.sky_low, b.sky_low, f),
            sky_high: mix_srgb(a.sky_high, b.sky_high, f),
            haze_density: lerp(a.haze_density, b.haze_density),
            speed_bias: lerp(a.speed_bias, b.speed_bias),
            exposure_stops: lerp(a.exposure_stops, b.exposure_stops),
        })
    }

    /// Advance the clock by `dt` seconds. `seconds_per_day` is the day length at bias 0.
    pub fn advance(&self, t: f32, dt: f32, seconds_per_day: f32) -> f32 {
        let bias = self.sample(t).map_or(0.0, |s| s.speed_bias);
        let t = t + dt / seconds_per_day.max(1e-3) * libm::exp2f(bias);
        t - libm::floorf(t)
    }

    /// Gouache's default day: lingers on golden hour and night, hurries through midday.
    pub fn default_day() -> Self {
        let night = TodKey {
            t: 0.0,
            sun_tint: [1.0, 0.55, 0.35],
            moon_tint: [0.30, 0.42, 1.0],
            sky_low: [0.12, 0.14, 0.26],
            sky_high: [0.04, 0.05, 0.12],
            haze_density: 0.0015,
            speed_bias: 0.5,
            exposure_stops: 0.5,
        };
        let k = |t: f32, sun: [f32; 3], low: [f32; 3], high: [f32; 3], haze: f32, bias: f32| TodKey {
            t,
            sun_tint: sun,
            sky_low: low,
            sky_high: high,
            haze_density: haze,
            speed_bias: bias,
            // Day keys at 0; the twilight keys below override.
            exposure_stops: 0.0,
            ..night
        };
        let ev = |key: TodKey, stops: f32| TodKey { exposure_stops: stops, ..key };
        Self {
            keys: vec![
                night,
                ev(k(0.21, [1.0, 0.5, 0.35], [0.42, 0.36, 0.50], [0.14, 0.17, 0.34], 0.0018, 0.0), 0.8),
                ev(k(0.25, [1.0, 0.58, 0.36], [1.0, 0.68, 0.52], [0.40, 0.48, 0.78], 0.0020, -1.0), 0.4),
                k(0.30, [1.0, 0.78, 0.58], [1.0, 0.84, 0.72], [0.50, 0.62, 0.90], 0.0014, -0.5),
                k(0.40, [1.0, 0.92, 0.82], [0.92, 0.90, 0.88], [0.48, 0.64, 0.95], 0.0010, 0.5),
                k(0.50, [1.0, 0.96, 0.90], [0.88, 0.90, 0.92], [0.45, 0.62, 0.95], 0.0008, 1.0),
                k(0.62, [1.0, 0.90, 0.74], [0.96, 0.88, 0.78], [0.50, 0.63, 0.95], 0.0010, 0.5),
                k(0.70, [1.0, 0.84, 0.62], [1.0, 0.82, 0.66], [0.50, 0.62, 0.95], 0.0012, -1.0),
                ev(k(0.75, [1.0, 0.56, 0.32], [1.0, 0.62, 0.46], [0.42, 0.42, 0.70], 0.0018, -1.0), 0.4),
                ev(k(0.79, [0.85, 0.42, 0.36], [0.58, 0.42, 0.52], [0.18, 0.20, 0.42], 0.0018, 0.0), 0.8),
                ev(k(0.86, [1.0, 0.55, 0.35], [0.16, 0.17, 0.30], [0.05, 0.06, 0.15], 0.0015, 0.5), 0.5),
            ],
        }
    }
}

/// Where and when the glade is: drives the astronomical sun direction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeOfDay {
    /// Time of day in [0, 1) (0 = midnight, 0.5 = solar noon).
    pub tod: f32,
    /// Day of year (1-365): season of the sun arc.
    pub day_of_year: u16,
    /// Latitude (degrees, north positive).
    pub latitude_deg: f32,
    /// Rotation of the scene's north (-Z) from true north, degrees clockwise.
    pub north_offset_deg: f32,
    /// Moon light intensity as a fraction of the sun's.
    pub moon_intensity: f32,
    /// Keyframes (`None` = `TodSequence::default_day()`).
    pub sequence: Option<TodSequence>,
}

impl Default for TimeOfDay {
    fn default() -> Self {
        Self {
            tod: 0.70,
            day_of_year: 280,
            latitude_deg: 47.0,
            north_offset_deg: 0.0,
            moon_intensity: 0.05,
            sequence: None,
        }
    }
}

/// Sun position (azimuth clockwise from north, elevation), degrees, from a simple declination +
/// hour-angle model (accurate to about a degree; plenty for art direction).
pub fn solar_position(day_of_year: u16, latitude_deg: f32, hour: f32) -> (f32, f32) {
    let rad = std::f32::consts::PI / 180.0;
    let decl =
        -23.44 * rad * libm::cosf(2.0 * std::f32::consts::PI * (f32::from(day_of_year) + 10.0) / 365.0);
    let lat = latitude_deg * rad;
    let h = (hour - 12.0) * 15.0 * rad;
    let sin_el = libm::sinf(lat) * libm::sinf(decl) + libm::cosf(lat) * libm::cosf(decl) * libm::cosf(h);
    let el = libm::asinf(sin_el.clamp(-1.0, 1.0));
    let az =
        libm::atan2f(libm::sinf(h), libm::cosf(h) * libm::sinf(lat) - libm::tanf(decl) * libm::cosf(lat));
    ((az / rad + 180.0).rem_euclid(360.0), el / rad)
}

/// The primary (shadow-casting) light at an instant: the sun by day, the moon by night, swapped while
/// both are faded to zero so the shadow direction never pops.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrimaryLight {
    /// Azimuth (degrees clockwise from scene north).
    pub azimuth_deg: f32,
    /// Elevation (degrees).
    pub elevation_deg: f32,
    /// sRGB tint.
    pub tint: [f32; 3],
    /// Intensity multiplier on the look's sun intensity (0..1).
    pub intensity: f32,
}

/// Elevation at which the sun hands over to the moon (degrees).
const SWAP_ELEVATION: f32 = -4.0;

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl TimeOfDay {
    /// Snapshot of the keyframes at the current time.
    pub fn snapshot(&self) -> TodSnapshot {
        let default_day;
        let seq = match &self.sequence {
            Some(s) => s,
            None => {
                default_day = TodSequence::default_day();
                &default_day
            }
        };
        seq.sample(self.tod).or_else(|| TodSequence::default_day().sample(self.tod)).unwrap_or(TodSnapshot {
            sun_tint: [1.0; 3],
            moon_tint: [1.0; 3],
            sky_low: [1.0; 3],
            sky_high: [1.0; 3],
            haze_density: 0.001,
            speed_bias: 0.0,
            exposure_stops: 0.0,
        })
    }

    /// Primary light (sun or moon) at the current time.
    pub fn primary_light(&self, snap: &TodSnapshot) -> PrimaryLight {
        let (az, el) = solar_position(self.day_of_year, self.latitude_deg, self.tod * 24.0);
        let az = (az - self.north_offset_deg).rem_euclid(360.0);
        if el >= SWAP_ELEVATION {
            // Fade the sun out between a little above the horizon and the swap point.
            let fade = smoothstep(SWAP_ELEVATION, 3.0, el);
            // Keep the light direction above the horizon so shadows stay sane while it fades.
            PrimaryLight { azimuth_deg: az, elevation_deg: el.max(2.0), tint: snap.sun_tint, intensity: fade }
        } else {
            // Moon: a simple arc opposite the sun, rising as the sun sinks.
            let moon_el = (-(el - SWAP_ELEVATION) * 0.9 + 2.0).min(60.0);
            let fade = smoothstep(SWAP_ELEVATION, SWAP_ELEVATION - 8.0, el) * self.moon_intensity;
            PrimaryLight {
                azimuth_deg: (az + 180.0).rem_euclid(360.0),
                elevation_deg: moon_el,
                tint: snap.moon_tint,
                intensity: fade,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equinox_sun_path() {
        // Day 80 ~ March equinox (declination ~0): noon elevation = 90 - latitude, due south.
        let (az, el) = solar_position(80, 45.0, 12.0);
        assert!((el - 45.0).abs() < 1.5, "noon el {el}");
        assert!((az - 180.0).abs() < 1.0, "noon az {az}");
        // Sunrise ~6h due east, sunset ~18h due west.
        let (az6, el6) = solar_position(80, 45.0, 6.0);
        assert!(el6.abs() < 1.5 && (az6 - 90.0).abs() < 3.0, "6h {az6} {el6}");
        let (az18, el18) = solar_position(80, 45.0, 18.0);
        assert!(el18.abs() < 1.5 && (az18 - 270.0).abs() < 3.0, "18h {az18} {el18}");
    }

    #[test]
    fn summer_noon_higher_than_winter() {
        let (_, summer) = solar_position(172, 47.0, 12.0);
        let (_, winter) = solar_position(355, 47.0, 12.0);
        assert!(summer > winter + 40.0, "{summer} vs {winter}");
    }

    #[test]
    fn sample_hits_keys_and_wraps() {
        let seq = TodSequence::default_day();
        let k = seq.keys[5];
        let s = seq.sample(k.t).unwrap();
        for c in 0..3 {
            assert!((s.sky_low[c] - k.sky_low[c]).abs() < 1e-4);
        }
        // Wrap: 1.0 behaves like 0.0, and between the last key and midnight blends toward the first key.
        assert_eq!(seq.sample(1.0), seq.sample(0.0));
        let late = seq.sample(0.95).unwrap();
        assert!(late.sky_low.iter().all(|v| v.is_finite()));
        assert!(TodSequence { keys: vec![] }.sample(0.3).is_none());
    }

    #[test]
    fn clock_lingers_on_golden_hour() {
        let seq = TodSequence::default_day();
        let golden = seq.advance(0.72, 1.0, 600.0) - 0.72;
        let noon = seq.advance(0.50, 1.0, 600.0) - 0.50;
        assert!(noon > golden * 2.0, "noon step {noon} golden step {golden}");
        assert!(seq.advance(0.999, 10.0, 600.0) < 0.5, "wraps");
    }

    #[test]
    fn moon_swap_is_dark_at_handover() {
        let mut tod = TimeOfDay { day_of_year: 80, latitude_deg: 45.0, ..Default::default() };
        let snap = tod.snapshot();
        // Find the times around the swap and check intensity is ~0 on both sides.
        let mut prev: Option<PrimaryLight> = None;
        for i in 0..2000 {
            tod.tod = 0.70 + i as f32 * 0.0001;
            let p = tod.primary_light(&snap);
            if let Some(q) = prev
                && (q.azimuth_deg - p.azimuth_deg).abs() > 90.0
            {
                assert!(q.intensity < 0.02 && p.intensity < 0.02, "swap not dark: {q:?} -> {p:?}");
                return;
            }
            prev = Some(p);
        }
        panic!("no swap found");
    }
}
