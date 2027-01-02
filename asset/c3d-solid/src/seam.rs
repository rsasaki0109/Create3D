//! Keeps smooth blends to the places where two shapes meet.

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::local::{Joined, Local};
use crate::Vec3;

/// Points per group, see `Polygon`.
const GROUP: usize = 16;
/// Boxes looked at together. More would only be needed where surfaces lie on each other.
const MOST: usize = 8192;
/// Part of the width of a blend at which it is seen how surfaces meet.
const RING: f64 = 0.25;
/// How far points of a curve count for what is left of a blend, in widths of it. Nothing is left
/// from 2 widths.
const FAR: f64 = 2.2;

/// The curves in which two surfaces cross, as points close together.
#[derive(Debug, Clone)]
pub(crate) struct Seam {
    points: Vec<Point>,
    boxes: Vec<(Vec3, Vec3)>,
    /// Flat faces at which a curve ends because both shapes do, together with others that some
    /// of the points are close to. Nothing is blended beyond, so that such faces stay flat.
    ends: Vec<Vec<Face>>,
    /// How far the curves may be from the points.
    reach: f64,
    /// How far from a place points count there.
    far: f64,
}

/// A surface that a face lies on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Face {
    /// A plane: its normal and distance from the origin.
    Flat(Vec3, f64),
    /// The outside of a cylinder: a place on its axis, the direction of that, and the radius.
    Round(Vec3, Vec3, f64),
}

impl Face {
    /// Height of a place over it, and the way up.
    fn over(&self, p: Vec3) -> (f64, Vec3) {
        match *self {
            Self::Flat(normal, offset) => (p.dot(normal) - offset, normal),
            Self::Round(at, along, radius) => {
                let out = (p - at) - along * (p - at).dot(along);
                (out.size() - radius, out.unit_or(Vec3::ZERO))
            }
        }
    }

    pub(crate) fn is_same(&self, other: &Self, turn: f64, off: f64) -> bool {
        match (*self, *other) {
            (Self::Flat(n, d), Self::Flat(m, e)) => n.dot(m) > 1.0 - turn && (d - e).abs() < off,
            (Self::Round(p, n, a), Self::Round(q, m, b)) => {
                let apart = (p - q) - n * (p - q).dot(n);
                n.dot(m).abs() > 1.0 - turn && (a - b).abs() < off && apart.size() < off
            }
            _ => false,
        }
    }

    /// The same after turning, scaling, and moving it.
    pub(crate) fn placed(&self, turn: impl Fn(Vec3) -> Vec3, scale: f64, by: Vec3) -> Self {
        match *self {
            Self::Flat(n, d) => {
                let n = turn(n);
                Self::Flat(n, d * scale + n.dot(by))
            }
            Self::Round(at, along, radius) => {
                Self::Round(turn(at) * scale + by, turn(along), radius * scale)
            }
        }
    }
}

/// So many sets of ends are told apart at a place.
const SETS: usize = 6;

/// What is left of a blend at some place.
#[derive(Clone, Copy, Default)]
pub(crate) struct Share {
    /// Part of the full width.
    pub(crate) free: f64,
    /// The same with curves that end close by at flat faces, and the height over the highest
    /// one of those, below 0 inside. This must not raise the faces.
    capped: [(f64, f64); SETS],
    /// Which ends those are.
    sets: [u32; SETS],
    count: usize,
}

impl Share {
    pub(crate) fn all() -> Self {
        Self {
            free: 1.0,
            ..Self::default()
        }
    }

    pub(crate) fn capped(&self) -> &[(f64, f64)] {
        &self.capped[..self.count]
    }

    /// The largest of them.
    pub(crate) fn most(&self) -> f64 {
        let parts = self.capped().iter().map(|(part, _)| *part);
        parts.fold(self.free, f64::max)
    }

