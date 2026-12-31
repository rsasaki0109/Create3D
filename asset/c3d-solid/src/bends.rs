//! Cuts triangles where the surface starts to bend, as along the borders of a rounding.
//!
//! Normals change evenly between the vertices of a triangle. One that is partly on a flat face
//! and partly on a rounding would look bent all over, and the border between them ragged.

use std::collections::{HashMap, HashSet};

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::decimate::{quality, THIN};
use crate::local::Local;
use crate::refine::{cut_with, edge, Edge};
use crate::{Indexed, Vec3};

/// How often to look again at what was cut.
const ROUNDS: usize = 2;
/// Normals closer than this, about in radians, may as well be evenly spread.
const LEAST: f64 = 0.05;
/// Nor is there anything to do where they are this close.
const FLAT: f64 = 0.04;
/// Edges with a normal in the middle this close to the mean of both ends have nothing to cut.
const EVEN: f64 = 0.005;
/// So much more has the normal to change over an edge at one end than at the other.
const KINK: f64 = 0.08;
/// How far from the ends of an edge to see how the normal changes there, as a share of it.
const STEP: f64 = 0.12;
/// Curves of many straight pieces, as of gears, have smaller edges than this between them.
const JUMP: f64 = 0.15;
/// How often to halve an edge to find where the normal changes at once.
const HALVES: usize = 7;
/// How far from there to look at both sides, as a share of the edge.
const BESIDE: f64 = 0.02;
/// Cuts closer to the ends than this, as a share of the edge, are not worth it.
const END: f64 = 0.06;

/// `normals` are those of the corners of each triangle.
pub fn cut(
    mesh: &mut Indexed,
    shares: &mut Vec<f64>,
    normals: &mut Vec<[Vec3; 3]>,
    shape: &Local<'_>,
    cell: f64,
) {
    let mut open: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
    for _ in 0..ROUNDS {
        // Edges with different normals at their ends, from both sides.
        let mut sides: Vec<(Edge, [Vec3; 2])> = Vec::new();
        for face in &open {
            let (t, n) = (mesh.triangles[*face as usize], normals[*face as usize]);
            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                if n[i].distance_squared(n[j]) > FLAT * FLAT {
                    let ends = if t[i] < t[j] {
                        [n[i], n[j]]
                    } else {
                        [n[j], n[i]]
                    };
                    sides.push((edge(t[i], t[j]), ends));
                }
            }
        }
        sides.sort_unstable_by_key(|side| side.0);
        let edges: Vec<_> = (sides.chunk_by(|a, b| a.0 == b.0))
            // Not those along an edge of the shape.
            .filter(|both| {
                let first = both[0].1;
                let same = |i: usize| (both.iter()).all(|b| b.1[i].dot(first[i]) > 1.0 - 1e-9);
                both.len() == 2 && same(0) && same(1)
            })
            .map(|both| both[0])
            .collect();
        let places = parallel_map(&edges, |(ends, normals)| {
            let ends = [ends.0, ends.1].map(|v| mesh.positions[v as usize]);
            place(ends, *normals, shape, cell)
        });
        // Cuts that would leave thin triangles.
        let found: HashMap<Edge, Vec3> = (edges.iter().zip(&places))
            .filter_map(|((ends, _), place)| Some((*ends, place.as_ref()?.0)))
            .collect();
        let mut bad: HashSet<Edge> = HashSet::new();
        for face in &open {
            let t = mesh.triangles[*face as usize];
            let p = t.map(|v| mesh.positions[v as usize]);
            let least = quality(p).min(THIN);
            for (i, j, k) in [(0, 1, 2), (1, 2, 0), (2, 0, 1)] {
                let ends = edge(t[i], t[j]);
                if let Some(x) = found.get(&ends) {
                    if quality([p[i], *x, p[k]]).min(quality([*x, p[j], p[k]])) < least {
                        bad.insert(ends);
                    }
                }
            }
        }
        let mut cuts: HashMap<Edge, u32> = HashMap::new();
        let mut added: HashMap<u32, [Vec3; 2]> = HashMap::new();
        for ((ends, _), place) in edges.into_iter().zip(places) {
            if let Some((place, sides)) = place.filter(|_| !bad.contains(&ends)) {
                let new = mesh.positions.len() as u32;
                cuts.insert(ends, new);
                added.insert(new, sides);
                mesh.positions.push(place);
            }
        }
        if cuts.is_empty() {
            break;
        }
        let old = mesh.triangles.len();
        let whole = |face: &u32| {
            let [a, b, c] = mesh.triangles[*face as usize];
            [(a, b), (b, c), (c, a)]
                .iter()
                .all(|(a, b)| !cuts.contains_key(&edge(*a, *b)))
        };
        open.retain(|face| !whole(face));
        cut_with(mesh, shares, &open, &cuts, |face, before, after| {
            let known = normals[face];
            let old = |v: u32| before.iter().position(|w| *w == v).map(|i| known[i]);
            let new = after.iter().map(|t| {
                // On an edge of the shape, the normal is that of the side the triangle is on.
                let side = t.iter().find_map(|v| old(*v)).unwrap_or(known[0]);
                t.map(|v| {
                    let nearer =
                        |[n, m]: &[Vec3; 2]| if n.dot(side) < m.dot(side) { *m } else { *n };
                    old(v).or_else(|| added.get(&v).map(nearer)).unwrap_or(side)
                })
            });
            let new: Vec<_> = new.collect();
            normals[face] = new[0];
            normals.extend(&new[1..]);
        });
        open.extend(old as u32..mesh.triangles.len() as u32);
    }
}

