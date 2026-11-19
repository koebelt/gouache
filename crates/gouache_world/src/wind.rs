//! World wind state (ADR-021): the one wind that foliage shows and that gameplay (fire spread, gliding, particles)
//! will read. The look (`WindLook`) sets the climate; `WindState::at` gives the wind at a moment: the direction
//! wanders slowly around the prevailing one and the strength breathes (calmer spells, stronger spells). Pure
//! function of time: deterministic, no state to save, identical on every client.

use crate::look::WindLook;

/// The wind at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindState {
    /// Unit horizontal direction the wind blows toward (x, z).
    pub dir: [f32; 2],
    /// Strength now (same unit as `WindLook::strength`).
    pub strength: f32,
}

/// Sum of incommensurate sines in [-1, 1]: slow, smooth, never repeating within a session.
fn drift(t: f32, salt: f32) -> f32 {
    let a = libm::sinf(t * 0.0137 + salt);
    let b = libm::sinf(t * 0.0291 + salt * 2.3 + 1.1);
    let c = libm::sinf(t * 0.0613 + salt * 0.7 + 2.9);
    (0.5 * a + 0.3 * b + 0.2 * c).clamp(-1.0, 1.0)
}

impl WindState {
    /// The wind at time `t` (s) for the look `w`.
    pub fn at(w: &WindLook, t: f32) -> Self {
        let deg = w.dir_deg + w.wander * drift(t, 0.0);
        let r = deg.to_radians();
        // Strength breathes by up to ±35 % with gustiness: spells of calm and of stronger wind lasting tens of seconds.
        let breathe = 1.0 + 0.35 * w.gust.clamp(0.0, 1.0) * drift(t * 1.7, 4.0);
        Self { dir: [libm::cosf(r), libm::sinf(r)], strength: (w.strength * breathe).max(0.0) }
    }

    /// Horizontal wind vector (direction × strength).
    pub fn vector(&self) -> [f32; 2] {
        [self.dir[0] * self.strength, self.dir[1] * self.strength]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direction_wanders_within_the_look_range() {
        let w = WindLook { dir_deg: 90.0, wander: 20.0, ..WindLook::default() };
        let mut min: f32 = 360.0;
        let mut max: f32 = -360.0;
        for i in 0..2000 {
            let s = WindState::at(&w, i as f32 * 0.5);
            let deg = libm::atan2f(s.dir[1], s.dir[0]).to_degrees();
            min = min.min(deg);
            max = max.max(deg);
            assert!((s.dir[0].hypot(s.dir[1]) - 1.0).abs() < 1e-5);
        }
        assert!(min >= 70.0 - 1e-3 && max <= 110.0 + 1e-3, "{min}..{max}");
        assert!(max - min > 15.0, "the direction should actually wander: {min}..{max}");
    }

    #[test]
    fn calm_is_calm_and_no_wander_is_steady() {
        let calm = WindLook { strength: 0.0, ..WindLook::default() };
        assert_eq!(WindState::at(&calm, 123.0).strength, 0.0);
        let steady = WindLook { wander: 0.0, gust: 0.0, ..WindLook::default() };
        assert_eq!(WindState::at(&steady, 0.0), WindState::at(&steady, 999.0));
    }

    #[test]
    fn deterministic() {
        let w = WindLook::default();
        assert_eq!(WindState::at(&w, 42.25), WindState::at(&w, 42.25));
    }
}
