//! Shapes that follow the surface of others: bands along a line on it, and domes that are round
//! as seen from one side.
//!
//! Strips reach as far into the surface as out of it. Cut out they make grooves, added they make
//! ridges. Domes bulge to one side and have a root on the other.

use c3d_core::math::Length;

use crate::on::first_met;
use crate::{tube, Shape, Vec3};

/// Pieces of the line of a strip that are looked at together.
const GROUP: usize = 16;
/// Lengths of the pieces, as a share of half the width of the strip.
const PIECE: f64 = 0.125;
const MOST_PIECES: f64 = 2000.0;
/// Steps to the surface, at most.
const STEPS: usize = 60;
/// How much steeper than the line a dome gets at its rim.
const STEEPEST: f64 = 4.0;
/// Where a dome is only as far away as its rim, in radii.
const BEYOND: f64 = 1.5;

/// A band along a line on a surface.
#[derive(Debug, Clone)]
pub(crate) struct Strip {
    surface: Box<Shape>,
    /// Places on the surface, and the way up there.
    line: Vec<(Vec3, Vec3)>,
    /// Ball around each group of pieces.
    balls: Vec<(Vec3, f64)>,
    half: f64,
    height: f64,
    round: f64,
    has_flat_ends: bool,
}

/// What a strip looks like.
pub(crate) struct Band {
    pub width: f64,
    pub height: f64,
    /// Radius of its long edges.
    pub round: f64,
    pub has_flat_ends: bool,
}

/// The closest point of a surface, and the way up there.
fn settle(surface: &Shape, from: Vec3, size: f64) -> Option<(Vec3, Vec3)> {
    let up = |p: Vec3| crate::shape::normal(|p| surface.distance(p), p, size * 1e-5);
    let mut p = from;
    for _ in 0..STEPS {
        let off = surface.distance(p);
        if off.abs() < size * 1e-7 {
            return Some((p, up(p))).filter(|(_, up)| *up != Vec3::ZERO);
        }
        p -= up(p) * off;
    }
    None
}

impl Strip {
    /// Also returns how far each point was from the surface.
    pub(crate) fn new(
        surface: Shape,
        points: &[Vec3],
        band: &Band,
    ) -> Result<(Self, Vec<f64>), String> {
        let (low, high) = surface.bounds();
        let size = (high - low).size();
        if points.len() < 2 {
            return Err("`points` needs at least 2 points".into());
        }
        let lost = |p: Vec3| format!("found no place on the surface near {:?}", p.to_array());
        let mut settled = Vec::new();
        for (i, p) in points.iter().enumerate() {
            let (place, _) = settle(&surface, *p, size).ok_or_else(|| lost(*p))?;
            if place.gap(*p) > size * 0.25 {
                return Err(format!(
                    "`points` {i} is {:.6} m away from the surface",
                    place.gap(*p)
                ));
            }
            if settled
                .last()
                .is_some_and(|last| place.gap(*last) < size * 1e-6)
            {
                return Err(format!("`points` {} and {i} are at the same place", i - 1));
            }
            settled.push(place);
        }
        let moved = points.iter().zip(&settled).map(|(a, b)| a.gap(*b));
        let moved = moved.collect();
        let half = band.width * 0.5;
        // A smooth curve, moved onto the surface. The surface may be farther around than that.
        let mut line = tube::way(&settled);
        let mut length = 0.0;
        for _ in 0..3 {
            length = line.windows(2).map(|w| w[0].gap(w[1])).sum();
            let piece = (half * PIECE).max(length / MOST_PIECES);
            let even = evenly(&line, (length / piece).ceil().max(4.0) as usize);
            line.clear();
            for p in even {
                line.push(settle(&surface, p, size).ok_or_else(|| lost(p))?.0);
            }
        }
        let piece = length / (line.len() - 1) as f64;
        if let Some(w) = line.windows(2).find(|w| w[0].gap(w[1]) > piece * 4.0) {
            return Err(format!(
                "the line leaves the surface around {:?}; add a point between those on both \
                 sides of it",
                ((w[0] + w[1]) * 0.5)
                    .to_array()
                    .map(|v| (v * 1e6).round() * 1e-6)
            ));
        }
        let up = |p: &Vec3| {
            (
                *p,
                crate::shape::normal(|p| surface.distance(p), *p, size * 1e-5),
            )
        };
        let line: Vec<_> = line.iter().map(up).collect();
        let strip = Self {
            surface: Box::new(surface),
            balls: balls(&line),
            line,
            half,
            height: band.height,
            round: band.round,
            has_flat_ends: band.has_flat_ends,
        };
        Ok((strip, moved))
    }

