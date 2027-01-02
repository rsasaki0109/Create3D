//! A shape reduced to what matters in a small region.
//!
//! Most of a part is far from any one place on its surface. Values stay exactly the same,
//! as only children are left out that cannot have a say there.

use std::collections::HashMap;
use std::ops::Deref;

use c3d_core::parallel::parallel_map;

use crate::blend::{smooth_min, Blend};
use crate::shape::{loose, ranges_joined, Join, Op, Shape};
use crate::Vec3;

/// A shape as seen from inside a ball.
pub(crate) struct Local<'a> {
    shape: &'a Shape,
    parts: Parts<'a>,
}

enum Parts<'a> {
    /// All of the shape.
    All,
    /// The child of a shell or offset, or the surface that a strip or dome follows.
    One(Box<Local<'a>>),
    /// Children that matter, with their places in the list.
    Some(Vec<(usize, Local<'a>)>),
}

impl<'a> Local<'a> {
    /// The whole shape, right everywhere.
    pub(crate) fn whole(shape: &'a Shape) -> Self {
        let parts = match &shape.op {
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => {
                Parts::Some(children.iter().map(Self::whole).enumerate().collect())
            }
            Op::Shell { child, .. } | Op::Offset { child, .. } => {
                Parts::One(Box::new(Self::whole(child)))
            }
            Op::Strip(strip) => Parts::One(Box::new(Self::whole(strip.surface()))),
            Op::Dome(dome) => Parts::One(Box::new(Self::whole(dome.surface()))),
            _ => Parts::All,
        };
        Self { shape, parts }
    }

    /// `Shape::distance`, for points inside the ball.
    pub(crate) fn distance(&self, point: Vec3) -> f64 {
        let p = self.shape.enter(point);
        let distance = match (&self.shape.op, &self.parts) {
            (Op::Shell { thickness, .. }, Parts::One(child)) => {
                let d = child.distance(p);
                d.max(-(d + thickness))
            }
            (Op::Offset { distance, .. }, Parts::One(child)) => child.distance(p) - distance,
            (Op::Strip(strip), Parts::One(child)) => strip.distance_by(p, |p| child.distance(p)),
            (Op::Dome(dome), Parts::One(child)) => dome.distance_by(p, |p| child.distance(p)),
            (op, Parts::Some(children)) => {
                let (blend, join) = joint(op);
                let distance = |index: usize, p: Vec3| {
                    let place = children.binary_search_by_key(&index, |(i, _)| *i);
                    children[place.expect("one of them")].1.distance(p)
                };
                join.all(blend, children.iter().map(|(i, _)| *i), distance, p)
            }
            (op, _) => op.distance(p),
        };
        distance * self.shape.scale
    }

    /// Outward unit normal and about how far the surface is, also where the distances that the
    /// shape tells change faster or slower than the way.
    pub(crate) fn plane(&self, p: Vec3, step: f64) -> (Vec3, f64) {
        let (normal, speed) = crate::shape::slope(|p| self.distance(p), p, step);
        (normal, self.distance(p) / speed.clamp(0.25, 2.0))
    }

    /// Outward unit normal, for points inside the ball.
    pub(crate) fn normal(&self, p: Vec3, step: f64) -> Vec3 {
        crate::shape::normal(|p| self.distance(p), p, step)
    }

    /// The normal at a point of the surface. Right next to an edge it is that of the side
    /// the point is on, not something in between.
    pub(crate) fn side(&self, p: Vec3, step: f64) -> Vec3 {
        let mut sum = 0.0;
        let distance = |p| {
            let distance = self.distance(p);
            sum += distance;
            distance
        };
        let normal = crate::shape::normal(distance, p, step);
        // Around a flat place the distances cancel out.
        if sum.abs() < step * 0.05 {
            return normal;
        }
        self.normal(p, step * 0.01)
    }

    /// `Shape::range`.
    pub(crate) fn range(&self, point: Vec3) -> (f64, f64) {
        self.shape.range(point)
    }

    /// Whether there is only one thing left.
    fn is_single(&self) -> bool {
        match &self.parts {
            Parts::All => true,
            Parts::One(child) => child.is_single(),
            Parts::Some(children) => children.len() == 1 && children[0].1.is_single(),
        }
    }

    /// The shape within `reach` of `p`, as `within`, if there is anything to leave out.
    pub(crate) fn closer(&self, p: Vec3, reach: f64) -> At<'_, 'a> {
        if self.is_single() {
            At::Kept(self)
        } else {
            At::New(self.within(p, reach).0)
        }
    }

    /// Leave out what cannot matter within `radius` of `center`, which must be inside the
    /// ball so far. Also returns `Shape::range` at the center.
    pub(crate) fn within(&self, center: Vec3, radius: f64) -> (Local<'a>, (f64, f64)) {
        let scale = self.shape.scale;
        let (center, radius) = (self.shape.enter(center), radius / scale);
        let (parts, (low, high)) = match (&self.shape.op, &self.parts) {
            (Op::Shell { thickness, .. }, Parts::One(child)) => {
                let (child, (low, high)) = child.within(center, radius);
                let range = (low.max(-(high + thickness)), high.max(-(low + thickness)));
                (Parts::One(Box::new(child)), range)
            }
            (Op::Offset { distance, .. }, Parts::One(child)) => {
                let (child, (low, high)) = child.within(center, radius);
                (
                    Parts::One(Box::new(child)),
                    (low - distance, high - distance),
                )
            }
            (op, Parts::Some(children)) => {
                let (blend, join) = joint(op);
                let (parts, range) = chosen(children, blend, join, center, radius);
                (Parts::Some(parts), range)
            }
            (Op::Strip(strip), Parts::One(child)) => {
                let child = child.within(center, radius).0;
                let distance = strip.distance_by(center, |p| child.distance(p));
                (Parts::One(Box::new(child)), loose(distance))
            }
            (Op::Dome(dome), Parts::One(child)) => {
                let child = child.within(center, radius + dome.around()).0;
                let distance = dome.distance_by(center, |p| child.distance(p));
                (Parts::One(Box::new(child)), loose(distance))
            }
            (op, _) => (Parts::All, op.range(center)),
        };
        let shape = self.shape;
        (Self { shape, parts }, (low * scale, high * scale))
    }
}

/// Shapes joined without a blend.
pub(crate) struct Joined<'a> {
    join: Join,
    children: Vec<(usize, Local<'a>)>,
}

impl<'a> Joined<'a> {
    pub(crate) fn new(join: Join, first: &'a Shape) -> Self {
        Self {
            join,
            children: vec![(0, Local::whole(first))],
        }
    }

    /// Add the next one, with its number.
    pub(crate) fn push(&mut self, index: usize, shape: &'a Shape) {
        self.children.push((index, Local::whole(shape)));
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let distance = |index: usize, p: Vec3| {
            let place = self.children.binary_search_by_key(&index, |(i, _)| *i);
            self.children[place.expect("one of them")].1.distance(p)
        };
        let numbers = self.children.iter().map(|(i, _)| *i);
        self.join.all(&Blend::default(), numbers, distance, p)
    }

    /// See `Shape::range`.
    pub(crate) fn range(&self, p: Vec3) -> (f64, f64) {
        let ranges = self.children.iter().map(|(_, child)| child.range(p));
        ranges_joined(ranges, 0.0, self.join)
    }

    /// Without what cannot matter within `radius` of `center`.
    pub(crate) fn within(&self, center: Vec3, radius: f64) -> Self {
        let (children, _) = chosen(&self.children, &Blend::default(), self.join, center, radius);
        Self {
            join: self.join,
            children,
        }
    }
}

/// Size of the cubes that `Nearby` keeps a shape for, in cells.
const CUBE: f64 = 4.0;
/// How far beyond a cube what is kept for it holds, in cells.
const BEYOND: f64 = 1.5;
/// So many cubes go into a larger one along each side, to look at less for each of them.
const GROUP: i64 = 4;

/// A shape reduced to what matters around many places on its surface, worked out once.
pub(crate) struct Nearby<'a> {
    whole: Local<'a>,
    cubes: HashMap<[i64; 3], Local<'a>>,
    size: f64,
    /// Of the balls around the centers of the cubes in which their shapes hold.
    radius: f64,
}

impl<'a> Nearby<'a> {
    pub(crate) fn new(shape: &'a Shape, places: &[Vec3], cell: f64) -> Self {
        let whole = Local::whole(shape);
        let size = cell * CUBE;
        let radius = (CUBE * 0.5 * 3f64.sqrt() + BEYOND) * cell;
        let mut keys: Vec<[i64; 3]> = places.iter().map(|p| cube(*p, size)).collect();
        let group = |key: &[i64; 3]| key.map(|k| k.div_euclid(GROUP));
        keys.sort_unstable_by_key(|key| (group(key), *key));
        keys.dedup();
        let groups: Vec<&[[i64; 3]]> = keys.chunk_by(|a, b| group(a) == group(b)).collect();
        let cubes = parallel_map(&groups, |keys| {
            let large = size * GROUP as f64;
            let reach = radius + (large - size) * 0.5 * 3f64.sqrt();
            let around = whole
                .within(middle(group(&keys[0]), large), reach * 1.001)
                .0;
            let cube = |key: &[i64; 3]| (*key, around.within(middle(*key, size), radius).0);
            keys.iter().map(cube).collect::<Vec<_>>()
        });
        Self {
            whole,
            cubes: cubes.into_iter().flatten().collect(),
            size,
            radius: radius * 0.999,
        }
    }

    /// The shape for points at most `reach` away from `p`.
    pub(crate) fn at(&self, p: Vec3, reach: f64) -> At<'_, 'a> {
        let key = cube(p, self.size);
        match self.cubes.get(&key) {
            Some(kept) if middle(key, self.size).distance(p) + reach <= self.radius => {
                kept.closer(p, reach)
            }
            _ => At::New(self.whole.within(p, reach).0),
        }
    }

    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let key = cube(p, self.size);
        match self.cubes.get(&key) {
            Some(kept) if middle(key, self.size).distance(p) <= self.radius => kept.distance(p),
            _ => self.whole.distance(p),
        }
    }
}

