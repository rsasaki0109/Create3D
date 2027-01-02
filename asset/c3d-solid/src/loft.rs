//! Solids that pass smoothly through cross-sections.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_4, TAU};
use std::sync::Arc;

use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{DMat2, DMat3, DVec2, Length};
use serde::Deserialize;

use crate::field::Curves;
use crate::outline::{pieces, slopes, slopes_to, trace, turning, Cap, End, OutlinePoint};
use crate::oval::{oval, widest_at_most};
use crate::{MeshField, Vec3};

/// Largest turn from one facet of the surface to the next, in radians.
const TURN: f64 = 0.04;
/// Most facets between two sections, and between two points of an outline.
const MOST_STEPS: usize = 64;
const MOST_FACETS: usize = 400_000;

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Section {
    pub(crate) z: f64,
    #[serde(default)]
    pub(crate) points: Vec<OutlinePoint>,
    /// Instead of points: the top, a few places beside it, and how high it is widest.
    #[serde(default)]
    through: Vec<[f64; 2]>,
    widest: Option<f64>,
    /// At an end: closed round, with the tip where it is roundest if there is no point.
    #[serde(default)]
    pub(crate) round: Round,
}

/// Whether an end is closed round, and how full it is: 1 like an ellipsoid, blunter above.
#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(
    untagged,
    expecting = "expected true or a number, such as 1.2 for a blunter end"
)]
pub(crate) enum Round {
    Plain(bool),
    Full(f64),
}

impl Default for Round {
    fn default() -> Self {
        Self::Plain(false)
    }
}

impl Round {
    fn is_on(self) -> bool {
        self != Self::Plain(false)
    }

    fn fullness(self) -> f64 {
        match self {
            Self::Plain(_) => 1.0,
            Self::Full(fullness) => fullness,
        }
    }
}

/// Points that smooth outlines are divided into, so that those joined lie at the same place of
/// each, wherever the given ones are.
const EVEN: usize = 48;

/// The sides are a mesh, taken as curved between its corners, which have normals. Where the solid ends
/// flat, they go on beyond the end, so that the cut there stays exact.
#[derive(Debug, Clone)]
pub(crate) struct Loft {
    sides: Arc<(MeshField, Curves)>,
    /// Where it ends along Z.
    ends: (f64, f64),
    /// Whether it is cut flat at either end, not closed by a tip.
    is_flat: [bool; 2],
    /// -1 on mirrored axes.
    flip: Vec3,
    bounds: (Vec3, Vec3),
    /// Where round ends bend much more than the outlines next to them, the sharpest first.
    sharp: Arc<Vec<Bend>>,
}

#[derive(Debug, Clone, Copy)]
struct Bend {
    at: Vec3,
    /// Radius there, and the smallest of the outline next to the end.
    radius: f64,
    beside: f64,
    is_last: bool,
    /// Whether the place of the tip is a given one.
    is_given: bool,
    /// Whether not all of the outline can be seen from the tip.
    is_hollow: bool,
}

/// How many times sharper than expected a round end is, if that is told: one with a given
/// tip, and one without, which cannot be helped by another tip.
const SHARP: [f64; 2] = [1.4, 2.5];

/// How much more than without it a surface may bend inward for a rounder tip, in radians.
const HOLLOW: f64 = 0.05;

/// Curves through the same point of all sections, with a common position along Z.
struct Lines {
    steps: Vec<f64>,
    z: Curve,
    points: Vec<[Curve; 2]>,
    /// Radius of each point at each section, as a share of [`room`].
    shares: Vec<Vec<f64>>,
}

/// Values at the sections, and slopes where each span between them starts and ends. The first
/// and the last span can be those of a round tip.
struct Curve {
    values: Vec<f64>,
    slopes: Vec<[f64; 2]>,
    caps: [Option<Cap>; 2],
    /// How much more the tips rise, see [`slopes_to`].
    more: [f64; 2],
}

impl Curve {
    fn at(&self, steps: &[f64], span: usize, t: f64) -> f64 {
        let (p, q) = (self.values[span], self.values[span + 1]);
        let [from, to] = self.slopes[span].map(|slope| slope * steps[span]);
        match self.caps {
            [Some(cap), _] if span == 0 => return p + cap.at_more(q - p, to, self.more[0], t),
            [_, Some(cap)] if span + 1 == steps.len() => {
                return q + cap.at_more(p - q, -from, self.more[1], 1.0 - t);
            }
            _ => {}
        }
        p + t * (from + t * ((q - p) * 3.0 - from * 2.0 - to + t * ((p - q) * 2.0 + from + to)))
    }

    /// Slope from a round tip towards the next section, for a step of 1.
    fn start(&self, steps: &[f64], is_last: bool) -> f64 {
        let span = if is_last { steps.len() - 1 } else { 0 };
        let rise = self.values[span + 1] - self.values[span];
        let [from, to] = self.slopes[span].map(|slope| slope * steps[span]);
        let (rise, slope) = if is_last { (-rise, -from) } else { (rise, to) };
        let end = usize::from(is_last);
        self.caps[end].map_or(0.0, |cap| cap.start(rise, slope, self.more[end]))
    }
}

/// For the ways from a tip to the points of a closed line around it, the changes that put
/// these on an ellipse with its middle at the tip. None if the line is not at all like one.
fn to_ellipse(ways: &[DVec2]) -> Option<Vec<DVec2>> {
    let sides = || ways.iter().zip(ways.iter().cycle().skip(1));
    let area: f64 = sides().map(|(a, b)| a.perp_dot(*b)).sum();
    let middle = sides()
        .map(|(a, b)| (*a + *b) * a.perp_dot(*b))
        .sum::<DVec2>()
        / (area * 3.0);
    if !middle.is_finite() {
        return None;
    }
    let from_tip = ways;
    let ways: Vec<DVec2> = ways.iter().map(|p| *p - middle).collect();
    // Least squares for a x^2 + b x y + c y^2 = 1.
    let (mut left, mut right) = (DMat3::ZERO, Vec3::ZERO);
    let size = ways.iter().map(|p| p.length()).sum::<f64>() / ways.len() as f64;
    for p in &ways {
        let p = *p / size;
        let row = Vec3::new(p.x * p.x, p.x * p.y, p.y * p.y);
        left += DMat3::from_cols(row * row.x, row * row.y, row * row.z);
        right += row;
    }
    if left.determinant().abs() < 1e-9 {
        return None;
    }
    let Vec3 { x: a, y: b, z: c } = left.inverse() * right;
    let change = |(p, from_tip): (&DVec2, &DVec2)| {
        let q = *p / size;
        let square = a * q.x * q.x + b * q.x * q.y + c * q.y * q.y;
        // Not by more than half.
        let is_near = a > 0.0 && 4.0 * a * c > b * b && (0.44..2.25).contains(&square);
        is_near.then(|| *p / square.sqrt() - *from_tip)
    };
    ways.iter().zip(from_tip).map(change).collect()
}

/// Where the middle of the area in an outline is, and its second moments there.
fn middle(points: &[DVec2]) -> (DVec2, DMat2) {
    let from = points[0];
    let sides = || {
        let after = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(after)
            .map(move |(a, b)| (*a - from, *b - from))
    };
    let area: f64 = sides().map(|(a, b)| a.perp_dot(b)).sum();
    let middle = sides().map(|(a, b)| (a + b) * a.perp_dot(b)).sum::<DVec2>() / (area * 3.0);
    let square = |p: DVec2| DMat2::from_cols(p * p.x, p * p.y);
    let moments = sides().fold(DMat2::ZERO, |sum, (a, b)| {
        let (a, b) = (a - middle, b - middle);
        sum + (square(a) + square(b) + square(a + b)) * a.perp_dot(b)
    });
    (from + middle, moments * (1.0 / (area * 12.0)))
}

/// A smooth outline by the direction from its middle, as if it were squeezed to be as wide as
/// high.
struct Around {
    /// Directions, rising from the first point over one turn, and the places there.
    line: Vec<(f64, DVec2)>,
    /// Directions of the given points.
    given: Vec<f64>,
}

impl Around {
    /// None where a direction has several places.
    fn new(points: &[OutlinePoint]) -> Option<Self> {
        let pieces = pieces(points).ok()?;
        let line = || pieces.iter().flatten().copied();
        let (middle, moments) = middle(&line().collect::<Vec<_>>());
        // The square root of a symmetric matrix, and what undoes it.
        let root = moments.determinant().sqrt();
        let trace = moments.x_axis.x + moments.y_axis.y + 2.0 * root;
        let round = (moments + DMat2::IDENTITY * root) * (1.0 / trace.sqrt());
        let round = round.inverse();
        let way = turning(line()).signum();
        let mut places: Vec<(f64, DVec2)> = Vec::new();
        let (mut before, mut total) = (round * (points[0].place() - middle), 0.0);
        let mut given = Vec::new();
        for piece in pieces.chunks(2) {
            for (i, p) in piece.iter().flatten().enumerate() {
                let to = round * (*p - middle);
                let step = before.angle_to(to) * way;
                total += step;
                before = to;
                if i == 0 {
                    given.push(total);
                }
                match places.last() {
                    Some((_, last)) if *last == *p => {}
                    Some(_) if step.is_nan() || step <= 0.0 => return None,
                    _ => places.push((total, *p)),
                }
            }
        }
        ((total - TAU).abs() < 1e-6).then_some(Self {
            line: places,
            given,
        })
    }

