//! A shape reduced to what matters in a small region.
//!
//! Most of a part is far from any one place on its surface. Values stay exactly the same,
//! as only children are left out that cannot have a say there.

use crate::shape::{smooth_min, Blend, Join, Op, Shape};
use crate::Vec3;

/// A shape as seen from inside a ball.
pub(crate) struct Local<'a> {
    shape: &'a Shape,
    parts: Parts<'a>,
}

enum Parts<'a> {
    /// All of the shape.
    All,
    /// The child of a shell or offset.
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
            (op, Parts::Some(children)) => {
                let (blend, join) = joint(op);
                let mut children = children.iter();
                let (index, first) = children.next().expect("at least one child matters");
                let start = first.distance(p);
                // What is cut away has its inside out.
                let start = if join == Join::Difference && *index > 0 {
                    -start
                } else {
                    start
                };
                children.fold(start, |a, (index, child)| {
                    join.apply(blend, a, child.distance(p), *index, p)
                })
            }
            (op, _) => op.distance(p),
        };
        distance * self.shape.scale
    }

    /// Outward unit normal, for points inside the ball.
    pub(crate) fn normal(&self, p: Vec3, step: f64) -> Vec3 {
        crate::shape::normal(|p| self.distance(p), p, step)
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
                let (parts, range) = chosen(children, blend.width, join, center, radius);
                (Parts::Some(parts), range)
            }
            (op, _) => (Parts::All, op.range(center)),
        };
        let shape = self.shape;
        (Self { shape, parts }, (low * scale, high * scale))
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
    width: f64,
    join: Join,
    center: Vec3,
    radius: f64,
) -> (Vec<(usize, Local<'a>)>, (f64, f64)) {
    let mut kept: Vec<(usize, Local<'a>)> = Vec::new();
    // As if everything were a union: the range of the smallest value so far.
    let mut range = (f64::INFINITY, f64::INFINITY);
    for (index, child) in children {
        let (local, (low, high)) = child.within(center, radius);
        let turned = match join {
            Join::Union => false,
            Join::Intersect => true,
            Join::Difference => *index == 0,
        };
        let (low, high) = if turned { (-high, -low) } else { (low, high) };
        // On the way through the ball, both sides can change by its radius. The smooth
        // minimum is exactly the smaller one when they are at least the width apart.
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