    pub(crate) fn surface(&self) -> &Shape {
        &self.surface
    }

    /// The same on a `surface` that `flip` mirrors.
    pub(crate) fn mirrored(&self, surface: Shape, flip: impl Fn(Vec3) -> Vec3) -> Self {
        let line = self.line.iter().map(|(p, up)| (flip(*p), flip(*up)));
        let line: Vec<_> = line.collect();
        Self {
            surface: Box::new(surface),
            balls: balls(&line),
            line,
            ..*self
        }
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        self.half.min(self.height) * 2.0
    }

    /// All of it is this close to the line, also where the surface bends away from it.
    fn reach(&self) -> f64 {
        self.half.hypot(self.height + self.half)
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let all = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        let around = |(low, high): (Vec3, Vec3), (p, _): &(Vec3, Vec3)| (low.min(*p), high.max(*p));
        let (low, high) = self.line.iter().fold(all, around);
        let reach = Vec3::splat(self.reach());
        (low - reach, high + reach)
    }

    /// The closest piece of the line: how far it is, its number, and where on it.
    fn closest(&self, p: Vec3) -> (f64, usize, f64) {
        let bound = |(center, radius): &(Vec3, f64)| (p.gap(*center) - radius).max(0.0);
        let bounds = self.balls.iter().map(bound).enumerate();
        let first = bounds.min_by(|a, b| a.1.total_cmp(&b.1));
        let first = first.map_or(0, |(group, _)| group);
        let mut best = (f64::INFINITY, 0, 0.0);
        let others = (0..self.balls.len()).filter(|group| *group != first);
        for group in std::iter::once(first).chain(others) {
            if bound(&self.balls[group]) > best.0 {
                continue;
            }
            let start = group * GROUP;
            let end = (start + GROUP).min(self.line.len() - 1);
            for i in start..end {
                let (a, b) = (self.line[i].0, self.line[i + 1].0);
                let way = b - a;
                let t = ((p - a).dot(way) / way.length_squared()).clamp(0.0, 1.0);
                let gap = p.gap(a + way * t);
                if gap < best.0 {
                    best = (gap, i, t);
                }
            }
        }
        best
    }

    /// How far a place close to a flat end is beyond that, and beside what is in front of it.
    fn ends(&self, p: Vec3) -> Option<(f64, f64)> {
        let last = self.line.len() - 1;
        let gap = |i: &usize| p.gap(self.line[*i].0);
        let end = [0, last].into_iter().filter(|_| self.has_flat_ends);
        let end = end.min_by(|a, b| gap(a).total_cmp(&gap(b)))?;
        let (at, up) = self.line[end];
        let way = p - at;
        if way.size() > self.reach() * 3.0 {
            return None;
        }
        let out = at - self.line[if end == 0 { 1 } else { last - 1 }].0;
        let out = (out - up * out.dot(up)).unit_or(Vec3::ZERO);
        Some((way.dot(out), way.dot(out.cross(up)).abs() - self.half))
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        self.distance_by(p, |p| self.surface.distance(p))
    }

    /// The distance, given that to the surface at the same place.
    pub(crate) fn distance_by(&self, p: Vec3, surface: impl Fn(Vec3) -> f64) -> f64 {
        let (gap, i, t) = self.closest(p);
        let reach = self.reach();
        if gap > reach * 2.0 {
            return gap - reach;
        }
        let ((a, up), (b, other)) = (self.line[i], self.line[i + 1]);
        let up = up.lerp(other, t).unit_or(up);
        let way = p - a.lerp(b, t);
        let aside = (way - up * way.dot(up)).size() - self.half;
        let beside = self.ends(p).map_or(aside, |(beyond, across)| {
            let aside = if beyond > 0.0 { across } else { aside };
            beyond.max(0.0).hypot(aside.max(0.0)) + beyond.max(aside).min(0.0)
        });
        let over = surface(p).abs() - self.height;
        let (x, y) = (beside + self.round, over + self.round);
        x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - self.round
    }
}