    fn cap(&mut self, set: u32, part: f64, height: impl FnOnce() -> f64) {
        if let Some(i) = self.sets[..self.count].iter().position(|s| *s == set) {
            self.capped[i].0 = part.max(self.capped[i].0);
        } else if self.count < SETS {
            self.capped[self.count] = (part, height());
            self.sets[self.count] = set;
            self.count += 1;
        } else {
            // Rather too little than too much.
            let last = &mut self.capped[SETS - 1];
            *last = (part.max(last.0), height().max(last.1));
        }
    }
}

#[derive(Debug, Clone)]
struct Point {
    at: Vec3,
    /// How much of a corner there is to fill: 1 where surfaces meet at a right angle or
    /// closer, 0 where they run on in one another.
    weight: f64,
    /// What it adds on itself. Together with its neighbors that comes to its weight.
    part: f64,
    /// Which ends of the curve are close by, if any.
    ends: Option<u32>,
}

impl Seam {
    /// Find where `a` and `b` are both zero, inside a box. `None` if they never are.
    ///
    /// A corner between them is where both are positive, as for a union. `faces` are flat faces that both have, and those that only
    /// one of them does.
    pub(crate) fn find(
        a: &Joined<'_>,
        b: &Local<'_>,
        (low, high): (Vec3, Vec3),
        faces: (&[Face], &[Face]),
        width: f64,
    ) -> Option<Self> {
        if low.cmpgt(high).any() || !(high - low).is_finite() {
            return None;
        }
        let mut half = (high - low) * 0.5 + Vec3::splat(width * 1e-3);
        let mut centers = vec![(low + high) * 0.5];
        while half.size() > width * 0.125 && centers.len() <= MOST / 2 {
            let axis = if half.x >= half.y.max(half.z) {
                Vec3::X
            } else if half.y >= half.z {
                Vec3::Y
            } else {
                Vec3::Z
            };
            half -= half * axis * 0.5;
            let radius = half.size();
            let reaches = |(low, high): (f64, f64)| low <= radius && high >= -radius;
            let halves: Vec<Vec3> = centers
                .iter()
                .flat_map(|c| [*c - half * axis, *c + half * axis])
                .collect();
            let near = parallel_map(&halves, |p| reaches(a.range(*p)) && reaches(b.range(*p)));
            centers = halves
                .into_iter()
                .zip(near)
                .filter_map(|(p, near)| near.then_some(p))
                .collect();
            if centers.is_empty() {
                return None;
            }
        }
        let radius = half.size();
        // Most of both is too far away to matter.
        let close = |p: Vec3, reach: f64| (a.within(p, reach), b.within(p, reach).0);
        let mut points = parallel_map(&centers, |p| {
            let (a, b) = close(*p, radius * 2.1 + width * RING * 1.1);
            let (a, b) = (|p| a.distance(p), |p| b.distance(p));
            let at = settle(&a, &b, *p, radius);
            (at, weight(&|p| a(p).min(b(p)), at, width * RING))
        });
        // Neighboring boxes find the same places, and from afar a few points look like a line.
        let apart = radius.max(width * 0.25);
        let spot = |p: &Vec3| (*p / apart).round().to_array().map(|v| v as i64);
        points.sort_by(|x, y| spot(&x.0).cmp(&spot(&y.0)).then(y.1.total_cmp(&x.1)));
        points.dedup_by_key(|p| spot(&p.0));
        let found = parallel_map(&points, |(at, _)| {
            let (a, b) = close(*at, apart * 3.5 + width * 1.5);
            let (a, b) = (|p| a.distance(p), |p| b.distance(p));
            let least = |p: Vec3| a(p).min(b(p));
            let mut found = ends(&a, &b, *at, apart * 2.0);
            // The rims of both may be rounded, which hides the face from the curve.
            let shared = faces.0.iter().map(|face| (face, true));
            for (face, shared) in shared.chain(faces.1.iter().map(|face| (face, false))) {
                let (height, normal) = face.over(*at);
                if height >= width * 1e-3 || height <= -apart * 2.0 {
                    continue;
                }
                let place = *at - normal * height;
                let above = least(place + normal * apart);
                // Elsewhere on its plane, there may be no face.
                let is_face = || above < apart * 1.5 && !rises(&least, place, face, width);
                if above > apart * 0.5 && (shared || is_face()) {
                    found.push((place, *face));
                }
            }
            found
        });
        let mut ends: Vec<Face> = Vec::new();
        // Where the ends are, to tell which points are near.
        let mut places: Vec<(Vec3, u32)> = Vec::new();
        for (place, face) in found.into_iter().flatten() {
            let same = |known: &Face| known.is_same(&face, 1e-6, width * 1e-3);
            let index = ends.iter().position(same).unwrap_or_else(|| {
                ends.push(face);
                ends.len() - 1
            }) as u32;
            let near = |(p, i): &(Vec3, u32)| *i == index && p.gap(place) < width * 0.5;
            if !places.iter().any(near) {
                places.push((place, index));
            }
        }
        // Where a surface is higher than a face, there is a corner above that to fill.
        let is_single = |face: &Face| {
            let same = |known: &Face| known.is_same(face, 1e-6, width * 1e-3);
            faces.1.iter().any(same) && !faces.0.iter().any(same)
        };
        let single: Vec<bool> = ends.iter().map(is_single).collect();
        let near = parallel_map(&points, |&(at, _)| {
            let near = places.iter().filter(|(place, index)| {
                place.gap(at) < width * 2.5 && ends[*index as usize].over(at).0 < width * 1e-3
            });
            let mut near: Vec<u32> = near.map(|(_, index)| *index).collect();
            near.sort_unstable();
            near.dedup();
            near.retain(|index| {
                let face = &ends[*index as usize];
                let (height, normal) = face.over(at);
                let place = at - normal * height;
                !single[*index as usize] || {
                    let (a, b) = close(place, width * 1.5);
                    let least = |p: Vec3| a.distance(p).min(b.distance(p));
                    !rises(&least, place, face, width)
                }
            });
            near
        });
        let mut sets = near.clone();
        sets.sort_unstable();
        sets.dedup();
        sets.retain(|set| !set.is_empty());
        let points = points.into_iter().zip(near).map(|((at, weight), near)| {
            let ends = sets.binary_search(&near).ok().map(|i| i as u32);
            Point {
                at,
                weight,
                part: weight,
                ends,
            }
        });
        let points: Vec<Point> = points.collect();
        let faces = |set: Vec<u32>| set.into_iter().map(|i| ends[i as usize]).collect();
        let ends = sets.into_iter().map(faces).collect();
        // One box has at least one point no farther away than its own size.
        let reach = if radius > width * 0.125 { radius } else { 0.0 };
        let mut seam = Self::new(points, ends, reach, width * FAR + reach * 2.0);
        // Along a curve, points are not evenly apart. Those without a corner do not count.
        let parts = parallel_map(&seam.points, |point| {
            let mut sum = 0.0;
            seam.near(point.at, |other, share| sum += other.weight * share);
            if sum > 0.0 {
                point.weight.powi(2) / sum
            } else {
                0.0
            }
        });
        for (point, part) in seam.points.iter_mut().zip(parts) {
            point.part = part;
        }
        Some(seam)
    }

