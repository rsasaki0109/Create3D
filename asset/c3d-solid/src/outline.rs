//! Outlines of extruded and revolved shapes as written in recipes: corners, rounded corners,
//! and points that a smooth curve passes through.

use std::f64::consts::FRAC_PI_2;

use c3d_core::math::DVec2;
use serde::Deserialize;

use crate::ease::ease;
use crate::polygon::Polygon;

/// Largest turn from one side to the next along a curve, in radians.
const TURN: f64 = 0.01;
const MOST_STEPS: usize = 128;
const GROUP: usize = 16;

/// `[x, y]`, `[x, y, radius]` or `[x, y, "curve"]`.
#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(
    untagged,
    expecting = "expected [x, y], [x, y, radius] or [x, y, \"curve\"]"
)]
pub(crate) enum OutlinePoint {
    Corner([f64; 2]),
    Rounded(f64, f64, f64),
    Curve(f64, f64, Curve),
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Curve {
    Curve,
}

impl OutlinePoint {
    pub(crate) fn place(self) -> DVec2 {
        match self {
            Self::Corner([x, y]) | Self::Rounded(x, y, _) | Self::Curve(x, y, _) => {
                DVec2::new(x, y)
            }
        }
    }

    pub(crate) fn curve(at: DVec2) -> Self {
        Self::Curve(at.x, at.y, Curve::Curve)
    }

