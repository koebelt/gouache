//! Seasonal palettes (ADR-031). The season is not a knob of its own: it follows the scene's day of year (the Time
//! panel's Season slider, which also moves the sun) and latitude (the southern hemisphere is half a year out of phase).
//! Smooth weights for spring / summer / autumn / winter drive the ground and grass colours here (CPU truth: terrain
//! vertices, the grass field and `TerrainQuery` agree) and the flowers' abundance and species on the GPU.
//! Summer (late May to mid October) is neutral: scene palettes are authored for it, so approved looks are unchanged.

use serde::{Deserialize, Serialize};

/// Season weights (sum to 1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeasonWeights {
    /// Fresh green, many pastel flowers.
    pub spring: f32,
    /// Neutral (authored palette).
    pub summer: f32,
    /// Golden and tawny, few late flowers.
    pub autumn: f32,
    /// Dormant: dull straw-olive, no flowers.
    pub winter: f32,
}

impl Default for SeasonWeights {
    fn default() -> Self {
        Self::SUMMER
    }
}

/// Trapezoid on the day-of-year circle: rises a→b, flat b→c, falls c→d (days, may wrap past 365).
fn trapezoid(day: f32, [a, b, c, d]: [f32; 4]) -> f32 {
    let mut best: f32 = 0.0;
    for shift in [-365.0, 0.0, 365.0] {
        let x = day + shift;
        let up = ((x - a) / (b - a)).clamp(0.0, 1.0);
        let down = ((d - x) / (d - c)).clamp(0.0, 1.0);
        let v = up.min(down);
        best = best.max(v * v * (3.0 - 2.0 * v));
    }
    best
}

impl SeasonWeights {
    /// Pure summer: the authored palette.
    pub const SUMMER: Self = Self { spring: 0.0, summer: 1.0, autumn: 0.0, winter: 0.0 };

    /// Weights for `day_of_year` (1-365) at `latitude_deg` (negative = southern hemisphere: shifted half a year).
    pub fn from_day(day_of_year: u16, latitude_deg: f32) -> Self {
        let mut d = f32::from(day_of_year.clamp(1, 365));
        if latitude_deg < 0.0 {
            d = (d + 182.0 - 1.0) % 365.0 + 1.0;
        }
        // Spring Mar-May, autumn mid Oct-Nov, winter Dec-Feb; overlaps are blended, summer fills the rest.
        let spring = trapezoid(d, [60.0, 95.0, 140.0, 170.0]);
        let autumn = trapezoid(d, [285.0, 310.0, 330.0, 350.0]);
        let winter = trapezoid(d, [340.0, 360.0, 400.0, 435.0]);
        let sum = spring + autumn + winter;
        let k = if sum > 1.0 { 1.0 / sum } else { 1.0 };
        let (spring, autumn, winter) = (spring * k, autumn * k, winter * k);
        Self { spring, summer: (1.0 - spring - autumn - winter).max(0.0), autumn, winter }
    }

    /// Flower abundance multiplier (spring blooms, autumn has a few late flowers, winter none).
    pub fn flowers(&self) -> f32 {
        self.spring * 1.6 + self.summer + self.autumn * 0.3
    }

    /// The fresh and dry grass colours (sRGB) for this season, from the authored (summer) pair.
    pub fn grass_colors(&self, grass: [f32; 3], dry: [f32; 3]) -> ([f32; 3], [f32; 3]) {
        let mix = |a: [f32; 3], b: [f32; 3], t: f32| [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t);
        // Spring: a fresher, slightly bluer green; dry blotches mostly green again.
        let spring_g = [grass[0] * 0.94, (grass[1] * 1.02).min(1.0), grass[2] * 1.02];
        let spring_d = mix(dry, spring_g, 0.6);
        // Autumn: golden olive grass, tawny-russet dry patches.
        let autumn_g = [0.62, 0.62, 0.34];
        let autumn_d = [0.76, 0.60, 0.36];
        // Winter: dormant, dull grey-olive grass and pale straw.
        let winter_g = [0.50, 0.52, 0.38];
        let winter_d = [0.68, 0.62, 0.48];
        let blend = |base: [f32; 3], sp: [f32; 3], au: [f32; 3], wi: [f32; 3]| {
            [0, 1, 2].map(|i| {
                base[i] * self.summer + sp[i] * self.spring + au[i] * self.autumn + wi[i] * self.winter
            })
        };
        (blend(grass, spring_g, autumn_g, winter_g), blend(dry, spring_d, autumn_d, winter_d))
    }

    /// Multiplier on the dry-blotch amount (spring lush, autumn and winter drier).
    pub fn dryness(&self) -> f32 {
        self.spring * 0.5 + self.summer + self.autumn * 1.25 + self.winter * 1.3
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_sum_to_one_all_year() {
        for d in 1..=365u16 {
            for lat in [45.0, -35.0] {
                let w = SeasonWeights::from_day(d, lat);
                let s = w.spring + w.summer + w.autumn + w.winter;
                assert!((s - 1.0).abs() < 1e-5 && w.summer >= 0.0, "day {d}: {w:?}");
            }
        }
    }

    #[test]
    fn seasons_land_where_expected_and_summer_is_neutral() {
        assert!(SeasonWeights::from_day(115, 45.0).spring > 0.99);
        assert!(SeasonWeights::from_day(200, 45.0).summer > 0.99);
        // The editor's default day (280) keeps the authored palette.
        assert_eq!(SeasonWeights::from_day(280, 45.0), SeasonWeights::SUMMER);
        assert!(SeasonWeights::from_day(320, 45.0).autumn > 0.99);
        assert!(SeasonWeights::from_day(15, 45.0).winter > 0.99);
        // Southern hemisphere: January is summer.
        assert!(SeasonWeights::from_day(15, -35.0).summer > 0.99);
        let g = [0.5, 0.7, 0.3];
        let d = [0.7, 0.7, 0.4];
        assert_eq!(SeasonWeights::SUMMER.grass_colors(g, d), (g, d));
        assert_eq!(SeasonWeights::from_day(15, 45.0).flowers(), 0.0);
    }
}
