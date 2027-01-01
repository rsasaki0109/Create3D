//! Joint animation clips.
//!
//! A clip moves joints, not free transforms: every track is a single number over
//! time, in radians or meters along the joint's axis. That keeps clips editable,
//! checkable against joint limits, and usable for recipes and URDF robots alike.
//! Things without a joint move along `paths` of transforms: those of clips from files, and
//! those that recipes give as a function of time.

#![warn(missing_docs)]

mod bake;
mod formula;
mod gearing;
mod hold;
mod motion;
mod reach;

pub use bake::{bake, Channel, NodeAnimation, Values};
pub use formula::{formula_keys, placed, Place};
pub use gearing::Gearing;
pub use hold::{check_holds, Held, Hold};
pub use motion::{Motion, Wave};
pub use reach::{drive, solve, Aim, Goal, Link, LinkJoint, Pin, Reach, Stride};

use std::f64::consts::FRAC_PI_2;

use c3d_core::EntityId;
use serde::{Deserialize, Serialize};

/// Longest accepted clip, in seconds.
pub const MAX_DURATION: f64 = 600.0;

/// How values move from one key to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    /// Ease in and out without passing beyond the keys.
    #[default]
    Smooth,
    /// Half a cosine wave between keys, resting at each of them.
    Sine,
    /// Constant speed.
    Linear,
    /// Jump at each key.
    Step,
}

/// A named motion. `T` identifies the jointed thing a track moves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip<T = EntityId> {
    /// Clip name.
    pub name: String,
    /// Length in seconds.
    pub duration: f64,
    /// At most one track per joint.
    pub tracks: Vec<Track<T>>,
    /// What is picked up and put down.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub holds: Vec<Hold<T>>,
    /// Movements of things without a joint.
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<Channel<T>>,
}

/// Value of one joint over time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track<T = EntityId> {
    /// What the track moves.
    pub target: T,
    /// How values move between keys.
    pub interpolation: Interpolation,
    /// `[seconds, value]`, strictly increasing in time; radians or meters.
    pub keys: Vec<[f64; 2]>,
}

impl<T> Track<T> {
    /// Value at a time; the first and last keys hold outside their range.
    pub fn sample(&self, time: f64, duration: f64) -> f64 {
        let next = self.keys.partition_point(|[t, _]| *t <= time);
        if next == 0 {
            return self.keys.first().map_or(0.0, |k| k[1]);
        }
        let [t0, v0] = self.keys[next - 1];
        let Some([t1, v1]) = self.keys.get(next).copied() else {
            return v0;
        };
        let length = t1 - t0;
        let s = (time - t0) / length;
        match self.interpolation {
            Interpolation::Step => v0,
            Interpolation::Linear => v0 + (v1 - v0) * s,
            Interpolation::Sine => v0 + (v1 - v0) * (s * FRAC_PI_2).sin().powi(2),
            Interpolation::Smooth => {
                let (a, b) = (self.slope(next - 1, duration), self.slope(next, duration));
                let (s2, s3) = (s * s, s * s * s);
                v0 * (2.0 * s3 - 3.0 * s2 + 1.0)
                    + v1 * (3.0 * s2 - 2.0 * s3)
                    + length * (a * (s3 - 2.0 * s2 + s) + b * (s3 - s2))
            }
        }
    }

    /// Slope at a key: that of the parabola through it and its neighbors, limited so that
    /// the curve never overshoots its keys (Steffen). Clips that end where they start loop
    /// without a hitch.
    fn slope(&self, index: usize, duration: f64) -> f64 {
        let last = self.keys.len() - 1;
        let secant = |a: usize| {
            let ([t0, v0], [t1, v1]) = (self.keys[a], self.keys[a + 1]);
            (t1 - t0, (v1 - v0) / (t1 - t0))
        };
        let (before, after) = if index > 0 && index < last {
            (secant(index - 1), secant(index))
        } else {
            let ([t0, v0], [t1, v1]) = (self.keys[0], self.keys[last]);
            let loops = t0 == 0.0 && t1 == duration && (v0 - v1).abs() < 1e-9;
            if !loops {
                return 0.0;
            }
            (secant(last - 1), secant(0))
        };
        let ((h0, d0), (h1, d1)) = (before, after);
        if d0 * d1 <= 0.0 {
            return 0.0;
        }
        let slope = (d0 * h1 + d1 * h0) / (h0 + h1);
        slope.abs().min(2.0 * d0.abs().min(d1.abs())).copysign(d0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(interpolation: Interpolation, keys: &[[f64; 2]]) -> Track<()> {
        Track {
            target: (),
            interpolation,
            keys: keys.to_vec(),
        }
    }

    #[test]
    fn interpolations_hit_keys_and_hold_outside() {
        let keys = [[1.0, 2.0], [2.0, 6.0]];
        for mode in [
            Interpolation::Smooth,
            Interpolation::Sine,
            Interpolation::Linear,
            Interpolation::Step,
        ] {
            let track = track(mode, &keys);
            assert_eq!(track.sample(0.0, 3.0), 2.0);
            assert_eq!(track.sample(1.0, 3.0), 2.0);
            assert_eq!(track.sample(2.0, 3.0), 6.0);
            assert_eq!(track.sample(9.0, 3.0), 6.0);
        }
        assert_eq!(track(Interpolation::Step, &keys).sample(1.9, 3.0), 2.0);
        assert_eq!(track(Interpolation::Linear, &keys).sample(1.25, 3.0), 3.0);
        assert_eq!(track(Interpolation::Smooth, &keys).sample(1.5, 3.0), 4.0);
        // There and back is the square of a sine.
        let press = track(Interpolation::Sine, &[[0.0, 0.0], [0.5, 2.0], [1.0, 0.0]]);
        for i in 0..=100 {
            let time = f64::from(i) * 0.01;
            let expected = 2.0 * (std::f64::consts::PI * time).sin().powi(2);
            assert!((press.sample(time, 4.0) - expected).abs() < 1e-12, "{time}");
        }
    }

    #[test]
    fn smooth_never_overshoots() {
        let track = track(
            Interpolation::Smooth,
            &[[0.0, 0.0], [0.1, 1.0], [2.0, 1.0], [2.2, -3.0], [3.0, -2.9]],
        );
        for i in 0..=3000 {
            let value = track.sample(f64::from(i) / 1000.0, 3.0);
            assert!((-3.0..=1.0).contains(&value), "{i}: {value}");
        }
    }

    #[test]
    fn closed_smooth_clips_loop_without_a_hitch() {
        // A sine that starts at full speed.
        let keys: Vec<_> = (0..=24)
            .map(|i| f64::from(i) / 24.0)
            .map(|t| [t, (t * std::f64::consts::TAU).sin()])
            .collect();
        let track = track(Interpolation::Smooth, &keys);
        let start = track.sample(0.001, 1.0) - track.sample(0.0, 1.0);
        let end = track.sample(1.0, 1.0) - track.sample(0.999, 1.0);
        assert!((start - end).abs() < start * 0.02, "{start} {end}");
        assert!(start > 0.005);
    }
}
