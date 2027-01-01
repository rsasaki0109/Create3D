//! Round tubes along a curve.

use c3d_core::math::Length;

use crate::Vec3;

/// Segments per group, see `Polygon`.
const GROUP: usize = 8;
/// Largest turn from one segment to the next, in radians. Less cannot be seen.
const TURN: f64 = 0.02;
const MOST_STEPS: usize = 64;
/// Smallest turn, in radians, that a fold has to take away to be reported.
const FOLD: f64 = 0.2;

/// The space swept by a disc that moves along a curve, square to it.
#[derive(Debug, Clone)]
pub(crate) struct Tube {
    /// Points close together on the center line, and the radius there.
    line: Vec<(Vec3, f64)>,
    /// Direction of a curved line at each point. On straight pieces there are none.
    directions: Vec<Vec3>,
    /// Thickness of the wall, if it is hollow.
    wall: Option<f64>,
    flat_ends: bool,
    /// Keeps the value a lower bound of the distance where the radius changes.
    slope: f64,
    /// Box around each group of segments, and the largest radius in it.
    boxes: Vec<(Vec3, Vec3, f64)>,
    folds: Vec<Fold>,
}

/// Bend that is tighter than the tube is thick.
#[derive(Debug, Clone)]
struct Fold {
    /// On the center line, as written in the recipe.
    at: Vec3,
    /// Where the inside of the bend has a crease, if it has not grown together.
    crease: Option<Vec3>,
    radius: f64,
    /// Radius of the bend.
    bend: f64,
}

impl Tube {
    /// Takes at least two points, no two neighbors equal, and as many radii.
    pub(crate) fn new(
        points: &[Vec3],
        radii: &[f64],
        curved: bool,
        wall: Option<f64>,
        flat_ends: bool,
    ) -> Self {
        let curved = curved && points.len() > 2;
        let line = if curved {
            curve(points, radii, false)
        } else {
            points.iter().copied().zip(radii.iter().copied()).collect()
        };
        let mut tube = Self::along(line, curved, wall, flat_ends);
        if curved {
            tube.folds = tube.find_folds();
        }
        tube
    }

    fn along(line: Vec<(Vec3, f64)>, curved: bool, wall: Option<f64>, flat_ends: bool) -> Self {
        let ahead: Vec<Vec3> = line.windows(2).map(|w| (w[1].0 - w[0].0).unit()).collect();
        let last = ahead.len();
        let directions = (0..=last).map(|i| (ahead[i.max(1) - 1] + ahead[i.min(last - 1)]).unit());
        let directions = if curved {
            directions.collect()
        } else {
            Vec::new()
        };
        let steepest = line
            .windows(2)
            .map(|w| (w[1].1 - w[0].1).abs() / w[1].0.distance(w[0].0))
            .fold(0.0, f64::max);
        let boxes = (0..line.len() - 1)
            .step_by(GROUP)
            .map(|first| {
                let start = (Vec3::INFINITY, Vec3::NEG_INFINITY, 0.0f64);
                line[first..line.len().min(first + GROUP + 1)]
                    .iter()
                    .fold(start, |(low, high, most), (p, radius)| {
                        (low.min(*p), high.max(*p), most.max(*radius))
                    })
            })
            .collect();
        Self {
            line,
            directions,
            wall,
            flat_ends,
            // On the inside of a bend the radius changes faster than along the center line.
            slope: (1.0 + 4.0 * steepest * steepest).sqrt().recip(),
            boxes,
            folds: Vec::new(),
        }
    }

    /// Look for places where the inside of a bend folds by more than can be overlooked.
    fn find_folds(&self) -> Vec<Fold> {
        let bends: Vec<(f64, f64)> = self
            .line
            .windows(3)
            .map(|w| {
                let (a, b) = (w[1].0 - w[0].0, w[2].0 - w[1].0);
                let turn = a.angle_between(b);
                (turn, (a.size() + b.size()) * 0.5 / turn.max(1e-12))
            })
            .collect();
        let radius = |i: usize| self.line[i + 1].1;
        let mut folds = Vec::new();
        let mut i = 0;
        while i < bends.len() {
            let start = i;
            while i < bends.len() && bends[i].1 < radius(i) {
                i += 1;
            }
            let turn: f64 = bends[start..i].iter().map(|(turn, _)| turn).sum();
            if turn > FOLD {
                let room = |i: &usize| bends[*i].1 / radius(*i);
                let tightest = (start..i).min_by(|a, b| room(a).total_cmp(&room(b)));
                let k = tightest.unwrap_or(start);
                let [before, here, after] = [k, k + 1, k + 2].map(|i| self.line[i].0);
                let inward = (after - here).unit() - (here - before).unit();
                let inward = inward.unit_or(Vec3::ZERO);
                let steps = (1..=80).map(|s| here + inward * (radius(k) * f64::from(s) * 0.05));
                folds.push(Fold {
                    at: here,
                    crease: steps.into_iter().find(|p| self.distance(*p) >= 0.0),
                    radius: radius(k),
                    bend: bends[k].1,
                });
            }
            i = i.max(start + 1);
        }
        folds
    }

