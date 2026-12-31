//! Finds the rule by which equal things are placed, so that they need not be listed.

use c3d_core::math::Length;
use serde::{Deserialize, Serialize};

use crate::Vec3;

/// Fewer than this are listed.
const FEWEST: usize = 4;

/// Equal things in even steps, in a row or around an axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    /// Center of number 0, or its two ends.
    pub first: Vec<[f64; 3]>,
    /// From each to the next, in a row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<[f64; 3]>,
    /// From each to the next, around an axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<Turn>,
    /// How many places there are.
    pub count: usize,
    /// Numbers of the places with nothing of this size.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<usize>,
}

/// A step around an axis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    /// In degrees, counterclockwise when the axis points at the viewer.
    pub degrees: f64,
    /// Direction of the axis.
    pub axis: [f64; 3],
    /// Where the axis is.
    pub center: [f64; 3],
}

/// The rule for things given by one or two points each, if all are where it puts them, give
/// or take `off`.
pub(crate) fn find(things: &[Vec<Vec3>], off: f64) -> Option<Pattern> {
    if things.len() < FEWEST {
        return None;
    }
    let middles: Vec<Vec3> = things.iter().map(|thing| middle(thing)).collect();
    row(things, &middles, off).or_else(|| ring(things, &middles, off))
}

fn middle(points: &[Vec3]) -> Vec3 {
    points.iter().sum::<Vec3>() / points.len() as f64
}

/// Whether two things are in the same place. Which end is first does not matter.
fn same(a: &[Vec3], b: &[Vec3], off: f64) -> bool {
    let near = |(a, b): (&Vec3, &Vec3)| a.distance(*b) <= off;
    a.iter().zip(b).all(near) || a.iter().zip(b.iter().rev()).all(near)
}

/// Numbers for places along a line or an angle, the smallest being 0, and the step.
fn steps(places: &[f64], off: f64) -> Option<(Vec<usize>, f64)> {
    let mut sorted = places.to_vec();
    sorted.sort_by(f64::total_cmp);
    let (low, high) = (*sorted.first()?, *sorted.last()?);
    let closest = sorted.windows(2).map(|w| w[1] - w[0]);
    let closest = closest.fold(f64::INFINITY, f64::min);
    if closest <= off * 4.0 {
        return None;
    }
    let step = (high - low) / ((high - low) / closest).round();
    let numbers = places.iter().map(|place| {
        let number = ((place - low) / step).round();
        ((place - low - number * step).abs() <= off).then_some(number as usize)
    });
    Some((numbers.collect::<Option<_>>()?, step))
}

/// Places without a thing, if they are not more than those with one.
fn without(numbers: &[usize], count: usize) -> Option<Vec<usize>> {
    if count > numbers.len() * 2 {
        return None;
    }
    let mut taken = vec![false; count];
    for number in numbers {
        *taken.get_mut(*number)? = true;
    }
    Some((0..count).filter(|i| !taken[*i]).collect())
}

fn row(things: &[Vec<Vec3>], middles: &[Vec3], off: f64) -> Option<Pattern> {
    let end = farthest(middles, middles[0]);
    let along = (farthest(middles, end) - end).unit();
    if !along.is_finite() {
        return None;
    }
    // Forward, whichever end was found first.
    let along = forward(along);
    let places: Vec<f64> = middles.iter().map(|p| p.dot(along)).collect();
    let (numbers, step) = steps(&places, off)?;
    let first = &things[numbers.iter().position(|number| *number == 0)?];
    let fits = things.iter().zip(&numbers).all(|(thing, number)| {
        let moved: Vec<Vec3> = first
            .iter()
            .map(|p| *p + along * (step * *number as f64))
            .collect();
        same(thing, &moved, off)
    });
    let count = numbers.iter().max()? + 1;
    let without = without(&numbers, count)?;
    fits.then(|| Pattern {
        first: first.iter().map(Vec3::to_array).collect(),
        step: Some((along * step).to_array()),
        turn: None,
        count,
        without,
    })
}