    fn at(&self, direction: f64) -> DVec2 {
        let direction = direction.rem_euclid(TAU);
        let after = self.line.partition_point(|(d, _)| *d <= direction);
        let after = after.clamp(1, self.line.len() - 1);
        let ((a, p), (b, q)) = (self.line[after - 1], self.line[after]);
        p.lerp(q, ((direction - a) / (b - a)).clamp(0.0, 1.0))
    }
}

/// Smooth outlines with other points, so that each one is at the same place of all of them.
/// Otherwise the surface would have a ridge wherever those of the same number are not. Only
/// how the outlines are turned as a whole is taken from the given points.
fn evened(sections: &[Section]) -> Option<Vec<Section>> {
    let is_tip = |section: &Section| section.points.len() == 1;
    let outlines = || sections.iter().filter(|section| !is_tip(section));
    if outlines().count() < 2 || !outlines().all(|s| s.points.iter().all(|p| p.is_curve())) {
        return None;
    }
    let arounds: Vec<Around> = outlines()
        .map(|section| Around::new(&section.points))
        .collect::<Option<_>>()?;
    // Directions of the first outline's points, and how far those of the others are on.
    let count = arounds[0].given.len() as f64;
    let mut starts = Vec::with_capacity(arounds.len());
    for around in &arounds {
        let on = || {
            around
                .given
                .iter()
                .zip(&arounds[0].given)
                .map(|(a, b)| a - b)
        };
        let start = on().sum::<f64>() / count;
        if on().any(|on| (on - start).abs() > FRAC_PI_4) {
            return None;
        }
        starts.push(start);
    }
    let mut found = arounds.iter().zip(starts);
    let even = |section: &Section| {
        let mut section = section.clone();
        if let Some((around, start)) = (!is_tip(&section)).then(|| found.next()).flatten() {
            let place = |i: usize| around.at(start + TAU * i as f64 / EVEN as f64);
            section.points = (0..EVEN).map(|i| OutlinePoint::curve(place(i))).collect();
        }
        section
    };
    Some(sections.iter().map(even).collect())
}

/// Draw the outlines that are given by a few places.
fn drawn(sections: &[Section]) -> Result<Vec<Section>, String> {
    let is_given = |section: &Section| !section.through.is_empty();
    let other = |section: &Section| !is_given(section) && section.points.len() > 1;
    let is_any = sections.iter().any(is_given);
    // At the same height everywhere, as the surface has no needless waves then.
    let free = sections.iter().filter(|section| section.widest.is_none());
    let level = free
        .filter_map(|section| widest_at_most(&section.through))
        .min_by(f64::total_cmp);
    let draw = |(i, section): (usize, &Section)| {
        let mut section = section.clone();
        if is_any && other(&section) {
            return Err(format!(
                "`sections` {i} has `points` and others have `through`: use one of them for all"
            ));
        }
        if is_given(&section) {
            if !section.points.is_empty() || section.round.is_on() {
                return Err(format!(
                    "`sections` {i}: `through` goes without `points` and `round`"
                ));
            }
            let own = || widest_at_most(&section.through).and(level);
            let widest = section.widest.or_else(own);
            let points = oval(&section.through, widest)
                .map_err(|message| format!("`sections` {i}: {message}"))?;
            section.points = points.into_iter().map(OutlinePoint::curve).collect();
        } else if section.widest.is_some() {
            return Err(format!("`sections` {i}: `widest` goes with `through`"));
        }
        Ok(section)
    };
    sections.iter().enumerate().map(draw).collect()
}

/// Put the tips of round ends where the middles of the outlines lead.
fn with_tips(sections: &[Section]) -> Result<Vec<Section>, String> {
    let mut found = sections.to_vec();
    let last = sections.len().saturating_sub(1);
    for (i, section) in sections.iter().enumerate() {
        if let Round::Full(fullness) = section.round {
            if !(0.5..=2.0).contains(&fullness) {
                return Err(format!(
                    "`sections` {i}: `round` must be from 0.5, more pointed, to 2, blunter"
                ));
            }
        }
        if !section.round.is_on() {
            if section.points.is_empty() {
                return Err(format!(
                    "`sections` {i} has no `points` and nothing to go `through`"
                ));
            }
            continue;
        }
        let is_tip = matches!(&section.points[..], [] | [OutlinePoint::Curve(..)]);
        if !is_tip || (i != 0 && i != last) {
            return Err(format!(
                "`sections` {i}: `round` is for the first and the last section, without `points` or \
                 with one that is a `\"curve\"`"
            ));
        }
        if !section.points.is_empty() {
            continue;
        }
        let order: Vec<&Section> = if i == 0 {
            sections.iter().collect()
        } else {
            sections.iter().rev().collect()
        };
        let middles: Vec<(f64, DVec2, DVec2)> = order
            .iter()
            .skip(1)
            .take_while(|section| section.points.len() > 2)
            .take(2)
            .map(|section| {
                let places: Vec<DVec2> = section.points.iter().map(|p| p.place()).collect();
                let limits = (DVec2::INFINITY, DVec2::NEG_INFINITY);
                let (low, high) =
                    (places.iter()).fold(limits, |(low, high), p| (low.min(*p), high.max(*p)));
                (section.z, middle(&places).0, (high - low) * 0.25)
            })
            .collect();
        let tip = match middles[..] {
            [] => {
                return Err(format!(
                    "`sections` {i}: `round` needs an outline next to it"
                ))
            }
            [(_, near, _)] => near,
            [(z, near, room), (before, far, _), ..] => {
                let on = (near - far) * ((section.z - z) / (z - before));
                near + on.clamp(-room, room)
            }
        };
        if !tip.is_finite() {
            return Err(format!("the `sections` next to {i} must outline an area"));
        }
        found[i].points = vec![OutlinePoint::curve(tip)];
    }
    Ok(found)
}

/// Largest radius of a corner that leaves half of both sides to its neighbors.
fn room(before: DVec2, corner: DVec2, after: DVec2) -> f64 {
    let (a, b) = (before - corner, after - corner);
    let half = a.angle_to(b).abs() * 0.5;
    half.tan().min(1e6) * a.length().min(b.length()) * 0.5
}

