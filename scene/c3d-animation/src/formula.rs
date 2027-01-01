//! Motion given by a function of time instead of keys.

use c3d_core::math::{DQuat, DVec3};

use crate::{Channel, Values, MAX_DURATION};

/// Samples per second to begin with, so that nothing quick is overlooked.
const RATE: f64 = 60.0;
const FEWEST: f64 = 64.0;
const MOST: f64 = 6000.0;
/// Samples are not put closer than this, in seconds, even where the motion jumps.
const SHORTEST: f64 = 2e-3;
/// Accepted error between samples: as a share of the way, and in radians.
const WAY_ERROR: f64 = 2e-5;
const TURN_ERROR: f64 = 3e-5;

/// A moment of something that moves.
trait Moment: Copy {
    /// How far this is from being between two others, where 1 is just acceptable.
    fn off(&self, before: &Self, after: &Self, share: f64, accepted: f64) -> f64;
}

impl Moment for f64 {
    fn off(&self, before: &Self, after: &Self, share: f64, accepted: f64) -> f64 {
        (self - (before + (after - before) * share)).abs() / accepted
    }
}

/// Where something is, and how it is turned.
pub type Place = (DVec3, DQuat);

impl Moment for Place {
    fn off(&self, before: &Self, after: &Self, share: f64, accepted: f64) -> f64 {
        let way = self.0.distance(before.0.lerp(after.0, share)) / accepted;
        let turn = self.1.angle_between(before.1.slerp(after.1, share)) / TURN_ERROR;
        way.max(turn)
    }
}

/// Samples of a motion, so close that straight lines between them follow it.
fn follow<T: Moment>(
    duration: f64,
    accepted: impl Fn(&[(f64, T)]) -> f64,
    at: &mut dyn FnMut(f64) -> Result<T, String>,
) -> Result<Vec<(f64, T)>, String> {
    if !(duration > 0.0 && duration <= MAX_DURATION) {
        return Err(format!(
            "`duration` must be above 0 and at most {MAX_DURATION} seconds"
        ));
    }
    let count = (duration * RATE).ceil().clamp(FEWEST, MOST) as usize;
    let mut first = Vec::new();
    for i in 0..=count {
        let time = duration * i as f64 / count as f64;
        first.push((time, at(time)?));
    }
    let accepted = accepted(&first);
    let mut fine = vec![first[0]];
    // What is still to be reached, the next last.
    let mut open: Vec<(f64, T)> = first.into_iter().skip(1).rev().collect();
    while let Some(next) = open.last().copied() {
        let before = fine[fine.len() - 1];
        if next.0 - before.0 > SHORTEST * 2.0 {
            let time = (before.0 + next.0) * 0.5;
            let middle = at(time)?;
            if middle.off(&before.1, &next.1, 0.5, accepted) > 1.0 {
                open.push((time, middle));
                continue;
            }
            // Corners are not always in the middle.
            fine.push((time, middle));
        }
        fine.push(next);
        open.pop();
    }
    // Leave out what the others tell, as at constant speed.
    let mut kept = vec![fine[0]];
    let mut from = 0;
    while from + 1 < fine.len() {
        let straight = |to: usize| {
            let (a, b) = (fine[from], fine[to]);
            fine[from + 1..to].iter().all(|(time, place)| {
                place.off(&a.1, &b.1, (time - a.0) / (b.0 - a.0), accepted) < 0.5
            })
        };
        let mut to = from + 1;
        while to + 1 < fine.len() && straight(to + 1) {
            to += 1;
        }
        kept.push(fine[to]);
        from = to;
    }
    Ok(kept)
}

/// Keys, to be joined by straight lines, for a value that is a function of time.
pub fn formula_keys(
    duration: f64,
    value: &mut dyn FnMut(f64) -> Result<f64, String>,
) -> Result<Vec<[f64; 2]>, String> {
    let accepted = |first: &[(f64, f64)]| {
        let values = || first.iter().map(|(_, value)| *value);
        let way = values().fold(f64::MIN, f64::max) - values().fold(f64::MAX, f64::min);
        (way * WAY_ERROR).max(1e-9)
    };
    let keys = follow(duration, accepted, value)?;
    Ok(keys
        .into_iter()
        .map(|(time, value)| [time, value])
        .collect())
}