    pub(crate) fn is_curve(self) -> bool {
        matches!(self, Self::Curve(..))
    }
}

/// A point of the finished outline, and the given point before it.
type Traced = (DVec2, usize);

/// Turn the given points into a polygon. The error says what is wrong and where.
pub(crate) fn trace(given: &[OutlinePoint], revolved: bool) -> Result<Polygon, String> {
    trace_eased(given, revolved, None).map(|(outline, _)| outline)
}

/// Like [`trace`], with curves that bend with a radius of at least `bend`. Tells as well which
/// points had to move how far for that.
pub(crate) fn trace_eased(
    given: &[OutlinePoint],
    revolved: bool,
    bend: Option<f64>,
) -> Result<(Polygon, Vec<(usize, f64)>), String> {
    if revolved && given.iter().any(|p| p.place().x < 0.0) {
        return Err("revolve points are [radius, y]; radius must not be negative".into());
    }
    // Leave out repeated points, but remember the numbers of the others.
    let mut points: Vec<(OutlinePoint, usize)> = Vec::with_capacity(given.len());
    for (index, point) in given.iter().enumerate() {
        if points
            .last()
            .is_none_or(|(last, _)| last.place() != point.place())
        {
            points.push((*point, index));
        }
    }
    if points.len() > 1 && points[0].0.place() == points[points.len() - 1].0.place() {
        points.pop();
    }
    if points.len() < 3 {
        return Err("`points` must outline an area with at least 3 distinct points".into());
    }

    let moved = match bend {
        Some(bend) => ease(&mut points, revolved, bend)?,
        None => Vec::new(),
    };
    let outline = match sides(&mut points, revolved) {
        None => closed_curve(&points),
        Some(sides) => round_corners(&points, sides, revolved)?,
    };
    if let Some((p, _)) = outline
        .iter()
        .find(|(p, _)| revolved && p.x < -1e-9 * extent(&outline))
    {
        return Err(format!(
            "the curve passes beyond the axis near [{:.5}, {:.5}]; add a point there",
            p.x, p.y
        ));
    }
    if let Some((a, b, p)) = crossing(&outline) {
        let next = |i: usize| (i + 1) % given.len();
        return Err(format!(
            "the outline crosses itself near [{:.5}, {:.5}]: the side from `points` {a} to {} \
             and the one from {b} to {}",
            p.x,
            p.y,
            next(a),
            next(b)
        ));
    }
    let place = |(p, _): &Traced| {
        if revolved {
            p.max(DVec2::new(0.0, p.y))
        } else {
            *p
        }
    };
    let outline: Vec<DVec2> = outline.iter().map(place).collect();
    let area: f64 = (0..outline.len())
        .map(|i| outline[i].perp_dot(outline[(i + 1) % outline.len()]))
        .sum();
    if area == 0.0 {
        return Err("`points` must outline an area with at least 3 distinct points".into());
    }
    Ok((Polygon::new(outline), moved))
}

/// The sides from corner to corner, after turning `points` to start with one. None if there
/// are only curves.
fn sides(points: &mut [(OutlinePoint, usize)], revolved: bool) -> Option<Vec<Vec<Traced>>> {
    let ends_side = |p: OutlinePoint| !p.is_curve() || (revolved && p.place().x == 0.0);
    let first = points.iter().position(|(p, _)| ends_side(*p))?;
    points.rotate_left(first);
    let mut sides = Vec::new();
    let mut start = 0;
    for end in 1..=points.len() {
        let last = points[end % points.len()];
        if ends_side(last.0) {
            let mut run = points[start..end].to_vec();
            run.push(last);
            sides.push(side(&run));
            start = end;
        }
    }
    Some(sides)
}

/// Like [`trace`], but cut into two pieces for each given point: the arc that rounds it, and
/// the way to the next one. Each piece ends where the next one starts. Those without a
/// length are there too, so that outlines of the same kind have pieces that belong together.
pub(crate) fn pieces(given: &[OutlinePoint]) -> Result<Vec<Vec<DVec2>>, String> {
    let mut points: Vec<_> = given.iter().copied().zip(0..).collect();
    let mut found: Vec<Vec<DVec2>> = vec![Vec::new(); given.len() * 2];
    let whole = match sides(&mut points, false) {
        None => vec![[Vec::new(), closed_curve(&points)]],
        Some(sides) => match arcs_and_sides(&points, sides.clone(), false) {
            Ok(whole) => whole,
            // Say what is wrong.
            Err(_) => {
                return Err(round_corners(&points, sides, false)
                    .err()
                    .unwrap_or_default())
            }
        },
    };
    let mut outline = Vec::new();
    for [arc, side] in whole {
        if let (Some((_, i)), Some((end, _))) = (arc.first(), arc.last()) {
            found[i * 2].extend(arc.iter().map(|(p, _)| *p));
            found[i * 2 + 1].push(*end);
        }
        for (p, i) in &side {
            found[i * 2 + 1].push(*p);
        }
        outline.extend(arc);
        outline.extend(side);
    }
    if let Some((a, b, p)) = crossing(&outline) {
        return Err(format!(
            "the outline crosses itself near [{:.5}, {:.5}]: the sides after `points` {a} and {b}",
            p.x, p.y
        ));
    }
    // Close the gaps, from the last piece to the first.
    let mut next = found.iter().find_map(|piece| piece.first().copied());
    for piece in found.iter_mut().rev() {
        piece.extend(next);
        next = piece.first().copied();
    }
    Ok(found)
}

/// Twice the area, above 0 if the points go around counterclockwise.
pub(crate) fn turning(points: impl Iterator<Item = DVec2> + Clone) -> f64 {
    let after = points.clone().cycle().skip(1);
    points.zip(after).map(|(a, b)| a.perp_dot(b)).sum()
}

fn extent(outline: &[Traced]) -> f64 {
    outline
        .iter()
        .map(|(p, _)| p.abs().max_element())
        .fold(0.0, f64::max)
}

/// The outline from one corner to the next, both included.
fn side(run: &[(OutlinePoint, usize)]) -> Vec<Traced> {
    // Curves end at a corner in any direction, but cross the axis at a right angle.
    let level = |(p, _): &(OutlinePoint, usize)| p.is_curve();
    if run.len() == 2 && !level(&run[0]) && !level(&run[1]) {
        return run.iter().map(|(p, i)| (p.place(), *i)).collect();
    }
    let flat = |p: &(OutlinePoint, usize)| p.0.place().x == 0.0;
    if run.len() == 2 && flat(&run[0]) && flat(&run[1]) {
        // Along the axis.
        return run.iter().map(|(p, i)| (p.place(), *i)).collect();
    }
    let places: Vec<DVec2> = run.iter().map(|(p, _)| p.place()).collect();
    let line = curve(&places, level(&run[0]), level(&run[run.len() - 1]));
    line.into_iter().map(|(p, i)| (p, run[i].1)).collect()
}

fn closed_curve(points: &[(OutlinePoint, usize)]) -> Vec<Traced> {
    // Go around a little farther at both ends; what happens there no longer matters.
    let count = points.len();
    let extra = 24;
    let places: Vec<DVec2> = (0..count + 2 * extra + 1)
        .map(|i| points[(i + count * extra - extra) % count].0.place())
        .collect();
    curve(&places, false, false)
        .into_iter()
        .filter(|(_, i)| (extra..extra + count).contains(i))
        .map(|(p, i)| (p, points[i - extra].1))
        .collect()
}

/// How a curve through points ends.
#[derive(Clone, Copy)]
pub(crate) enum End {
    /// The bend of the last piece does not change.
    Free,
    /// The curve goes on as its mirror image: no slope there.
    Even,
    /// The curve goes on turned by half a turn: no bend there.
    Odd,
    /// Like `Even`, with the last piece made of [`Cap::Even`].
    EvenCap,
    /// Like `Odd`, with the last piece made of [`Cap::Odd`].
    OddCap,
}

/// Piece of a curve that starts at the tip of something round. It follows a quarter of an
/// ellipse, which a cubic only comes close to, and differs from it as much as its end needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Cap {
    /// The way along the axis of the ellipse.
    Even,
    /// The way from the axis.
    Odd,
}

