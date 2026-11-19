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
    /// Sun light tint (may exceed 1: a brighter, golden low sun at golden hour).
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
    /// Ground fog (height fog hugging the glade floor, e.g. morning mist). Absent = none.
    #[serde(default)]
    pub ground_fog: GroundFog,
    /// Tint on the aerial haze and the backdrop near the horizon (sRGB multiplier; white = untinted).
    #[serde(default = "white")]
    pub fog_tint: [f32; 3],
    /// Night-vision shift 0..1: colour fades toward a blue luminance (scotopic vision), so any palette reads as
    /// moonlit blue at night instead of dim paint colours.
    #[serde(default)]
    pub scotopic: f32,
}

fn white() -> [f32; 3] {
    [1.0; 3]
}

/// Height fog: density `thickness * exp(-falloff * (y - height))` above the scene floor (CLEANROOM
/// LIGHTING_AND_TIME §2.1: ground fog height, steepness and thickness per keyframe).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GroundFog {
    /// Density at `height` (1/m); 0 = no ground fog.
    pub thickness: f32,
    /// Height above the scene floor where the density equals `thickness` (m).
    pub height: f32,
    /// Exponential falloff with height (1/m); larger = a thinner, flatter layer.
    pub falloff: f32,
}

impl GroundFog {
    fn lerp(self, b: GroundFog, f: f32) -> GroundFog {
        let l = |x: f32, y: f32| x + (y - x) * f;
        GroundFog {
            thickness: l(self.thickness, b.thickness),
            height: l(self.height, b.height),
            falloff: l(self.falloff, b.falloff),
        }
    }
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
    /// Ground fog.
    pub ground_fog: GroundFog,
    /// Haze / horizon tint (sRGB multiplier).
    pub fog_tint: [f32; 3],
    /// Night-vision blue shift 0..1.
    pub scotopic: f32,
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
            ground_fog: a.ground_fog.lerp(b.ground_fog, f),
            fog_tint: mix_srgb(a.fog_tint, b.fog_tint, f),
            scotopic: lerp(a.scotopic, b.scotopic),
        })
    }

    /// Advance the clock by `dt` seconds. `seconds_per_day` is the day length at bias 0.
    pub fn advance(&self, t: f32, dt: f32, seconds_per_day: f32) -> f32 {
        let bias = self.sample(t).map_or(0.0, |s| s.speed_bias);
        wrap01(t + dt / seconds_per_day.max(1e-3) * libm::exp2f(bias))
    }

    /// Gouache's default day, authored on an equinox day (sunrise at 0.25, noon 0.5, sunset 0.75; other dates are
    /// remapped onto it, see `TimeOfDay::key_time`). Lingers on golden hour and night, hurries through midday.
    /// Targets (docs/STUDY/OBSERVED.md, captured sweep): pale violet morning mist, clear blue noon, magenta-pink
    /// sunset with lilac shade, and a saturated blue night that stays readable.
    pub fn default_day() -> Self {
        struct K {
            t: f32,
            sun: [f32; 3],
            low: [f32; 3],
            high: [f32; 3],
            /// Haze / horizon tint.
            tint: [f32; 3],
            haze: f32,
            bias: f32,
            stops: f32,
            /// Ground fog: thickness (1/m), height (m), falloff (1/m).
            fog: [f32; 3],
            /// Night-vision blue shift.
            scotopic: f32,
        }
        let moon = [0.25, 0.40, 1.0];
        let night = |t: f32| K {
            t,
            sun: [1.0, 0.55, 0.35],
            low: [0.30, 0.42, 0.95],
            high: [0.16, 0.24, 0.78],
            tint: [0.55, 0.68, 1.0],
            haze: 0.0012,
            bias: 0.5,
            stops: 1.8,
            fog: [0.0; 3],
            scotopic: 0.8,
        };
        #[rustfmt::skip]
        let keys = [
            night(0.0),
            K { t: 0.19, sun: [1.0, 0.5, 0.4], low: [0.46, 0.48, 0.90], high: [0.22, 0.28, 0.76], tint: [0.70, 0.70, 1.0],
                haze: 0.0014, bias: 0.0, stops: 1.2, fog: [0.01, 2.0, 0.2], scotopic: 0.45 },
            K { t: 0.25, sun: [1.0, 0.74, 0.62], low: [1.0, 0.84, 0.90], high: [0.58, 0.62, 0.92], tint: [0.86, 0.82, 1.0],
                haze: 0.0018, bias: -1.0, stops: 0.5, fog: [0.025, 3.0, 0.12], scotopic: 0.1 },
            K { t: 0.31, sun: [1.0, 0.91, 0.82], low: [0.94, 0.93, 1.0], high: [0.62, 0.72, 0.96], tint: [0.80, 0.83, 1.0],
                haze: 0.0016, bias: -0.5, stops: 0.4, fog: [0.02, 3.0, 0.12], scotopic: 0.0 },
            K { t: 0.39, sun: [1.0, 0.93, 0.84], low: [0.78, 0.88, 1.0], high: [0.44, 0.62, 0.96], tint: [0.74, 0.86, 1.0],
                haze: 0.0011, bias: 0.0, stops: 0.0, fog: [0.006, 2.0, 0.15], scotopic: 0.0 },
            K { t: 0.50, sun: [1.0, 0.97, 0.90], low: [0.68, 0.84, 1.0], high: [0.34, 0.55, 0.95], tint: [0.62, 0.80, 1.0],
                haze: 0.0008, bias: 1.0, stops: 0.0, fog: [0.0; 3], scotopic: 0.0 },
            K { t: 0.62, sun: [1.0, 0.92, 0.78], low: [0.76, 0.86, 1.0], high: [0.40, 0.58, 0.95], tint: [0.70, 0.82, 1.0],
                haze: 0.0009, bias: 0.5, stops: 0.0, fog: [0.0; 3], scotopic: 0.0 },
            K { t: 0.70, sun: [1.7, 1.15, 0.52], low: [1.0, 0.80, 0.52], high: [0.86, 0.72, 0.62], tint: [1.0, 0.84, 0.60],
                haze: 0.0013, bias: -1.0, stops: 1.3, fog: [0.0; 3], scotopic: 0.0 },
            K { t: 0.75, sun: [1.5, 0.86, 0.42], low: [1.0, 0.66, 0.50], high: [0.72, 0.54, 0.72], tint: [1.0, 0.78, 0.62],
                haze: 0.0016, bias: -1.0, stops: 2.4, fog: [0.006, 1.5, 0.2], scotopic: 0.0 },
            K { t: 0.80, sun: [0.9, 0.45, 0.45], low: [0.66, 0.54, 0.90], high: [0.32, 0.34, 0.80], tint: [0.78, 0.72, 1.0],
                haze: 0.0014, bias: 0.0, stops: 2.3, fog: [0.008, 1.5, 0.2], scotopic: 0.35 },
            night(0.86),
        ];
        Self {
            keys: keys
                .iter()
                .map(|k| TodKey {
                    t: k.t,
                    sun_tint: k.sun,
                    moon_tint: moon,
                    sky_low: k.low,
                    sky_high: k.high,
                    haze_density: k.haze,
                    speed_bias: k.bias,
                    exposure_stops: k.stops,
                    ground_fog: GroundFog { thickness: k.fog[0], height: k.fog[1], falloff: k.fog[2] },
                    fog_tint: k.tint,
                    scotopic: k.scotopic,
                })
                .collect(),
        }
    }
}