fn cube(p: Vec3, size: f64) -> [i64; 3] {
    (p / size).floor().to_array().map(|v| v as i64)
}

fn middle(cube: [i64; 3], size: f64) -> Vec3 {
    Vec3::from(cube.map(|k| k as f64 + 0.5)) * size
}

/// What `Nearby` has for a place.
pub(crate) enum At<'n, 'a> {
    Kept(&'n Local<'a>),
    New(Local<'a>),
}

impl<'a> Deref for At<'_, 'a> {
    type Target = Local<'a>;

    fn deref(&self) -> &Local<'a> {
        match self {
            Self::Kept(shape) => shape,
            Self::New(shape) => shape,
        }
    }
}

fn joint(op: &Op) -> (&Blend, Join) {
    match op {
        Op::Union { smooth, .. } => (smooth, Join::Union),
        Op::Intersect { smooth, .. } => (smooth, Join::Intersect),
        Op::Difference { smooth, .. } => (smooth, Join::Difference),
        _ => unreachable!("only lists of children have several"),
    }
}

/// Children that matter near a place, and the range of all together, as `range_of`.
fn chosen<'a>(
    children: &[(usize, Local<'a>)],
    blend: &Blend,
    join: Join,
    center: Vec3,
    radius: f64,
) -> (Vec<(usize, Local<'a>)>, (f64, f64)) {
    let width = blend.width;
    let mut kept: Vec<(usize, Local<'a>)> = Vec::new();
    // As if everything were a union: the range of the smallest value so far.
    let mut range = (f64::INFINITY, f64::INFINITY);
    for (index, child) in children {
        let (local, (low, high)) = child.within(center, radius + blend.reach());
        let turned = match join {
            Join::Union => false,
            Join::Intersect => true,
            Join::Difference => *index == 0,
        };
        let (low, high) = if turned { (-high, -low) } else { (low, high) };
        // On the way through the ball, both sides can change by its radius. Corners are
        // only filled between shapes less than the width apart.
        let apart = width + radius * 2.0;
        let apart = apart + (apart + range.1.abs().min(f64::MAX) + high.abs()) * 1e-9;
        if low - range.1 >= apart {
            continue;
        }
        if range.0 - high >= apart {
            kept.clear();
            range = (f64::INFINITY, f64::INFINITY);
        }
        range = if kept.is_empty() {
            (low, high)
        } else {
            (smooth_min(range.0, low, width), range.1.min(high))
        };
        kept.push((*index, local));
    }
    let range = match join {
        Join::Union => range,
        Join::Intersect | Join::Difference => (-range.1, -range.0),
    };
    (kept, range)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_is_kept_has_the_same_distances() {
        let body = json!({ "op": "union", "smooth": 0.1, "children": [
            { "op": "inflate", "thickness": 0.5,
                "points": [[-1, -0.5, "curve"], [1, -0.4, "curve"], [0, 0.6, "curve"]] },
            { "op": "box", "size": [0.5, 0.5, 0.5], "at": [0.8, 0, 0], "rotate": [0, 30, 20] }] });
        let shape = json!({ "op": "difference", "smooth": 0.02, "children": [body,
            { "op": "cylinder", "radius": 0.1, "height": 2 },
            { "op": "shell", "thickness": 0.05, "child":
                { "op": "sphere", "radius": 0.3, "at": [0.8, 0.3, 0] } },
            { "op": "strip", "surface": body, "width": 0.1, "height": 0.05,
                "points": [[-0.8, -0.3, 0.1], [0, 0, 0.3], [0.7, 0, 0.4]] },
            { "op": "dome", "surface": body, "width": 0.3, "depth": 0.1,
                "from": [-0.3, 0.1, 1], "to": [-0.3, 0.1, 0] }] });
        let shape = Shape::parse(shape, "s", &|_| unreachable!()).expect("shape");
        let cell = 0.03;
        let share = |i: u32, by: f64| (f64::from(i) * by).fract() * 2.0 - 1.0;
        let places = (0..4000)
            .map(|i| Vec3::new(share(i, 0.8192), share(i, 0.671), share(i, 0.5497)) * 1.2)
            .filter(|p| shape.distance(*p).abs() < cell);
        let places: Vec<Vec3> = places.collect();
        assert!(places.len() > 100, "{}", places.len());
        let nearby = Nearby::new(&shape, &places, cell);
        for (i, p) in (0..).zip(&places) {
            let off = Vec3::new(share(i, 0.31), share(i, 0.73), share(i, 0.57)) * cell * 0.5;
            // Also where nothing was kept.
            let elsewhere = *p + off * 20.0;
            assert_eq!(nearby.distance(elsewhere), shape.distance(elsewhere));
            for reach in [1.0, 3.0] {
                let at = nearby.at(*p, cell * reach);
                assert_eq!(at.distance(*p + off), shape.distance(*p + off), "{p}");
            }
        }
    }
}