impl Cap {
    /// For a piece of length 1 that rises by `rise` and ends with a `slope`, the amounts of
    /// the quarter and of what is added to it.
    fn amounts(self, rise: f64, slope: f64) -> [f64; 2] {
        let slope = slope / FRAC_PI_2;
        match self {
            Self::Even => {
                let extra = (slope - rise) / (FRAC_PI_2 - FRAC_PI_2 * FRAC_PI_2 / 2.0);
                [rise - extra * (FRAC_PI_2 * FRAC_PI_2 / 2.0 - 1.0), extra]
            }
            Self::Odd => [rise - (FRAC_PI_2 - 1.0) * slope, slope],
        }
    }

    /// How far it has risen at `t` of the way from the tip.
    pub(crate) fn at(self, rise: f64, slope: f64, t: f64) -> f64 {
        let [quarter, extra] = self.amounts(rise, slope);
        let turn = t * FRAC_PI_2;
        match self {
            Self::Even => {
                let round = 2.0 * (turn * 0.5).sin().powi(2);
                quarter * round + extra * (turn * turn * 0.5 - round)
            }
            Self::Odd => quarter * turn.sin() + extra * (turn - turn.sin()),
        }
    }

    /// Like `at`, with `more * (t - t^3)` in it, which makes the tip blunter.
    pub(crate) fn at_more(self, rise: f64, slope: f64, more: f64, t: f64) -> f64 {
        self.at(rise, slope + 2.0 * more, t) + more * (t - t * t * t)
    }

    /// Slope at the tip.
    pub(crate) fn start(self, rise: f64, slope: f64, more: f64) -> f64 {
        match self {
            Self::Even => 0.0,
            Self::Odd => self.amounts(rise, slope + 2.0 * more)[0] * FRAC_PI_2 + more,
        }
    }

    /// Bend at the end, for a `rise` or a `slope` of 1 and the other 0.
    fn bends(self) -> [f64; 2] {
        [[1.0, 0.0], [0.0, 1.0]].map(|[rise, slope]| {
            let [quarter, extra] = self.amounts(rise, slope);
            let bend = match self {
                Self::Even => extra,
                Self::Odd => extra - quarter,
            };
            bend * FRAC_PI_2 * FRAC_PI_2
        })
    }
}

/// Slopes of the curve without jumps in curvature (cubic spline) through values that are
/// `steps` apart.
pub(crate) fn slopes(steps: &[f64], values: &[f64], start: End, end: End) -> Vec<f64> {
    slopes_to(steps, values, start, end, [0.0; 2])
}

/// Like `slopes`, for caps with some `more` at the start and the end, see [`Cap::at_more`].
pub(crate) fn slopes_to(
    steps: &[f64],
    values: &[f64],
    start: End,
    end: End,
    more: [f64; 2],
) -> Vec<f64> {
    let more = [(start, more[0]), (end, more[1])].map(|(end, more)| {
        if matches!(end, End::OddCap) {
            more
        } else {
            0.0
        }
    });
    // What that adds to the slope at the tip, and to half the bend at the other end.
    let tip = 1.0 - 2.0 * (FRAC_PI_2 - 1.0);
    let bend = Cap::Odd.bends()[1] - 3.0;
    let last = steps.len();
    let rise = |i: usize| (values[i + 1] - values[i]) / steps[i];
    let end_of = |end: End, rise: f64| match end {
        End::Even => (1.0, 0.0, 0.0),
        End::Odd => (2.0, 1.0, 3.0 * rise),
        End::EvenCap => (1.0, 0.0, 0.0),
        End::OddCap => (1.0, FRAC_PI_2 - 1.0, FRAC_PI_2 * rise),
        End::Free => (1.0, 1.0, 2.0 * rise),
    };
    // One equation for each point, linking it to its neighbors.
    let (mut upper, mut right) = (vec![0.0; last + 1], vec![0.0; last + 1]);
    for i in 0..=last {
        let (lower, middle, above, value) = if i == 0 {
            let (own, other, value) = end_of(start, rise(0));
            (0.0, own, other, value + more[0] * tip / steps[0])
        } else if i == last {
            let (own, other, value) = end_of(end, rise(last - 1));
            (other, own, 0.0, value - more[1] * tip / steps[last - 1])
        } else {
            let (h0, h1) = (steps[i - 1], steps[i]);
            // How the bends on both sides, times half the step, follow from the slope and the
            // rise. They have to be the same.
            let half = |is_end: bool, end: End| match end {
                End::EvenCap if is_end => Some(Cap::Even.bends().map(|bend| bend * 0.5)),
                End::OddCap if is_end => Some(Cap::Odd.bends().map(|bend| bend * 0.5)),
                _ => None,
            };
            let (lower, from, before) = match half(i == 1, start) {
                Some([rise, slope]) => (0.0, slope, -rise),
                None => (1.0, 2.0, 3.0),
            };
            let (above, to, after) = match half(i + 1 == last, end) {
                Some([rise, slope]) => (0.0, slope, -rise),
                None => (1.0, 2.0, 3.0),
            };
            let mut value = before * h1 * rise(i - 1) + after * h0 * rise(i);
            if i == 1 {
                value -= more[0] * bend * h1 / h0;
            }
            if i + 1 == last {
                value += more[1] * bend * h0 / h1;
            }
            (lower * h1, from * h1 + to * h0, above * h0, value)
        };
        let (above_before, right_before) = match i {
            0 => (0.0, 0.0),
            i => (upper[i - 1], right[i - 1]),
        };
        let pivot = middle - lower * above_before;
        // Only a single piece without any direction to follow has no unique answer.
        let pivot = if pivot.abs() < 1e-9 { 1.0 } else { pivot };
        upper[i] = above / pivot;
        right[i] = (value - lower * right_before) / pivot;
    }
    for i in (0..last).rev() {
        right[i] -= upper[i] * right[i + 1];
    }
    right
}