impl Lines {
    /// `rounder` tells how far the tips are made round.
    fn with(sections: &[Section], count: usize, rounder: f64) -> Self {
        let last = sections.len() - 1;
        let place = |i: usize, k: usize| {
            // A tip is where all points meet.
            let points = &sections[i].points;
            points[if points.len() == 1 { 0 } else { k }].place()
        };
        let is_round = |i: usize| sections[i].points.len() == 1 && sections[i].points[0].is_curve();
        let mut steps: Vec<f64> = (0..last)
            .map(|i| {
                let rise = sections[i + 1].z - sections[i].z;
                let far = |k| (place(i + 1, k) - place(i, k)).extend(rise).size();
                ((0..count).map(far).sum::<f64>() / count as f64).sqrt()
            })
            .collect();
        // The way along a quarter of a circle is longer than that across it.
        for (tip, span) in [(0, 0), (last, last - 1)] {
            if is_round(tip) {
                steps[span] *= sections[tip].round.fullness() * std::f64::consts::FRAC_PI_2
                    / std::f64::consts::SQRT_2;
            }
        }
        // Straight between equal sections. The curves before and after start along Z.
        let is_straight = |span: usize| (0..count).all(|k| place(span, k) == place(span + 1, k));
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for span in 0..last {
            match runs.last_mut() {
                Some(run) if !is_straight(span) && !is_straight(span - 1) => run.1 = span + 1,
                _ => runs.push((span, span + 1)),
            }
        }
        // How it ends at tips that are round, and next to straight pieces.
        let curve = |value: &dyn Fn(usize) -> f64, cap: Cap, straight: End, more: [f64; 2]| {
            let round = match cap {
                Cap::Even => End::EvenCap,
                Cap::Odd => End::OddCap,
            };
            let values: Vec<f64> = (0..=last).map(value).collect();
            let mut found = Vec::new();
            for &(start, stop) in &runs {
                let end = |i: usize| match i {
                    _ if (i == 0 || i == last) && is_round(i) => round,
                    _ if i == 0 || i == last => End::Free,
                    _ => straight,
                };
                let (steps, values) = (&steps[start..stop], &values[start..=stop]);
                let slopes = slopes_to(steps, values, end(start), end(stop), more);
                found.extend(slopes.windows(2).map(|w| [w[0], w[1]]));
            }
            Curve {
                values,
                slopes: found,
                caps: [0, last].map(|i| is_round(i).then_some(cap)),
                more,
            }
        };
        let across = |k: usize, more: [DVec2; 2]| {
            [
                curve(&|i| place(i, k).x, Cap::Odd, End::Even, more.map(|m| m.x)),
                curve(&|i| place(i, k).y, Cap::Odd, End::Even, more.map(|m| m.y)),
            ]
        };
        let plain = |k: usize| across(k, [DVec2::ZERO; 2]);
        let mut points: Vec<[Curve; 2]> = (0..count).map(plain).collect();
        let is_smooth = sections
            .iter()
            .flat_map(|section| &section.points)
            .all(|point| point.is_curve());
        // By how much the slopes at a tip have to change, so that the surface is round there,
        // whatever the shape of the outlines is.
        let changes = [(0, false), (last, true)].map(|(i, is_last)| {
            let way = |[x, y]: &[Curve; 2]| {
                DVec2::new(x.start(&steps, is_last), y.start(&steps, is_last))
            };
            let ways: Vec<DVec2> = points.iter().map(way).collect();
            (is_smooth && is_round(i))
                .then(|| to_ellipse(&ways))
                .flatten()
                .unwrap_or_else(|| vec![DVec2::ZERO; count])
        });
        if rounder > 0.0
            && changes
                .iter()
                .flatten()
                .any(|change| *change != DVec2::ZERO)
        {
            // What both ends do to both of these slopes.
            let does = [[1.0, 0.0], [0.0, 1.0]].map(|more| {
                let only = curve(&|_| 0.0, Cap::Odd, End::Even, more);
                DVec2::new(only.start(&steps, false), only.start(&steps, true))
            });
            let mut does = DMat2::from_cols(does[0], does[1]);
            for end in [0, 1] {
                if !is_round(end * last) {
                    does.col_mut(end)[end] = 1.0;
                }
            }
            let need = does.inverse();
            points = (0..count)
                .map(|k| {
                    let [x, y] = [0, 1].map(|axis| {
                        need * DVec2::new(changes[0][k][axis], changes[1][k][axis]) * rounder
                    });
                    across(k, [DVec2::new(x.x, y.x), DVec2::new(x.y, y.y)])
                })
                .collect();
        }
        let share = |i: usize, k: usize| match sections[i].points.get(k) {
            Some(OutlinePoint::Rounded(_, _, radius)) if sections[i].points.len() > 1 => {
                let (before, after) = ((k + count - 1) % count, (k + 1) % count);
                radius / room(place(i, before), place(i, k), place(i, after))
            }
            _ => 0.0,
        };
        let shares = (0..count).map(|k| {
            let mut shares: Vec<f64> = (0..=last).map(|i| share(i, k)).collect();
            // Up to a tip, corners keep their shape.
            for (tip, next) in [(0, 1), (last, last - 1)] {
                if sections[tip].points.len() == 1 {
                    shares[tip] = shares[next];
                }
            }
            shares
        });
        let z = curve(&|i| sections[i].z, Cap::Even, End::Free, [0.0; 2]);
        Self {
            points,
            shares: shares.collect(),
            z,
            steps,
        }
    }

    fn z(&self, span: usize, t: f64) -> f64 {
        self.z.at(&self.steps, span, t)
    }

    fn point(&self, k: usize, span: usize, t: f64) -> DVec2 {
        let [x, y] = &self.points[k];
        DVec2::new(x.at(&self.steps, span, t), y.at(&self.steps, span, t))
    }

    /// Tips are made round as far as that bends the surface inward nowhere.
    fn new(sections: &[Section], count: usize) -> Self {
        let plain = Self::with(sections, count, 0.0);
        let allowed: Vec<f64> = (plain.hollows(sections).iter().map(|h| h + HOLLOW)).collect();
        let fits = |lines: &Self| {
            let hollows = lines.hollows(sections);
            hollows
                .iter()
                .zip(&allowed)
                .all(|(hollow, most)| hollow <= most)
        };
        let mut rounder = (1..=10).rev().map(|share| f64::from(share) * 0.1);
        rounder
            .find_map(|share| Some(Self::with(sections, count, share)).filter(fits))
            .unwrap_or(plain)
    }

    /// For each span, the most that a line through the sections bends inward there, in radians,
    /// though the sections on both sides of it lead it outward only.
    fn hollows(&self, sections: &[Section]) -> Vec<f64> {
        const PROBES: usize = 24;
        let (count, last) = (self.points.len(), self.steps.len());
        let place = |k: usize, i: usize| {
            let (span, t) = if i == last { (last - 1, 1.0) } else { (i, 0.0) };
            self.point(k, span, t).extend(self.z(span, t))
        };
        let way = turning(sections[1].points.iter().map(|p| p.place())).signum();
        let hollow = |k: usize, span: usize| {
            // Away from the middle, along the cross-section next to it.
            let beside = if span == 0 { 1 } else { span };
            let (a, b) = ((k + count - 1) % count, (k + 1) % count);
            let side = place(b, beside) - place(a, beside);
            let out = Vec3::new(side.y, -side.x, 0.0).unit_or(Vec3::ZERO) * way;
            let flat = |p: Vec3| DVec2::new(p.z, p.dot(out));
            let bends_out = |i: usize| {
                i == 0 || i == last || {
                    let [a, b, c] = [i - 1, i, i + 1].map(|i| flat(place(k, i)));
                    (b - a).perp_dot(c - b) < 0.0
                }
            };
            if !bends_out(span) || !bends_out(span + 1) {
                return 0.0;
            }
            let at = |i: usize| {
                let t = i as f64 / PROBES as f64;
                flat(self.point(k, span, t).extend(self.z(span, t)))
            };
            let line: Vec<DVec2> = (0..=PROBES).map(at).collect();
            let turn = |w: &[DVec2]| (w[1] - w[0]).angle_to(w[2] - w[1]).max(0.0);
            line.windows(3).map(turn).sum()
        };
        let most = |span| (0..count).map(|k| hollow(k, span)).fold(0.0, f64::max);
        (0..last).map(most).collect()
    }

    /// The outline of the cross-section at a place, in pieces.
    fn outline(
        &self,
        kinds: &[OutlinePoint],
        span: usize,
        t: f64,
    ) -> Result<Vec<Vec<DVec2>>, String> {
        let count = kinds.len();
        let places: Vec<DVec2> = (0..count).map(|k| self.point(k, span, t)).collect();
        let point = |(k, kind): (usize, &OutlinePoint)| {
            let DVec2 { x, y } = places[k];
            match kind {
                OutlinePoint::Corner(_) => OutlinePoint::Corner([x, y]),
                OutlinePoint::Curve(_, _, curve) => OutlinePoint::Curve(x, y, *curve),
                OutlinePoint::Rounded(..) => {
                    let (from, to) = (self.shares[k][span], self.shares[k][span + 1]);
                    // Smoothly from one to the other, without going beyond either.
                    let share = from + (to - from) * t * t * (3.0 - 2.0 * t);
                    let (before, after) =
                        (places[(k + count - 1) % count], places[(k + 1) % count]);
                    OutlinePoint::Rounded(x, y, share * room(before, places[k], after))
                }
            }
        };
        let points: Vec<OutlinePoint> = kinds.iter().enumerate().map(point).collect();
        pieces(&points).map_err(|message| {
            let z = self.z(span, t);
            if t == 0.0 || t == 1.0 {
                return format!("`sections` {}: {message}", span + t as usize);
            }
            format!(
                "between `sections` {span} and {}, at z = {z:.5}: {message}. Add a section \
                 there, or change those next to it less abruptly",
                span + 1
            )
        })
    }

    /// Facets needed from one section to the next.
    fn steps_along(&self, span: usize) -> usize {
        const PROBES: usize = 24;
        let count = self.points.len();
        let at = |k: usize, i: usize| {
            let t = i as f64 / PROBES as f64;
            self.point(k, span, t).extend(self.z(span, t))
        };
        let bends = (0..count).map(|k| {
            let line: Vec<Vec3> = (0..=PROBES).map(|i| at(k, i)).collect();
            line.windows(3)
                .map(|w| angle(w[1] - w[0], w[2] - w[1]))
                .sum::<f64>()
        });
        let twists = (0..count).map(|k| self.twist(k, span));
        let most = bends.chain(twists).fold(0.0, f64::max);
        facets(most)
    }

    /// How much the way from one point to the next turns between two sections.
    fn twist(&self, k: usize, span: usize) -> f64 {
        let next = (k + 1) % self.points.len();
        let way = |t: f64| self.point(next, span, t) - self.point(k, span, t);
        // At a tip there is no way any more.
        let (from, to) = (way(0.02), way(0.98));
        if from == DVec2::ZERO || to == DVec2::ZERO {
            return 0.0;
        }
        from.angle_to(to).abs()
    }
}