/// So many places on a line, with its ends, the same way apart.
fn evenly(line: &[Vec3], pieces: usize) -> Vec<Vec3> {
    let length: f64 = line.windows(2).map(|w| w[0].gap(w[1])).sum();
    let mut out = vec![line[0]];
    let (mut gone, mut next) = (0.0, 1);
    for w in line.windows(2) {
        let long = w[0].gap(w[1]);
        while next < pieces {
            let wanted = length * next as f64 / pieces as f64;
            if wanted > gone + long {
                break;
            }
            out.push(w[0].lerp(w[1], ((wanted - gone) / long).clamp(0.0, 1.0)));
            next += 1;
        }
        gone += long;
    }
    out.push(line[line.len() - 1]);
    out
}

fn balls(line: &[(Vec3, Vec3)]) -> Vec<(Vec3, f64)> {
    let ball = |start: usize| {
        let group = &line[start..(start + GROUP + 1).min(line.len())];
        let center = (group[0].0 + group[group.len() - 1].0) * 0.5;
        let radius = group.iter().map(|(p, _)| p.gap(center)).fold(0.0, f64::max);
        (center, radius)
    };
    (0..line.len() - 1).step_by(GROUP).map(ball).collect()
}

/// A bulge of a surface or a hollow in it, round and as high as told, as seen along a line.
#[derive(Debug, Clone)]
pub(crate) struct Dome {
    surface: Box<Shape>,
    at: Vec3,
    /// Back along the line.
    up: Vec3,
    radius: f64,
    height: f64,
    /// Whether it goes into the surface, to be cut out.
    is_hollow: bool,
    /// Where the profile would end if it did not stop to get steeper.
    full: f64,
}

impl Dome {
    pub(crate) fn new(
        surface: Shape,
        (from, to): (Vec3, Vec3),
        width: f64,
        height: f64,
        is_hollow: bool,
    ) -> Result<Self, String> {
        let at = first_met(&surface, from, to)?;
        let radius = width * 0.5;
        let mut dome = Self {
            surface: Box::new(surface),
            at,
            up: (from - to).unit(),
            radius,
            height,
            is_hollow,
            full: radius,
        };
        // The straight rim goes on a little farther than the curve does.
        for _ in 0..8 {
            let (left, slope) = dome.profile(radius);
            dome.full -= left / slope;
        }
        Ok(dome)
    }

    pub(crate) fn surface(&self) -> &Shape {
        &self.surface
    }

    /// The same on a `surface` that `flip` mirrors.
    pub(crate) fn mirrored(&self, surface: Shape, flip: impl Fn(Vec3) -> Vec3) -> Self {
        Self {
            surface: Box::new(surface),
            at: flip(self.at),
            up: flip(self.up),
            ..*self
        }
    }

    pub(crate) fn smallest_feature(&self) -> f64 {
        self.radius.min(self.height) * 2.0
    }