/// A curve through all points without jumps in curvature (cubic spline, centripetal).
/// `level` ends run parallel to x, as if the curve went on mirrored at the axis.
pub(crate) struct Spline<'a> {
    points: &'a [DVec2],
    steps: Vec<f64>,
    slopes: (Vec<f64>, Vec<f64>),
}

impl<'a> Spline<'a> {
    pub(crate) fn new(points: &'a [DVec2], level_start: bool, level_end: bool) -> Self {
        let steps: Vec<f64> = points
            .windows(2)
            .map(|w| w[0].distance(w[1]).sqrt())
            .collect();
        let solve = |value: &dyn Fn(DVec2) -> f64, mirrored: bool| -> Vec<f64> {
            let values: Vec<f64> = points.iter().map(|p| value(*p)).collect();
            let end = |level: bool| match (level, mirrored) {
                (true, true) => End::Even,
                (true, false) => End::Odd,
                (false, _) => End::Free,
            };
            slopes(&steps, &values, end(level_start), end(level_end))
        };
        Self {
            slopes: (solve(&|p| p.x, false), solve(&|p| p.y, true)),
            points,
            steps,
        }
    }

    /// Where piece `i` starts, and what to multiply with the powers of the way along it.
    fn piece(&self, i: usize) -> [DVec2; 4] {
        let (p, q, h) = (self.points[i], self.points[i + 1], self.steps[i]);
        let slope = |i: usize| DVec2::new(self.slopes.0[i], self.slopes.1[i]) * h;
        let (from, to) = (slope(i), slope(i + 1));
        [
            p,
            from,
            (q - p) * 3.0 - from * 2.0 - to,
            (p - q) * 2.0 + from + to,
        ]
    }

    pub(crate) fn at(&self, i: usize, t: f64) -> DVec2 {
        let [a, b, c, d] = self.piece(i);
        a + b * t + c * t * t + d * t * t * t
    }

    /// Curvature at a place on piece `i`, positive to the left, and the place.
    pub(crate) fn bend(&self, i: usize, t: f64) -> (f64, DVec2) {
        let [_, b, c, d] = self.piece(i);
        let speed = b + c * 2.0 * t + d * 3.0 * t * t;
        let change = c * 2.0 + d * 6.0 * t;
        let bend = speed.perp_dot(change) / speed.length().powi(3).max(1e-300);
        (bend, self.at(i, t))
    }
}

/// Places close together on a [`Spline`], with the number of the point before each. The last
/// point is numbered like the piece it ends.
fn curve(points: &[DVec2], level_start: bool, level_end: bool) -> Vec<(DVec2, usize)> {
    let last = points.len() - 1;
    let spline = Spline::new(points, level_start, level_end);
    let mut line = vec![(points[0], 0)];
    for i in 0..last {
        let at = |t: f64| spline.at(i, t);
        let rough: Vec<DVec2> = (0..=32).map(|k| at(f64::from(k) / 32.0)).collect();
        let turn: f64 = rough
            .windows(3)
            .map(|w| (w[1] - w[0]).angle_to(w[2] - w[1]).abs())
            .sum();
        let count = (turn / TURN).ceil().clamp(1.0, MOST_STEPS as f64) as usize;
        for k in 1..=count {
            let place = if k == count {
                points[i + 1]
            } else {
                at(k as f64 / count as f64)
            };
            line.push((place, if k == count && i + 1 < last { i + 1 } else { i }));
        }
    }
    line
}