fn angle(a: Vec3, b: Vec3) -> f64 {
    a.cross(b).size().atan2(a.dot(b))
}

fn facets(turn: f64) -> usize {
    ((turn / TURN).ceil() as usize).clamp(1, MOST_STEPS)
}

/// Divide a smooth line, given by points on it, into parts of the same length.
fn evenly(line: &[DVec2], count: usize) -> Vec<DVec2> {
    let mut points = line.to_vec();
    points.dedup_by(|a, b| a.distance(*b) < 1e-12);
    if points.len() < 2 {
        return vec![line[0]; count];
    }
    let steps: Vec<f64> = points.windows(2).map(|w| w[0].distance(w[1])).collect();
    let curve = |values: Vec<f64>| {
        let slopes = slopes(&steps, &values, End::Free, End::Free);
        Curve {
            values,
            slopes: slopes.windows(2).map(|w| [w[0], w[1]]).collect(),
            caps: [None; 2],
            more: [0.0; 2],
        }
    };
    let x = curve(points.iter().map(|p| p.x).collect());
    let y = curve(points.iter().map(|p| p.y).collect());
    let length: f64 = steps.iter().sum();
    let (mut span, mut before) = (0, 0.0);
    let mut places = Vec::with_capacity(count);
    for i in 0..count {
        let at = length * i as f64 / count as f64;
        while span + 1 < steps.len() && before + steps[span] < at {
            before += steps[span];
            span += 1;
        }
        let t = (at - before) / steps[span];
        places.push(DVec2::new(x.at(&steps, span, t), y.at(&steps, span, t)));
    }
    places
}

impl Loft {
    pub(crate) fn new(sections: &[Section]) -> Result<Self, String> {
        let sections = with_tips(&drawn(sections)?)?;
        check(&sections)?;
        let sections = &evened(&sections).unwrap_or(sections);
        let kinds = check(sections)?;
        let lines = Lines::new(sections, kinds.len());
        let last = sections.len() - 1;
        let is_tip = |i: usize| sections[i].points.len() == 1;

        // Places of the cross-sections: a span and the part of it.
        let along: Vec<usize> = (0..last).map(|span| lines.steps_along(span)).collect();
        let mut places = Vec::new();
        for (span, &count) in along.iter().enumerate() {
            places.extend((0..count).map(|i| (span, i as f64 / count as f64)));
        }
        places.push((last - 1, 1.0));
        if is_tip(0) {
            places.remove(0);
        }
        if is_tip(last) {
            places.pop();
        }
        let mut before = f64::NEG_INFINITY;
        for (span, t) in &places {
            let z = lines.z(*span, *t);
            if z <= before {
                return Err(format!(
                    "the surface folds back between `sections` {span} and {}: they are too \
                     close together for how far the next ones are, or for how much they \
                     differ. Leave one out, or move them apart",
                    span + 1
                ));
            }
            before = z;
        }
        let outlines = places
            .iter()
            .map(|(span, t)| lines.outline(kinds, *span, *t))
            .collect::<Result<Vec<_>, _>>()?;

        let way =
            |outline: &[Vec<DVec2>]| turning(outline.iter().flat_map(|line| line.iter().copied()));
        let given = turning(kinds.iter().map(|p| p.place())).signum();
        let areas: Vec<f64> = sections
            .iter()
            .map(|s| turning(s.points.iter().map(|p| p.place())).abs())
            .collect();
        let vanishes = |i: &usize| {
            let span = places[*i].0;
            way(&outlines[*i]) * given <= areas[span].min(areas[span + 1]) * 0.01
        };
        if let Some(i) = (0..places.len()).find(vanishes) {
            let (span, t) = places[i];
            return Err(format!(
                "the cross-section shrinks to nothing between `sections` {span} and {}, at \
                 z = {:.5}: each point goes to the one with the same number. Start both \
                 lists on the same side, or add a section between them",
                span + 1,
                lines.z(span, t)
            ));
        }

        // The same number of facets for a piece everywhere.
        let counts: Vec<usize> = (0..kinds.len() * 2)
            .map(|piece| {
                let turn = |line: &Vec<DVec2>| -> f64 {
                    let ways: Vec<DVec2> = line
                        .windows(2)
                        .map(|w| w[1] - w[0])
                        .filter(|way| *way != DVec2::ZERO)
                        .collect();
                    ways.windows(2).map(|w| w[0].angle_to(w[1]).abs()).sum()
                };
                let turn = outlines.iter().map(|o| turn(&o[piece])).fold(0.0, f64::max);
                let twist = (0..last).map(|span| lines.twist(piece / 2, span));
                let twist = if piece % 2 == 0 {
                    0.0
                } else {
                    twist.fold(0.0, f64::max)
                };
                facets(turn.max(twist))
            })
            .collect();
        let around: usize = counts.iter().sum();
        let facets = around * outlines.len() * 2;
        if facets > MOST_FACETS {
            return Err(format!(
                "{} sections of {} points are too many, as the surface bends between them; about \
                 {} points each would do, or fewer sections. A smooth shape needs few of both",
                sections.len(),
                kinds.len(),
                kinds.len() * MOST_FACETS / facets
            ));
        }

        let ring = |(outline, (span, t)): (&Vec<Vec<DVec2>>, &(usize, f64))| {
            let z = lines.z(*span, *t);
            let lines = outline.iter().zip(&counts);
            let points = lines.flat_map(|(line, count)| evenly(line, *count));
            let mut points: Vec<Vec3> = points.map(|p| p.extend(z)).collect();
            // What is left of a side between two arcs that touch is only rounding.
            let near = points
                .iter()
                .map(|p| p.truncate().size())
                .fold(0.0, f64::max)
                * 1e-7;
            for i in 1..points.len() {
                for before in [i - 1, 0] {
                    if points[i].distance(points[before]) <= near {
                        points[i] = points[before];
                    }
                }
            }
            points
        };
        let mut rings: Vec<Vec<Vec3>> = outlines.iter().zip(&places).map(ring).collect();
        let tip = |i: usize| vec![sections[i].points[0].place().extend(sections[i].z); around];
        if is_tip(0) {
            rings.insert(0, tip(0));
        }
        if is_tip(last) {
            rings.push(tip(last));
        }
        let limits = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let bounds = rings
            .iter()
            .flatten()
            .fold(limits, |(low, high), p| (low.min(*p), high.max(*p)));
        let sides = Sides {
            rings,
            spans: along,
            pieces: counts,
            outward: given,
        };
        let is_flat = [!is_tip(0), !is_tip(last)];
        let mut sharp = Vec::new();
        if kinds.iter().all(|p| p.is_curve()) {
            for (tip, is_last) in [(0, false), (last, true)] {
                if is_tip(tip) && sections[tip].points[0].is_curve() {
                    let most = SHARP[usize::from(sections[tip].round.is_on())];
                    let bends = sides.sharp_end(is_last, most);
                    let beside = if is_last { last - 1 } else { 1 };
                    let is_hollow = is_hollow(
                        sections[tip].points[0].place(),
                        &sections[beside].points,
                        given,
                    );
                    sharp.extend(bends.into_iter().map(|bend| Bend { is_hollow, ..bend }));
                }
            }
        }
        sharp.sort_by(|a: &Bend, b| a.radius.total_cmp(&b.radius));
        Ok(Self {
            sharp: Arc::new(sharp),
            sides: Arc::new(sides.field(is_flat)?),
            is_flat,
            ends: (sections[0].z, sections[last].z),
            flip: Vec3::ONE,
            bounds,
        })
    }

    /// The sharpest place of each round end that can be seen, in words.
    pub(crate) fn folds(&self, visible: &dyn Fn(Vec3, f64) -> bool) -> Vec<String> {
        let words = |is_last: bool| {
            let mut bends = self.sharp.iter().filter(|bend| bend.is_last == is_last);
            let bend = bends.find(|bend| visible(bend.at * self.flip, bend.radius * 0.1))?;
            let [x, y, z] = bend.at.to_array();
            if bend.is_hollow {
                return Some(format!(
                    "a loft has a crease at its {} round end, at [{x:.4}, {y:.4}, {z:.4}] of its \
                     `sections`: the outline next to it is hollow, so it cannot be drawn together \
                     to one tip. Use `inflate` instead, which is smooth for any outline, with \
                     this outline and the `thickness`, or end the loft flat.",
                    if is_last { "last" } else { "first" },
                ));
            }
            Some(format!(
                "a loft is sharp at its {} round end: at [{x:.4}, {y:.4}, {z:.4}] of its \
                 `sections` it bends with a radius of {:.5} m, the outline next to it with at \
                 least {:.5} m. {} the outline next to it farther from the end or leave it \
                 out. If a side is cut off flat, let the outlines go farther down below the cut.",
                if is_last { "last" } else { "first" },
                bend.radius,
                bend.beside,
                if bend.is_given {
                    "Use `\"round\": true` instead of a point there, move"
                } else {
                    "Move"
                }
            ))
        };
        [false, true].into_iter().filter_map(words).collect()
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let p = p * self.flip;
        let sides = self.sides.0.curved_distance(p, &self.sides.1);
        sides.max(self.ends.0 - p.z).max(p.z - self.ends.1)
    }