fn ring(things: &[Vec<Vec3>], middles: &[Vec3], off: f64) -> Option<Pattern> {
    // The circle through three of them that are far apart.
    let a = middles[0];
    let b = farthest(middles, a);
    let area = |p: &Vec3| (b - a).cross(*p - a).size();
    let c = *middles.iter().max_by(|p, q| area(p).total_cmp(&area(q)))?;
    let (u, v) = (b - a, c - a);
    let normal = u.cross(v);
    if normal.size() <= off * u.size() {
        return None;
    }
    let to_center = (normal.cross(u) * v.length_squared() + v.cross(normal) * u.length_squared())
        / (normal.length_squared() * 2.0);
    let center = a + to_center;
    let axis = forward(normal.unit());
    let radius = to_center.size();
    let x = (a - center).unit();
    let y = axis.cross(x);
    let angle = |p: &Vec3| {
        let angle = (*p - center).dot(y).atan2((*p - center).dot(x));
        // Rounding must not put the first one last.
        let turn = angle.rem_euclid(std::f64::consts::TAU);
        if turn > std::f64::consts::TAU - off / radius {
            turn - std::f64::consts::TAU
        } else {
            turn
        }
    };
    let angles: Vec<f64> = middles.iter().map(angle).collect();
    // Start behind the largest gap, so that a part of a ring is in one piece.
    let mut sorted = angles.clone();
    sorted.sort_by(f64::total_cmp);
    let mut start = (
        sorted[0],
        sorted[0] + std::f64::consts::TAU - sorted[sorted.len() - 1],
    );
    for pair in sorted.windows(2) {
        if pair[1] - pair[0] > start.1 * (1.0 + 1e-6) + off / radius {
            start = (pair[1], pair[1] - pair[0]);
        }
    }
    let after = |angle: &f64| {
        let turn = angle - start.0;
        if turn < -off / radius {
            turn + std::f64::consts::TAU
        } else {
            turn
        }
    };
    let angles: Vec<f64> = angles.iter().map(after).collect();
    let (numbers, step) = steps(&angles, off / radius)?;
    // All the way round, places are left out at the end as well.
    let round = std::f64::consts::TAU / step;
    let whole = round.round();
    let (count, step) = if (round - whole).abs() < 1e-2 && whole as usize <= things.len() * 2 {
        (whole as usize, std::f64::consts::TAU / whole)
    } else {
        (numbers.iter().max()? + 1, step)
    };
    let first = &things[numbers.iter().position(|number| *number == 0)?];
    let fits = things.iter().zip(&numbers).all(|(thing, number)| {
        let turn = turning(axis, step * *number as f64);
        let moved: Vec<Vec3> = first.iter().map(|p| center + turn(*p - center)).collect();
        same(thing, &moved, off)
    });
    let without = without(&numbers, count)?;
    fits.then(|| Pattern {
        first: first.iter().map(Vec3::to_array).collect(),
        step: None,
        turn: Some(Turn {
            degrees: step.to_degrees(),
            axis: axis.to_array(),
            center: center.to_array(),
        }),
        count,
        without,
    })
}

/// Turning about an axis through 0.
fn turning(axis: Vec3, angle: f64) -> impl Fn(Vec3) -> Vec3 {
    let (sin, cos) = angle.sin_cos();
    move |p| p * cos + axis.cross(p) * sin + axis * (axis.dot(p) * (1.0 - cos))
}

/// The same line, pointing to where its largest coordinate grows.
fn forward(way: Vec3) -> Vec3 {
    let most = way.abs().max_element();
    let main = way.to_array().into_iter().find(|v| v.abs() > most * 0.999);
    if main.is_some_and(|v| v < 0.0) {
        -way
    } else {
        way
    }
}

fn farthest(points: &[Vec3], from: Vec3) -> Vec3 {
    let away = |p: &&Vec3| p.distance(from);
    let most = points.iter().max_by(|a, b| away(a).total_cmp(&away(b)));
    most.copied().unwrap_or(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring_of(numbers: impl Iterator<Item = usize>, degrees: f64) -> Vec<Vec<Vec3>> {
        let at = |i: usize, r: f64| {
            let angle = (i as f64 * degrees + 10.0).to_radians();
            Vec3::new(0.5 + r * angle.cos(), 2.0, 1.0 - r * angle.sin())
        };
        numbers.map(|i| vec![at(i, 3.0), at(i, 4.0)]).collect()
    }

    #[test]
    fn rows_may_have_gaps() {
        let at = |i: usize| vec![Vec3::new(1.0, i as f64 * 0.1 - 1.4, 3.0)];
        let things: Vec<_> = (0..29).filter(|i| i % 5 != 4).map(at).collect();
        let row = find(&things, 1e-4).expect("a row");
        let step = row.step.expect("a step");
        assert!((step[1] - 0.1).abs() < 1e-9, "{row:?}");
        assert_eq!((row.count, row.without), (29, vec![4, 9, 14, 19, 24]));
        assert!((row.first[0][1] + 1.4).abs() < 1e-9);
    }

    #[test]
    fn rings_may_have_gaps_or_be_open() {
        let things = ring_of((0..60).filter(|i| i % 5 != 0), 6.0);
        let ring = find(&things, 1e-4).expect("a ring");
        let turn = ring.turn.expect("a turn");
        assert!((turn.degrees - 6.0).abs() < 1e-9, "{turn:?}");
        assert!(Vec3::from(turn.center).distance(Vec3::new(0.5, 2.0, 1.0)) < 1e-9);
        assert!(Vec3::from(turn.axis).distance(Vec3::Y) < 1e-9);
        assert_eq!((ring.count, ring.without.len()), (60, 12));
        // An arc across the angle at which counting starts.
        let mut arc = ring_of(0..7, 15.0);
        arc.rotate_left(3);
        let arc = find(&arc, 1e-4).expect("an arc");
        assert_eq!((arc.count, arc.without.len()), (7, 0));
        assert!((arc.turn.expect("a turn").degrees - 15.0).abs() < 1e-9);
    }

    #[test]
    fn what_is_out_of_place_is_no_pattern() {
        let mut things = ring_of(0..12, 30.0);
        assert!(find(&things, 1e-3).is_some());
        things[5][1].x += 0.01;
        assert!(find(&things, 1e-3).is_none());
        // One that points elsewhere, around the same middle.
        let mut things = ring_of(0..12, 30.0);
        let middle = middle(&things[7]);
        things[7] = vec![middle - Vec3::Y * 0.5, middle + Vec3::Y * 0.5];
        assert!(find(&things, 1e-3).is_none());
        let same = vec![vec![Vec3::ONE]; 5];
        assert!(find(&same, 1e-3).is_none());
        let scattered = [0.0, 0.1, 0.35, 0.4, 0.93, 1.0].map(|x| vec![Vec3::new(x, x * x, 0.0)]);
        assert!(find(&scattered, 1e-3).is_none());
    }
}
