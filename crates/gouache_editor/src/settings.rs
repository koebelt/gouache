//! Editor render settings (ADR-046): presets and every speed/quality knob of ADR-044/045, saved per user in
//! `~/.config/gouache/editor_render.json` (`GOUACHE_EDITOR_PREFS` overrides the path).

use std::path::PathBuf;

use anyhow::{Context, Result};
use gouache_render::Quality;
use serde::{Deserialize, Serialize};

/// Named starting points; any edit afterwards makes the settings "Custom".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// Half resolution, fewer shadow taps, thinner far grass.
    Performance,
    /// Three-quarter resolution with the ADR-044/045 savings (default).
    Balanced,
    /// Full resolution, full GI/AO on live frames, denser far grass.
    Quality,
    /// The engine before ADR-044/045 (full resolution, no savings, no shadow blur, the old TAA wander): for A/B.
    Original,
}

impl Preset {
    /// All presets, in UI order.
    pub const ALL: [Self; 4] = [Self::Performance, Self::Balanced, Self::Quality, Self::Original];

    /// Button label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
            Self::Original => "Original",
        }
    }

    /// One-line description.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Performance => {
                "30-50 % resolution chosen for 120 fps, upscaled temporally, 6+6 shadow taps. Fastest."
            }
            Self::Balanced => "40-75 % resolution chosen for 120 fps, upscaled temporally (TAAU).",
            Self::Quality => {
                "50-100 % resolution chosen for 60 fps, upscaled temporally, full GI/AO while moving."
            }
            Self::Original => {
                "Exactly the engine before today's changes (incl. the TAA wander): for comparison."
            }
        }
    }

    /// The settings this preset stands for.
    pub fn prefs(self) -> RenderPrefs {
        let q = Quality::default();
        let (render_scale, quality) = match self {
            Self::Performance => {
                (0.5, Quality { pcss_blocker_taps: 6, pcss_filter_taps: 6, grass_spacing_px: 6.0, ..q })
            }
            Self::Balanced => (0.75, q),
            Self::Quality => (
                1.0,
                Quality {
                    gtao_slices_moving: 3,
                    ssgi_checkerboard: false,
                    grass_spacing_px: 3.0,
                    grass_shadow_share: 0.5,
                    ..q
                },
            ),
            Self::Original => (1.0, Quality::original()),
        };
        let upscale = if self == Self::Original { Upscale::CatmullRom } else { Upscale::Temporal };
        let (dynamic, target_fps, min_scale) = match self {
            Self::Performance => (true, 120, 0.3),
            Self::Balanced => (true, 120, 0.4),
            Self::Quality => (true, 60, 0.5),
            Self::Original => (false, 120, 1.0),
        };
        RenderPrefs { render_scale, upscale, vsync: true, quality, dynamic, target_fps, min_scale }
    }
}

/// How the internal image is scaled up to the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Upscale {
    /// Temporal (TAAU, ADR-050): TAA accumulates jittered samples at the window resolution; near-native detail.
    #[default]
    Temporal,
    /// Sharp (5-tap Catmull-Rom); also sharpens noise.
    CatmullRom,
    /// Soft (bilinear); hides grain at reduced scales.
    Bilinear,
}

/// Everything the settings screen controls that is saved between sessions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderPrefs {
    /// Internal resolution / window resolution (0.25-1).
    pub render_scale: f32,
    /// Upscale filter from the internal resolution to the window.
    pub upscale: Upscale,
    /// Wait for the display refresh.
    pub vsync: bool,
    /// Renderer trade-offs.
    pub quality: Quality,
    /// Dynamic resolution (ADR-053): the render scale moves between `min_scale` and `render_scale` to hold
    /// `target_fps` (temporal upscaling only).
    pub dynamic: bool,
    /// Frame rate the dynamic resolution holds (60 or 120).
    pub target_fps: u32,
    /// Lowest render scale dynamic resolution may use.
    pub min_scale: f32,
}

impl Default for RenderPrefs {
    fn default() -> Self {
        Preset::Balanced.prefs()
    }
}

impl RenderPrefs {
    /// The preset these settings equal, if any.
    pub fn preset(&self) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.prefs() == *self)
    }

    fn path() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("GOUACHE_EDITOR_PREFS") {
            return Some(PathBuf::from(p));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/gouache/editor_render.json"))
    }

    /// Saved settings, or the defaults (missing or unreadable file; a broken file is reported and ignored).
    pub fn load() -> Self {
        let Some(path) = Self::path() else { return Self::default() };
        match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                eprintln!("ignoring {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Write the settings file.
    pub fn save(&self) -> Result<()> {
        let path = Self::path().context("no HOME for the settings file")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_distinct_and_recognised() {
        for p in Preset::ALL {
            assert_eq!(p.prefs().preset(), Some(p));
        }
    }

    #[test]
    fn round_trips_through_json() {
        let mut p = Preset::Performance.prefs();
        p.quality.taa_blend = 0.07;
        let back: RenderPrefs =
            serde_json::from_str(&serde_json::to_string(&p).expect("json")).expect("parse");
        assert_eq!(back, p);
        assert_eq!(back.preset(), None);
    }
}