fn wrap01(t: f32) -> f32 {
    let t = t - libm::floorf(t);
    // floorf of a value just below an integer can round t up to exactly 1.0.
    if t >= 1.0 { 0.0 } else { t }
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
            moon_intensity: 0.3,
            sequence: None,
        }
    }
}

fn declination_rad(day_of_year: u16) -> f32 {
    -23.44_f32.to_radians() * libm::cosf(2.0 * std::f32::consts::PI * (f32::from(day_of_year) + 10.0) / 365.0)
}

/// Sun position (azimuth clockwise from north, elevation), degrees, from a simple declination +
/// hour-angle model (accurate to about a degree; plenty for art direction).
pub fn solar_position(day_of_year: u16, latitude_deg: f32, hour: f32) -> (f32, f32) {
    let rad = std::f32::consts::PI / 180.0;
    let decl = declination_rad(day_of_year);
    let lat = latitude_deg * rad;
    let h = (hour - 12.0) * 15.0 * rad;
    let sin_el = libm::sinf(lat) * libm::sinf(decl) + libm::cosf(lat) * libm::cosf(decl) * libm::cosf(h);
    let el = libm::asinf(sin_el.clamp(-1.0, 1.0));
    let az =
        libm::atan2f(libm::sinf(h), libm::cosf(h) * libm::sinf(lat) - libm::tanf(decl) * libm::cosf(lat));
    ((az / rad + 180.0).rem_euclid(360.0), el / rad)
}