    fn new(points: Vec<Point>, ends: Vec<Vec<Face>>, reach: f64, far: f64) -> Self {
        Self {
            boxes: boxes(&points),
            points,
            ends,
            reach,
            far,
        }
    }

    /// The same seam mirrored, which `change` does.
    pub(crate) fn map(&self, change: impl Fn(Vec3) -> Vec3) -> Self {
        let points = self.points.iter().map(|p| Point {
            at: change(p.at),
            ..p.clone()
        });
        let faces = |set: &Vec<Face>| {
            set.iter()
                .map(|face| face.placed(&change, 1.0, Vec3::ZERO))
                .collect()
        };
        let ends = self.ends.iter().map(faces);
        Self::new(points.collect(), ends.collect(), self.reach, self.far)
    }

    /// Visit the points that count at a place, with how much: 1 there, 0 at `far`.
    fn near(&self, p: Vec3, mut visit: impl FnMut(&Point, f64)) {
        let far = self.far.powi(2);
        for (group, (low, high)) in self.points.chunks(GROUP).zip(&self.boxes) {
            if p.distance_squared(p.clamp(*low, *high)) >= far {
                continue;
            }
            for point in group {
                let left = 1.0 - p.distance_squared(point.at) / far;
                if left > 0.0 {
                    visit(point, left.powi(4));
                }
            }
        }
    }