    /// Folds that can be seen, in words.
    pub(crate) fn folds(&self, visible: &dyn Fn(Vec3, f64) -> bool) -> Vec<String> {
        let seen = |fold: &&Fold| fold.crease.is_none_or(|p| visible(p, fold.radius * 0.1));
        let folds = self.folds.iter().filter(seen);
        folds
            .map(|fold| {
                let [x, y, z] = fold.at.to_array();
                format!(
                    "a tube folds into itself on the inside of the bend at [{x:.4}, {y:.4}, \
                     {z:.4}] of its `points`: its radius is {:.5} m there, but that of the bend \
                     only {:.5} m. Make the tube thinner or the bend wider, with points \
                     farther apart.",
                    fold.radius, fold.bend
                )
            })
            .collect()
    }

    /// The same tube with every point moved, by something that keeps lengths.
    pub(crate) fn map(&self, change: impl Fn(Vec3) -> Vec3) -> Self {
        let line = self.line.iter().map(|(p, radius)| (change(*p), *radius));
        let curved = !self.directions.is_empty();
        let mut tube = Self::along(line.collect(), curved, self.wall, self.flat_ends);
        tube.folds = self.folds.clone();
        for fold in &mut tube.folds {
            fold.crease = fold.crease.map(&change);
        }
        tube
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let start = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        self.line.iter().fold(start, |(low, high), (p, radius)| {
            let around = Vec3::splat(*radius);
            (low.min(*p - around), high.max(*p + around))
        })
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        let thinnest = self.line.iter().map(|(_, r)| r * 2.0);
        thinnest.fold(self.wall.unwrap_or(f64::INFINITY), f64::min)
    }