/// Sunrise as a fraction of the day (sunset is `1 - sunrise`), or `None` for polar day/night.
pub fn sunrise_tod(day_of_year: u16, latitude_deg: f32) -> Option<f32> {
    let c = -libm::tanf(latitude_deg.to_radians()) * libm::tanf(declination_rad(day_of_year));
    if !(-1.0..=1.0).contains(&c) {
        return None;
    }
    // Hour angle at sunrise (radians) → hours before noon → fraction of the day.
    Some(0.5 - libm::acosf(c) / (2.0 * std::f32::consts::PI))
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
    /// 0 = the sun is the primary light, 1 = the moon.
    pub moon: f32,
}

/// Night sky at an instant (for the visible sky only: stars and the moon disc).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NightSky {
    /// Star visibility 0..1 (fades in through twilight).
    pub stars: f32,
    /// Moon azimuth / elevation (degrees, scene-relative).
    pub moon_azimuth_deg: f32,
    /// Moon elevation (degrees).
    pub moon_elevation_deg: f32,
}

/// Elevation at which the sun hands over to the moon (degrees).
const SWAP_ELEVATION: f32 = -4.0;

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl TimeOfDay {
    /// The keyframe sequence in use.
    pub fn sequence(&self) -> std::borrow::Cow<'_, TodSequence> {
        match &self.sequence {
            Some(s) if !s.keys.is_empty() => std::borrow::Cow::Borrowed(s),
            _ => std::borrow::Cow::Owned(TodSequence::default_day()),
        }
    }

    /// Time on the keyframe axis: keys are authored for an equinox day (sunrise 0.25, sunset 0.75), so this date's
    /// sunrise, noon and sunset are mapped piecewise-linearly onto 0.25 / 0.5 / 0.75. A long summer day then keeps
    /// its blue sky until the sun is really low, at any latitude. Polar day/night uses the clock time as is.
    pub fn key_time(&self) -> f32 {
        let t = wrap01(self.tod);
        let Some(rise) = sunrise_tod(self.day_of_year, self.latitude_deg) else { return t };
        let set = 1.0 - rise;
        let seg =
            |x: f32, x0: f32, x1: f32, y0: f32, y1: f32| y0 + (x - x0) / (x1 - x0).max(1e-4) * (y1 - y0);
        if t < rise {
            seg(t, 0.0, rise, 0.0, 0.25)
        } else if t < 0.5 {
            seg(t, rise, 0.5, 0.25, 0.5)
        } else if t < set {
            seg(t, 0.5, set, 0.5, 0.75)
        } else {
            seg(t, set, 1.0, 0.75, 1.0)
        }
    }

    /// Clock time at which `key_time()` equals `k` (the inverse remap): presets such as "golden hour" (key 0.70)
    /// land at the same light in every season.
    pub fn tod_at_key_time(&self, k: f32) -> f32 {
        let k = wrap01(k);
        let Some(rise) = sunrise_tod(self.day_of_year, self.latitude_deg) else { return k };
        let set = 1.0 - rise;
        let seg = |x: f32, x0: f32, x1: f32, y0: f32, y1: f32| y0 + (x - x0) / (x1 - x0) * (y1 - y0);
        if k < 0.25 {
            seg(k, 0.0, 0.25, 0.0, rise)
        } else if k < 0.5 {
            seg(k, 0.25, 0.5, rise, 0.5)
        } else if k < 0.75 {
            seg(k, 0.5, 0.75, 0.5, set)
        } else {
            seg(k, 0.75, 1.0, set, 1.0)
        }
    }

    /// Snapshot of the keyframes at the current time.
    pub fn snapshot(&self) -> TodSnapshot {
        self.sequence().sample(self.key_time()).unwrap_or(TodSnapshot {
            sun_tint: [1.0; 3],
            moon_tint: [1.0; 3],
            sky_low: [1.0; 3],
            sky_high: [1.0; 3],
            haze_density: 0.001,
            speed_bias: 0.0,
            exposure_stops: 0.0,
            ground_fog: GroundFog::default(),
            fog_tint: [1.0; 3],
            scotopic: 0.0,
        })
    }

    /// Sun azimuth (scene-relative, degrees clockwise from the scene's north) and elevation (degrees).
    pub fn sun_position(&self) -> (f32, f32) {
        let (az, el) = solar_position(self.day_of_year, self.latitude_deg, wrap01(self.tod) * 24.0);
        ((az - self.north_offset_deg).rem_euclid(360.0), el)
    }

    /// Moon azimuth / elevation: a simple arc opposite the sun, rising as the sun sinks (CLEANROOM §2.3).
    pub fn moon_position(&self) -> (f32, f32) {
        let (az, el) = self.sun_position();
        ((az + 180.0).rem_euclid(360.0), (-(el - SWAP_ELEVATION) * 0.9 + 2.0).min(60.0))
    }

    /// Stars and moon for the visible sky.
    pub fn night_sky(&self) -> NightSky {
        let (_, sun_el) = self.sun_position();
        let (moon_azimuth_deg, moon_elevation_deg) = self.moon_position();
        NightSky { stars: smoothstep(-3.0, -12.0, sun_el), moon_azimuth_deg, moon_elevation_deg }
    }

    /// Primary light (sun or moon) at the current time.
    pub fn primary_light(&self, snap: &TodSnapshot) -> PrimaryLight {
        let (az, el) = self.sun_position();
        if el >= SWAP_ELEVATION {
            // Fade the sun out between a little above the horizon and the swap point.
            let fade = smoothstep(SWAP_ELEVATION, 3.0, el);
            // Keep the light direction above the horizon so shadows stay sane while it fades.
            PrimaryLight {
                azimuth_deg: az,
                elevation_deg: el.max(2.0),
                tint: snap.sun_tint,
                intensity: fade,
                moon: 0.0,
            }
        } else {
            let (moon_az, moon_el) = self.moon_position();
            let fade = smoothstep(SWAP_ELEVATION, SWAP_ELEVATION - 8.0, el) * self.moon_intensity;
            PrimaryLight {
                azimuth_deg: moon_az,
                elevation_deg: moon_el,
                tint: snap.moon_tint,
                intensity: fade,
                moon: 1.0,
            }
        }
    }

    /// A time of day whose sun starts exactly where a static look put it: the moment on the morning (east) or
    /// afternoon (west) side of `day_of_year` when the sun reaches `elevation_deg` (capped just under the noon
    /// elevation), with `north_offset_deg` turning the scene so the azimuth matches too. Opening a scene authored
    /// with a fixed sun shows that light first, then time moves on.
    pub fn matching_sun(azimuth_deg: f32, elevation_deg: f32, day_of_year: u16, latitude_deg: f32) -> Self {
        let base = Self { day_of_year, latitude_deg, ..Self::default() };
        let east = azimuth_deg.rem_euclid(360.0) < 180.0;
        // Bisect the rising (morning) or setting (afternoon) half of the day; elevation is monotonic there.
        let (mut lo, mut hi) = if east { (0.0_f32, 0.5_f32) } else { (0.5, 1.0) };
        let noon_el = solar_position(day_of_year, latitude_deg, 12.0).1;
        let target = elevation_deg.min(noon_el - 0.5);
        for _ in 0..40 {
            let mid = 0.5 * (lo + hi);
            let el = solar_position(day_of_year, latitude_deg, mid * 24.0).1;
            if (el < target) == east {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let tod = 0.5 * (lo + hi);
        let (sun_az, _) = solar_position(day_of_year, latitude_deg, tod * 24.0);
        Self { tod, north_offset_deg: (sun_az - azimuth_deg).rem_euclid(360.0), ..base }
    }

    /// Clock time as "HH:MM".
    pub fn clock_label(&self) -> String {
        let minutes = (wrap01(self.tod) * 24.0 * 60.0) as u32 % (24 * 60);
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    }
}

/// The running clock behind `TimeOfDay::tod` (CLEANROOM LIGHTING_AND_TIME §2.2). While running, time advances by
/// `dt / seconds_per_day × 2^speed_bias` (the keyframes linger on golden hour and night). Jumps (a dragged dial, a
/// preset) set `target`; the shown time eases there along the shorter way round the dial, so the light never pops.
#[derive(Clone, Debug, PartialEq)]
pub struct DayClock {
    /// Whether time passes.
    pub running: bool,
    /// Length of a day in seconds at speed bias 0.
    pub seconds_per_day: f32,
    /// Where the clock is heading; `TimeOfDay::tod` follows with a short ease.
    pub target: f32,
}

/// Half-life of the ease toward a jumped time (s).
const CLOCK_EASE_HALF_LIFE: f32 = 0.12;

impl DayClock {
    /// A running clock starting at `tod`, 12 minutes per day.
    pub fn new(tod: f32) -> Self {
        Self { running: true, seconds_per_day: 720.0, target: wrap01(tod) }
    }

    /// Jump to `tod` (eased).
    pub fn set(&mut self, tod: f32) {
        self.target = wrap01(tod);
    }

    /// Advance by `dt` seconds and move `time.tod`. Returns whether the shown time changed.
    pub fn tick(&mut self, time: &mut TimeOfDay, dt: f32) -> bool {
        let dt = dt.clamp(0.0, 0.25);
        if self.running {
            let bias = time.sequence().sample(time.key_time()).map_or(0.0, |s| s.speed_bias);
            self.target = wrap01(self.target + dt / self.seconds_per_day.max(1.0) * libm::exp2f(bias));
        }
        let before = time.tod;
        time.tod = approach_wrapped(time.tod, self.target, dt, CLOCK_EASE_HALF_LIFE);
        time.tod != before
    }
}

/// Move `cur` toward `target` on the [0, 1) circle (shorter way), halving the gap every `half_life` seconds; snaps
/// when close.
pub fn approach_wrapped(cur: f32, target: f32, dt: f32, half_life: f32) -> f32 {
    let mut d = (target - cur).rem_euclid(1.0);
    if d > 0.5 {
        d -= 1.0;
    }
    if d.abs() < 2e-5 {
        return wrap01(target);
    }
    let k = 1.0 - libm::exp2f(-dt / half_life.max(1e-4));
    wrap01(cur + d * k)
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

    #[test]
    fn keys_follow_the_real_sunrise_and_sunset() {
        // Equinox: sunrise ~6h, so the remap is close to the identity.
        let eq = sunrise_tod(80, 47.0).unwrap();
        assert!((eq - 0.25).abs() < 0.01, "equinox sunrise {eq}");
        // Midsummer at 47°N: sunrise well before 6h; keyframe time is exactly 0.25 / 0.75 at sunrise / sunset.
        let rise = sunrise_tod(172, 47.0).unwrap();
        assert!(rise < 0.20, "summer sunrise {rise}");
        let mut t = TimeOfDay { day_of_year: 172, latitude_deg: 47.0, tod: rise, ..Default::default() };
        assert!((t.key_time() - 0.25).abs() < 1e-4);
        t.tod = 1.0 - rise;
        assert!((t.key_time() - 0.75).abs() < 1e-4);
        t.tod = 0.5;
        assert!((t.key_time() - 0.5).abs() < 1e-4);
        // The sun really is at the horizon there.
        let (_, el) = t.sun_position();
        assert!(el > 30.0);
        t.tod = 1.0 - rise;
        assert!(t.sun_position().1.abs() < 1.5);
        // Polar summer: no sunrise, clock time used as is.
        assert!(sunrise_tod(172, 80.0).is_none());
        let polar = TimeOfDay { day_of_year: 172, latitude_deg: 80.0, tod: 0.3, ..Default::default() };
        assert_eq!(polar.key_time(), 0.3);
    }

    #[test]
    fn stars_at_night_only() {
        let mut t = TimeOfDay { day_of_year: 80, latitude_deg: 45.0, tod: 0.0, ..Default::default() };
        assert!(t.night_sky().stars > 0.99);
        assert!(t.night_sky().moon_elevation_deg > 20.0);
        t.tod = 0.5;
        assert_eq!(t.night_sky().stars, 0.0);
        assert!(t.night_sky().moon_elevation_deg < 0.0);
    }

    #[test]
    fn clock_runs_and_eases_jumps_the_short_way() {
        let mut time = TimeOfDay { tod: 0.5, ..Default::default() };
        let mut clock = DayClock::new(0.5);
        for _ in 0..60 {
            clock.tick(&mut time, 1.0 / 60.0);
        }
        assert!(time.tod > 0.5 && time.tod < 0.51, "one second of a 12 min day: {}", time.tod);
        // Paused: a jump from 0.95 to 0.05 crosses midnight forward, never sweeps back through the day.
        clock.running = false;
        time.tod = 0.95;
        clock.set(0.05);
        let mut prev = time.tod;
        for _ in 0..240 {
            clock.tick(&mut time, 1.0 / 60.0);
            let step = (time.tod - prev).rem_euclid(1.0);
            assert!(step < 0.1, "moved backwards or jumped: {prev} -> {}", time.tod);
            prev = time.tod;
        }
        assert_eq!(time.tod, 0.05);
        // Paused and settled: nothing changes.
        assert!(!clock.tick(&mut time, 1.0 / 60.0));
        assert_eq!(time.clock_label(), "01:12");
    }

    #[test]
    fn matching_sun_reproduces_a_static_sun() {
        for (az, el) in [(115.0, 22.0), (225.0, 28.0), (200.0, 80.0)] {
            let t = TimeOfDay::matching_sun(az, el, 280, 47.0);
            let (a, e) = t.sun_position();
            let noon_el = solar_position(280, 47.0, 12.0).1;
            assert!((e - el.min(noon_el - 0.5)).abs() < 0.05, "el {e} for {el}");
            assert!(((a - az + 540.0) % 360.0 - 180.0).abs() < 0.05, "az {a} for {az}");
        }
        // East-side suns are mornings.
        assert!(TimeOfDay::matching_sun(115.0, 22.0, 280, 47.0).tod < 0.5);
    }

    #[test]
    fn key_time_inverse_round_trips() {
        for (day, lat) in [(172, 47.0), (355, 47.0), (80, 10.0), (172, 80.0)] {
            let mut t = TimeOfDay { day_of_year: day, latitude_deg: lat, ..Default::default() };
            for i in 0..20 {
                let k = i as f32 / 20.0;
                t.tod = t.tod_at_key_time(k);
                assert!((t.key_time() - k).abs() < 1e-4, "day {day} lat {lat} k {k} -> {}", t.key_time());
            }
        }
    }
}
