//! Outlines of extruded and revolved shapes.

use c3d_core::math::DVec2;

/// Edges per group. Outlines such as gears have thousands of edges, most of them too far
/// away to matter.
const GROUP: usize = 16;

/// A closed polygon with even-odd fill.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Polygon {
    points: Vec<DVec2>,
    /// Box around the edges that end at each group of points.
    boxes: Vec<(DVec2, DVec2)>,
}

impl Polygon {
    /// Takes at least one point.
    pub(crate) fn new(points: Vec<DVec2>) -> Self {
        let mut previous = points[points.len() - 1];
        let boxes = points
            .chunks(GROUP)
            .map(|group| {
                let around = |(low, high): (DVec2, DVec2), p: &DVec2| (low.min(*p), high.max(*p));
                let corners = group.iter().fold((previous, previous), around);
                previous = group[group.len() - 1];
                corners
            })
            .collect();
        Self { points, boxes }
    }

    pub(crate) fn points(&self) -> &[DVec2] {
        &self.points
    }

    pub(crate) fn map(&self, change: impl Fn(DVec2) -> DVec2) -> Self {
        Self::new(self.points.iter().map(|p| change(*p)).collect())
    }

    /// Exact signed distance.
    ///
    /// For a revolved profile, edges lying on the axis are interior, not surface.
    pub(crate) fn distance(&self, p: DVec2, revolved: bool) -> f64 {
        let mut best = f64::INFINITY;
        let mut inside = false;
        let mut first = 0;
        if self.boxes.len() > 1 {
            // The closest box most likely has the closest edge. After it, few others matter.
            let mut closest = f64::INFINITY;
            for (group, corners) in self.boxes.iter().enumerate() {
                let bound = box_distance_squared(*corners, p);
                if bound < closest {
                    (closest, first) = (bound, group);
                }
            }
            self.visit(first, p, revolved, &mut best, &mut inside);
        }
        for (group, corners) in self.boxes.iter().enumerate() {
            if self.boxes.len() > 1 && group == first {
                continue;
            }
            // Leave room for rounding, so that the result is the same as without groups.
            let near = box_distance_squared(*corners, p) <= best * (1.0 + 1e-9);
            let beside = corners.0.y <= p.y && p.y <= corners.1.y;
            if near || beside {
                self.visit(group, p, revolved, &mut best, &mut inside);
            }
        }
        if inside {
            -best.sqrt()
        } else {
            best.sqrt()
        }
    }

    /// Outward normals of edges that are not short, and distances of their lines from the
    /// origin.
    pub(crate) fn long_edges(&self, revolved: bool) -> Vec<(DVec2, f64)> {
        let mut low = DVec2::INFINITY;
        let mut high = DVec2::NEG_INFINITY;
        for (a, b) in &self.boxes {
            (low, high) = (low.min(*a), high.max(*b));
        }
        let size = (high - low).max_element();
        let mut previous = self.points[self.points.len() - 1];
        let mut found = Vec::new();
        for &current in &self.points {
            let (edge, middle) = (current - previous, (current + previous) * 0.5);
            previous = current;
            if edge.length() < size * 0.05 {
                continue;
            }
            let mut normal = edge.perp().normalize();
            if self.distance(middle + normal * (size * 1e-6), revolved) < 0.0 {
                normal = -normal;
            }
            found.push((normal, middle.dot(normal)));
        }
        found
    }

    /// Whether a point is inside, a little faster than the distance.
    pub(crate) fn contains(&self, p: DVec2) -> bool {
        let mut previous = self.points[self.points.len() - 1];
        let mut inside = false;
        for &current in &self.points {
            let edge = current - previous;
            if (previous.y > p.y) != (current.y > p.y)
                && p.x < edge.x * (p.y - previous.y) / edge.y + previous.x
            {
                inside = !inside;
            }
            previous = current;
        }
        inside
    }

    fn visit(&self, group: usize, p: DVec2, revolved: bool, best: &mut f64, inside: &mut bool) {
        let start = group * GROUP;
        let end = self.points.len().min(start + GROUP);
        let mut previous = self.points[start.checked_sub(1).unwrap_or(self.points.len() - 1)];
        for &current in &self.points[start..end] {
            let edge = current - previous;
            if !(revolved && previous.x == 0.0 && current.x == 0.0) {
                let t = ((p - previous).dot(edge) / edge.length_squared()).clamp(0.0, 1.0);
                *best = best.min((p - previous - edge * t).length_squared());
            }
            if (previous.y > p.y) != (current.y > p.y)
                && p.x < edge.x * (p.y - previous.y) / edge.y + previous.x
            {
                *inside = !*inside;
            }
            previous = current;
        }
    }
}

fn box_distance_squared((low, high): (DVec2, DVec2), p: DVec2) -> f64 {
    (low - p).max(p - high).max(DVec2::ZERO).length_squared()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_do_not_change_the_distance() {
        let star = |count: usize| -> Vec<DVec2> {
            let corner = |i: usize| {
                let radius = if i.is_multiple_of(2) { 1.0 } else { 0.8 };
                DVec2::from_angle(i as f64 / count as f64 * std::f64::consts::TAU) * radius
            };
            (0..count).map(corner).collect()
        };
        for count in [3, 15, 16, 17, 33, 500] {
            let polygon = Polygon::new(star(count));
            for i in 0..2000 {
                let p = DVec2::new(f64::from(i % 47) - 23.0, f64::from(i % 43) - 21.0) * 0.06;
                let (mut best, mut inside) = (f64::INFINITY, false);
                for group in 0..polygon.boxes.len() {
                    polygon.visit(group, p, false, &mut best, &mut inside);
                }
                let expected = if inside { -best.sqrt() } else { best.sqrt() };
                assert_eq!(polygon.distance(p, false), expected, "{count} points, {p}");
            }
        }
    }
}