/// Join sides to an outline, with an arc at each corner that has a radius. Side `i` starts
/// at corner `i`.
fn round_corners(
    points: &[(OutlinePoint, usize)],
    sides: Vec<Vec<Traced>>,
    revolved: bool,
) -> Result<Vec<Traced>, String> {
    corners(points, sides.clone(), revolved).map_err(|misfit| {
        let most = |at: &[usize]| largest(points, &sides, revolved, at);
        match misfit {
            Misfit::Negative(radius, index) => {
                format!("`points` {index} is rounded by {radius}; use a positive radius")
            }
            Misfit::Alone(radius, index) => format!(
                "a radius of {radius} does not fit at `points` {index}: its sides are too \
                 short. At most {} does",
                most(&[index])
            ),
            Misfit::Both(one, other) => format!(
                "the rounded corners at `points` {one} and {other} overlap; use smaller radii. \
                 With at most {} each they fit",
                most(&[one, other])
            ),
        }
    })
}

/// Share of a side, or of the whole outline, that is only rounding.
const TOUCHING: f64 = 1e-9;

fn corners(
    points: &[(OutlinePoint, usize)],
    sides: Vec<Vec<Traced>>,
    revolved: bool,
) -> Result<Vec<Traced>, Misfit> {
    let mut outline = Vec::new();
    for [mut arc, mut side] in arcs_and_sides(points, sides, revolved)? {
        outline.append(&mut arc);
        outline.append(&mut side);
    }
    let largest = outline.iter().map(|(p, _)| p.abs().max_element());
    let near = largest.fold(0.0, f64::max) * TOUCHING;
    outline.dedup_by(|(p, _), (q, _)| p.distance(*q) <= near);
    if outline.len() > 1 && outline[0].0.distance(outline[outline.len() - 1].0) <= near {
        outline.pop();
    }
    Ok(outline)
}

/// The arc at each corner, if it has any, and what is left of the side after it.
fn arcs_and_sides(
    points: &[(OutlinePoint, usize)],
    sides: Vec<Vec<Traced>>,
    revolved: bool,
) -> Result<Vec<[Vec<Traced>; 2]>, Misfit> {
    let count = sides.len();
    let mut arcs = vec![Vec::new(); count];
    // What each side loses at its start and end: segments, and a place on the next one.
    let mut cuts = vec![(None, None); count];
    let given = points
        .iter()
        .filter(|(p, _)| !p.is_curve() || (revolved && p.place().x == 0.0));
    for (after, (point, index)) in given.enumerate() {
        let OutlinePoint::Rounded(x, y, radius) = *point else {
            continue;
        };
        if radius == 0.0 {
            continue;
        }
        if radius < 0.0 {
            return Err(Misfit::Negative(radius, *index));
        }
        let before = (after + count - 1) % count;
        let back: Vec<DVec2> = sides[before].iter().rev().map(|(p, _)| *p).collect();
        let ahead: Vec<DVec2> = sides[after].iter().map(|(p, _)| *p).collect();
        if revolved && x == 0.0 {
            // The other half of the outline is its mirror image.
            let inward = back[1].x > 0.0;
            let (side, axis) = if inward {
                (&back, &ahead)
            } else {
                (&ahead, &back)
            };
            if side[1].x <= 0.0 || axis[1].x > 0.0 || side[1].y == y {
                // Flat across the axis: nothing to round.
                continue;
            }
            let mirrored: Vec<DVec2> = side.iter().map(|p| DVec2::new(-p.x, p.y)).collect();
            let Some(arc) = fillet(&mirrored, side, radius) else {
                return Err(Misfit::Alone(radius, *index));
            };
            let half = arc.points.len() / 2;
            let mut points = arc.points[half..].to_vec();
            if arc.points.len() % 2 == 0 {
                points.insert(0, (arc.points[half - 1] + arc.points[half]) * 0.5);
            }
            points[0].x = 0.0;
            // How much of the axis is left, up to the tip.
            let length = axis[1].y - y;
            let gone = ((points[0].y - y) / length).clamp(0.0, 1.0);
            if inward {
                points.reverse();
                cuts[before].1 = Some((side.len() - 2 - arc.ahead.0, 1.0 - arc.ahead.1, *index));
                cuts[after].0 = Some((0, gone, *index));
            } else {
                cuts[before].1 = Some((axis.len() - 2, 1.0 - gone, *index));
                cuts[after].0 = Some((arc.ahead.0, arc.ahead.1, *index));
            }
            arcs[after] = points.into_iter().map(|p| (p, *index)).collect();
            continue;
        }
        let Some(arc) = fillet(&back, &ahead, radius) else {
            if (back[1] - back[0])
                .normalize()
                .perp_dot((ahead[1] - ahead[0]).normalize())
                .abs()
                < 1e-6
            {
                // Straight on: nothing to round.
                continue;
            }
            return Err(Misfit::Alone(radius, *index));
        };
        cuts[before].1 = Some((back.len() - 2 - arc.back.0, 1.0 - arc.back.1, *index));
        cuts[after].0 = Some((arc.ahead.0, arc.ahead.1, *index));
        arcs[after] = arc.points.into_iter().map(|p| (p, *index)).collect();
    }
    let mut found = Vec::new();
    for (i, side) in sides.iter().enumerate() {
        let (start, end) = cuts[i];
        if let (Some(start), Some(end)) = (start, end) {
            // Two that meet in the middle fit, also when rounding has them overlap.
            let place = |cut: (usize, f64, usize)| cut.0 as f64 + cut.1;
            if place(start) > place(end) + TOUCHING {
                return Err(Misfit::Both(start.2, end.2));
            }
        }
        let first = start.map_or(0, |(segment, _, _)| segment + 1);
        let stop = end.map_or(side.len() - 1, |(segment, _, _)| segment + 1);
        // Arcs include the points where they touch the sides, and the next side its corner.
        let side = side[first..stop.max(first)].to_vec();
        found.push([std::mem::take(&mut arcs[i]), side]);
    }
    Ok(found)
}