/// Transforms for something whose place is a function of time. `pivot` is where the point that
/// is led along is on it.
pub fn placed<T: Copy>(
    entity: T,
    duration: f64,
    pivot: DVec3,
    place: &mut dyn FnMut(f64) -> Result<Place, String>,
) -> Result<[Channel<T>; 2], String> {
    let accepted = |first: &[(f64, Place)]| {
        let way = first.iter().map(|(_, p)| p.0.distance(first[0].1 .0));
        (way.fold(0.0, f64::max) * WAY_ERROR).max(1e-7)
    };
    // Transforms are about the origin of the thing, so straight lines are between those.
    let mut moved = |time: f64| {
        let (at, turn) = place(time)?;
        Ok((at - turn * pivot, turn))
    };
    let mut frames = follow(duration, accepted, &mut moved)?;
    frames.dedup_by(|b, a| b.0 as f32 <= a.0 as f32);
    for i in 1..frames.len() {
        if frames[i].1 .1.dot(frames[i - 1].1 .1) < 0.0 {
            frames[i].1 .1 = -frames[i].1 .1;
        }
    }
    let channel = |values| Channel {
        entity,
        times: frames.iter().map(|(time, _)| *time as f32).collect(),
        values,
        step: false,
    };
    Ok([
        channel(Values::Translation(
            frames.iter().map(|(_, place)| place.0.as_vec3()).collect(),
        )),
        channel(Values::Rotation(
            frames.iter().map(|(_, place)| place.1.as_quat()).collect(),
        )),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_scene_schema::Transform;

    #[test]
    fn keys_follow_a_function_closely_and_are_few_on_straight_lines() {
        let swing = |t: f64| (t * 3.0).cos() * 0.19;
        let keys = formula_keys(4.0, &mut |t| Ok(swing(t))).expect("keys");
        assert!(keys.len() < 900, "{} keys", keys.len());
        for i in 0..=4000 {
            let time = f64::from(i) * 1e-3;
            let next = keys
                .partition_point(|k| k[0] <= time)
                .clamp(1, keys.len() - 1);
            let ([t0, v0], [t1, v1]) = (keys[next - 1], keys[next]);
            let found = v0 + (v1 - v0) * (time - t0) / (t1 - t0);
            assert!((found - swing(time)).abs() < 2e-5, "at {time}");
        }
        let keys = formula_keys(2.0, &mut |t| Ok(t * 360.0)).expect("keys");
        assert_eq!(keys, [[0.0, 0.0], [2.0, 720.0]]);
        let corner = formula_keys(2.0, &mut |t| Ok(t.min(0.7))).expect("keys");
        assert!(corner.len() < 12, "{corner:?}");
        let error = formula_keys(0.0, &mut Ok).expect_err("no time");
        assert!(error.contains("duration"));
    }

    #[test]
    fn a_point_away_from_the_origin_is_led_around_a_circle() {
        let pivot = DVec3::new(0.3, 0.1, 0.0);
        let place = |t: f64| {
            let angle = t * std::f64::consts::PI;
            let turn = DQuat::from_rotation_y(angle);
            (turn * DVec3::new(0.06, 0.0, 0.0), turn)
        };
        let channels = placed((), 2.0, pivot, &mut |t| Ok(place(t))).expect("path");
        for i in 0..=777 {
            let time = 2.0 * f64::from(i) / 777.0;
            let mut transform = Transform::IDENTITY;
            channels.iter().for_each(|c| c.apply(time, &mut transform));
            let at = transform.rotation.as_dquat() * pivot + transform.translation.as_dvec3();
            assert!(at.distance(place(time).0) < 2e-5, "at {time}");
        }
    }
}