    /// Lower bound on the distance to the surface; negative inside.
    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let bound = |(low, high, most): &(Vec3, Vec3, f64)| p.gap(p.clamp(*low, *high)) - most;
        let (mut first, mut closest) = (0, f64::INFINITY);
        for (group, around) in self.boxes.iter().enumerate() {
            let bound = bound(around);
            if bound < closest {
                (closest, first) = (bound, group);
            }
        }
        let mut best = f64::INFINITY;
        self.visit(first, p, &mut best);
        for (group, around) in self.boxes.iter().enumerate() {
            if group != first && bound(around) < best {
                self.visit(group, p, &mut best);
            }
        }
        self.finish(p, best)
    }

    /// Distance to the full tube, looking only at the places in a group where the center
    /// line is closest to `p`: on a segment, or at a corner that both segments lead away from.
    fn visit(&self, group: usize, p: Vec3, best: &mut f64) {
        if !self.directions.is_empty() {
            return self.visit_curve(group, p, best);
        }
        let along = |index: usize| {
            let ((a, _), (b, _)) = (self.line[index], self.line[index + 1]);
            (p - a).dot(b - a) / (b - a).length_squared()
        };
        let start = group * GROUP;
        let mut before = start.checked_sub(1).map(along);
        for index in start..(start + GROUP).min(self.line.len() - 1) {
            let t = along(index);
            let ((a, ra), (b, rb)) = (self.line[index], self.line[index + 1]);
            // Rounding must not leave a gap at the ends, where a place would be on no segment.
            if (-1e-9..=1.0 + 1e-9).contains(&t) {
                let t = t.clamp(0.0, 1.0);
                *best = best.min(p.gap(a.lerp(b, t)) - (ra + (rb - ra) * t));
            } else if t < 0.0 && before.is_some_and(|before| before > 1.0) {
                *best = best.min(p.gap(a) - ra);
            }
            before = Some(t);
        }
    }

    /// The same on a curve. The disc through `p` turns evenly from one point to the next, so that
    /// its radius changes without jumps also where the pieces meet.
    fn visit_curve(&self, group: usize, p: Vec3, best: &mut f64) {
        let ahead = |i: usize| (p - self.line[i].0).dot(self.directions[i]);
        let start = group * GROUP;
        let mut from = ahead(start);
        for i in start..(start + GROUP).min(self.line.len() - 1) {
            let to = ahead(i + 1);
            if from * to <= 0.0 {
                let ((a, ra), (b, rb)) = (self.line[i], self.line[i + 1]);
                // Where `p` is beside the line: 0 of a parabola with these ends.
                let bow = (b - a).dot(self.directions[i + 1] - self.directions[i]);
                let middle = to - from + bow;
                let root = (middle * middle + 4.0 * bow * from).max(0.0).sqrt();
                let sum = -0.5 * (middle + root.copysign(middle));
                let t = match (from / sum, -sum / bow) {
                    (t, _) if (0.0..=1.0).contains(&t) => t,
                    (_, t) if (0.0..=1.0).contains(&t) => t,
                    // By rounding, next to an end.
                    _ => from / (from - to),
                };
                *best = best.min(p.gap(a.lerp(b, t)) - (ra + (rb - ra) * t));
            }
            from = to;
        }
    }

    /// Take the ends and the wall into account.
    fn finish(&self, p: Vec3, full: f64) -> f64 {
        let last = self.line.len() - 1;
        let ends = [(0, 1), (last, last - 1)].map(|(end, next)| {
            let (center, radius) = self.line[end];
            let offset = p - center;
            // Positive on the side of the tube.
            let height = offset.dot((self.line[next].0 - center).unit());
            if !self.flat_ends {
                return (height, offset.size() - radius);
            }
            let out = (offset.length_squared() - height * height).max(0.0).sqrt();
            let inner = self.wall.map_or(0.0, |wall| radius - wall);
            (height, (out - out.clamp(inner, radius)).hypot(height))
        });
        let mut distance = match self.wall {
            None => full,
            Some(wall) => (full + wall * 0.5).abs() - wall * 0.5,
        };
        for (height, end) in ends {
            if height < 0.0 {
                distance = distance.min(end);
            }
        }
        if self.flat_ends && distance < 0.0 {
            // The ends are surface as well, for points inside.
            distance = ends.iter().fold(distance, |d, (_, end)| d.max(-end));
        }
        distance * self.slope
    }
}

/// The center line of a curved tube. If it ends where it starts, it is smooth there, too.
pub(crate) fn way(points: &[Vec3]) -> Vec<Vec3> {
    let closed = points.len() > 3 && points[0] == points[points.len() - 1];
    let line = curve(points, &vec![1.0; points.len()], closed);
    line.into_iter().map(|(p, _)| p).collect()
}

/// A smooth curve through all points (centripetal Catmull-Rom, which makes no loops).
fn curve(points: &[Vec3], radii: &[f64], closed: bool) -> Vec<(Vec3, f64)> {
    let count = points.len();
    let at = |i: isize| match i {
        -1 if closed => points[count - 2],
        i if closed && i as usize == count => points[1],
        // Go on beyond the ends as if mirrored there.
        -1 => points[0] * 2.0 - points[1],
        i if i as usize == count => points[count - 1] * 2.0 - points[count - 2],
        i => points[i as usize],
    };
    let slopes = slopes(points, radii);
    let mut line = vec![(points[0], radii[0])];
    for i in 0..count - 1 {
        let [p0, p1, p2, p3] = [-1, 0, 1, 2].map(|k| at(i as isize + k));
        let knot = |a: Vec3, b: Vec3| a.distance(b).sqrt().max(1e-12);
        let (t1, t2, t3) = (knot(p0, p1), knot(p1, p2), knot(p2, p3));
        let from = (p1 - p0) / t1 - (p2 - p0) / (t1 + t2) + (p2 - p1) / t2;
        let to = (p2 - p1) / t2 - (p3 - p1) / (t2 + t3) + (p3 - p2) / t3;
        let spline = |t: f64| {
            let (a, b) = (p2 - p1, p1 - p2);
            let (from, to) = (from * t2, to * t2);
            p1 + from * t + (a * 3.0 - from * 2.0 - to) * t * t + (b * 2.0 + from + to) * t * t * t
        };
        // Count how much it turns, to know how finely to divide it.
        let rough: Vec<Vec3> = (0..=32).map(|k| spline(f64::from(k) / 32.0)).collect();
        let turn: f64 = rough
            .windows(3)
            .map(|w| (w[1] - w[0]).angle_between(w[2] - w[1]))
            .sum();
        let length = p1.distance(p2);
        // The side turns as the radius changes faster or slower.
        let rise = (radii[i + 1] - radii[i]) / length;
        let middle = rise * 1.5 - (slopes[i] + slopes[i + 1]) * 0.25;
        let bow = (middle - slopes[i]).abs() + (slopes[i + 1] - middle).abs();
        let steps = ((turn + bow) / TURN).ceil().clamp(1.0, MOST_STEPS as f64) as usize;
        let steps = if rise == 0.0 { steps } else { steps.max(16) };
        for k in 1..=steps {
            let t = k as f64 / steps as f64;
            let (r0, r1) = (radii[i], radii[i + 1]);
            let (m0, m1) = (slopes[i] * length, slopes[i + 1] * length);
            let radius = r0
                + m0 * t
                + ((r1 - r0) * 3.0 - m0 * 2.0 - m1) * t * t
                + ((r0 - r1) * 2.0 + m0 + m1) * t * t * t;
            line.push((if k == steps { p2 } else { spline(t) }, radius));
        }
    }
    line
}

