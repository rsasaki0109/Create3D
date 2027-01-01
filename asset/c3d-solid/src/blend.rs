//! Rounds the corners where shapes meet.
//!
//! A plain smooth minimum lifts surfaces wherever two shapes are close to each other, also
//! where they share a face. There is only something to fill where their surfaces face
//! different ways, so the blend is as wide as that calls for.

use c3d_core::math::Length;

use crate::seam::{Seam, Share};
use crate::Vec3;

/// How far around a place directions are averaged, in widths. Curves are traced by short lines,
/// and next to a sharp edge directions turn at once from those of one side to those of the
/// other; neither must be seen in a blend.
const AROUND: f64 = 0.25;

/// How neighbors in a list of children are joined.
#[derive(Debug, Clone, Default)]
pub(crate) struct Blend {
    pub(crate) width: f64,
    /// For each child but the first: where it crosses the ones before it.
    /// Children without a crossing are drawn toward the others wherever they come close.
    pub(crate) seams: Vec<Option<Seam>>,
}

impl Blend {
    /// How far around a place distances matter there.
    pub(crate) fn reach(&self) -> f64 {
        self.width * AROUND
    }

    pub(crate) fn map(&self, change: impl Fn(Vec3) -> Vec3) -> Self {
        let seams = self.seams.iter();
        Self {
            width: self.width,
            seams: seams
                .map(|seam| seam.as_ref().map(|seam| seam.map(&change)))
                .collect(),
        }
    }

    /// Smallest of the distances to children at `p`, with corners between them filled.
    ///
    /// `children` are numbers of children, and `distance` is that to one of them at a place.
    /// `outside` tells that corners are outside of all children, as in a union. Inside, the
    /// direction to the closest surface jumps halfway between faces, so blends there cannot
    /// depend on it.
    pub(crate) fn least(
        &self,
        children: impl Iterator<Item = usize>,
        distance: impl Fn(usize, Vec3) -> f64,
        p: Vec3,
        outside: bool,
    ) -> f64 {
        let width = self.width;
        if width <= 0.0 {
            return children.fold(f64::INFINITY, |least, i| least.min(distance(i, p)));
        }
        let facing = |child: usize| mean_slope(|p| distance(child, p), p, width * AROUND);
        let mut least = f64::INFINITY;
        let mut side = Side::Of(usize::MAX);
        for child in children {
            let other = distance(child, p);
            if !least.is_finite() {
                (least, side) = (other, Side::Of(child));
                continue;
            }
            let seam = child.checked_sub(1).and_then(|i| self.seams[i].as_ref());
            let left = if (least - other).abs() >= width {
                Share::default()
            } else {
                seam.map_or_else(Share::all, |seam| seam.share(p, width))
            };
            let share = left.most();
            // Too far apart for what is left of the width, there is nothing to fill.
            if (least - other).abs() >= width * share {
                if other < least {
                    (least, side) = (other, Side::Of(child));
                }
                continue;
            }
            if !outside {
                least = smooth_min(least, other, width * share);
                continue;
            }
            let a = match side {
                Side::Of(child) => facing(child),
                Side::Facing(normal) => normal,
            };
            let b = facing(child);
            // An arc between surfaces reaches as far as this from the corner. It is all of
            // the width at a right angle. Farther inside, directions jump and do not count.
            let needed = if seam.is_some() {
                let needed = (1.0 - a.dot(b)).clamp(0.0, 1.0);
                let depth = (-least.min(other) / (width * 0.25)).clamp(0.0, 1.0);
                needed + (1.0 - needed) * depth
            } else {
                1.0
            };
            // Both tell how much of a corner there is, one at its seam and one here.
            let k = width * both(share, needed);
            // How much the closer one counts.
            let near = if k > 0.0 {
                (0.5 + 0.5 * (least - other).abs() / k).min(1.0)
            } else {
                1.0
            };
            let toward = if least <= other { near } else { 1.0 - near };
            side = Side::Facing((a * toward + b * (1.0 - toward)).unit_or(a));
            let sharp = least.min(other);
            let filled = |share: f64| smooth_min(least, other, width * both(share, needed));
            // Fill up to the flat faces at which a corner ends, but not beyond.
            let capped = left.capped().iter();
            let capped = capped.map(|(share, height)| filled(*share).max(*height));
            let joined = capped.fold(filled(left.free), f64::min);
            least = joined.min(sharp);
        }
        least
    }
}

/// Which way the surface of the children so far faces.
#[derive(Clone, Copy)]
enum Side {
    /// As that of one child, not looked up so far.
    Of(usize),
    Facing(Vec3),
}

/// The smaller of two shares of a width. They change places without a bend, as that would be
/// seen along a whole blend, and both are all of it if they are close to that.
fn both(a: f64, b: f64) -> f64 {
    smooth_min(a, b, (a + b) * 0.12 * (1.0 - a * b).max(0.0))
}

/// Mean slope of a field in a ball, from its values on the surface.
fn mean_slope(field: impl Fn(Vec3) -> f64, p: Vec3, radius: f64) -> Vec3 {
    // Corners of an icosahedron.
    const A: f64 = 0.525_731_112_119_133_6;
    const B: f64 = 0.850_650_808_352_039_9;
    const HALF: [Vec3; 6] = [
        Vec3::new(0.0, A, B),
        Vec3::new(0.0, -A, B),
        Vec3::new(A, B, 0.0),
        Vec3::new(-A, B, 0.0),
        Vec3::new(B, 0.0, A),
        Vec3::new(B, 0.0, -A),
    ];
    let slopes = HALF.map(|d| d * (field(p + d * radius) - field(p - d * radius)));
    slopes.into_iter().sum::<Vec3>() / (radius * 4.0)
}

/// Quadratic polynomial smooth minimum; exact `min` when `k` is zero.
pub(crate) fn smooth_min(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}
