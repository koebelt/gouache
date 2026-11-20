//! Look parameters: sun, sky, exposure, GI and grading. Serialised in scenes and bookmarks.

use serde::{Deserialize, Serialize};

use crate::tod::{GroundFog, TimeOfDay};

/// All tunable lighting/grading parameters.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// Sun azimuth, degrees clockwise from north (-Z) toward east (+X).
    pub sun_azimuth_deg: f32,
    /// Sun elevation above the horizon (degrees).
    pub sun_elevation_deg: f32,
    /// Sun angular radius (degrees); drives penumbra width.
    pub sun_radius_deg: f32,
    /// Multiplier on the physical penumbra (stylised softness).
    pub shadow_softness: f32,
    /// Sun intensity multiplier.
    pub sun_intensity: f32,
    /// Sun tint (linear multiplier on the atmospheric sun colour).
    pub sun_tint: [f32; 3],
    /// Sky intensity multiplier (ambient + backdrop).
    pub sky_intensity: f32,
    /// Tint on sky light reaching surfaces (stylised: violet shadows).
    pub ambient_tint: [f32; 3],
    /// Tint on the visible sky/backdrop. Ignored while `time` is set (the keyframes own the sky colour).
    pub sky_tint: [f32; 3],
    /// Art-directed sky colour at the horizon (sRGB). Replaces the physical atmosphere (CLEANROOM
    /// LIGHTING_AND_TIME §2.1: sky low/high keyframe colours).
    pub sky_low: [f32; 3],
    /// Art-directed sky colour at the zenith (sRGB).
    pub sky_high: [f32; 3],
    /// Two art-directed, unshadowed fill lights layered on top of GI (CLEANROOM LIGHTING_AND_TIME §1, §6),
    /// e.g. a cool lilac sky-side fill that lifts and cools shade.
    pub fill_lights: [FillLight; 2],
    /// Multiplier on ambient light where the sun does not reach (cool violet shade).
    pub shade_tint: [f32; 3],
    /// Aerial perspective density (1/m).
    pub haze_density: f32,
    /// Tint on the aerial haze and the near-horizon backdrop (multiplier; the time of day's keyframes set it).
    #[serde(skip_serializing_if = "is_white")]
    pub fog_tint: [f32; 3],
    /// Height fog over the scene floor (set by the time of day's keyframes; static scenes default to none).
    #[serde(skip_serializing_if = "is_default_fog")]
    pub ground_fog: GroundFog,
    /// Linear exposure multiplier.
    pub exposure: f32,
    /// Diffuse GI strength (0 = sky ambient only).
    pub gi_strength: f32,
    /// AO exponent on GTAO visibility: 0 = off, 1 = physical, >1 = stylised contact darkening.
    pub ao_strength: f32,
    /// Post contrast (gamma around display values).
    pub contrast: f32,
    /// Post saturation.
    pub saturation: f32,
    /// Bloom: fraction of the image replaced by its blur pyramid (energy conserving; 0 = off).
    pub bloom: f32,
    /// Shadow-aware exposure: stops added per unit of (0.5 - mean sunlit fraction of the frame). Sun-dominated
    /// frames are pulled down, shaded frames lifted (CLEANROOM LIGHTING_AND_TIME §8). 0 = off.
    pub sunlit_exposure_stops: f32,
    /// Rock surface rendering; the rock *mask* lives in the scene (`TerrainSpec.rocks`). Not written to files while
    /// at its defaults, so engine calibration is not frozen into every saved scene.
    #[serde(skip_serializing_if = "RockLook::is_default")]
    pub rocks: RockLook,
    /// Grass blades (G3). Not written to files while at its defaults.
    #[serde(skip_serializing_if = "GrassLook::is_default")]
    pub grass: GrassLook,
    /// Wind for all foliage (grass, flowers, later bushes and trees; ADR-018). Not written to files while at defaults.
    #[serde(skip_serializing_if = "WindLook::is_default")]
    pub wind: WindLook,
    /// Time of day. When set, `resolved()` derives sun direction/tint/intensity, sky colours and haze from
    /// the keyframe sequence and the solar position, overriding those fields.
    pub time: Option<TimeOfDay>,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            sun_azimuth_deg: 225.0,
            sun_elevation_deg: 28.0,
            sun_radius_deg: 0.27,
            shadow_softness: 6.0,
            sun_intensity: 3.0,
            sun_tint: [1.0, 0.95, 0.85],
            sky_intensity: 1.0,
            ambient_tint: [1.0, 1.0, 1.0],
            sky_tint: [1.0, 1.0, 1.0],
            sky_low: [0.98, 0.86, 0.74],
            sky_high: [0.62, 0.72, 0.92],
            fill_lights: [FillLight::default(), FillLight::default()],
            haze_density: 0.004,
            fog_tint: [1.0; 3],
            ground_fog: GroundFog::default(),
            shade_tint: [1.0, 1.0, 1.0],
            exposure: 1.6,
            gi_strength: 1.0,
            ao_strength: 1.0,
            contrast: 1.0,
            saturation: 1.0,
            bloom: 0.05,
            sunlit_exposure_stops: 0.5,
            rocks: RockLook::default(),
            grass: GrassLook::default(),
            wind: WindLook::default(),
            time: None,
        }
    }
}