/// How fast the radius changes at each point, without passing beyond the given radii.
fn slopes(points: &[Vec3], radii: &[f64]) -> Vec<f64> {
    let rises: Vec<f64> = (1..points.len())
        .map(|i| (radii[i] - radii[i - 1]) / points[i].distance(points[i - 1]))
        .collect();
    (0..points.len())
        .map(
            |i| match (i.checked_sub(1).map(|i| rises[i]), rises.get(i)) {
                (Some(a), Some(b)) if a * b > 0.0 => 2.0 * a * b / (a + b),
                (Some(_), Some(_)) => 0.0,
                (Some(rise), None) => rise,
                (None, rise) => rise.copied().unwrap_or(0.0),
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_have_no_steps() {
        // An ear: bent, and thinner and thinner.
        let points = [
            [0.6, 51.5, 2.0],
            [0.3, 55.5, 2.5],
            [0.2, 59.0, 3.0],
            [0.9, 61.75, 3.1],
        ];
        let points = points.map(Vec3::from);
        let ear = Tube::new(&points, &[2.1, 2.0, 1.35, 0.25], true, None, false);
        for i in 0..24 {
            let out = f64::from(i) * std::f64::consts::TAU / 24.0;
            let place = |y: f64| {
                let way = Vec3::new(out.cos(), 0.0, out.sin());
                let (mut low, mut high) = (0.0, 4.0);
                for _ in 0..50 {
                    let middle = (low + high) * 0.5;
                    if ear.distance(Vec3::new(0.4, y, 2.7) + way * middle) < 0.0 {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                low
            };
            let sides: Vec<f64> = (0..800)
                .map(|k| place(52.0 + f64::from(k) * 0.01))
                .collect();
            for w in sides.windows(3) {
                let bend = w[0] - w[1] * 2.0 + w[2];
                assert!(bend.abs() < 5e-4, "{bend} {out}");
            }
        }
    }

    fn arch(wall: Option<f64>) -> Tube {
        let points = [
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(-0.7, 0.7, 0.1),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
        ];
        Tube::new(&points, &[0.2, 0.2, 0.1, 0.15], true, wall, true)
    }

    #[test]
    fn groups_do_not_change_the_distance() {
        for tube in [arch(None), arch(Some(0.04))] {
            for i in 0..3000 {
                let f = |n: i32, m: i32| f64::from(n % m) / f64::from(m) * 3.0 - 1.5;
                let p = Vec3::new(f(i, 47), f(i, 43), f(i, 13) * 0.3);
                let mut best = f64::INFINITY;
                for group in 0..tube.boxes.len() {
                    tube.visit(group, p, &mut best);
                }
                assert!(
                    (tube.distance(p) - tube.finish(p, best)).abs() < 1e-12,
                    "{p}"
                );
            }
        }
    }

    #[test]
    fn values_are_lower_bounds() {
        for tube in [arch(None), arch(Some(0.04))] {
            for i in 0..3000 {
                let f = |n: i32, m: i32| f64::from(n % m) / f64::from(m) * 3.0 - 1.5;
                let p = Vec3::new(f(i, 47), f(i, 43), f(i, 13) * 0.2);
                let step = Vec3::new(f(i, 7), f(i, 11), f(i, 5)) * 0.02;
                let change = (tube.distance(p + step) - tube.distance(p)).abs();
                assert!(change <= step.length() * 1.05, "{p} {step} {change}");
            }
        }
    }
}
