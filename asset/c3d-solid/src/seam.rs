//! Keeps smooth blends to the places where two shapes meet.

use c3d_core::parallel::parallel_map;

use crate::Vec3;

/// Points per group, see `Polygon`.
const GROUP: usize = 16;
/// Boxes looked at together. More would only be needed where surfaces lie on each other.
const MOST: usize = 8192;

/// The curves in which two surfaces cross, as points close together.
#[derive(Debug, Clone)]
pub(crate) struct Seam {
    points: Vec<Vec3>,
    boxes: Vec<(Vec3, Vec3)>,
    /// How far the curves may be from the points.
    reach: f64,
}

impl Seam {
    /// Find where `a` and `b` are both zero, inside a box. `None` if they never are.
    ///
    /// `ranges` are their `Shape::range`.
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
        width: f64,
    ) -> Option<Self> {
        if low.cmpgt(high).any() || !(high - low).is_finite() {
            return None;
        }
        let mut half = (high - low) * 0.5 + Vec3::splat(width * 1e-3);
        let mut centers = vec![(low + high) * 0.5];
        while half.length() > width * 0.125 && centers.len() <= MOST / 2 {
            let axis = if half.x >= half.y.max(half.z) {
                Vec3::X
            } else if half.y >= half.z {
                Vec3::Y
            } else {
                Vec3::Z
            };
            half -= half * axis * 0.5;
            let radius = half.length();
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
        let radius = half.length();
        let mut points = parallel_map(&centers, |p| settle(a, b, *p, radius));
        // Neighboring boxes find the same places, and from afar a few points look like a line.
        let apart = radius.max(width * 0.25);
        let spot = |p: &Vec3| (*p / apart).round().to_array().map(|v| v as i64);
        points.sort_by_cached_key(spot);
        points.dedup_by_key(|p| spot(p));
        // One box has at least one point no farther away than its own size.
        let reach = if radius > width * 0.125 { radius } else { 0.0 };
        Some(Self::new(points, reach))
    }

    fn new(points: Vec<Vec3>, reach: f64) -> Self {
        let boxes = points
            .chunks(GROUP)
            .map(|group| {
                let start = (Vec3::INFINITY, Vec3::NEG_INFINITY);
                group
                    .iter()
                    .fold(start, |(low, high), p| (low.min(*p), high.max(*p)))
            })
            .collect();
        Self {
            points,
            boxes,
            reach,
        }
    }

    pub(crate) fn map(&self, change: impl Fn(Vec3) -> Vec3) -> Self {
        Self::new(self.points.iter().map(|p| change(*p)).collect(), self.reach)
    }

    /// Share of a blend of this width that is left at `p`: all of it up to `width` from
    /// where the surfaces cross, nothing from twice that.
    pub(crate) fn share(&self, p: Vec3, width: f64) -> f64 {
        let near = width + self.reach;
        let mut best = (width + near).powi(2);
        for (group, (low, high)) in self.points.chunks(GROUP).zip(&self.boxes) {
            if p.distance_squared(p.clamp(*low, *high)) < best {
                best = group
                    .iter()
                    .fold(best, |best, q| best.min(p.distance_squared(*q)));
                if best <= near * near {
                    return 1.0;
                }
            }
        }
        let t = (2.0 - (best.sqrt() - self.reach) / width).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// Move a point near both surfaces onto both, if that works.
fn settle(a: &impl Fn(Vec3) -> f64, b: &impl Fn(Vec3) -> f64, start: Vec3, radius: f64) -> Vec3 {
    let step = radius * 1e-3;
    let slope = |f: &dyn Fn(Vec3) -> f64, p: Vec3| {
        let along = |d: Vec3| (f(p + d * step) - f(p - d * step)) / (2.0 * step);
        Vec3::new(along(Vec3::X), along(Vec3::Y), along(Vec3::Z))
    };
    let mut p = start;
    for _ in 0..4 {
        let (da, db) = (a(p), b(p));
        let (ga, gb) = (slope(a, p), slope(b, p));
        let (aa, ab, bb) = (ga.dot(ga), ga.dot(gb), gb.dot(gb));
        let det = aa * bb - ab * ab;
        if det < 1e-3 {
            break;
        }
        p -= ga * ((bb * da - ab * db) / det) + gb * ((aa * db - ab * da) / det);
        if p.distance(start) > radius * 2.0 {
            return start;
        }
    }
    p
}
