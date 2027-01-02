//! Measures outlines, and what stands out of a surface or is cut into it.

use std::collections::HashMap;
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
    /// Farthest distance of the outline from any of the points, in meters, if there are any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub most_off: Option<f64>,
    /// Points that it is farther from than allowed: the number of each, and how far the
    /// outline goes beyond it, below 0 if it falls short of it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub beyond: Vec<(usize, f64)>,
    /// Where the outline bends inward, the deepest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hollows: Vec<Hollow>,
}

/// Part of an outline that is behind a straight line between two other places of it.
#[derive(Debug, Clone, Serialize)]
pub struct Hollow {
    /// Where it is deepest.
    pub at: [f64; 2],
    pub depth: f64,
    /// Length of the straight line.
    pub length: f64,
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

/// Cells along the longer side of an outline in which it is looked for.
const CELLS: f64 = 96.0;
/// Most hollows that are told.
const HOLLOWS: usize = 6;

/// Closed lines around something between two corners, with the inside on the left.
fn trace(inside: &(impl Fn(DVec2) -> bool + Sync), low: DVec2, high: DVec2) -> Vec<Vec<DVec2>> {
    let cell = (high - low).max_element() / CELLS;
    // Everything on the border is outside.
    let low = low - cell * 1.37;
    let size = ((high - low) / cell).ceil() + 2.0;
    let (wide, tall) = (size.x as usize, size.y as usize);
    let place = |i: usize| low + DVec2::new((i % wide) as f64, (i / wide) as f64) * cell;
    let nodes: Vec<usize> = (0..wide * tall).collect();
    let is_in = parallel_map(&nodes, |i| inside(place(*i)));
    // From where the line enters a cell to where it leaves it, as pairs of nodes inside and
    // outside.
    let mut next: HashMap<(usize, usize), (usize, usize)> = HashMap::new();
    for i in nodes
        .iter()
        .filter(|i| *i % wide + 1 < wide && *i / wide + 1 < tall)
    {
        let corners = [*i, i + 1, i + 1 + wide, i + wide];
        let sides = || (0..4).map(|k| (corners[k], corners[(k + 1) % 4]));
        for (k, (a, b)) in sides().enumerate() {
            // Turning left, the inside ends here. It begins again at the next such side.
            if is_in[a] && !is_in[b] {
                let begins = (1..4).map(|on| (corners[(k + on) % 4], corners[(k + on + 1) % 4]));
                let begin = begins.into_iter().find(|(a, b)| !is_in[*a] && is_in[*b]);
                if let Some((outside, inside)) = begin {
                    next.insert((a, b), (inside, outside));
                }
            }
        }
    }
    let mut starts: Vec<(usize, usize)> = next.keys().copied().collect();
    starts.sort_unstable();
    let places = parallel_map(&starts, |(a, b)| {
        let (a, b) = (place(*a), place(*b));
        a.lerp(b, between(0.0, 1.0, |t| !inside(a.lerp(b, t))))
    });
    let places: HashMap<_, _> = starts.iter().copied().zip(places).collect();
    let mut lines = Vec::new();
    for start in starts {
        let (mut line, mut at) = (Vec::new(), start);
        while let Some(to) = next.remove(&at) {
            line.push(places[&at]);
            at = to;
        }
        if line.len() > 2 {
            lines.push(line);
        }
    }
    lines
}

/// Places where a closed line around an area is behind the straight line that would be around
/// it, by more than `least`.
fn hollows(line: &[DVec2], least: f64) -> Vec<Hollow> {
    let count = line.len();
    let first = (0..count).min_by(|a, b| {
        let (a, b) = (line[*a], line[*b]);
        a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y))
    });
    let (mut from, mut found) = (first.unwrap_or(0), Vec::new());
    let end = from + count;
    while from < end {
        // The next place that has all others on the same side.
        let a = line[from % count];
        let mut to = from + 1;
        for i in from + 2..=end {
            if (line[to % count] - a).perp_dot(line[i % count] - a) < 0.0 {
                to = i;
            }
        }
        let way = line[to % count] - a;
        let length = way.length();
        let depth = |i: usize| way.perp_dot(line[i % count] - a) / length;
        let deepest = (from + 1..to).max_by(|a, b| depth(*a).total_cmp(&depth(*b)));
        if let Some(i) = deepest.filter(|i| depth(*i) > least) {
            found.push(Hollow {
                at: line[i % count].to_array(),
                depth: depth(i),
                length,
            });
        }
        from = to;
    }
    found
}

/// Compare the outline of something between two corners, given by what is inside of it, with
/// points, and find where it is hollow by more than `within`.
pub(crate) fn outline(
    inside: impl Fn(DVec2) -> bool + Sync,
    points: &[DVec2],
    [low, high]: [DVec2; 2],
    size: f64,
    within: f64,
) -> OutlineReport {
    let area = |line: &[DVec2]| -> f64 {
        let sides = line.iter().zip(line.iter().cycle().skip(1));
        sides.map(|(a, b)| a.perp_dot(*b)).sum()
    };
    // Not of holes, which are around nothing.
    let mut hollows: Vec<Hollow> = (trace(&inside, low, high).iter())
        .filter(|line| area(line) > 0.0)
        .flat_map(|line| hollows(line, within))
        .collect();
    hollows.sort_by(|a, b| b.depth.total_cmp(&a.depth));
    hollows.truncate(HOLLOWS);
    let off = parallel_map(points, |p| outline_off(&inside, *p, size));
    OutlineReport {
        most_off: off.iter().map(|off| off.abs()).reduce(f64::max),
        beyond: (off.into_iter().enumerate())
            .filter(|(_, off)| off.abs() > within)
            .collect(),
        hollows,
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
        let corners = [DVec2::NEG_ONE, DVec2::ONE];
        let report = outline(inside, &points, corners, 2.0, 0.001);
        assert!(
            (report.most_off.expect("points") - 0.05).abs() < 1e-3,
            "{report:?}"
        );
        assert!(report.hollows.is_empty(), "{report:?}");
        let [(1, short), (2, beyond)] = report.beyond[..] else {
            panic!("{report:?}");
        };
        assert!((short + 0.02).abs() < 1e-3 && (beyond - 0.05).abs() < 1e-3);
    }

    #[test]
    fn outlines_have_hollows() {
        // A ring with a shallow bay on the right and a deeper one below.
        let bays = [(DVec2::new(3.0, 0.0), 2.05), (DVec2::new(0.2, -2.0), 1.3)];
        let inside = |p: DVec2| {
            (0.3..1.0).contains(&p.length()) && bays.iter().all(|(at, r)| p.distance(*at) > *r)
        };
        let report = outline(inside, &[], [DVec2::NEG_ONE, DVec2::ONE], 2.0, 0.001);
        assert!(report.most_off.is_none());
        let [below, right] = &report.hollows[..] else {
            panic!("{report:?}");
        };
        assert!(
            (DVec2::from(below.at).distance(bays[1].0) - 1.3).abs() < 1e-4
                && below.at[0].abs() < 0.2,
            "{below:?}"
        );
        assert!(
            DVec2::from(right.at).distance(DVec2::new(0.95, 0.0)) < 0.05,
            "{right:?}"
        );
        // Both circles meet at x = (9 + 1 - 2.05^2) / 6.
        let x = (10.0 - 2.05f64.powi(2)) / 6.0;
        assert!((right.depth - (x - 0.95)).abs() < 1e-3, "{right:?}");
        assert!(
            (right.length - 2.0 * (1.0 - x * x).sqrt()).abs() < 0.03,
            "{right:?}"
        );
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
