//! Triangles between points of a plane that keep given edges (constrained Delaunay).

use std::collections::{HashSet, VecDeque};

use c3d_core::math::DVec2;

const NONE: usize = usize::MAX;
/// Points closer to a side than this, compared to the size of everything, are on it.
const ON: f64 = 1e-13;

struct Net<'a> {
    points: &'a [DVec2],
    /// Corners counter-clockwise, and the triangle beyond the side across from each.
    triangles: Vec<([usize; 3], [usize; 3])>,
    /// A triangle at each point.
    near: Vec<usize>,
}

/// Triangles that cover at least everything between the edges, counter-clockwise. None if
/// edges cross, or points are at the same place or on an edge.
pub(crate) fn triangulate(
    points: &[DVec2],
    edges: impl Iterator<Item = [usize; 2]>,
) -> Option<Vec<[usize; 3]>> {
    let low = points.iter().fold(DVec2::INFINITY, |a, b| a.min(*b));
    let high = points.iter().fold(DVec2::NEG_INFINITY, |a, b| a.max(*b));
    let size = (high - low).max_element();
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    let count = points.len();
    let mut placed: Vec<DVec2> = points
        .iter()
        .map(|p| (*p - (low + high) * 0.5) / size)
        .collect();
    placed.extend([(-30.0, -20.0), (30.0, -20.0), (0.0, 40.0)].map(DVec2::from));
    let mut net = Net {
        points: &placed,
        triangles: vec![([count, count + 1, count + 2], [NONE; 3])],
        near: vec![0; count + 3],
    };
    // In stripes, so that the next point is close to the last.
    let stripes = (count as f64).sqrt().ceil();
    let mut order: Vec<usize> = (0..count).collect();
    let stripe = |i: usize| ((placed[i].y + 0.5) * stripes * 0.5) as i64;
    order.sort_by(|a, b| {
        let along = |i: usize| placed[i].x * if stripe(i) % 2 == 0 { 1.0 } else { -1.0 };
        (stripe(*a).cmp(&stripe(*b))).then(along(*a).total_cmp(&along(*b)))
    });
    for point in order {
        net.insert(point)?;
    }
    let edges: Vec<[usize; 2]> = edges.collect();
    for edge in &edges {
        net.keep(*edge)?;
    }
    // One that crosses another took its place.
    let sides: HashSet<(usize, usize)> = (net.triangles.iter())
        .flat_map(|([a, b, c], _)| [(*a, *b), (*b, *c), (*c, *a)])
        .collect();
    if !edges.iter().all(|[a, b]| sides.contains(&(*a, *b))) {
        return None;
    }
    let inner = |t: &[usize; 3]| t.iter().all(|v| *v < count);
    let all = net.triangles.into_iter().map(|(corners, _)| corners);
    Some(all.filter(inner).collect())
}

