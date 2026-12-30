use std::f64::consts::FRAC_PI_4;

use c3d_core::math::{Quat, Vec3};
use c3d_core::EntityId;
use c3d_scene_schema::{RobotJoint, RobotJointType, Transform};
use serde::{Deserialize, Serialize};

use crate::{Clip, Interpolation, Track};

/// Samples per second where a curve has to be approximated.
const RATE: f64 = 30.0;

/// A clip as transforms over time, which is what file formats store.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeAnimation {
    /// Clip name.
    pub name: String,
    /// Length in seconds.
    pub duration: f64,
    /// Animated entities.
    pub channels: Vec<Channel>,
}

/// Local transform component of one entity over time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Channel<T = EntityId> {
    /// Animated entity.
    pub entity: T,
    /// Key times in seconds, strictly increasing, ending at the clip's end.
    pub times: Vec<f32>,
    /// One value per time.
    pub values: Values,
    /// Hold each value until the next instead of interpolating linearly.
    pub step: bool,
}

/// Animated transform component.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Values {
    /// Local translations.
    Translation(Vec<Vec3>),
    /// Local rotations, neighbors less than half a turn apart.
    Rotation(Vec<Quat>),
}

impl Values {
    /// Number of values.
    pub fn count(&self) -> usize {
        match self {
            Self::Translation(values) => values.len(),
            Self::Rotation(values) => values.len(),
        }
    }

    /// Whether all are proper numbers.
    pub fn is_finite(&self) -> bool {
        match self {
            Self::Translation(values) => values.iter().all(|v| v.is_finite()),
            Self::Rotation(values) => values.iter().all(|q| q.is_finite()),
        }
    }
}

impl<T> Channel<T> {
    /// Change `transform` to what it is at a time. The first and last values hold outside
    /// their range.
    pub fn apply(&self, time: f64, transform: &mut Transform) {
        let next = self.times.partition_point(|t| f64::from(*t) <= time);
        let from = next.saturating_sub(1);
        let to = next.min(self.times.len() - 1);
        let (start, end) = (f64::from(self.times[from]), f64::from(self.times[to]));
        let share = if self.step || to == from {
            0.0
        } else {
            ((time - start) / (end - start)) as f32
        };
        match &self.values {
            Values::Translation(values) => {
                transform.translation = values[from].lerp(values[to], share);
            }
            Values::Rotation(values) => {
                transform.rotation = values[from].slerp(values[to], share).normalize();
            }
        }
    }
}

/// Turn joint values into transforms. Held things are left out: where they are
/// depends on the whole scene. Tracks for which `joint` knows nothing are skipped.
pub fn bake<'a>(clip: &Clip, joint: impl Fn(EntityId) -> Option<&'a RobotJoint>) -> NodeAnimation {
    let channels = clip.tracks.iter().filter_map(|track| {
        let mut joint = joint(track.target)?.clone();
        let rotates = match joint.joint_type {
            RobotJointType::Fixed => return None,
            RobotJointType::Revolute | RobotJointType::Continuous => true,
            RobotJointType::Prismatic => false,
        };
        let times = times(track, clip.duration, rotates);
        let transforms = times.iter().map(|time| {
            joint.position = track.sample(*time, clip.duration);
            joint.motion_transform()
        });
        let values = if rotates {
            Values::Rotation(transforms.map(|t| t.rotation).collect())
        } else {
            Values::Translation(transforms.map(|t| t.translation).collect())
        };
        Some(Channel {
            entity: track.target,
            times: times.iter().map(|t| *t as f32).collect(),
            values,
            step: track.interpolation == Interpolation::Step,
        })
    });
    NodeAnimation {
        name: clip.name.clone(),
        duration: clip.duration,
        channels: channels.chain(clip.paths.iter().cloned()).collect(),
    }
}

fn times(track: &Track, duration: f64, rotates: bool) -> Vec<f64> {
    let mut times = Vec::new();
    for pair in track.keys.windows(2) {
        let ([t0, v0], [t1, v1]) = (pair[0], pair[1]);
        let mut pieces = match track.interpolation {
            Interpolation::Smooth if v0 != v1 => ((t1 - t0) * RATE).ceil(),
            _ => 1.0,
        };
        if rotates && track.interpolation != Interpolation::Step {
            // Rotations are only unambiguous below half a turn. Smooth curves run
            // up to three times their mean speed.
            pieces = pieces.max(((v1 - v0).abs() / FRAC_PI_4).ceil());
        }
        let pieces = pieces.max(1.0) as usize;
        times.extend((0..pieces).map(|i| t0 + (t1 - t0) * i as f64 / pieces as f64));
    }
    times.extend(track.keys.last().map(|k| k[0]));
    if times.last().is_some_and(|last| duration - last > 1e-4) {
        times.push(duration);
    }
    // Very fast spins can ask for more keys than single precision can tell apart.
    times.dedup_by(|b, a| *b as f32 <= *a as f32);
    times
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baked(kind: RobotJointType, interpolation: Interpolation, keys: &[[f64; 2]]) -> Channel {
        let mut joint = RobotJoint::fixed("j", "a", "b", Transform::IDENTITY);
        joint.joint_type = kind;
        joint.origin.translation = Vec3::X;
        let clip = Clip {
            name: "c".into(),
            duration: 2.0,
            tracks: vec![Track {
                target: EntityId::new(),
                interpolation,
                keys: keys.to_vec(),
            }],
            holds: Vec::new(),
            paths: Vec::new(),
        };
        bake(&clip, |_| Some(&joint)).channels.remove(0)
    }

    #[test]
    fn full_turns_survive() {
        for mode in [Interpolation::Linear, Interpolation::Smooth] {
            let turns = 10.0 * std::f64::consts::TAU;
            let channel = baked(
                RobotJointType::Continuous,
                mode,
                &[[0.0, 0.0], [2.0, turns]],
            );
            let Values::Rotation(rotations) = &channel.values else {
                panic!("rotation expected");
            };
            let total: f32 = rotations
                .windows(2)
                .map(|w| {
                    assert!(w[0].dot(w[1]) > 0.0, "ambiguous step");
                    w[0].angle_between(w[1])
                })
                .sum();
            assert!((f64::from(total) - turns).abs() < 0.05, "{total}");
        }
    }

    #[test]
    fn slides_keep_the_origin_and_fill_the_clip() {
        let channel = baked(
            RobotJointType::Prismatic,
            Interpolation::Linear,
            &[[0.0, 0.0], [1.0, 0.5]],
        );
        assert_eq!(channel.times, [0.0, 1.0, 2.0]);
        let end = Vec3::new(1.0, 0.0, 0.5);
        assert_eq!(channel.values, Values::Translation(vec![Vec3::X, end, end]));
    }
}