    /// How far it goes along the line, on a surface that is not too steep.
    fn deep(&self) -> f64 {
        self.height + self.radius * 3.0
    }

    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let ends = [1.0, -1.0].map(|way| self.at + self.up * (self.deep() * way));
        let reach = Vec3::splat(self.radius);
        (ends[0].min(ends[1]) - reach, ends[0].max(ends[1]) + reach)
    }

    /// Height at a distance from the line, and how steeply it falls there. Goes on below 0.
    fn profile(&self, r: f64) -> (f64, f64) {
        // A cap of a ball, or half of a longer ellipsoid.
        let (full, height) = (self.full, self.height);
        let (across, tall, base) = if height <= full {
            let ball = (full * full + height * height) / (2.0 * height);
            (ball, ball, ball - height)
        } else {
            (full, height, 0.0)
        };
        let steep = STEEPEST * across / tall;
        let last = across * steep / steep.hypot(1.0);
        let inside = r.min(last).min(full);
        let left = (1.0 - (inside / across).powi(2)).sqrt();
        let slope = tall * inside / (across * across * left);
        (tall * left - base - slope * (r - inside), slope)
    }

    /// How far from a place the surface is looked at for the distance.
    pub(crate) fn around(&self) -> f64 {
        self.height + self.radius * (BEYOND - 1.0) * STEEPEST
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        self.distance_by(p, |p| self.surface.distance(p))
    }

    /// The distance, given those to the surface `around` the place.
    pub(crate) fn distance_by(&self, p: Vec3, surface: impl Fn(Vec3) -> f64) -> f64 {
        let way = p - self.at;
        let reach = self.deep().hypot(self.radius);
        let gap = way.size();
        if gap > reach * 2.0 {
            return gap - reach;
        }
        let along = way.dot(self.up);
        let r = (way - self.up * along).size();
        // Another side of the surface may be on the line as well.
        let deep = along.abs() - self.deep();
        let outside = deep.max(r - self.radius);
        if r > self.radius * BEYOND {
            return outside;
        }
        let (height, slope) = self.profile(r);
        let way = if self.is_hollow { -1.0 } else { 1.0 };
        let off = |lift: f64| surface(p - self.up * (lift * way)) * way;
        let curved = off(height) / slope.hypot(1.0);
        // The root goes straight to the other side of the surface.
        let root = -off(-self.height);
        curved.max(root).max(outside)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;

    fn shape(value: Value) -> Result<Shape, crate::SolidError> {
        Shape::parse(value, "s", &|_| unreachable!())
    }

    fn ball() -> Value {
        json!({ "op": "sphere", "radius": 1 })
    }

    #[test]
    fn strips_go_around() {
        let strip = |ends: &str| {
            shape(
                json!({ "op": "strip", "surface": ball(), "width": 0.2, "height": 0.05,
                "points": [[1, 0, 0], [0, 0, 1.1], [-0.9, 0, 0]], "ends": ends }),
            )
            .expect("strip")
        };
        let at = |around: f64, up: f64, r: f64| {
            let (a, b) = (around.to_radians(), up);
            Vec3::new(a.cos() * b.cos(), b.sin(), a.sin() * b.cos()) * r
        };
        for ends in ["round", "flat"] {
            let strip = strip(ends);
            for around in [5.0, 45.0, 90.0, 130.0, 175.0] {
                let near = |up: f64, r: f64, expected: f64| {
                    let off = strip.distance(at(around, up, r)) - expected;
                    assert!(off.abs() < 1e-3, "{ends} {around} {up} {r}: {off}");
                };
                near(0.0, 1.05, 0.0);
                near(0.0, 0.95, 0.0);
                near(0.0, 1.0, -0.05);
                near(0.1_f64.asin(), 1.0, 0.0);
                near(-0.1_f64.asin(), 1.0, 0.0);
                near(0.0, 1.15, 0.1);
            }
        }
        let beyond = at(-4.0, 0.0, 1.0);
        assert!(strip("round").distance(beyond) < -0.02);
        assert!((strip("flat").distance(beyond) - 4f64.to_radians().sin()).abs() < 2e-3);
    }

    #[test]
    fn domes_are_round_from_their_side() {
        // The ball slopes by 30 degrees there.
        let ways = [("height", 1.0), ("depth", -1.0)];
        let sizes = [(0.2, 0.06), (0.2, 0.1), (0.2, 0.25)];
        for ((key, way), (width, height)) in ways.iter().flat_map(|w| sizes.map(|s| (w, s))) {
            let dome = shape(json!({ "op": "dome", "surface": ball(), "width": width,
                *key: height, "from": [0.5, 0, 3], "to": [0.5, 0, -3] }))
            .expect("dome");
            let surface = |x: f64, y: f64| (1.0 - x * x - y * y).sqrt();
            let top = surface(0.5, 0.0);
            let off = dome.distance(Vec3::new(0.5, 0.0, top + height));
            assert!(off.abs() < 1e-9, "{height}: {off}");
            let off = dome.distance(Vec3::new(0.5, 0.0, top - height));
            assert!(off.abs() < 1e-9, "{height}: {off}");
            for i in 0..12 {
                let angle = f64::from(i) * 30f64.to_radians();
                let rim = |r: f64| {
                    let (x, y) = (0.5 + angle.cos() * r, angle.sin() * r);
                    dome.distance(Vec3::new(x, y, surface(x, y) + way * 1e-4))
                };
                assert!(rim(0.0995) < 0.0 && rim(0.1005) > 0.0, "{key} {height} {i}");
            }
            // It gets lower away from the middle, and is straight on the other side.
            let at = |way: f64| {
                let z = surface(0.5, 0.08) + way * height * 0.95;
                dome.distance(Vec3::new(0.5, 0.08, z))
            };
            assert!(at(*way) > 0.0 && at(-way) < 0.0, "{key} {height}");
            // Nothing on the other side of the ball.
            assert!(dome.distance(Vec3::new(0.5, 0.0, -top)) > 0.1);
        }
    }

    #[test]
    fn mirrored_ones_are_alike() {
        for one in [
            json!({ "op": "strip", "surface": { "op": "sphere", "radius": 1, "at": [0.3, 0, 0] },
                "width": 0.2, "height": 0.05, "points": [[1, 0.5, 0], [1, 0, 0.5]] }),
            json!({ "op": "dome", "surface": { "op": "sphere", "radius": 1, "at": [0.3, 0, 0] },
                "width": 0.3, "height": 0.1, "from": [0.5, 0.2, 3], "to": [0.6, 0, 0] }),
        ] {
            let both = json!({ "op": "mirror", "axis": "x", "child": one });
            let (one, both) = (shape(one).expect("one"), shape(both).expect("both"));
            let bounds = one.bounds();
            for i in 0..50 {
                let share = |by: f64| (f64::from(i) * by).fract();
                let t = Vec3::new(share(0.7548), share(0.5698), share(0.4301));
                let p = bounds.0 + (bounds.1 - bounds.0) * t;
                let flipped = Vec3::new(-p.x, p.y, p.z);
                let off = both.distance(flipped) - both.distance(p);
                assert!(off.abs() < 1e-6 && both.distance(p) <= one.distance(p) + 1e-9);
            }
        }
    }

    #[test]
    fn faults_are_explained() {
        let error = |value: Value| shape(value).expect_err("fault").to_string();
        let strip = |points: Value| {
            error(
                json!({ "op": "strip", "surface": ball(), "width": 0.1, "height": 0.1,
                "points": points }),
            )
        };
        assert!(strip(json!([[1, 0, 0]])).contains("at least 2"));
        assert!(strip(json!([[1, 0, 0], [1.1, 0, 0]])).contains("same place"));
        assert!(strip(json!([[1, 0, 0], [5, 0, 0]])).contains("away from the surface"));
        let dome = json!({ "op": "dome", "surface": ball(), "width": 0.1, "height": 0.1,
            "from": [3, 0, 3], "to": [3, 0, -3] });
        assert!(error(dome).contains("does not meet"));
        let dome = json!({ "op": "dome", "surface": ball(), "width": 0.1, "height": 0.1,
            "depth": 0.1, "from": [0, 0, 3], "to": [0, 0, 0] });
        assert!(error(dome).contains("either"));
    }

    #[test]
    fn points_far_from_the_surface_are_told() {
        let notes = |x: f64| {
            let recipe = json!({ "name": "m", "parts": [{ "name": "p", "resolution": 32, "shape":
                { "op": "strip", "surface": ball(), "width": 0.2, "height": 0.1,
                    "points": [[x, 0, 0], [0, 0, 1]] } }] });
            let recipe = crate::Recipe::from_value(recipe).expect("recipe");
            let model = crate::build_recipe(&recipe, &|_| unreachable!()).expect("model");
            let report = model.parts[0].solid.as_ref().expect("solid").report.clone();
            report.notes
        };
        assert!(notes(1.1).is_empty());
        let notes = notes(1.3);
        let expected = "the `strip` at `shape` moves `points` 0 by 0.300000 m";
        assert!(notes[0].contains(expected), "{notes:?}");
    }
}
