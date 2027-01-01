//! Replaces the many triangles of flat faces by fewer before the slower steps.
//!
//! Only vertices that are surrounded by a plane are left out, so the surface, its edges, and
//! the lines between colors stay exactly as they are.

use std::collections::HashMap;

use c3d_core::math::DVec2;
use c3d_core::parallel::parallel_map;

use crate::{Indexed, Vec3};

/// Meshes with fewer triangles are quick enough as they are.
const MANY: usize = 200_000;
/// Sizes of the blocks in which triangles are joined, in cells, one after the other.
const BLOCKS: [f64; 2] = [16.0, 64.0];
/// How far vertices may be from a plane to be on it, in cells.
const OFF: f64 = 1e-4;
/// Cosine between normals that are the same.
const SAME: f64 = 1.0 - 1e-6;
/// Smaller patches are not worth it.
const FEW: usize = 8;

/// Join the triangles of flat faces of a large mesh.
pub fn merge(mesh: &mut Indexed, cell: f64) {
    if mesh.triangles.len() >= MANY {
        simplify(mesh, cell);
    }
}

pub(crate) fn simplify(mesh: &mut Indexed, cell: f64) {
    for block in BLOCKS {
        pass(mesh, cell, cell * block);
    }
    // Drop the vertices that are not used any more.
    let mut places = vec![u32::MAX; mesh.positions.len()];
    for v in mesh.triangles.iter().flatten() {
        places[*v as usize] = 0;
    }
    for (count, place) in places.iter_mut().filter(|place| **place == 0).enumerate() {
        *place = count as u32;
    }
    let mut used = places.iter().map(|place| *place != u32::MAX);
    mesh.positions.retain(|_| used.next().unwrap_or(false));
    for v in mesh.triangles.iter_mut().flatten() {
        *v = places[*v as usize];
    }
}

fn pass(mesh: &mut Indexed, cell: f64, block: f64) {
    let ids: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
    let chunks: Vec<&[u32]> = ids.chunks(50_000).collect();
    let mut faces = parallel_map(&chunks, |faces| {
        let place = |face: &u32| {
            let t = mesh.triangles[*face as usize].map(|v| mesh.positions[v as usize]);
            let middle = (t[0] + t[1] + t[2]) / (3.0 * block);
            // Each takes 21 bits, which is more than a grid has.
            let key = middle
                .to_array()
                .map(|x| (x.floor() as i64 & 0x1f_ffff) as u64);
            (key[0] << 42 | key[1] << 21 | key[2], *face)
        };
        faces.iter().map(place).collect::<Vec<_>>()
    })
    .concat();
    faces.sort_unstable();
    let blocks: Vec<&[(u64, u32)]> = faces.chunk_by(|a, b| a.0 == b.0).collect();
    let joined = parallel_map(&blocks, |faces| {
        let faces: Vec<u32> = faces.iter().map(|(_, face)| *face).collect();
        join(mesh, cell, &faces)
    });
    let patches = without_twins(mesh, joined.into_iter().flatten().collect());
    let has_labels = !mesh.labels.is_empty();
    let mut keep = vec![true; mesh.triangles.len()];
    let mut added = Vec::new();
    for patch in patches {
        let label = has_labels.then(|| mesh.labels[patch.old[0] as usize]);
        for face in patch.old {
            keep[face as usize] = false;
        }
        added.push((patch.new, label));
    }
    let mut kept = keep.iter();
    mesh.triangles.retain(|_| *kept.next().unwrap_or(&true));
    let mut kept = keep.iter();
    mesh.labels.retain(|_| *kept.next().unwrap_or(&true));
    for (triangles, label) in added {
        mesh.labels.extend(
            label
                .into_iter()
                .flat_map(|l| triangles.iter().map(move |_| l)),
        );
        mesh.triangles.extend(triangles);
    }
}

/// Triangles on a plane, and what to put there instead.
struct Patch {
    old: Vec<u32>,
    new: Vec<[u32; 3]>,
    /// The sides of the new triangles that are not on the border, lower number first.
    cuts: Vec<(u32, u32)>,
}

fn sides([a, b, c]: [u32; 3]) -> [(u32, u32); 3] {
    [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)))
}