impl Look {
    /// Season weights from the time of day's day of year and latitude (ADR-031); summer when the look has no time.
    pub fn season(&self) -> gouache_procgen::SeasonWeights {
        self.time.as_ref().map_or(gouache_procgen::SeasonWeights::SUMMER, |t| {
            gouache_procgen::SeasonWeights::from_day(t.day_of_year, t.latitude_deg)
        })
    }
}

/// Wind over the world (ADR-018, reworked by ADR-021): a prevailing direction that wanders over time, a strength that
/// breathes, long rolling waves that sweep downwind across fields, per-plant rustle, and visible wind lines. The
/// time-varying state is `crate::wind::WindState` (CPU truth that gameplay and the GPU share).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindLook {
    /// Direction the wind blows toward (degrees, 0 = +X, 90 = +Z).
    pub dir_deg: f32,
    /// Strength (lean of a plant's top per unit height at full gust); 0 = calm.
    pub strength: f32,
    /// Gustiness 0..1: how strongly the rolling waves stand out over the steady lean (and how much the strength
    /// breathes over time).
    pub gust: f32,
    /// Wavelength of the rolling waves along the wind (m); they are ~3x wider across it.
    pub gust_size: f32,
    /// Speed of the rolling waves (m/s).
    pub gust_speed: f32,
    /// Per-plant rustle amount.
    pub flutter: f32,
    /// How far the direction wanders around `dir_deg` over time (degrees, ±).
    pub wander: f32,
    /// Wind lines: amount of white streaks riding the wind (0 = none, 1 = many).
    pub lines: f32,
}

impl WindLook {
    /// Whether every value equals the engine default.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for WindLook {
    fn default() -> Self {
        Self {
            dir_deg: 30.0,
            strength: 0.45,
            gust: 0.7,
            gust_size: 14.0,
            gust_speed: 5.0,
            flutter: 0.25,
            wander: 20.0,
            lines: 0.5,
        }
    }
}

/// Grass blade look (ADR-017): blade shape, colour gradient, wind and distance LOD. Where grass grows is scene data
/// (`TerrainSpec.grass_field`); this is how it renders.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrassLook {
    /// Blade height range (m).
    pub height: [f32; 2],
    /// Blade width at the root (m).
    pub width: f32,
    /// Outward lean from the clump centre.
    pub lean: f32,
    /// Tip brightness over the ground tint (multiplier).
    pub tip_light: f32,
    /// Tip warmth (shift toward yellow).
    pub tip_warm: f32,
    /// Per-clump tone/hue jitter.
    pub jitter: f32,
    /// Root brightness (multiplier on the tint).
    pub root_dark: f32,
    /// Full density up to this distance from the camera (m), none past `end` (m).
    pub lod_full: f32,
    /// Distance where blades end (terrain colour carries on).
    pub lod_end: f32,
    /// Spawn cell spacing (m): one blade candidate per cell (~1/spacing² blades per m²).
    pub spacing: f32,
    /// Flower drift coverage 0..1 (share of the meadow in flower patches).
    pub flowers: f32,
    /// Flower head radius (m).
    pub flower_size: f32,
    /// Flower stem height range (m).
    pub flower_stem: [f32; 2],
    /// Flower candidate spacing (m).
    pub flower_spacing: f32,
}

impl GrassLook {
    /// Whether every value equals the engine default.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for GrassLook {
    fn default() -> Self {
        Self {
            height: [0.6, 0.7],
            width: 0.08,
            lean: 0.55,
            tip_light: 1.25,
            tip_warm: 0.12,
            jitter: 0.12,
            root_dark: 0.88,
            lod_full: 16.0,
            lod_end: 48.0,
            spacing: 0.12,
            flowers: 0.35,
            flower_size: 0.1,
            flower_stem: [0.62, 0.85],
            flower_spacing: 0.3,
        }
    }
}

/// Rock surface look (ADR-015 rev 3): organic rocks from a warped 3D Voronoi over steep ground. Calibrated with the
/// Reference-Match Loop against the in-game close-up.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RockLook {
    /// Rock bulge along the terrain normal (m), min..max per rock.
    pub thickness: [f32; 2],
    /// Joint floor depth below the terrain (m); negative keeps the joint floor above the ground, so neighbouring rocks
    /// merge into one mass and the ground never shows through.
    pub crack_depth: f32,
    /// Width over which a rock rounds from crack to full bulge (m).
    pub rim_width: f32,
    /// Rock size (m): horizontal, vertical (smaller vertical → stacked strata on cliffs).
    pub rock_size: [f32; 2],
    /// Domain-warp amplitude of rock outlines (m).
    pub warp: f32,
    /// Low-frequency lumps on rock faces (m).
    pub lump: f32,
    /// Random tilt of each slab's flat face (fraction of the face normal).
    pub tilt: f32,
    /// Slab faces steeper than the hill (0 = parallel): their upper edges stand proud as ledges.
    pub steepen: f32,
    /// Rock size variation (fraction of the cell size): a few big rocks among smaller ones.
    pub size_jitter: f32,
    /// Joint width (m): hairline minimum, wider clefts in places.
    pub gap: [f32; 2],
    /// Dings on rock faces (m): dents, bumps and fracture creases.
    pub dings: f32,
    /// Chipped, irregular rock outlines (m of edge wobble).
    pub edge_chip: f32,
    /// Paths push rock down this far (m): paths always win.
    pub path_sink: f32,
    /// Shore band dips rock this far (m): banks sit at the waterline.
    pub shore_dip: f32,
    /// Where the mask ends, the rock surface sinks this far under the ground (m).
    pub sink: f32,
    /// Rock base colour (sRGB).
    pub color: [f32; 3],
    /// Per-rock colour jitter (fraction).
    pub jitter: f32,
    /// Dust colour on upward faces (sRGB).
    pub dust: [f32; 3],
    /// Dust amount on fully upward faces.
    pub dust_amount: f32,
}

