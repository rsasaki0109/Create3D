//! Surface points of a part, grouped so that far groups are skipped as a whole.

use c3d_core::math::{DMat3, DMat4, DVec3};
use c3d_solid::MeshField;

/// Points in the smallest groups.
const LEAF: usize = 8;

/// Points in nested balls.
pub(crate) struct Cloud {
    points: Vec<DVec3>,
    balls: Vec<Ball>,
}

struct Ball {
    center: DVec3,
    radius: f64,
    first: usize,
    count: usize,
    /// Second half; the first one directly follows. Zero for the smallest groups.
    right: usize,
}

/// What a search still looks for. Depths are negative outside the solid.
pub(crate) trait Search {
    /// Whether points with a depth within this range can still matter.
    fn wants(&self, least: f64, most: f64) -> bool;
    /// How far outside the solid points can matter. It is enough to know that others are
    /// farther away.
    fn reach(&self) -> f64;
    /// A point as stored, where it is now, and its depth there.
    fn visit(&mut self, point: DVec3, spot: DVec3, depth: f64);
}

impl Cloud {
    pub(crate) fn new(mut points: Vec<DVec3>) -> Self {
        let mut balls = Vec::new();
        if !points.is_empty() {
            group(&mut points, 0, &mut balls);
        }
        Self { points, balls }
    }

    pub(crate) fn len(&self) -> usize {
        self.points.len()
    }

    /// One point of every smallest group: the one that sticks out most.
    pub(crate) fn thinned(&self) -> Self {
        let Some(whole) = self.balls.first() else {
            return Self::new(Vec::new());
        };
        let far = |p: &DVec3| p.distance_squared(whole.center);
        let groups = self.balls.iter().filter(|ball| ball.right == 0);
        let points = groups.filter_map(|ball| {
            let points = &self.points[ball.first..ball.first + ball.count];
            points
                .iter()
                .copied()
                .max_by(|a, b| far(a).total_cmp(&far(b)))
        });
        Self::new(points.collect())
    }

    /// Visit points, moved by `motion`, by their depth in `field`.
    ///
    /// Visits every point the search wants, and usually few others.
    pub(crate) fn search(&self, field: &MeshField, motion: DMat4, search: &mut impl Search) {
        // Distances only carry over from the center of a group if nothing is stretched,
        // and holes are capped where no surface is, so depth jumps there.
        let turn = DMat3::from_mat4(motion);
        let rigid = (turn.transpose() * turn).abs_diff_eq(DMat3::IDENTITY, 1e-5);
        let mut place = Place {
            field,
            motion,
            hint: 0,
        };
        if !rigid || !field.report().watertight {
            for point in &self.points {
                let (spot, depth) = place.depth(*point, None, f64::INFINITY);
                search.visit(*point, spot, depth);
            }
        } else if let Some(ball) = self.balls.first() {
            let center = place
                .depth(ball.center, None, search.reach() + ball.radius)
                .1;
            self.descend(0, center, &mut place, search);
        }
    }

    fn descend(&self, index: usize, center: f64, place: &mut Place, search: &mut impl Search) {
        let ball = &self.balls[index];
        // Depth changes no faster than position.
        if !search.wants(center - ball.radius, center + ball.radius) {
            return;
        }
        // The surface is too far away for some to be inside and others outside.
        let inside = (center.abs() > ball.radius).then_some(center > 0.0);
        if ball.right == 0 {
            for point in &self.points[ball.first..ball.first + ball.count] {
                let (spot, depth) = place.depth(*point, inside, search.reach());
                if depth > f64::NEG_INFINITY {
                    search.visit(*point, spot, depth);
                }
            }
            return;
        }
        let hint = place.hint;
        let mut halves = [index + 1, ball.right].map(|half| {
            place.hint = hint;
            let ball = &self.balls[half];
            let reach = search.reach() + ball.radius;
            let depth = place.depth(ball.center, inside, reach).1;
            (half, depth, place.hint)
        });
        // The deeper half first, as what it finds may rule out the other one.
        if halves[1].1 > halves[0].1 {
            halves.swap(0, 1);
        }
        for (half, center, hint) in halves {
            place.hint = hint;
            self.descend(half, center, place, search);
        }
    }
}

/// Where a cloud is, relative to a solid.
struct Place<'a> {
    field: &'a MeshField,
    motion: DMat4,
    /// Triangle found last.
    hint: usize,
}