/// Largest radius that fits at some corners at once, or less where they ask for less. The
/// other corners stay sharp.
fn largest(
    points: &[(OutlinePoint, usize)],
    sides: &[Vec<Traced>],
    revolved: bool,
    at: &[usize],
) -> f64 {
    let limited = |most: f64| -> Vec<_> {
        let points = points.iter().map(|(point, index)| match *point {
            OutlinePoint::Rounded(x, y, radius) => {
                let radius = if at.contains(index) {
                    radius.min(most)
                } else {
                    0.0
                };
                (OutlinePoint::Rounded(x, y, radius), *index)
            }
            other => (other, *index),
        });
        points.collect()
    };
    let radii = points.iter().map(|(point, index)| match point {
        OutlinePoint::Rounded(_, _, radius) if at.contains(index) => *radius,
        _ => 0.0,
    });
    let (mut low, mut high) = (0.0, radii.fold(0.0, f64::max));
    for _ in 0..30 {
        let middle = (low + high) * 0.5;
        if corners(&limited(middle), sides.to_vec(), revolved).is_ok() {
            low = middle;
        } else {
            high = middle;
        }
    }
    if at.len() == 1 {
        // Leave out what `fillet` lets sides reach beyond their ends.
        low /= 1.0 + 2.0 * TURN;
    }
    // Three digits, rounded down so that it does fit, but not from 0.49999999.
    let unit = 10f64.powf(low.max(1e-12).log10().floor() - 2.0);
    let rounded = |value: f64| -> f64 {
        let text = format!("{:.12}", (value / unit).floor() * unit);
        text.parse().unwrap_or(value)
    };
    let most = rounded(low * (1.0 + 1e-6));
    if corners(&limited(most), sides.to_vec(), revolved).is_ok() {
        most
    } else {
        rounded(low)
    }
}

/// A corner that cannot be rounded as asked for.
enum Misfit {
    Negative(f64, usize),
    Alone(f64, usize),
    Both(usize, usize),
}

/// A place on a side: segment counted from the corner, and part of it.
type Touch = (usize, f64);

struct Fillet {
    points: Vec<DVec2>,
    /// Where the arc touches each side.
    back: Touch,
    ahead: Touch,
}

/// The arc of a circle that touches two sides leading away from a corner.
fn fillet(back: &[DVec2], ahead: &[DVec2], radius: f64) -> Option<Fillet> {
    let (u, v) = (back[1] - back[0], ahead[1] - ahead[0]);
    // The side of `ahead` on which the center is.
    let turn = v.perp_dot(u).signum();
    let shifted = |a: DVec2, b: DVec2, side: f64| (b - a).normalize().perp() * side * radius;
    // Sides are curves made of short pieces. Reach a little beyond each to bridge the gaps
    // that shifting them apart leaves.
    let slack = |a: DVec2, b: DVec2| radius * TURN * 2.0 / a.distance(b);
    let mut best: Option<(Touch, Touch, DVec2)> = None;
    for (i, a) in back.windows(2).enumerate() {
        let from = a[0] + shifted(a[0], a[1], -turn);
        let along = a[1] - a[0];
        for (j, b) in ahead.windows(2).enumerate() {
            if best.as_ref().is_some_and(|(a, b, _)| i + j >= a.0 + b.0) {
                break;
            }
            let start = b[0] + shifted(b[0], b[1], turn);
            let across = b[1] - b[0];
            let det = along.perp_dot(across);
            if det == 0.0 {
                continue;
            }
            let t = (start - from).perp_dot(across) / det;
            let s = (start - from).perp_dot(along) / det;
            let fits = |t: f64, w: &[DVec2]| {
                let slack = slack(w[0], w[1]);
                (-slack..=1.0 + slack).contains(&t)
            };
            if fits(t, a) && fits(s, b) {
                let center = from + along * t;
                best = Some(((i, t.clamp(0.0, 1.0)), (j, s.clamp(0.0, 1.0)), center));
            }
        }
    }
    let (first, second, center) = best?;
    let touch = |side: &[DVec2], (i, t): Touch| side[i].lerp(side[i + 1], t);
    let (from, to) = (touch(back, first) - center, touch(ahead, second) - center);
    let angle = from.angle_to(to);
    let steps = (angle.abs() / (TURN * 4.0)).ceil().max(1.0) as usize;
    let mut points: Vec<DVec2> = (0..=steps)
        .map(|k| center + DVec2::from_angle(angle * k as f64 / steps as f64).rotate(from))
        .collect();
    points[steps] = center + to;
    Some(Fillet {
        points,
        back: first,
        ahead: second,
    })
}

