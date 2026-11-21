//! Runtime quality settings (ADR-046): every speed/quality trade-off of ADR-044/045 as a live value, so the editor's
//! settings screen (and its presets) can change them without a rebuild. `Default` is the engine's standard setting.

use serde::{Deserialize, Serialize};

/// Renderer quality knobs. Values outside the documented ranges are clamped when used.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Quality {
    /// Cache static shadow casters between frames (identical output; faster with heavy static geometry).
    pub shadow_cache: bool,
    /// Blur the sun visibility 3×3 (depth/normal aware) on live frames: removes the PCSS noise pattern.
    pub shadow_denoise: bool,
    /// PCSS reads a coarser shadow level sized to its footprint (blocker search; soft edges wider than 16 texels):
    /// ~3× cheaper sun shadows in close views, near-identical look. Off = always the full-resolution maps.
    pub pcss_mips: bool,
    /// PCSS blocker-search taps per pixel per frame (1-32; canopy pixels use half).
    pub pcss_blocker_taps: u32,
    /// PCSS filter taps per pixel per frame (1-32; canopy pixels use half).
    pub pcss_filter_taps: u32,
    /// Blur the ambient occlusion 5×5 (depth/normal aware) on live frames: removes the crawling grain in shade.
    pub ao_denoise: bool,
    /// Pixel budget (megapixels) for ambient occlusion and screen-space GI: they run at half the internal resolution,
    /// or lower when that exceeds the budget (large windows). 0 = always half.
    pub gi_budget_mp: f32,
    /// GTAO slice directions on live frames (1-4; still frames use 3).
    pub gtao_slices_moving: u32,
    /// GTAO horizon steps per side (2-16).
    pub gtao_steps: u32,
    /// SSGI traces a checkerboard (half the rays) on live frames; the temporal pass fills the rest.
    pub ssgi_checkerboard: bool,
    /// TAA: share of the new frame blended into the history on live frames (0.02-0.5; lower = smoother, more ghosting).
    pub taa_blend: f32,
    /// TAA: history clamp width in standard deviations of the 3×3 neighbourhood (0.5-4; higher = smoother, more ghosting).
    pub taa_clamp: f32,
    /// Motion vectors for swaying grass and flowers, so TAA and GI keep their history on moving foliage (off = the
    /// crawling grain on a still camera in wind).
    pub motion_vectors: bool,
    /// TAA: compensate the sub-pixel jitter when reprojecting the history (off = the old image wander, for A/B).
    pub taa_unjitter: bool,
    /// Grass: minimum on-screen spacing of blade cells (px) before far grass thins (0 = never thin).
    pub grass_spacing_px: f32,
    /// Grass/flower shadows: smallest kept share of casters for plants small on screen (1 = all cast).
    pub grass_shadow_share: f32,
    /// Wind lines: minimum rasterised width (px) with coverage as alpha (0 = old aliased 1.3 px strokes).
    pub wind_line_min_px: f32,
}

impl Default for Quality {
    fn default() -> Self {
        Self {
            shadow_cache: true,
            shadow_denoise: true,
            ao_denoise: true,
            gi_budget_mp: 0.55,
            pcss_mips: true,
            pcss_blocker_taps: 8,
            pcss_filter_taps: 8,
            gtao_slices_moving: 2,
            gtao_steps: 8,
            ssgi_checkerboard: true,
            taa_blend: 0.1,
            taa_clamp: 1.25,
            taa_unjitter: true,
            motion_vectors: true,
            grass_spacing_px: 5.0,
            grass_shadow_share: 0.25,
            wind_line_min_px: 2.0,
        }
    }
}

impl Quality {
    /// The engine before ADR-044/045 (full GI/AO on live frames, no shadow blur, no grass thinning, the TAA wander).
    pub fn original() -> Self {
        Self {
            shadow_denoise: false,
            ao_denoise: false,
            gi_budget_mp: 0.0,
            pcss_mips: false,
            gtao_slices_moving: 3,
            ssgi_checkerboard: false,
            taa_unjitter: false,
            motion_vectors: false,
            grass_spacing_px: 0.0,
            grass_shadow_share: 1.0,
            wind_line_min_px: 0.0,
            ..Self::default()
        }
    }

    /// Default with the A/B environment switches applied: `GOUACHE_SHADOW_CACHE=0`, `GOUACHE_MOVING_LITE=0`
    /// (full GTAO/SSGI on live frames), `GOUACHE_GI_BUDGET=mp` (AO/GI pixel budget, 0 = always half resolution).
    pub fn from_env() -> Self {
        let mut q = Self::default();
        if std::env::var("GOUACHE_SHADOW_CACHE").is_ok_and(|v| v == "0") {
            q.shadow_cache = false;
        }
        if let Some(b) = std::env::var("GOUACHE_GI_BUDGET").ok().and_then(|v| v.parse().ok()) {
            q.gi_budget_mp = b;
        }
        if std::env::var("GOUACHE_MOVING_LITE").is_ok_and(|v| v == "0") {
            q.gtao_slices_moving = 3;
            q.ssgi_checkerboard = false;
        }
        q
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_json_fills_defaults() {
        let q: Quality = serde_json::from_str(r#"{"pcss_filter_taps": 12}"#).expect("parse");
        assert_eq!(q.pcss_filter_taps, 12);
        assert_eq!(q.pcss_blocker_taps, Quality::default().pcss_blocker_taps);
    }
}