impl Place<'_> {
    /// Where a point is now and its signed depth, given whether it is inside, if known.
    /// The depth is minus infinity for points outside and farther away than `reach`.
    fn depth(&mut self, point: DVec3, inside: Option<bool>, reach: f64) -> (DVec3, f64) {
        let spot = self.motion.transform_point3(point);
        let (low, high) = self.field.bounds();
        let inside = inside.unwrap_or_else(|| {
            let outside = spot.cmplt(low).any() || spot.cmpgt(high).any();
            !outside && self.field.contains(spot)
        });
        if inside {
            let (distance, hint) = self.field.nearest(spot, self.hint);
            self.hint = hint;
            return (spot, distance);
        }
        // A little more, so that rounding does not lose any.
        let reach = reach * (1.0 + 1e-9);
        if reach > 0.0 {
            if let Some((distance, hint)) = self.field.nearest_within(spot, self.hint, reach) {
                self.hint = hint;
                return (spot, -distance);
            }
        }
        (spot, f64::NEG_INFINITY)
    }
}

fn group(points: &mut [DVec3], first: usize, balls: &mut Vec<Ball>) {
    let (low, high) = points
        .iter()
        .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        });
    let center = (low + high) * 0.5;
    let radius = points.iter().map(|p| p.distance(center));
    let index = balls.len();
    balls.push(Ball {
        center,
        radius: radius.fold(0.0, f64::max) * (1.0 + 1e-4),
        first,
        count: points.len(),
        right: 0,
    });
    if points.len() <= LEAF {
        return;
    }
    let size = high - low;
    let axis = if size.x >= size.y.max(size.z) {
        0
    } else if size.y >= size.z {
        1
    } else {
        2
    };
    let middle = points.len() / 2;
    points.select_nth_unstable_by(middle, |a, b| a[axis].total_cmp(&b[axis]));
    let (one, two) = points.split_at_mut(middle);
    group(one, first, balls);
    balls[index].right = balls.len();
    group(two, first + middle, balls);
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_solid::{build_recipe, Recipe};

    /// Keeps every depth within a range, and counts points looked at.
    struct Within {
        range: [f64; 2],
        found: Vec<f64>,
        seen: usize,
    }

    impl Search for Within {
        fn wants(&self, least: f64, most: f64) -> bool {
            most >= self.range[0] && least <= self.range[1]
        }

        fn reach(&self) -> f64 {
            -self.range[0]
        }

        fn visit(&mut self, _: DVec3, _: DVec3, depth: f64) {
            self.seen += 1;
            if self.wants(depth, depth) {
                self.found.push(depth);
            }
        }
    }

    #[test]
    fn skipping_groups_loses_no_point() {
        let recipe = Recipe::from_value(serde_json::json!({ "name": "t", "resolution": 48,
            "parts": [{ "name": "cup", "shape": { "op": "difference", "children": [
                { "op": "cylinder", "radius": 1, "height": 2 },
                { "op": "cylinder", "radius": 0.8, "height": 2, "at": [0, 0.3, 0] } ] } }] }))
        .expect("recipe");
        let model = build_recipe(&recipe, &|_| Err("none".into())).expect("build");
        let solid = model.parts[0].solid.as_ref().expect("solid");
        let field = MeshField::new(solid.mesh.as_ref().expect("mesh")).expect("field");
        let points = field.surface_points(3000);
        let cloud = Cloud::new(points.clone());
        let motion = DMat4::from_rotation_x(0.7) * DMat4::from_translation(DVec3::X * 0.4);
        for range in [[0.05, 0.08], [-0.02, 0.0], [-0.5, -0.45]] {
            let mut search = Within {
                range,
                found: Vec::new(),
                seen: 0,
            };
            cloud.search(&field, motion, &mut search);
            let mut expected: Vec<f64> = points
                .iter()
                .map(|p| motion.transform_point3(*p))
                .map(|p| {
                    let depth = field.unsigned(p);
                    if field.contains(p) {
                        depth
                    } else {
                        -depth
                    }
                })
                .filter(|depth| (range[0]..=range[1]).contains(depth))
                .collect();
            expected.sort_by(f64::total_cmp);
            search.found.sort_by(f64::total_cmp);
            assert!(!expected.is_empty());
            assert_eq!(search.found.len(), expected.len());
            for (found, expected) in search.found.iter().zip(&expected) {
                assert!((found - expected).abs() < 1e-12);
            }
            assert!(search.seen < points.len() * 3 / 4, "{} seen", search.seen);
        }
    }
}