/// Leave out patches with cuts between vertices that have a side between them elsewhere, as
/// where a thin edge runs out. It would belong to more than two triangles.
fn without_twins(mesh: &Indexed, mut patches: Vec<Patch>) -> Vec<Patch> {
    loop {
        let mut of: HashMap<(u32, u32), usize> = HashMap::new();
        let mut bad = vec![false; patches.len()];
        let mut is_old = vec![false; mesh.triangles.len()];
        for (i, patch) in patches.iter().enumerate() {
            for cut in &patch.cuts {
                bad[i] |= of.insert(*cut, i).is_some();
            }
            for face in &patch.old {
                is_old[*face as usize] = true;
            }
        }
        let stays = mesh.triangles.iter().zip(&is_old).filter(|(_, old)| !**old);
        for side in stays.flat_map(|(t, _)| sides(*t)) {
            if let Some(i) = of.get(&side) {
                bad[*i] = true;
            }
        }
        for (i, patch) in patches.iter().enumerate() {
            for side in patch.new.iter().flat_map(|t| sides(*t)) {
                if let Some(other) = of.get(&side).filter(|other| **other != i) {
                    bad[*other] = true;
                }
            }
        }
        if !bad.contains(&true) {
            return patches;
        }
        let mut bad = bad.into_iter();
        patches.retain(|_| !bad.next().unwrap_or(false));
    }
}

/// Find patches among a few faces.
fn join(mesh: &Indexed, cell: f64, faces: &[u32]) -> Vec<Patch> {
    let at = |v: u32| mesh.positions[v as usize];
    let corners = |i: usize| mesh.triangles[faces[i] as usize];
    let label = |i: usize| mesh.labels.get(faces[i] as usize);
    let normals: Vec<Vec3> = (0..faces.len())
        .map(|i| {
            let [a, b, c] = corners(i).map(at);
            (b - a).cross(c - a).normalize_or_zero()
        })
        .collect();
    // Sides, each with its face, so that a side and its opposite are next to each other.
    let mut sides: Vec<(u32, u32, usize)> = (0..faces.len())
        .flat_map(|i| sides(corners(i)).map(|(a, b)| (a, b, i)))
        .collect();
    sides.sort_unstable();
    let beside = |a: u32, b: u32| {
        let key = (a.min(b), a.max(b));
        let first = sides.partition_point(|side| (side.0, side.1) < key);
        sides[first..]
            .iter()
            .take_while(move |side| (side.0, side.1) == key)
            .map(|side| side.2)
    };
    let mut group = vec![usize::MAX; faces.len()];
    let mut patches = Vec::new();
    for start in 0..faces.len() {
        if group[start] != usize::MAX || normals[start] == Vec3::ZERO {
            continue;
        }
        let (normal, from) = (normals[start], at(corners(start)[0]));
        let fits = |i: usize| {
            normals[i].dot(normal) > SAME
                && label(i) == label(start)
                && (corners(i).iter()).all(|v| (at(*v) - from).dot(normal).abs() < cell * OFF)
        };
        group[start] = start;
        let mut all = vec![start];
        let mut next = 0;
        while next < all.len() {
            let [a, b, c] = corners(all[next]);
            next += 1;
            for (a, b) in [(a, b), (b, c), (c, a)] {
                for i in beside(a, b) {
                    if group[i] == usize::MAX && fits(i) {
                        group[i] = start;
                        all.push(i);
                    }
                }
            }
        }
        if all.len() < FEW {
            continue;
        }
        // Sides that no other triangle of the patch has, from where to where.
        let mut border: Vec<(u32, u32)> = Vec::new();
        for i in &all {
            let [a, b, c] = corners(*i);
            for (a, b) in [(a, b), (b, c), (c, a)] {
                if !beside(a, b).any(|j| j != *i && group[j] == start) {
                    border.push((a, b));
                }
            }
        }
        // Nothing to win without vertices inside.
        if all.len() <= border.len() {
            continue;
        }
        let Some(ring) = ring(border) else {
            continue;
        };
        let (u, w) = normal.any_orthonormal_pair();
        let flat = |v: &u32| {
            let p = (at(*v) - from) / cell;
            DVec2::new(p.dot(u), p.dot(w))
        };
        let flat: Vec<DVec2> = ring.iter().map(flat).collect();
        if let Some((new, cuts)) = fill(&flat) {
            let side = |[a, b]: [usize; 2]| (ring[a].min(ring[b]), ring[a].max(ring[b]));
            patches.push(Patch {
                old: all.iter().map(|i| faces[*i]).collect(),
                new: new.into_iter().map(|t| t.map(|i| ring[i])).collect(),
                cuts: cuts.into_iter().map(side).collect(),
            });
        }
    }
    patches
}

/// Vertices in order around a patch, if it has one simple border.
fn ring(mut border: Vec<(u32, u32)>) -> Option<Vec<u32>> {
    border.sort_unstable();
    if border.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return None;
    }
    let first = border.first()?.0;
    let mut ring = vec![first];
    loop {
        let here = *ring.last()?;
        let next = border.binary_search_by_key(&here, |side| side.0).ok()?;
        let next = border[next].1;
        if next == first {
            break;
        }
        ring.push(next);
        if ring.len() > border.len() {
            return None;
        }
    }
    (ring.len() == border.len()).then_some(ring)
}

/// Pairs of corners of an outline.
type Cuts = Vec<[usize; 2]>;

