//! Triangles without area, which other programs reject, are merged into their neighbors.

use std::collections::HashMap;

use c3d_core::math::Length;

use crate::Indexed;

/// Triangles narrower than this, in cells, count as having no area.
const NARROW: f64 = 1e-5;
/// Neighbors may have to be mended first.
const PASSES: usize = 8;

/// Turn the longest side of each triangle without area into one between its corner on that
/// side and that of the neighbor. The surface stays where it is. Only the first `count`
/// triangles are changed.
pub(crate) fn mend(mesh: &mut Indexed, count: usize, cell: f64) {
    for _ in 0..PASSES {
        // Positions end up with this precision.
        let rounded = |v: u32| mesh.positions[v as usize].as_vec3().as_dvec3();
        let width = |t: &[u32; 3]| {
            let [a, b, c] = t.map(rounded);
            let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
            (b - a).cross(c - a).size() / longest.max(f64::MIN_POSITIVE)
        };
        let finest = mesh.positions.iter().map(|p| p.abs().max_element());
        let finest = finest.fold(0.0, f64::max) * f64::from(f32::EPSILON);
        let least = (cell * NARROW).max(finest * 0.25);
        let faces = 0..count;
        let narrow: Vec<usize> = faces
            .filter(|f| width(&mesh.triangles[*f]) <= least)
            .collect();
        if narrow.is_empty() {
            return;
        }
        let mut sides: HashMap<(u32, u32), usize> = HashMap::new();
        for (face, t) in mesh.triangles[..count].iter().enumerate() {
            for i in 0..3 {
                sides.insert((t[i], t[(i + 1) % 3]), face);
            }
        }
        let mut turned = Vec::new();
        for face in narrow {
            let t = mesh.triangles[face];
            let length = |i: usize| rounded(t[i]).distance_squared(rounded(t[(i + 1) % 3]));
            let longest = (0..3).fold(0, |a, b| if length(b) > length(a) { b } else { a });
            let [a, b, c] = [0, 1, 2].map(|i| t[(longest + i) % 3]);
            let Some(other) = sides.get(&(b, a)).copied() else {
                continue;
            };
            let far = mesh.triangles[other]
                .into_iter()
                .find(|v| *v != a && *v != b);
            let Some(far) = far.filter(|far| *far != c) else {
                continue;
            };
            let is_taken = sides.contains_key(&(c, far)) || sides.contains_key(&(far, c));
            // What was turned already is not in `sides` any more.
            if is_taken || turned.contains(&face) || turned.contains(&other) {
                continue;
            }
            let new = [[c, a, far], [c, far, b]];
            if new.iter().all(|t| width(t) <= least) {
                continue;
            }
            turned.extend([face, other]);
            sides.insert((c, far), face);
            (mesh.triangles[face], mesh.triangles[other]) = (new[0], new[1]);
            if let Some(label) = mesh.labels.get(other).copied() {
                mesh.labels[face] = label;
            }
        }
        if turned.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Vec3;

    #[test]
    fn triangles_without_area_are_gone_and_nothing_is_open() {
        // A tetrahedron with a point on one of its sides, in the triangle there.
        let positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.5, 0.0, 0.0],
        ];
        let mut mesh = Indexed {
            positions: positions.map(Vec3::from).to_vec(),
            triangles: vec![
                [0, 2, 1],
                [0, 3, 2],
                [1, 2, 3],
                [0, 4, 3],
                [4, 1, 3],
                [0, 1, 4],
            ],
            labels: vec![1, 2, 3, 4, 5, 6],
        };
        let count = mesh.triangles.len();
        mend(&mut mesh, count, 0.1);
        let report = crate::analyze::analyze_indexed(&mesh);
        assert!(report.watertight && (report.volume - 1.0 / 6.0).abs() < 1e-12);
        for t in &mesh.triangles {
            let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
            assert!((b - a).cross(c - a).length() > 0.1);
        }
        assert!(!mesh.labels.contains(&6));
    }
}