/// Where to cut an edge, and the normals there: on an edge of the shape there are two.
fn place(
    ends: [Vec3; 2],
    normals: [Vec3; 2],
    shape: &Local<'_>,
    cell: f64,
) -> Option<(Vec3, [Vec3; 2])> {
    let [a, b] = ends;
    let length = a.distance(b);
    let middle = (a + b) * 0.5;
    let shape = shape.within(middle, length * 0.5 + cell * 0.1).0;
    let normal = |t: f64| shape.normal(a + (b - a) * t, cell * 1e-3);
    let at = |t: f64| a + (b - a) * t - normal(t) * shape.distance(a + (b - a) * t);
    let inside = |t: f64| (END..=1.0 - END).contains(&t);
    // Not something else that is close.
    let usable = |place: Vec3| length > cell * 0.1 && place.distance(middle) < length * 0.5;
    let [n, m] = normals;
    if normal(0.5).distance((n + m) * 0.5) < EVEN {
        return None;
    }
    let change = m - n;
    // How the normal changes at both ends, as if it did so all the way.
    let first = (normal(STEP) - n) / STEP;
    let last = (m - normal(1.0 - STEP)) / STEP;
    if change.size() > JUMP && (first + last).size() < change.size() {
        // Most of the change is between them, maybe at once.
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..HALVES {
            let t = (low + high) * 0.5;
            if (normal(t) - n).dot(change) < change.length_squared() * 0.5 {
                low = t;
            } else {
                high = t;
            }
        }
        let sides = [low - BESIDE, high + BESIDE].map(|t| normal(t.clamp(0.0, 1.0)));
        if sides[0].distance(sides[1]) > change.size() * 0.7 {
            let t = (low + high) * 0.5;
            return Some((at(t), sides)).filter(|(place, _)| inside(t) && usable(*place));
        }
    }
    let more = last - first;
    let bend = more.size();
    if bend < KINK {
        return None;
    }
    // Where one becomes the other, if it does at once.
    let t = (last - change).dot(more) / (bend * bend);
    let fits = |t: f64| normal(t).distance(n + first * t) < bend * 0.05;
    let t = if inside(t) && fits(t) {
        t
    } else if !inside(t) && (-END..=1.0 + END).contains(&t)
        || normal(0.5).distance((n + m) * 0.5) < LEAST
    {
        return None;
    } else {
        0.5
    };
    Some((at(t), [normal(t); 2])).filter(|(place, _)| usable(*place))
}