    /// Share of a blend of this width that is left at `p`: up to `width` from where the
    /// surfaces cross as much as the corner there needs, nothing from twice that.
    ///
    /// Points count together, so that neither a single one nor the change from one to the next
    /// is seen in the blend.
    pub(crate) fn share(&self, p: Vec3, width: f64) -> Share {
        // Sums of parts, and of these times weights, for the free points and each set of ends.
        let mut free = (0.0, 0.0);
        let mut sets: [(u32, f64, f64); SETS] = [(0, 0.0, 0.0); SETS];
        let mut count = 0;
        self.near(p, |point, near| {
            let part = point.part * near;
            let sum = match point.ends {
                None => &mut free,
                Some(set) => {
                    let known = sets[..count].iter().position(|s| s.0 == set);
                    let i = known.unwrap_or_else(|| {
                        // Rather too much at one than none at another.
                        let i = count.min(SETS - 1);
                        if count < SETS {
                            sets[i].0 = set;
                            count += 1;
                        }
                        i
                    });
                    sets[i].1 += part;
                    sets[i].2 += part * point.weight;
                    return;
                }
            };
            sum.0 += part;
            sum.1 += part * point.weight;
        });
        let left = |(sum, weighted): (f64, f64)| {
            if sum <= 0.0 {
                return 0.0;
            }
            let weight = weighted / sum;
            // All along a line, `left.powi(4)` adds up to this power of what is left at its
            // distance.
            let near = (sum / weight).powf(1.0 / 4.5).min(1.0);
            let distance = self.far * (1.0 - near).sqrt();
            weight * smoothstep((2.0 - (distance - self.reach) / width).clamp(0.0, 1.0))
        };
        let mut share = Share {
            free: left(free),
            ..Share::default()
        };
        for (set, sum, weighted) in &sets[..count] {
            share.cap(*set, left((*sum, *weighted)), || {
                let heights = self.ends[*set as usize].iter().map(|face| face.over(p).0);
                heights.fold(f64::NEG_INFINITY, f64::max)
            });
        }
        share
    }
}