impl RockLook {
    /// Whether every value equals the engine default.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for RockLook {
    fn default() -> Self {
        Self {
            thickness: [0.3, 0.6],
            crack_depth: -0.1,
            rim_width: 0.55,
            rock_size: [7.0, 10.0],
            warp: 1.0,
            tilt: 0.25,
            steepen: 0.15,
            size_jitter: 0.0,
            gap: [0.0, 0.1],
            dings: 0.09,
            edge_chip: 0.18,
            lump: 0.12,
            path_sink: 0.8,
            shore_dip: 0.06,
            sink: 0.3,
            color: [0.60, 0.62, 0.55],
            jitter: 0.14,
            dust: [0.82, 0.74, 0.55],
            dust_amount: 0.1,
        }
    }
}

/// An unshadowed directional fill light.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FillLight {
    /// Azimuth the light comes from, degrees clockwise from north (-Z).
    pub azimuth_deg: f32,
    /// Elevation (degrees; negative = from below, e.g. ground bounce).
    pub elevation_deg: f32,
    /// Colour (sRGB).
    pub color: [f32; 3],
    /// Intensity relative to the sun intensity (0 = off).
    pub intensity: f32,
    /// Wrap (0 = Lambert, 1 = half-Lambert-like soft wrap around the terminator).
    pub wrap: f32,
}

impl Default for FillLight {
    fn default() -> Self {
        Self { azimuth_deg: 0.0, elevation_deg: 45.0, color: [1.0, 1.0, 1.0], intensity: 0.0, wrap: 0.5 }
    }
}

impl FillLight {
    /// Unit vector toward the light.
    pub fn dir(&self) -> [f32; 3] {
        dir_from(self.azimuth_deg, self.elevation_deg)
    }
}

fn is_white(c: &[f32; 3]) -> bool {
    *c == [1.0; 3]
}

fn is_default_fog(f: &GroundFog) -> bool {
    *f == GroundFog::default()
}

fn dir_from(az_deg: f32, el_deg: f32) -> [f32; 3] {
    let az = az_deg.to_radians();
    let el = el_deg.to_radians();
    let (sa, ca) = (libm::sinf(az), libm::cosf(az));
    let (se, ce) = (libm::sinf(el), libm::cosf(el));
    [ce * sa, se, -ce * ca]
}

impl Look {
    /// The concrete look for rendering: applies `time` (keyframes + sun/moon) if present.
    pub fn resolved(&self) -> Look {
        let Some(time) = &self.time else { return self.clone() };
        let snap = time.snapshot();
        let light = time.primary_light(&snap);
        // The fade lives in the tint, not in sun_intensity: sky and ambient are scaled by sun_intensity and
        // must stay lit through the sun/moon handover (their darkness comes from the keyframe colours).
        let k = light.intensity;
        // Fill lights are art-directed relative to the key light: authored against the look's own sun azimuth, they
        // turn with the primary light (sun or moon) so a sky-side fill never ends up on the lit side.
        let turn = light.azimuth_deg - self.sun_azimuth_deg;
        Look {
            sun_azimuth_deg: light.azimuth_deg,
            sun_elevation_deg: light.elevation_deg,
            sun_tint: light.tint.map(|c| c * k),
            sky_low: snap.sky_low,
            sky_high: snap.sky_high,
            haze_density: snap.haze_density,
            ground_fog: snap.ground_fog,
            fog_tint: snap.fog_tint,
            // The keyframes own the sky colour over the day; `sky_tint` is a static calibration for one time of day.
            sky_tint: [1.0; 3],
            exposure: self.exposure * libm::exp2f(snap.exposure_stops),
            // Their strength follows the primary light too (moonlit fills at night).
            fill_lights: self.fill_lights.map(|f| FillLight {
                intensity: f.intensity * k,
                azimuth_deg: (f.azimuth_deg + turn).rem_euclid(360.0),
                ..f
            }),
            ..self.clone()
        }
    }

    /// Unit vector pointing toward the sun (Y up, north = -Z).
    pub fn sun_dir(&self) -> [f32; 3] {
        dir_from(self.sun_azimuth_deg, self.sun_elevation_deg)
    }
}