    /// Directions and distances of the flat ends.
    pub(crate) fn flat_ends(&self) -> impl Iterator<Item = (Vec3, f64)> + '_ {
        let ends = [(Vec3::NEG_Z, -self.ends.0), (Vec3::Z, self.ends.1)];
        let flat = ends.into_iter().zip(self.is_flat).filter(|(_, flat)| *flat);
        flat.map(|((n, d), _)| (n * self.flip, d))
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let (a, b) = (self.bounds.0 * self.flip, self.bounds.1 * self.flip);
        (a.min(b), a.max(b))
    }

    /// Mirrored at the planes of the axes where `flip` is -1.
    pub(crate) fn mirrored(&self, flip: Vec3) -> Self {
        Self {
            flip: self.flip * flip,
            ..self.clone()
        }
    }
}

/// Whether an outline hides a part of itself from a point in it.
fn is_hollow(tip: DVec2, points: &[OutlinePoint], way: f64) -> bool {
    let Ok(outline) = trace(points, false) else {
        return false;
    };
    let points = outline.points();
    let back = |i: usize| {
        let (a, b) = (points[i] - tip, points[(i + 1) % points.len()] - tip);
        -a.angle_to(b) * way
    };
    // Back and forth a little does not fold it.
    let (mut total, mut most) = (0.0f64, 0.0f64);
    for i in 0..points.len() * 2 {
        total = (total + back(i % points.len())).max(0.0);
        most = most.max(total);
    }
    most > 0.02
}

/// Look for mistakes; returns a section that is no tip.
fn check(sections: &[Section]) -> Result<&[OutlinePoint], String> {
    if sections.len() < 2 {
        return Err("`sections` needs at least 2 sections".into());
    }
    if let Some(i) = sections.windows(2).position(|w| w[1].z <= w[0].z) {
        return Err(format!(
            "`sections` must be in the order of their `z`: {} is at {}, after {}",
            i + 1,
            sections[i + 1].z,
            sections[i].z
        ));
    }
    let last = sections.len() - 1;
    let Some(model) = sections.iter().position(|s| s.points.len() > 1) else {
        return Err("at least one of the `sections` must be an outline".into());
    };
    let kinds = &sections[model].points;
    let way = |points: &[OutlinePoint]| turning(points.iter().map(|p| p.place())) > 0.0;
    for (i, section) in sections.iter().enumerate() {
        let points = &section.points;
        if points.len() == 1 {
            if i != 0 && i != last {
                return Err(format!(
                    "`sections` {i} is a single point; only the first and the last can be"
                ));
            }
            continue;
        }
        trace(points, false).map_err(|message| format!("`sections` {i}: {message}"))?;
        if points.len() != kinds.len() {
            return Err(format!(
                "`sections` {model} has {} points and {i} has {}; the surface joins points of \
                 the same number, so each section needs as many",
                kinds.len(),
                points.len()
            ));
        }
        let rounds = |p: &OutlinePoint| !p.is_curve();
        if let Some(k) = (0..kinds.len()).find(|k| rounds(&kinds[*k]) != rounds(&points[*k])) {
            return Err(format!(
                "point {k} is a corner in one of `sections` {model} and {i} and a \"curve\" in \
                 the other; it must be the same in all"
            ));
        }
        if way(points) != way(kinds) {
            return Err(format!(
                "the points of `sections` {i} go around the other way than those of {model}"
            ));
        }
    }
    // A corner that is rounded in any section is so in all, if by 0.
    let rounded = |section: &&Section| {
        let is_rounded = |p: &&OutlinePoint| matches!(p, OutlinePoint::Rounded(..));
        section.points.iter().filter(is_rounded).count()
    };
    let most = sections
        .iter()
        .max_by_key(rounded)
        .unwrap_or(&sections[model]);
    let same = sections.iter().filter(|s| s.points.len() > 1).all(|s| {
        let fits = |(a, b): (&OutlinePoint, &OutlinePoint)| {
            !matches!(a, OutlinePoint::Rounded(..)) || matches!(b, OutlinePoint::Rounded(..))
        };
        s.points.iter().zip(&most.points).all(fits)
    });
    if !same {
        return Err(
            "corners that are rounded in one section need a radius in all others, 0 if sharp"
                .into(),
        );
    }
    Ok(if most.points.len() > 1 {
        &most.points
    } else {
        kinds
    })
}

/// Rings of as many points each around the sides.
struct Sides {
    rings: Vec<Vec<Vec3>>,
    /// Numbers of steps between sections, and in the pieces of the outlines. The surface is
    /// smooth within these. From one to the next there may be an edge.
    spans: Vec<usize>,
    pieces: Vec<usize>,
    /// -1 if the points go around clockwise.
    outward: f64,
}

/// Slope at step `at` of `0..=count` even steps along a smooth line.
fn slope(line: impl Fn(usize) -> Vec3, at: usize, count: usize) -> Vec3 {
    match at {
        _ if count == 1 => line(1) - line(0),
        0 => line(1) * 2.0 - line(0) * 1.5 - line(2) * 0.5,
        _ if at == count => line(at) * 1.5 + line(at - 2) * 0.5 - line(at - 1) * 2.0,
        _ => (line(at + 1) - line(at - 1)) * 0.5,
    }
}

impl Sides {
    /// Normals of the part between two sections and along one piece, which start at `ring`
    /// and `first`.
    fn normals(&self, ring: usize, span: usize, first: usize, piece: usize) -> Vec<Vec<Vec3>> {
        let around = self.rings[0].len();
        let at = |i: usize, k: usize| self.rings[ring + i][(first + k) % around];
        let size = at(0, 0).distance(at(span, 0)) + at(0, 0).distance(at(span, piece));
        let normal = |i: usize, k: usize| {
            // Where the piece has no length, as at a tip, it has the direction from beside it.
            let beside = (0..=span).map(|step| {
                if i * 2 <= span {
                    i + step
                } else {
                    i.wrapping_sub(step)
                }
            });
            let mut ways = beside
                .filter(|i| *i <= span)
                .map(|i| slope(|k| at(i, k), k, piece));
            let way = ways
                .find(|way| way.size() > size * 1e-9)
                .unwrap_or(Vec3::ZERO);
            way.cross(slope(|i| at(i, k), i, span)).unit_or(Vec3::ZERO) * self.outward
        };
        let row = |i: usize| (0..=piece).map(|k| normal(i, k)).collect();
        (0..=span).map(row).collect()
    }

    /// Places of a smooth end that bend `most` times as much as the outline where it starts
    /// and as an ellipsoid of the same size would.
    fn sharp_end(&self, is_last: bool, most: f64) -> Vec<Bend> {
        let (ring, span) = if is_last {
            let span = self.spans[self.spans.len() - 1];
            (self.rings.len() - 1 - span, span)
        } else {
            (0, self.spans[0])
        };
        let (outline, tip) = if is_last { (0, span) } else { (span, 0) };
        let places = self.rings[ring + outline].iter().map(|p| p.truncate());
        let limits = (DVec2::INFINITY, DVec2::NEG_INFINITY);
        let (low, high) = places.fold(limits, |(low, high), p| (low.min(p), high.max(p)));
        let half = (high - low).min_element() * 0.5;
        // Over steps large enough to be seen, not from facet to facet.
        let step = (span / 12).max(1);
        // Curvature, and where.
        let mut bends: Vec<(f64, Vec3)> = Vec::new();
        let mut beside: f64 = 0.0;
        let mut first = 0;
        for &piece in &self.pieces {
            let normals = self.normals(ring, span, first, piece);
            let at = |i: usize, k: usize| self.rings[ring + i][(first + k) % self.rings[0].len()];
            let bend = |a: (usize, usize), b: (usize, usize)| {
                let (p, q) = (at(a.0, a.1), at(b.0, b.1));
                let turn = angle(normals[a.0][a.1], normals[b.0][b.1]);
                let far = p.distance(q);
                let is_seen = far > half * 0.05;
                (if is_seen { turn / far } else { 0.0 }, (p + q) * 0.5)
            };
            beside = beside.max(bend((outline, 0), (outline, piece)).0);
            for i in (0..=span).step_by(step) {
                if i != tip && i != outline {
                    bends.push(bend((i, 0), (i, piece)));
                }
                if i + step <= span {
                    bends.push(bend((i, 0), (i + step, 0)));
                }
            }
            first += piece;
        }
        let length = (self.rings[ring + tip][0].z - self.rings[ring + outline][0].z).abs();
        let expected = beside
            .max(length / (half * half))
            .max(half / (length * length));
        let sharp = bends
            .into_iter()
            .filter(|(bend, _)| *bend > expected * most);
        let bend = |(bend, at): (f64, Vec3)| Bend {
            at,
            radius: 1.0 / bend,
            beside: 1.0 / beside,
            is_last,
            is_given: most == SHARP[0],
            is_hollow: false,
        };
        sharp.map(bend).collect()
    }