/// Triangles between the corners of an outline, given counter-clockwise, and the cuts between
/// them.
fn fill(points: &[DVec2]) -> Option<(Vec<[usize; 3]>, Cuts)> {
    /// What is smaller, in square cells, is no triangle.
    const LEAST: f64 = 1e-3;
    let mut rest: Vec<usize> = (0..points.len()).collect();
    let mut triangles = Vec::with_capacity(points.len());
    let mut cuts = Vec::with_capacity(points.len());
    let turn =
        |a: usize, b: usize, c: usize| (points[b] - points[a]).perp_dot(points[c] - points[a]);
    let corner = |rest: &[usize], i: usize| {
        let n = rest.len();
        [rest[(i + n - 1) % n], rest[i], rest[(i + 1) % n]]
    };
    while rest.len() > 3 {
        // The corner that can be cut off with the shortest cut.
        let mut best: Option<(f64, usize)> = None;
        for i in 0..rest.len() {
            let [a, b, c] = corner(&rest, i);
            let length = points[a].distance_squared(points[c]);
            if best.is_some_and(|(least, _)| length >= least) || turn(a, b, c) < LEAST {
                continue;
            }
            let hit = rest.iter().any(|p| {
                let p = *p;
                p != a
                    && p != b
                    && p != c
                    && turn(a, b, p) > -LEAST
                    && turn(b, c, p) > -LEAST
                    && turn(c, a, p) > -LEAST
            });
            if !hit {
                best = Some((length, i));
            }
        }
        let (_, i) = best?;
        let [a, b, c] = corner(&rest, i);
        triangles.push([a, b, c]);
        cuts.push([a, c]);
        rest.remove(i);
    }
    let [a, b, c] = rest[..] else {
        return None;
    };
    if turn(a, b, c) < LEAST {
        return None;
    }
    triangles.push([a, b, c]);
    Some((triangles, cuts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_with_straight_runs_are_filled() {
        // An L with points along its sides.
        let corners = [(0, 0), (6, 0), (6, 2), (3, 2), (3, 5), (0, 5), (0, 0)];
        let mut points = Vec::new();
        for pair in corners.windows(2) {
            let [a, b] = [pair[0], pair[1]].map(|(x, y)| DVec2::new(x as f64, y as f64));
            let steps = a.distance(b) as usize;
            points.extend((0..steps).map(|i| a.lerp(b, i as f64 / steps as f64)));
        }
        let (triangles, cuts) = fill(&points).expect("filled");
        assert_eq!(cuts.len(), triangles.len() - 1);
        assert_eq!(triangles.len(), points.len() - 2);
        let area = triangles.iter().map(|t| {
            let [a, b, c] = t.map(|i| points[i]);
            (b - a).perp_dot(c - a) * 0.5
        });
        assert!((area.sum::<f64>() - 21.0).abs() < 1e-9);
    }

    #[test]
    fn flat_faces_get_few_triangles_and_keep_their_border() {
        // A plane with a step, of more triangles than are left alone.
        let (n, cell) = (400u32, 0.5);
        let at = |x: u32, y: u32| {
            let z = f64::from(x.saturating_sub(200)) * 0.1;
            Vec3::new(f64::from(x), f64::from(y), z) * cell
        };
        let mut mesh = Indexed::default();
        for y in 0..=n {
            mesh.positions.extend((0..=n).map(|x| at(x, y)));
        }
        for y in 0..n {
            for x in 0..n {
                let v = x + (n + 1) * y;
                let other = v + n + 1;
                mesh.triangles.push([v, v + 1, other + 1]);
                mesh.triangles.push([v, other + 1, other]);
                mesh.labels.extend([u32::from(y > 100); 2]);
            }
        }
        let area = |mesh: &Indexed, label: u32| -> f64 {
            let faces = mesh.triangles.iter().zip(&mesh.labels);
            let faces = faces.filter(|(_, l)| **l == label).map(|(t, _)| {
                let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
                (b - a).cross(c - a).length() * 0.5
            });
            faces.sum()
        };
        let before = [0, 1].map(|label| area(&mesh, label));
        merge(&mut mesh, cell);
        assert!(mesh.triangles.len() < 20_000, "{}", mesh.triangles.len());
        assert_eq!(mesh.triangles.len(), mesh.labels.len());
        for (label, before) in before.into_iter().enumerate() {
            let after = area(&mesh, label as u32);
            assert!((after / before - 1.0).abs() < 1e-9, "{after} {before}");
        }
        // All of the outer border is still there, and no side has more than two faces.
        let mut sides = std::collections::HashMap::new();
        for [a, b, c] in &mesh.triangles {
            for (a, b) in [(a, b), (b, c), (c, a)] {
                *sides.entry((*a.min(b), *a.max(b))).or_insert(0) += 1;
            }
        }
        assert!(sides.values().all(|count| *count <= 2));
        let open = sides.values().filter(|count| **count == 1).count();
        assert_eq!(open, 4 * n as usize);
    }
}