fn smoothstep(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// Boxes around groups of points.
fn boxes(points: &[Point]) -> Vec<(Vec3, Vec3)> {
    let start = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let around = |(low, high): (Vec3, Vec3), p: &Point| (low.min(p.at), high.max(p.at));
    let groups = points.chunks(GROUP);
    groups
        .map(|group| group.iter().fold(start, around))
        .collect()
}

/// How much there is to fill at a corner between surfaces, given the distance to both.
///
/// Around a point on a plane, distances are 0 on average. Where two surfaces meet they are
/// less, by half the sine of half the angle between their normals.
fn weight(distance: &impl Fn(Vec3) -> f64, p: Vec3, radius: f64) -> f64 {
    let mut sum = 0.0;
    let mut count = 0.0;
    for i in 0..27 {
        let d = Vec3::new(
            f64::from(i % 3 - 1),
            f64::from(i / 3 % 3 - 1),
            f64::from(i / 9 - 1),
        );
        if i != 13 {
            sum += distance(p + d.unit() * radius);
            count += 1.0;
        }
    }
    let sine = (distance(p) - sum / count) / radius * 2.0;
    // An arc between surfaces reaches as far as one minus the cosine of that angle.
    (2.0 * sine.max(0.0).powi(2)).min(1.0)
}

/// Where a curve through `p` ends within `step` at a flat face that both shapes share, and
/// that. The rim of one of them may be rounded there.
fn ends(
    a: &impl Fn(Vec3) -> f64,
    b: &impl Fn(Vec3) -> f64,
    p: Vec3,
    step: f64,
) -> Vec<(Vec3, Face)> {
    let tiny = step * 1e-3;
    let along = slope(a, p, tiny)
        .cross(slope(b, p, tiny))
        .unit_or(Vec3::ZERO);
    let end = |along: Vec3| {
        let there = p + along * step;
        let heights = [a(there), b(there)];
        let height = heights[0].min(heights[1]);
        if along == Vec3::ZERO || height <= 0.0 || (heights[0] - heights[1]).abs() > step * 0.25 {
            return None;
        }
        let normals = [slope(a, there, tiny), slope(b, there, tiny)].map(|n| n.unit_or(Vec3::ZERO));
        if normals[0].dot(normals[1]) < 0.9 {
            return None;
        }
        let normal = if flat(a, there, normals[0], step) {
            normals[0]
        } else if flat(b, there, normals[1], step) {
            normals[1]
        } else {
            return None;
        };
        let place = there - normal * height;
        (normal.dot(along) > 0.5).then(|| (place, Face::Flat(normal, place.dot(normal))))
    };
    [along, -along].into_iter().filter_map(end).collect()
}

/// Whether the closest place to `p`, in the direction against `normal`, is on a flat face.
/// It may be at the edge of that or in a corner.
fn flat(f: &impl Fn(Vec3) -> f64, p: Vec3, normal: Vec3, step: f64) -> bool {
    let u = normal.any_orthogonal_vector().unit_or(Vec3::ZERO);
    let v = normal.cross(u);
    let same = |i: i32| {
        let (sin, cos) = (f64::from(i) * std::f64::consts::FRAC_PI_4).sin_cos();
        let there = p + (u * cos + v * sin) * (step * 0.25);
        let slope = slope(f, there, step * 1e-3).unit_or(Vec3::ZERO);
        slope.dot(normal) > 1.0 - 1e-6
    };
    // Along a cylinder, this holds in opposite directions.
    (0..8).any(|i| same(i) && same((i + 1) % 8))
}

/// Whether a surface close to a place on a face is higher than that.
fn rises(distance: &impl Fn(Vec3) -> f64, place: Vec3, face: &Face, width: f64) -> bool {
    let normal = face.over(place).1;
    let u = normal.any_orthogonal_vector().unit_or(Vec3::ZERO);
    let v = normal.cross(u);
    let height = width * 0.05;
    (0..16).any(|i| {
        let (sin, cos) = (f64::from(i) * std::f64::consts::FRAC_PI_4).sin_cos();
        let far = if i < 8 { width * 0.5 } else { width };
        let there = place + (u * cos + v * sin) * far;
        let (off, up) = face.over(there);
        distance(there + up * (height - off)) < height * 0.9
    })
}

fn slope(f: &impl Fn(Vec3) -> f64, p: Vec3, step: f64) -> Vec3 {
    let along = |d: Vec3| (f(p + d * step) - f(p - d * step)) / (2.0 * step);
    Vec3::new(along(Vec3::X), along(Vec3::Y), along(Vec3::Z))
}

/// Move a point near both surfaces onto both, if that works.
fn settle(a: &impl Fn(Vec3) -> f64, b: &impl Fn(Vec3) -> f64, start: Vec3, radius: f64) -> Vec3 {
    let step = radius * 1e-3;
    let mut p = start;
    for _ in 0..4 {
        let (da, db) = (a(p), b(p));
        let (ga, gb) = (slope(a, p, step), slope(b, p, step));
        let (aa, ab, bb) = (ga.dot(ga), ga.dot(gb), gb.dot(gb));
        let det = aa * bb - ab * ab;
        if det < 1e-3 {
            break;
        }
        p -= ga * ((bb * da - ab * db) / det) + gb * ((aa * db - ab * da) / det);
        if p.gap(start) > radius * 2.0 {
            return start;
        }
    }
    p
}