/// Two sides of the outline that cross: the given points before them, and where.
fn crossing(outline: &[Traced]) -> Option<(usize, usize, DVec2)> {
    let count = outline.len();
    let at = |i: usize| outline[i % count].0;
    let around = |group: usize| {
        let start = (DVec2::INFINITY, DVec2::NEG_INFINITY);
        (group * GROUP..=(group * GROUP + GROUP).min(count))
            .fold(start, |(low, high), i| (low.min(at(i)), high.max(at(i))))
    };
    let boxes: Vec<_> = (0..count.div_ceil(GROUP)).map(around).collect();
    // Touching is fine, and so is what rounding makes of it.
    let slack = extent(outline).powi(2) * 1e-12;
    for (g, (low, high)) in boxes.iter().enumerate() {
        for (h, (other_low, other_high)) in boxes.iter().enumerate().skip(g) {
            if low.cmpgt(*other_high).any() || other_low.cmpgt(*high).any() {
                continue;
            }
            for i in g * GROUP..(g * GROUP + GROUP).min(count) {
                let (a, b) = (at(i), at(i + 1));
                for j in (h * GROUP).max(i + 2)..(h * GROUP + GROUP).min(count) {
                    let (c, d) = (at(j), at(j + 1));
                    let beside = |a: DVec2, b: DVec2, p: DVec2| (b - a).perp_dot(p - a);
                    let (c_side, d_side) = (beside(a, b, c), beside(a, b, d));
                    let (a_side, b_side) = (beside(c, d, a), beside(c, d, b));
                    let apart = |x: f64, y: f64| x.min(y) < -slack && x.max(y) > slack;
                    if apart(c_side, d_side) && apart(a_side, b_side) {
                        let p = c.lerp(d, c_side / (c_side - d_side));
                        return Some((outline[i].1, outline[j].1, p));
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outline(json: &str, revolved: bool) -> Result<Polygon, String> {
        let points: Vec<OutlinePoint> = serde_json::from_str(json).expect("valid points");
        trace(&points, revolved)
    }

    #[test]
    fn a_curve_through_points_of_a_circle_is_nearly_a_circle() {
        // Closed, through 8 points.
        let points: Vec<String> = (0..8)
            .map(|i| DVec2::from_angle(f64::from(i) * std::f64::consts::FRAC_PI_4))
            .map(|p| format!("[{}, {}, \"curve\"]", p.x, p.y))
            .collect();
        let circle = outline(&format!("[{}]", points.join(",")), false).unwrap();
        assert!(circle.points().len() > 300);
        // Half of it, from axis to axis.
        let half = outline(
            r#"[[0,-1,"curve"],[0.7071068,-0.7071068,"curve"],[1,0,"curve"],
                [0.7071068,0.7071068,"curve"],[0,1,"curve"]]"#,
            true,
        )
        .unwrap();
        for p in circle.points().iter().chain(half.points()) {
            assert!((p.length() - 1.0).abs() < 0.004, "{p} {}", p.length());
        }
        // Level at the axis: a dome, not a tip.
        assert!((half.points()[1].y + 1.0).abs() < 1e-4);
    }

    #[test]
    fn corners_are_rounded_by_the_given_radius() {
        let square = outline("[[0,0,0.2],[1,0],[1,1,0.5],[0,1,0.5]]", false).unwrap();
        assert!((square.distance(DVec2::new(0.2, 0.2), false) + 0.2).abs() < 1e-4);
        assert!((square.distance(DVec2::ZERO, false) - 0.2 * (2f64.sqrt() - 1.0)).abs() < 1e-4);
        assert!(square.distance(DVec2::new(1.0, 0.0), false).abs() < 1e-12);
        assert!((square.distance(DVec2::new(0.5, 0.5), false) + 0.5).abs() < 1e-4);

        // Where a curve meets a straight side.
        let bowl = r#"[[0,0],[0.5,0.02,"curve"],[1,0.5,"curve"],[1.2,1,0.05],[0,1]]"#;
        let bowl = outline(bowl, true).unwrap();
        let turns = bowl
            .points()
            .windows(3)
            .map(|w| (w[1] - w[0]).angle_to(w[2] - w[1]).abs());
        assert!(turns.fold(0.0, f64::max) < 0.1);
        assert!(bowl.points().iter().all(|p| p.y <= 1.0 + 1e-12));
    }

    #[test]
    fn tips_on_the_axis_are_rounded() {
        // Flat at the bottom, where a radius changes nothing. The sides are at 45 degrees.
        let same = |points: &str| {
            let cone = outline(points, true).unwrap();
            let tip = 1.0 - 0.2 * (2f64.sqrt() - 1.0);
            let top = cone.points().iter().map(|p| p.y).fold(0.0, f64::max);
            assert!((top - tip).abs() < 1e-4, "{top}");
            assert!(cone.distance(DVec2::new(0.0, tip), true).abs() < 1e-4);
            assert!((cone.distance(DVec2::new(0.0, 0.7), true) + 0.2).abs() < 0.02);
            assert!(cone.distance(DVec2::new(0.5, 0.5), true).abs() < 1e-9);
            assert!(cone.distance(DVec2::ZERO, true).abs() < 1e-9);
        };
        same("[[0,0,0.1],[1,0],[0,1,0.2]]");
        same("[[0,1,0.2],[1,0],[0,0,0.1]]");
        // A dent.
        let dent = outline("[[0,0],[1,0],[1,1],[0,0.5,0.1]]", true).unwrap();
        assert!(dent.distance(DVec2::new(0.0, 0.501), true) < 0.0);
        assert!(dent.distance(DVec2::new(0.0, 0.52), true) > 0.0);
    }

    #[test]
    fn full_rounds_fit_wherever_they_are() {
        for (x, y) in [(-0.075, 0.12), (0.0, 0.0), (0.1, -0.7), (3.3, 0.0061)] {
            for wide in [0.006, 0.005, 0.0042, 0.013] {
                let (r, right, top) = (wide / 2.0, x + wide, y + 0.03);
                let text = format!("[[{x},{y}],[{x},{top},{r}],[{right},{top},{r}],[{right},{y}]]");
                let round = outline(&text, false).unwrap_or_else(|err| panic!("{text}: {err}"));
                let from = |away: f64| round.distance(DVec2::new(x + r, top + away), false);
                assert!((from(0.001) - 0.001).abs() < 1e-5, "{text}");
                assert!((from(-r) + r).abs() < 1e-5, "{text}");
            }
        }
    }

    #[test]
    fn faults_are_located() {
        let bow = outline("[[0,0],[1,1],[1,0],[0,1]]", false).unwrap_err();
        assert!(bow.contains("[0.50000, 0.50000]"), "{bow}");
        assert!(bow.contains("0 to 1") && bow.contains("2 to 3"), "{bow}");
        let tight = outline("[[0,0,0.6],[1,0,0.6],[1,1],[0,1]]", false).unwrap_err();
        assert!(tight.contains("0 and 1 overlap"), "{tight}");
        assert!(tight.contains("at most 0.5 each"), "{tight}");
        let large = outline("[[0,0,2],[1,0],[1,1],[0,1]]", false).unwrap_err();
        assert!(large.contains("does not fit at `points` 0"), "{large}");
        assert!(large.contains("At most 1 does"), "{large}");
        let tip = outline("[[0,0],[0.1,0],[0,1,3]]", true).unwrap_err();
        assert!(tip.contains("does not fit at `points` 2"), "{tip}");
        // What is advised is close to the limit, and does fit.
        for (message, points, more) in [
            (&tight, "[[0,0,R],[1,0,R],[1,1],[0,1]]", 1.01),
            (&large, "[[0,0,R],[1,0],[1,1],[0,1]]", 1.03),
            (&tip, "[[0,0],[0.1,0],[0,1,R]]", 1.04),
        ] {
            let mut words = message.split_whitespace();
            let most = words.rfind(|word| word.parse::<f64>().is_ok());
            let most = most.and_then(|word| word.parse::<f64>().ok());
            let most = most.expect("a radius");
            let with = |radius: f64| {
                outline(
                    &points.replace('R', &radius.to_string()),
                    points.len() == 23,
                )
            };
            assert!(with(most).is_ok(), "{message}");
            assert!(with(most * more).is_err(), "{message}");
        }
        // Touching itself in a point or along a line is fine.
        assert!(outline("[[0,0],[1,0],[0.5,0.5],[1,1],[0,1],[0.5,0.5]]", false).is_ok());
    }
}