    /// Where parts meet smoothly, give them the same normals, so that there is no edge.
    fn join(normals: &mut [([Vec3; 3], [Vec3; 3])]) {
        let key = |p: Vec3| p.to_array().map(f64::to_bits);
        // Normals at each place, with how much they turn along the triangles there. Those of
        // the flattest are the most exact.
        let mut found: HashMap<_, Vec<(Vec3, f64)>> = HashMap::new();
        for (triangle, normals) in &*normals {
            for k in 0..3 {
                let turn = |j: usize| angle(normals[k], normals[j]);
                let turn = turn((k + 1) % 3).max(turn((k + 2) % 3));
                let here = found.entry(key(triangle[k])).or_default();
                match here.iter_mut().find(|(n, _)| *n == normals[k]) {
                    Some((_, most)) => *most = most.max(turn),
                    None => here.push((normals[k], turn)),
                }
            }
        }
        for (triangle, normals) in normals {
            for k in 0..3 {
                let here = &found[&key(triangle[k])];
                let own = here.iter().find(|(n, _)| *n == normals[k]);
                let (own, turn) = *own.expect("each normal is there");
                let joined = here
                    .iter()
                    .filter(|(n, other)| angle(own, *n) <= (turn + other) * 0.25);
                let flattest = joined.min_by(|a, b| {
                    let order = a.0.to_array().partial_cmp(&b.0.to_array());
                    a.1.total_cmp(&b.1).then(order.unwrap_or(Ordering::Equal))
                });
                normals[k] = flattest.map_or(own, |(n, _)| *n);
            }
        }
    }