impl Net<'_> {
    /// Twice the area, positive if counter-clockwise.
    fn turn(&self, a: usize, b: usize, c: usize) -> f64 {
        let [a, b, c] = [a, b, c].map(|i| self.points[i]);
        (b - a).perp_dot(c - a)
    }

    fn slot(&self, triangle: usize, neighbor: usize) -> usize {
        let beyond = self.triangles[triangle].1;
        beyond
            .iter()
            .position(|t| *t == neighbor)
            .expect("they are neighbors")
    }

    fn relink(&mut self, triangle: usize, from: usize, to: usize) {
        if triangle != NONE {
            let slot = self.slot(triangle, from);
            self.triangles[triangle].1[slot] = to;
        }
    }

    fn set(&mut self, index: usize, corners: [usize; 3], beyond: [usize; 3]) {
        if index == self.triangles.len() {
            self.triangles.push((corners, beyond));
        } else {
            self.triangles[index] = (corners, beyond);
        }
        for v in corners {
            self.near[v] = index;
        }
    }

    fn insert(&mut self, p: usize) -> Option<()> {
        // Walk there from the newest triangle.
        let mut at = self.triangles.len() - 1;
        let mut steps = 0;
        let (corners, beyond) = loop {
            let (corners, beyond) = self.triangles[at];
            let out = (0..3).map(|k| (k + steps) % 3).find(|k| {
                let side = [corners[(k + 1) % 3], corners[(k + 2) % 3]];
                self.turn(side[0], side[1], p) < -ON
            });
            let Some(out) = out else {
                break (corners, beyond);
            };
            at = beyond[out];
            steps += 1;
            if at == NONE || steps > self.triangles.len() * 3 {
                return None;
            }
        };
        if corners
            .iter()
            .any(|v| self.points[*v].distance(self.points[p]) < 1e-9)
        {
            return None;
        }
        let side = (0..3).find(|k| self.turn(corners[(k + 1) % 3], corners[(k + 2) % 3], p) <= ON);
        let new = self.triangles.len();
        let mut check = Vec::new();
        if let Some(k) = side {
            // On a side: both triangles there are cut in two.
            let [a, b, c] = [0, 1, 2].map(|i| corners[(k + i) % 3]);
            let [other, ca, ab] = [0, 1, 2].map(|i| beyond[(k + i) % 3]);
            if other == NONE {
                return None;
            }
            let slot = self.slot(other, at);
            let (far, out) = self.triangles[other];
            let d = far[slot];
            let [db, dc] = [1, 2].map(|i| (far[(slot + i) % 3], out[(slot + i) % 3]));
            // Across from c is the side from b to d, and the other way round.
            let (bd, cd) = if db.0 == c {
                (db.1, dc.1)
            } else {
                (dc.1, db.1)
            };
            let (one, two) = (new, new + 1);
            self.set(at, [a, b, p], [other, one, ab]);
            self.set(one, [a, p, c], [two, ca, at]);
            self.set(other, [d, p, b], [at, bd, two]);
            self.set(two, [d, c, p], [one, other, cd]);
            self.relink(ca, at, one);
            self.relink(cd, other, two);
            check.extend([at, one, other, two]);
        } else {
            let [a, b, c] = corners;
            let [bc, ca, ab] = beyond;
            let (one, two) = (new, new + 1);
            self.set(at, [p, b, c], [bc, one, two]);
            self.set(one, [p, c, a], [ca, two, at]);
            self.set(two, [p, a, b], [ab, at, one]);
            self.relink(ca, at, one);
            self.relink(ab, at, two);
            check.extend([at, one, two]);
        }
        while let Some(triangle) = check.pop() {
            let (corners, beyond) = self.triangles[triangle];
            let Some(slot) = corners.iter().position(|v| *v == p) else {
                continue;
            };
            let other = beyond[slot];
            if other == NONE {
                continue;
            }
            let far = self.triangles[other].0[self.slot(other, triangle)];
            if self.is_around(corners, far) && self.is_convex(triangle, slot) {
                self.flip(triangle, slot);
                check.extend([triangle, other]);
            }
        }
        Some(())
    }

    /// Whether the circle through the corners has a point in it.
    fn is_around(&self, corners: [usize; 3], p: usize) -> bool {
        let p = self.points[p];
        let [a, b, c] = corners.map(|i| self.points[i] - p);
        let det = a.length_squared() * b.perp_dot(c) - b.length_squared() * a.perp_dot(c)
            + c.length_squared() * a.perp_dot(b);
        det > 1e-14
    }

    /// Whether the side across from a corner can be turned.
    fn is_convex(&self, triangle: usize, slot: usize) -> bool {
        let (corners, beyond) = self.triangles[triangle];
        let other = beyond[slot];
        let far = self.triangles[other].0[self.slot(other, triangle)];
        let [a, b, c] = [0, 1, 2].map(|i| corners[(slot + i) % 3]);
        self.turn(a, b, far) > ON && self.turn(a, far, c) > ON
    }

    /// Put the side across from a corner between that corner and the one beyond.
    fn flip(&mut self, triangle: usize, slot: usize) {
        let (corners, beyond) = self.triangles[triangle];
        let other = beyond[slot];
        let back = self.slot(other, triangle);
        let (theirs, outer) = self.triangles[other];
        let [a, b, c] = [0, 1, 2].map(|i| corners[(slot + i) % 3]);
        let [_, ca, ab] = [0, 1, 2].map(|i| beyond[(slot + i) % 3]);
        // Theirs are d, c, b.
        let d = theirs[back];
        let [_, bd, dc] = [0, 1, 2].map(|i| outer[(back + i) % 3]);
        self.set(triangle, [a, b, d], [bd, other, ab]);
        self.set(other, [a, d, c], [dc, ca, triangle]);
        self.relink(bd, other, triangle);
        self.relink(ca, triangle, other);
    }

    /// Triangles around a point.
    fn around(&self, v: usize) -> Vec<usize> {
        let first = self.near[v];
        let mut found = vec![first];
        let mut at = first;
        loop {
            let (corners, beyond) = self.triangles[at];
            let slot = corners
                .iter()
                .position(|c| *c == v)
                .expect("it is a corner");
            at = beyond[(slot + 1) % 3];
            // All given points are well inside of the first triangle.
            if at == NONE || at == first {
                return found;
            }
            found.push(at);
        }
    }

    /// Make sure that there is a side between two points (after Sloan).
    fn keep(&mut self, [a, b]: [usize; 2]) -> Option<()> {
        let mut crossed = self.crossed(a, b)?;
        // Those that cannot be turned yet wait until others are.
        let mut left = crossed.len() * crossed.len() * 4 + 16;
        while let Some([c, d]) = crossed.pop_front() {
            left = left.checked_sub(1)?;
            let (triangle, slot) = self.across(c, d)?;
            if !self.is_convex(triangle, slot) {
                crossed.push_back([c, d]);
                continue;
            }
            let (corners, beyond) = self.triangles[triangle];
            let other = beyond[slot];
            let far = self.triangles[other].0[self.slot(other, triangle)];
            let near = corners[slot];
            self.flip(triangle, slot);
            let ends = [near, far];
            let crosses = self.turn(a, b, near) * self.turn(a, b, far) < 0.0;
            if crosses && !ends.contains(&a) && !ends.contains(&b) {
                crossed.push_back(ends);
            }
        }
        Some(())
    }

    /// The triangle with a side from one point to another, and the corner across from it.
    fn across(&self, a: usize, b: usize) -> Option<(usize, usize)> {
        self.around(a).into_iter().find_map(|t| {
            let corners = self.triangles[t].0;
            let slot = corners.iter().position(|v| *v == a)?;
            (corners[(slot + 1) % 3] == b).then_some((t, (slot + 2) % 3))
        })
    }

    /// Sides that cross a line between two points, in order.
    fn crossed(&self, a: usize, b: usize) -> Option<VecDeque<[usize; 2]>> {
        let mut found = VecDeque::new();
        let around = self.around(a);
        if around.iter().any(|t| self.triangles[*t].0.contains(&b)) {
            return Some(found);
        }
        let (mut triangle, mut slot) = around.into_iter().find_map(|t| {
            let corners = self.triangles[t].0;
            let slot = corners.iter().position(|v| *v == a)?;
            let [c, d] = [1, 2].map(|i| corners[(slot + i) % 3]);
            (self.turn(a, b, c) < 0.0 && self.turn(a, b, d) > 0.0).then_some((t, slot))
        })?;
        loop {
            let (corners, beyond) = self.triangles[triangle];
            let [right, left] = [1, 2].map(|i| corners[(slot + i) % 3]);
            found.push_back([right, left]);
            let other = beyond[slot];
            if other == NONE {
                return None;
            }
            let far = self.triangles[other].0[self.slot(other, triangle)];
            if far == b {
                return Some(found);
            }
            let side = self.turn(a, b, far);
            if side.abs() <= ON {
                return None;
            }
            // The corner left behind is across from the next side.
            let behind = if side > 0.0 { left } else { right };
            slot = (self.triangles[other].0.iter()).position(|v| *v == behind)?;
            triangle = other;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[DVec2], triangles: &[[usize; 3]]) -> f64 {
        let twice = triangles
            .iter()
            .map(|t| (points[t[1]] - points[t[0]]).perp_dot(points[t[2]] - points[t[0]]));
        twice
            .inspect(|a| assert!(*a > 0.0, "turned over"))
            .sum::<f64>()
            * 0.5
    }

    #[test]
    fn grids_with_points_on_lines_are_covered() {
        let points: Vec<DVec2> = (0..400)
            .map(|i| DVec2::new(f64::from(i % 20), f64::from(i / 20)) * 0.1)
            .collect();
        let triangles = triangulate(&points, std::iter::empty()).unwrap();
        assert!((area(&points, &triangles) - 1.9 * 1.9).abs() < 1e-9);
    }

    #[test]
    fn edges_are_kept() {
        // A star has edges far from what the closest points would give.
        let count = 60;
        let mut points: Vec<DVec2> = (0..count)
            .map(|i| {
                let radius = if i % 2 == 0 { 1.0 } else { 0.15 };
                DVec2::from_angle(f64::from(i) * std::f64::consts::TAU / f64::from(count)) * radius
            })
            .collect();
        let edges: Vec<_> = (0..count as usize).map(|i| [i, (i + 1) % 60]).collect();
        points.extend((0..300).map(|i| {
            let angle = f64::from(i) * 2.399_963;
            DVec2::from_angle(angle) * (1.3 + 0.002 * f64::from(i))
        }));
        let triangles = triangulate(&points, edges.iter().copied()).unwrap();
        for [a, b] in edges {
            assert!(triangles.iter().any(|t| t.contains(&a) && t.contains(&b)));
        }
    }

    #[test]
    fn long_edges_through_many_points_are_kept() {
        // Points close to a line on both sides, nowhere on it.
        let mut points: Vec<DVec2> = (1..200)
            .map(|i| {
                let side = f64::from((i * 7919) % 13 - 6);
                DVec2::new(f64::from(i), side + 0.5) * 0.005
            })
            .collect();
        points.extend([DVec2::ZERO, DVec2::new(1.0, 0.0)]);
        let end = points.len();
        let triangles = triangulate(&points, std::iter::once([end - 2, end - 1])).unwrap();
        let has = |v: usize| move |t: &&[usize; 3]| t.contains(&v);
        let both = triangles.iter().filter(has(end - 2)).filter(has(end - 1));
        assert_eq!(both.count(), 2);
        area(&points, &triangles);
    }

    #[test]
    fn crossing_edges_and_repeated_points_are_refused() {
        let square = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(DVec2::from);
        assert!(triangulate(&square, [[0, 2]].into_iter()).is_some());
        assert!(triangulate(&square, [[0, 2], [1, 3]].into_iter()).is_none());
        let twice = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (1.0, 0.0)].map(DVec2::from);
        assert!(triangulate(&twice, std::iter::empty()).is_none());
    }
}
