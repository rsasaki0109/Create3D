//! Measures outlines, and what stands out of a surface or is cut into it.

use std::f64::consts::{PI, TAU};

use c3d_core::math::{DVec2, DVec3};
use c3d_core::parallel::parallel_map;
use serde::Serialize;

/// Directions in which an outline is looked for.
const AROUND: u32 = 48;
/// Directions in which the size of something is looked for.
const ACROSS: u32 = 24;

/// How far an outline is from where it should be.
#[derive(Debug, Clone, Serialize)]
pub struct OutlineReport {
    /// Farthest distance of the outline from any of the points, in meters.
    pub most_off: f64,
    /// Points that it is farther from than allowed: the number of each, and how far the
    /// outline goes beyond it, below 0 if it falls short of it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub beyond: Vec<(usize, f64)>,
}

/// Something that stands out of a surface or is cut into it, as seen along a line.
#[derive(Debug, Clone, Serialize)]
pub struct ReliefReport {
    /// How far it stands out where the line meets it, along the line, or below 0 how deep it is.
    pub height: f64,
    /// The same where that is the most.
    pub most: f64,
    /// Shortest way across it through the line, seen along that.
    pub width: f64,
    /// Longest way across it through the line, seen along that.
    pub length: f64,
}

/// Distance at which something changes between `low`, where it has not, and `high`.
fn between(mut low: f64, mut high: f64, has_changed: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..20 {
        let middle = (low + high) * 0.5;
        if has_changed(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    (low + high) * 0.5
}

/// Signed distance of an outline of this size from a point, above 0 if the point is inside.
/// At most a quarter of the size.
fn outline_off(inside: &impl Fn(DVec2) -> bool, p: DVec2, size: f64) -> f64 {
    let here = inside(p);
    let has_changed = |r: f64| {
        let ways = (0..AROUND).map(|i| f64::from(i) * TAU / f64::from(AROUND));
        ways.into_iter()
            .any(|angle| inside(p + DVec2::from_angle(angle) * r) != here)
    };
    let (mut last, mut r) = (0.0, size * 1e-5);
    while r < size * 0.25 && !has_changed(r) {
        (last, r) = (r, r * 1.3);
    }
    let off = between(last, r, has_changed);
    if here {
        off
    } else {
        -off
    }
}

/// Compare the outline of something, given by what is inside of it, with points.
pub(crate) fn outline(
    inside: impl Fn(DVec2) -> bool + Sync,
    points: &[DVec2],
    size: f64,
    within: f64,
) -> OutlineReport {
    let off = parallel_map(points, |p| outline_off(&inside, *p, size));
    OutlineReport {
        most_off: off.iter().fold(0.0, |most, off| most.max(off.abs())),
        beyond: (off.into_iter().enumerate())
            .filter(|(_, off)| off.abs() > within)
            .collect(),
    }
}

/// Size of what makes a surface higher or lower. `height` tells that for a line that is moved
/// sideways; none where there is no surface. None if there is next to nothing.
pub(crate) fn relief(
    height: impl Fn(DVec3) -> Option<f64> + Sync,
    along: DVec3,
    size: f64,
) -> Option<ReliefReport> {
    let middle = height(DVec3::ZERO)?;
    let least = (middle.abs() * 0.03).max(size * 3e-4);
    if middle.abs() < least {
        return None;
    }
    let (u, v) = along.any_orthonormal_pair();
    let angles: Vec<f64> = (0..ACROSS * 2)
        .map(|i| f64::from(i) * PI / f64::from(ACROSS))
        .collect();
    let reaches = parallel_map(&angles, |angle| {
        let way = u * angle.cos() + v * angle.sin();
        let there = |r: f64| height(way * r).map(|height| height * middle.signum());
        let is_over = |r: f64| there(r).is_none_or(|height| height < least);
        let (mut last, mut r) = (0.0, middle.abs().min(size) * 0.02);
        let mut most = middle.abs();
        while r < size && !is_over(r) {
            most = most.max(there(r).unwrap_or(0.0));
            (last, r) = (r, r * 1.12);
        }
        (between(last, r, is_over), most)
    });
    let half = ACROSS as usize;
    let sizes = (0..half).map(|i| reaches[i].0 + reaches[i + half].0);
    let (width, length) = sizes.fold((f64::INFINITY, 0.0f64), |(least, most), size| {
        (least.min(size), most.max(size))
    });
    let most = reaches
        .iter()
        .fold(0.0f64, |most, (_, other)| most.max(*other));
    Some(ReliefReport {
        height: middle,
        most: most * middle.signum(),
        width,
        length,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_are_compared_with_points() {
        let inside = |p: DVec2| p.length() < 1.0;
        let points = [
            DVec2::new(1.0, 0.0),
            DVec2::new(0.0, 1.02),
            DVec2::new(-0.95, 0.0),
        ];
        let report = outline(inside, &points, 2.0, 0.001);
        assert!((report.most_off - 0.05).abs() < 1e-3, "{report:?}");
        let [(1, short), (2, beyond)] = report.beyond[..] else {
            panic!("{report:?}");
        };
        assert!((short + 0.02).abs() < 1e-3 && (beyond - 0.05).abs() < 1e-3);
    }

    #[test]
    fn grooves_and_knobs_have_sizes() {
        let groove = |p: DVec3| {
            Some(if p.x.abs() < 0.4 && p.y.abs() < 3.0 {
                -0.5
            } else {
                0.0
            })
        };
        let found = relief(groove, DVec3::Z, 10.0).expect("groove");
        assert!((found.width - 0.8).abs() < 1e-3, "{found:?}");
        assert!((found.length - 6.0).abs() < 0.1, "{found:?}");
        assert_eq!((found.height, found.most), (-0.5, -0.5));
        // The line meets the knob beside its middle.
        let knob = |p: DVec3| Some((1.0 - (p.x + 0.2).hypot(p.y).powi(2)).max(0.0));
        let found = relief(knob, DVec3::Z, 10.0).expect("knob");
        assert!(
            (found.height - 0.96).abs() < 1e-9 && found.most > 0.99,
            "{found:?}"
        );
        assert!((found.length - 2.0).abs() < 0.05, "{found:?}");
        assert!(relief(knob, DVec3::X, 1e9).is_none());
    }
}