    /// The solid between the rings. Where it ends flat, it goes on far beyond.
    fn field(&self, flat: [bool; 2]) -> Result<(MeshField, Curves), String> {
        let mut triangles: Vec<[Vec3; 3]> = Vec::new();
        let mut normals: Vec<([Vec3; 3], [Vec3; 3])> = Vec::new();
        let around = self.rings[0].len();
        let is_real = |t: &[Vec3; 3]| t[0] != t[1] && t[1] != t[2] && t[2] != t[0];
        let mut ring = 0;
        for &span in &self.spans {
            let mut first = 0;
            for &piece in &self.pieces {
                let found = self.normals(ring, span, first, piece);
                for i in 0..span {
                    for k in 0..piece {
                        let corner =
                            |(i, k): (usize, usize)| self.rings[ring + i][(first + k) % around];
                        let (a, b) = ((i, k), (i, k + 1));
                        let (c, d) = ((i + 1, k), (i + 1, k + 1));
                        // The shorter diagonal follows a curved surface more closely.
                        let is_short =
                            corner(a).distance(corner(d)) <= corner(b).distance(corner(c));
                        let halves = if is_short {
                            [[a, b, d], [a, d, c]]
                        } else {
                            [[a, b, c], [b, d, c]]
                        };
                        for half in halves {
                            let triangle = half.map(corner);
                            if is_real(&triangle) {
                                triangles.push(triangle);
                                normals.push((triangle, half.map(|(i, k)| found[i][k])));
                            }
                        }
                    }
                }
                first += piece;
            }
            ring += span;
        }
        Self::join(&mut normals);
        let corners = || self.rings.iter().flatten().copied();
        let (low, high) = corners().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
            (low.min(p), high.max(p))
        });
        let far = (high - low).size() * 2.0;
        for (is_flat, ring, way) in [(flat[0], 0, -1.0), (flat[1], ring, 1.0)] {
            if !is_flat {
                continue;
            }
            let ring = &self.rings[ring];
            let beyond = |p: Vec3| p + Vec3::Z * (far * way);
            let middle = beyond(ring.iter().sum::<Vec3>() / around as f64);
            for k in 0..around {
                let (a, b) = (ring[k], ring[(k + 1) % around]);
                let (a, b) = if way > 0.0 { (a, b) } else { (b, a) };
                let (c, d) = (beyond(a), beyond(b));
                let closing = [[a, b, d], [a, d, c], [c, d, middle]];
                triangles.extend(closing.iter().filter(|t| is_real(t)));
            }
        }

        if self.outward < 0.0 {
            triangles.iter_mut().for_each(|t| t.swap(1, 2));
            for (triangle, normals) in &mut normals {
                triangle.swap(1, 2);
                normals.swap(1, 2);
            }
        }
        let mut numbers: HashMap<[u64; 3], u32> = HashMap::new();
        let mut points: Vec<Vec3> = Vec::new();
        let mut number = |p: &Vec3| {
            // Adding 0 makes -0 the same as 0.
            *numbers
                .entry((*p + Vec3::ZERO).to_array().map(f64::to_bits))
                .or_insert_with(|| {
                    points.push(*p);
                    points.len() as u32 - 1
                })
        };
        let indices = triangles.iter().flatten().map(&mut number).collect();
        let mesh = MeshAssetData {
            positions: points.iter().map(|p| p.as_vec3().to_array()).collect(),
            indices,
            ..MeshAssetData::default()
        };
        let field = MeshField::with_points(&mesh, &|i| points[i])?;
        let curves = field.curves(&normals);
        Ok((field, curves))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loft(json: &str) -> Result<Loft, String> {
        let sections: Vec<Section> = serde_json::from_str(json).expect("valid sections");
        Loft::new(&sections)
    }

    fn circle(z: f64, radius: f64) -> String {
        let points: Vec<String> = (0..8)
            .map(|i| DVec2::from_angle(f64::from(i) * std::f64::consts::FRAC_PI_4) * radius)
            .map(|p| format!("[{}, {}, \"curve\"]", p.x, p.y))
            .collect();
        format!(r#"{{"z": {z}, "points": [{}]}}"#, points.join(","))
    }

    /// Direction of the surface where a line from `from` leaves it, and that place.
    fn leaving(body: &Loft, from: Vec3, way: Vec3) -> (Vec3, Vec3) {
        let (mut inside, mut outside) = (0.0, 10.0);
        for _ in 0..50 {
            let middle = (inside + outside) * 0.5;
            if body.distance(from + way * middle) < 0.0 {
                inside = middle;
            } else {
                outside = middle;
            }
        }
        let (p, h) = (from + way * inside, 1e-5);
        let slope = |axis: Vec3| body.distance(p + axis * h) - body.distance(p - axis * h);
        let normal = Vec3::new(slope(Vec3::X), slope(Vec3::Y), slope(Vec3::Z));
        (normal.normalize(), p)
    }

    #[test]
    fn one_outline_between_round_tips_makes_an_ellipsoid() {
        let tip = |z: f64| format!(r#"{{"z": {z}, "points": [[0, 0, "curve"]]}}"#);
        let body = loft(&format!(
            "[{},{},{}]",
            tip(-2.0),
            circle(0.0, 1.0),
            tip(2.0)
        ))
        .unwrap();
        for i in 0..200 {
            let (sin, cos) = (f64::from(i) * 0.031).sin_cos();
            let p = (DVec2::from_angle(f64::from(i) * 2.4) * cos).extend(sin * 2.0);
            assert!(body.distance(p).abs() < 0.01, "{p} {}", body.distance(p));
        }
    }

    #[test]
    fn tips_are_round_whatever_the_outlines_are() {
        // Flat below and high above the tip, with corners that are hardly round.
        let egg = |z: f64, size: f64| {
            let places = [[1.0, 0.0], [0.8, 0.9], [0.0, 1.1], [-0.8, 0.9], [-1.0, 0.0]];
            let below = [[-0.8, -0.4], [0.0, -0.5], [0.8, -0.4]];
            let points: Vec<String> = (places.iter().chain(&below))
                .map(|[x, y]| format!("[{}, {}, \"curve\"]", x * size, y * size))
                .collect();
            format!(r#"{{"z": {z}, "points": [{}]}}"#, points.join(","))
        };
        let tip = |z: f64| format!(r#"{{"z": {z}, "points": [[0, 0, "curve"]]}}"#);
        let sections = [
            tip(-2.0),
            egg(-1.2, 0.8),
            egg(0.0, 1.0),
            egg(1.2, 0.8),
            tip(2.0),
        ];
        let body = loft(&format!("[{}]", sections.join(","))).unwrap();
        for tip in [-2.0, 2.0] {
            // Around the tip, 0.05 from it, no side is much steeper than the others.
            let turn = |i: u32| {
                let way = DVec2::from_angle(f64::from(i) * 0.1) * 0.05;
                let from = way.extend(tip * 0.5);
                let (normal, p) = leaving(&body, from, Vec3::Z * f64::signum(tip));
                let far = p.distance(Vec3::Z * tip);
                angle(normal, Vec3::Z * tip) / far
            };
            let turns: Vec<f64> = (0..63).map(turn).collect();
            let most = turns.iter().copied().fold(0.0, f64::max);
            assert!(most < 4.0, "{tip}: {most}");
            // Nor does it jump from one to the next.
            for (i, w) in turns.windows(2).enumerate() {
                assert!((w[0] - w[1]).abs() < 0.3, "{tip} {i}: {w:?}");
            }
        }
    }

    /// Smallest radius of the cross-section at a height, between directions 0.02 apart.
    fn sharpest(body: &Loft, z: f64) -> f64 {
        let at = |i: u32| {
            let way = DVec2::from_angle(f64::from(i) * 0.02).extend(0.0);
            leaving(body, Vec3::Z * z, way)
        };
        let radius = |i: u32| {
            let ((n, p), (m, q)) = (at(i), at(i + 1));
            p.distance(q) / angle(n, m)
        };
        (0..315).map(radius).fold(f64::INFINITY, f64::min)
    }

    /// An ellipse through points at some places of it, in turns.
    fn ellipse(z: f64, half: [f64; 2], turned: f64, places: &[f64]) -> String {
        let points: Vec<String> = (places.iter())
            .map(|at| DVec2::from_angle(at * TAU) * DVec2::from(half))
            .map(|p| DVec2::from_angle(turned).rotate(p))
            .map(|p| format!("[{}, {}, \"curve\"]", p.x, p.y))
            .collect();
        format!(r#"{{"z": {z}, "points": [{}]}}"#, points.join(","))
    }

    #[test]
    fn points_of_smooth_outlines_need_not_match() {
        let even: Vec<f64> = (0..8).map(|i| f64::from(i) / 8.0).collect();
        let uneven = [0.0, 0.07, 0.2, 0.35, 0.5, 0.64, 0.8, 0.9];
        let body = |places: &[f64]| {
            loft(&format!(
                "[{},{},{}]",
                ellipse(0.0, [2.0, 1.0], 0.0, &even),
                ellipse(1.0, [2.0, 1.0], 0.0, places),
                ellipse(2.0, [2.0, 1.0], 0.0, &even)
            ))
            .unwrap()
        };
        // The same tube, without bumps between the sections.
        for z in [0.3, 0.5, 1.4] {
            let radii = [&even[..], &uneven].map(|places| sharpest(&body(places), z));
            // That of the ellipse is 0.5, the curve through 8 points of it a little less.
            assert!(radii[0] > 0.4 && radii[1] > 0.4, "{z}: {radii:?}");
        }
        // Through the given points all the same.
        for at in uneven {
            let p = DVec2::from_angle(at * TAU) * DVec2::new(2.0, 1.0);
            assert!(body(&uneven).distance(p.extend(1.0)).abs() < 2e-3);
        }
    }

    #[test]
    fn smooth_outlines_keep_their_twist() {
        let even: Vec<f64> = (0..8).map(|i| f64::from(i) / 8.0).collect();
        let quarter = TAU / 4.0;
        let bar = loft(&format!(
            "[{},{}]",
            ellipse(0.0, [2.0, 1.5], 0.0, &even),
            ellipse(1.0, [2.0, 1.5], quarter, &even)
        ))
        .unwrap();
        // Lines join the points of the same number: halfway, they are closer to the middle.
        let p = (DVec2::new(2.0, 0.0) + DVec2::new(0.0, 2.0)) * 0.5;
        assert!(bar.distance(p.extend(0.5)).abs() < 0.01);
    }

    #[test]
    fn round_ends_find_their_tip_and_sharp_ones_are_told() {
        // A bar that goes up, and is as high as wide.
        let at = |z: f64, y: f64| {
            let places: Vec<String> = (0..8)
                .map(|i| DVec2::from_angle(f64::from(i) * FRAC_PI_4) + DVec2::Y * y)
                .map(|p| format!("[{}, {}, \"curve\"]", p.x, p.y))
                .collect();
            format!(r#"{{"z": {z}, "points": [{}]}}"#, places.join(","))
        };
        let round = r#"{"z": 4, "round": true}"#;
        let body = |end: &str| loft(&format!("[{},{},{end}]", at(0.0, 0.0), at(3.0, 0.6)));
        let good = body(round).unwrap();
        assert!(good.distance(Vec3::new(0.0, 0.8, 4.0)).abs() < 1e-6);
        assert!(good.folds(&|_, _| true).is_empty());
        let bad = body(r#"{"z": 4, "points": [[0, 1.45, "curve"]]}"#).unwrap();
        let told = bad.folds(&|_, _| true);
        assert!(
            told.len() == 1 && told[0].contains("last round end"),
            "{told:?}"
        );
        // Not where it cannot be seen.
        assert!(bad.folds(&|_, _| false).is_empty());

        let fault = |end: &str| body(end).err().unwrap_or_default();
        assert!(fault(r#"{"z": 4}"#).contains("2 has no `points`"));
        assert!(
            fault(r#"{"z": 4, "points": [[0, 0]], "round": true}"#).contains("without `points`")
        );
        let alone = loft(&format!("[{round},{{\"z\": 5, \"round\": true}}]"));
        assert!(alone.err().unwrap_or_default().contains("needs an outline"));
    }

    /// How far the top of a body is below the straight line between two places along Z.
    fn dent(body: &Loft, from: f64, to: f64) -> f64 {
        let top = |z: f64| leaving(body, Vec3::new(0.0, 0.0, z), Vec3::Y).1.y;
        let line: Vec<(f64, f64)> = (0..=40)
            .map(|i| from + (to - from) * f64::from(i) / 40.0)
            .map(|z| (z, top(z)))
            .collect();
        let mut most = 0.0f64;
        for (i, a) in line.iter().enumerate() {
            for (j, b) in line.iter().enumerate().skip(i + 2) {
                for p in &line[i + 1..j] {
                    let straight = a.1 + (b.1 - a.1) * (p.0 - a.0) / (b.0 - a.0);
                    most = most.max(straight - p.1);
                }
            }
        }
        most
    }

    #[test]
    fn round_ends_with_a_given_tip_make_no_hollow() {
        // The body of a mouse, in cm.
        let section = |z: f64, top: f64, side: f64, half: f64| {
            format!(
                r#"{{"z": {z}, "points": [[0, {top}, "curve"], [1.8, {side}, "curve"],
                [{half}, 1.2, "curve"], [2, -1.2, "curve"], [0, -1.5, "curve"],
                [-2, -1.2, "curve"], [-{half}, 1.2, "curve"], [-1.8, {side}, "curve"]]}}"#
            )
        };
        let body = |ends: [&str; 2]| {
            let middle = [
                section(-4.0, 3.0, 2.65, 2.9),
                section(-2.0, 3.7, 3.4, 3.15),
                section(0.0, 3.6, 3.3, 3.0),
                section(2.0, 2.9, 2.6, 3.05),
                section(4.0, 2.0, 1.8, 2.9),
            ];
            let text = format!(
                r#"[{{"z": -5.8, {}}}, {}, {{"z": 5.8, {}}}]"#,
                ends[0],
                middle.join(","),
                ends[1]
            );
            loft(&text).expect("loft")
        };
        let given = body([
            r#""points": [[0, 1.1, "curve"]]"#,
            r#""points": [[0, 0.7, "curve"]]"#,
        ]);
        // It was 0.14 before.
        let dents = [dent(&given, -5.7, -2.0), dent(&given, 2.0, 5.7)];
        assert!(dents.iter().all(|dent| *dent < 0.05), "{dents:?}");
        // A number makes the ends blunter or more pointed.
        let wide = |round: &str| {
            let body = body([round, round]);
            leaving(&body, Vec3::new(0.0, 1.2, -5.2), Vec3::X).1.x
        };
        let [pointed, plain, blunt] =
            [r#""round": 0.7"#, r#""round": true"#, r#""round": 1.5"#].map(wide);
        assert!(
            pointed < plain - 0.05 && plain < blunt - 0.1,
            "{pointed} {plain} {blunt}"
        );
        assert!(
            loft(r#"[{"z": 0, "round": 3}, {"z": 1, "points": [[0, 0], [1, 0], [0, 1]]}]"#)
                .expect_err("too blunt")
                .contains("blunter")
        );
    }

    #[test]
    fn sections_are_drawn_through_a_few_places() {
        // The body of a mouse, in cm.
        let given = [
            (-4.0, 3.0, None, 2.9),
            (-2.0, 3.7, Some(3.4), 3.15),
            (0.0, 3.6, Some(3.3), 3.0),
            (2.0, 2.9, Some(2.6), 3.05),
            (4.0, 2.0, None, 2.9),
        ];
        let sections: Vec<String> = given
            .iter()
            .map(|(z, top, side, half)| {
                let side = side.map_or(String::new(), |side| format!("[1.8, {side}],"));
                format!(r#"{{"z": {z}, "through": [[0, {top}], {side} [{half}, 1.2]]}}"#)
            })
            .collect();
        let text = format!(
            r#"[{{"z": -5.8, "round": true}}, {}, {{"z": 5.8, "round": true}}]"#,
            sections.join(",")
        );
        let body = loft(&text).expect("loft");
        for (z, top, side, half) in given {
            let up = |x: f64| leaving(&body, Vec3::new(x, 1.2, z), Vec3::Y).1.y;
            assert!((up(0.0) - top).abs() < 2e-3, "{z}: {}", up(0.0));
            if let Some(side) = side {
                assert!((up(1.8) - side).abs() < 2e-3, "{z}: {}", up(1.8));
                assert!((up(-1.8) - side).abs() < 2e-3, "{z}: {}", up(-1.8));
            }
            let wide = leaving(&body, Vec3::new(0.0, 1.2, z), Vec3::X).1.x;
            assert!((wide - half).abs() < 2e-3, "{z}: {wide}");
        }
        assert!(body.folds(&|p, _| p.y > 0.0).is_empty());
        assert!(dent(&body, -5.7, 5.7) < 0.01, "{}", dent(&body, -5.7, 5.7));

        let fault = |text: &str| loft(text).expect_err("a fault");
        let oval = r#"{"z": 0, "through": [[0, 2], [2, 0]]}"#;
        let other = fault(&format!("[{oval}, {}]", circle(1.0, 2.0)));
        assert!(other.contains("use one of them for all"), "{other}");
        let round = r#"{"z": 1, "through": [[0, 2], [2, 0]], "round": true}"#;
        assert!(fault(&format!("[{oval}, {round}]")).contains("without `points` and `round`"));
        let none = r#"{"z": 1, "round": true, "widest": 1}"#;
        assert!(fault(&format!("[{oval}, {none}]")).contains("goes with `through`"));
    }

    #[test]
    fn sections_of_a_ball_make_a_ball() {
        let tip = |z: f64| format!(r#"{{"z": {z}, "points": [[0, 0, "curve"]]}}"#);
        let middle = [-0.7, 0.0, 0.7].map(|z: f64| circle(z, (1.0 - z * z).sqrt()));
        let ball = loft(&format!(
            "[{},{},{}]",
            tip(-1.0),
            middle.join(","),
            tip(1.0)
        ))
        .unwrap();
        for i in 0..500 {
            let (turn, z) = (f64::from(i) * 2.4, f64::from(i) / 249.5 - 1.0);
            let p = (DVec2::from_angle(turn) * (1.0 - z * z).sqrt()).extend(z);
            for away in [0.5, 1.0, 1.5] {
                let distance = ball.distance(p * away);
                assert!(
                    (distance - (away - 1.0)).abs() < 0.006,
                    "{p} {away} {distance}"
                );
            }
        }
        // No facets: the way out turns evenly along the surface.
        let way = |i: i32| {
            let (p, h) = (DVec2::from_angle(f64::from(i) * 0.004).extend(0.3), 1e-5);
            let slope = |axis: Vec3| ball.distance(p + axis * h) - ball.distance(p - axis * h);
            Vec3::new(slope(Vec3::X), slope(Vec3::Y), slope(Vec3::Z)) / (2.0 * h)
        };
        for i in 0..400 {
            let turn = way(i).angle_between(way(i + 1));
            assert!((0.002..0.006).contains(&turn), "{i} {turn}");
        }
        // No steps, also away from the surface.
        for away in [0.6, 0.8, 1.3] {
            let at = |i: i32| DVec2::from_angle(f64::from(i) * 2e-5).extend(0.3) * away;
            let distances: Vec<f64> = (0..40_000).map(|i| ball.distance(at(i))).collect();
            for (i, d) in distances.windows(3).enumerate() {
                let step = d[2] - 2.0 * d[1] + d[0];
                assert!(step.abs() < 2e-7, "{away} {i} {step}");
            }
        }
        // Round at the ends, not a point.
        assert!(ball.distance(Vec3::new(0.1, 0.0, 0.99)) < 0.0);
    }

    #[test]
    fn equal_sections_make_an_extrusion_with_exact_ends() {
        let square =
            |z: f64| format!(r#"{{"z": {z}, "points": [[-1,-1],[1,-1,0.2],[1,1],[-1,1,0.2]]}}"#);
        let block = loft(&format!(
            "[{},{},{}]",
            square(-0.5),
            square(0.0),
            square(2.0)
        ))
        .unwrap();
        let check = |p: [f64; 3], expected: f64| {
            let distance = block.distance(Vec3::from(p));
            assert!((distance - expected).abs() < 1e-5, "{p:?} {distance}");
        };
        check([0.0, 0.0, 1.0], -1.0);
        check([1.5, 0.0, 1.0], 0.5);
        check([0.3, 0.2, 2.25], 0.25);
        check([0.3, 0.2, 1.9], -0.1);
        check([0.3, 0.2, -0.75], 0.25);
        check([1.0, 1.0, 1.0], 0.0);
        check([1.0, -1.0, 1.0], 0.2 * (2f64.sqrt() - 1.0));
        assert_eq!(
            block.bounds(),
            (Vec3::new(-1.0, -1.0, -0.5), Vec3::new(1.0, 1.0, 2.0))
        );
        let turned = block.mirrored(Vec3::new(1.0, 1.0, -1.0));
        assert!((turned.distance(Vec3::new(0.0, 0.0, -2.25)) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn two_sections_are_joined_by_straight_lines() {
        // A square that turns into a smaller one, 45 degrees on.
        let hopper = loft(
            r#"[{"z": 0, "points": [[1,0],[0,1],[-1,0],[0,-1]]},
                {"z": 1, "points": [[0.5,0.5],[-0.5,0.5],[-0.5,-0.5],[0.5,-0.5]]}]"#,
        )
        .unwrap();
        for i in 0..=20 {
            let t = f64::from(i) / 20.0;
            let from = Vec3::new(1.0, 0.0, 0.0).lerp(Vec3::new(0.0, 1.0, 0.0), 0.3);
            let to = Vec3::new(0.5, 0.5, 1.0).lerp(Vec3::new(-0.5, 0.5, 1.0), 0.3);
            assert!(hopper.distance(from.lerp(to, t)).abs() < 2e-4);
        }
    }

    #[test]
    fn equal_sections_are_straight_and_round_corners_become_a_circle() {
        let s = |z: f64, a: f64, r: f64| {
            format!(
                r#"{{"z": {z}, "points": [[{a},{a},{r}],[-{a},{a},{r}],[-{a},-{a},{r}],[{a},-{a},{r}]]}}"#
            )
        };
        let all = [
            s(0.0, 3.0, 0.6),
            s(5.0, 3.0, 0.6),
            s(7.0, 1.2, 1.2),
            s(9.0, 1.2, 1.2),
        ];
        let bottle = loft(&format!("[{}]", all.join(","))).unwrap();
        for i in 0..=20 {
            let z = f64::from(i) * 0.05;
            let at = |x: f64, y: f64, z: f64| bottle.distance(Vec3::new(x, y, z)).abs();
            assert!(at(3.0, 0.0, z * 5.0) < 1e-9);
            let neck = DVec2::from_angle(z * 6.0) * 1.2;
            assert!(at(neck.x, neck.y, 7.0 + z * 2.0) < 1e-3);
        }
        // Never beyond the straight pieces, and smooth where they start.
        assert!(bottle.bounds().1.x < 3.0 + 1e-9);
        assert!(bottle.distance(Vec3::new(3.0, 0.0, 5.05)) < 0.002);
    }

    #[test]
    fn faults_are_explained() {
        let fault = |sections: &str| match loft(sections) {
            Ok(_) => panic!("must fail"),
            Err(message) => message,
        };
        let square = r#"[[1,1],[-1,1],[-1,-1],[1,-1]]"#;
        let s = |z: f64, points: &str| format!(r#"{{"z": {z}, "points": {points}}}"#);
        let two = |a: &str, b: &str| fault(&format!("[{},{}]", s(0.0, a), s(1.0, b)));
        assert!(two(square, "[[1,1],[-1,1],[-1,-1]]").contains("0 has 4 points and 1 has 3"));
        assert!(two(square, "[[1,1],[1,-1],[-1,-1],[-1,1]]").contains("other way"));
        let curved = square.replace("[1,1]", "[1,1,\"curve\"]");
        assert!(two(square, &curved).contains("point 0 is a corner"));
        assert!(two(square, "[[1,1],[-1,1],[1,-1],[-1,-1]]").contains("`sections` 1"));
        assert!(two("[[0,0]]", "[[0,0]]").contains("outline"));
        assert!(fault(&format!("[{}]", s(0.0, square))).contains("at least 2"));
        let back = format!("[{},{}]", s(1.0, square), s(0.5, square));
        assert!(fault(&back).contains("1 is at 0.5, after 1"));
        let half = "[[-1,-1],[1,-1],[1,1],[-1,1]]";
        assert!(
            two(square, half).contains("shrinks to nothing"),
            "{}",
            two(square, half)
        );
    }
}
