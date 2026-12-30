//! Keeps smooth blends to the places where two shapes meet.

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::Vec3;

/// Points per group, see `Polygon`.
const GROUP: usize = 16;
/// Boxes looked at together. More would only be needed where surfaces lie on each other.
const MOST: usize = 8192;
/// Part of the width of a blend at which it is seen how surfaces meet.
const RING: f64 = 0.25;

/// The curves in which two surfaces cross, as points close together.
#[derive(Debug, Clone)]
pub(crate) struct Seam {
    points: Vec<Point>,
    boxes: Vec<(Vec3, Vec3)>,
    /// Flat faces at which a curve ends because both shapes do: normals and distances from
    /// the origin. Nothing is blended beyond, so that such faces stay flat.
    ends: Vec<Face>,
    /// How far the curves may be from the points.
    reach: f64,
}

/// A plane: its normal and distance from the origin.
pub(crate) type Face = (Vec3, f64);

/// What is left of a blend at some place.
#[derive(Clone, Copy, Default)]
pub(crate) struct Share {
    /// Part of the full width.
    pub(crate) free: f64,
    /// The same with curves that end close by at a flat face. This must not raise the face.
    pub(crate) capped: f64,
    /// Height over the highest one of those faces, below 0.
    pub(crate) height: f64,
}

#[derive(Debug, Clone)]
struct Point {
    at: Vec3,
    /// How much of a corner there is to fill: 1 where surfaces meet at a right angle or
    /// closer, 0 where they run on in one another.
    weight: f64,
    /// Ends of the curve close by.
    ends: Vec<u32>,
}

impl Seam {
    /// Find where `a` and `b` are both zero, inside a box. `None` if they never are.
    ///
    /// `ranges` are their `Shape::range`, of either sign. A corner between them is where both are
    /// positive, as for a union.
    pub(crate) fn find(
        (a, b): (
            &(impl Fn(Vec3) -> f64 + Sync),
            &(impl Fn(Vec3) -> f64 + Sync),
        ),
        ranges: (
            &(impl Fn(Vec3) -> (f64, f64) + Sync),
            &(impl Fn(Vec3) -> (f64, f64) + Sync),
        ),
        (low, high): (Vec3, Vec3),
        faces: &[Face],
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
            let near = parallel_map(&halves, |p| reaches(ranges.0(*p)) && reaches(ranges.1(*p)));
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
        let least = |p: Vec3| a(p).min(b(p));
        let mut points = parallel_map(&centers, |p| {
            let at = settle(a, b, *p, radius);
            (at, weight(&least, at, width * RING))
        });
        // Neighboring boxes find the same places, and from afar a few points look like a line.
        let apart = radius.max(width * 0.25);
        let spot = |p: &Vec3| (*p / apart).round().to_array().map(|v| v as i64);
        points.sort_by(|x, y| spot(&x.0).cmp(&spot(&y.0)).then(y.1.total_cmp(&x.1)));
        points.dedup_by_key(|p| spot(&p.0));
        let found = parallel_map(&points, |(at, _)| {
            let mut found = ends(a, b, *at, apart * 2.0);
            // The rims of both may be rounded, which hides the face from the curve.
            for (normal, offset) in faces {
                let depth = offset - at.dot(*normal);
                let above = *at + *normal * (depth + apart);
                if depth > -width * 1e-3
                    && depth < apart * 2.0
                    && a(above).min(b(above)) > apart * 0.5
                {
                    found.push((*at + *normal * depth, *normal));
                }
            }
            found
        });
        let mut ends: Vec<Face> = Vec::new();
        // Where the ends are, to tell which points are near.
        let mut places: Vec<(Vec3, u32)> = Vec::new();
        for (place, normal) in found.into_iter().flatten() {
            let offset = place.dot(normal);
            let same = |(n, d): &(Vec3, f64)| {
                n.dot(normal) > 1.0 - 1e-6 && (d - offset).abs() < width * 1e-3
            };
            let index = ends.iter().position(same).unwrap_or_else(|| {
                ends.push((normal, offset));
                ends.len() - 1
            }) as u32;
            let near = |(p, i): &(Vec3, u32)| *i == index && p.gap(place) < width * 0.5;
            if !places.iter().any(near) {
                places.push((place, index));
            }
        }
        let points = points
            .into_iter()
            .map(|(at, weight)| {
                let near = places.iter().filter(|(place, index)| {
                    let (normal, offset) = ends[*index as usize];
                    place.gap(at) < width * 2.5 && at.dot(normal) < offset + width * 1e-3
                });
                let mut ends: Vec<u32> = near.map(|(_, index)| *index).collect();
                ends.sort_unstable();
                ends.dedup();
                Point { at, weight, ends }
            })
            .collect();
        // One box has at least one point no farther away than its own size.
        let reach = if radius > width * 0.125 { radius } else { 0.0 };
        Some(Self::new(points, ends, reach))
    }

    fn new(points: Vec<Point>, ends: Vec<Face>, reach: f64) -> Self {
        Self {
            boxes: boxes(&points),
            points,
            ends,
            reach,
        }
    }

    /// The same seam mirrored, which `change` does.
    pub(crate) fn map(&self, change: impl Fn(Vec3) -> Vec3) -> Self {
        let points = self.points.iter().map(|p| Point {
            at: change(p.at),
            ..p.clone()
        });
        let ends = self.ends.iter().map(|(n, d)| (change(*n), *d));
        Self::new(points.collect(), ends.collect(), self.reach)
    }

    /// Share of a blend of this width that is left at `p`: up to `width` from where the
    /// surfaces cross as much as the corner there needs, nothing from twice that.
    pub(crate) fn share(&self, p: Vec3, width: f64) -> Share {
        let far = (width * 2.0 + self.reach).powi(2);
        let mut share = Share {
            height: f64::NEG_INFINITY,
            ..Share::default()
        };
        for (group, (low, high)) in self.points.chunks(GROUP).zip(&self.boxes) {
            if p.distance_squared(p.clamp(*low, *high)) >= far {
                continue;
            }
            for point in group {
                let squared = p.distance_squared(point.at);
                if squared >= far || point.weight <= share.free {
                    continue;
                }
                let height = point.ends.iter().map(|end| {
                    let (normal, offset) = self.ends[*end as usize];
                    p.dot(normal) - offset
                });
                let height = height.fold(f64::NEG_INFINITY, f64::max);
                if height > 0.0 {
                    continue;
                }
                let t = (2.0 - (squared.sqrt() - self.reach) / width).clamp(0.0, 1.0);
                let part = point.weight * smoothstep(t);
                if point.ends.is_empty() {
                    share.free = part.max(share.free);
                    if part >= 1.0 {
                        break;
                    }
                } else {
                    share.capped = part.max(share.capped);
                    share.height = height.max(share.height);
                }
            }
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
/// the normal of that. The rim of one of them may be rounded there.
fn ends(
    a: &impl Fn(Vec3) -> f64,
    b: &impl Fn(Vec3) -> f64,
    p: Vec3,
    step: f64,
) -> Vec<(Vec3, Vec3)> {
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
        (normal.dot(along) > 0.5).then(|| (there - normal * height, normal))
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
