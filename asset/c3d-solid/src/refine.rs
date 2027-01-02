//! Adds triangles where the grid was too coarse for a curve.
//!
//! Edges whose middle is off the surface are cut in two there, and the new vertex is put
//! on the exact surface. Edges that cross a sharp edge of the shape are turned along it.

use std::collections::HashMap;

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::local::Nearby;
use crate::turn::{settle, turn, unfold};
use crate::{Indexed, Vec3};

/// How often an edge can be cut in two.
const ROUNDS: usize = 5;
/// How far from the surface the middle of an edge may be, in cells.
const OFF: f64 = 0.03;
/// Middles farther away than this, in cells, belong to something the grid did not catch.
const LOST: f64 = 0.6;
/// How far to the sides of an edge to look for a sharp edge of the shape, in cells.
const ASIDE: f64 = 0.01;
/// Cosine of the angle from which on an edge of the shape is sharp.
const SHARP: f64 = 0.95;

/// Cosine of the angle between faces from which on the surface may be curved a lot there.
const BENT: f64 = 0.97;

pub type Edge = (u32, u32);

pub fn edge(a: u32, b: u32) -> Edge {
    (a.min(b), a.max(b))
}

/// Cut edges until the mesh follows the surface. Returns which share of an original triangle
/// each one is, going by their number.
pub fn refine(mesh: &mut Indexed, whole: &Nearby<'_>, cell: f64) -> Vec<f64> {
    let mut shares = vec![1.0; mesh.triangles.len()];
    // Faces to look at.
    let mut open = bent(mesh);
    turn(mesh, &mut shares, &open, whole, cell);
    settle(mesh, &open, whole, cell);
    turn(mesh, &mut shares, &open, whole, cell);
    for round in 0..ROUNDS {
        let mut sides: Vec<(Edge, u32)> = Vec::with_capacity(open.len() * 3);
        for face in &open {
            let [a, b, c] = mesh.triangles[*face as usize];
            sides.extend([(a, b), (b, c), (c, a)].map(|(a, b)| (edge(a, b), *face)));
        }
        sides.sort_unstable();
        let pairs = sides.chunk_by(|a, b| a.0 == b.0);
        let pairs: Vec<(Edge, [u32; 2])> = pairs
            .filter(|faces| faces.len() == 2)
            .map(|faces| (faces[0].0, [faces[0].1, faces[1].1]))
            .collect();
        let places = parallel_map(&pairs, |(ends, faces)| {
            middle(mesh, whole, cell, *ends, *faces)
        });
        let mut cuts: HashMap<Edge, u32> = HashMap::new();
        for ((ends, _), place) in pairs.into_iter().zip(places) {
            if let Some(place) = place {
                cuts.insert(ends, mesh.positions.len() as u32);
                mesh.positions.push(place);
            }
        }
        let old = mesh.triangles.len();
        cut(mesh, &mut shares, &open, &cuts);
        if cuts.is_empty() {
            break;
        }
        // Edges on the border of what is left are whole, and were found good enough.
        let is_new = |v: &u32| *v as usize >= mesh.positions.len() - cuts.len();
        let touched = |face: &u32| mesh.triangles[*face as usize].iter().any(is_new);
        open.retain(touched);
        open.extend(old as u32..mesh.triangles.len() as u32);
        turn(mesh, &mut shares, &open, whole, cell);
        // Later ones move next to nothing.
        if round == 0 {
            settle(mesh, &open, whole, cell);
        }
    }
    unfold(mesh, &mut shares, whole, cell);
    shares
}

/// Faces next to a vertex around which the mesh is not flat.
fn bent(mesh: &Indexed) -> Vec<u32> {
    let normals: Vec<Vec3> = (mesh.triangles.iter())
        .map(|t| {
            let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
            (b - a).cross(c - a).unit_or(Vec3::ZERO)
        })
        .collect();
    let mut first = vec![None; mesh.positions.len()];
    let mut bent = vec![false; mesh.positions.len()];
    for (t, normal) in mesh.triangles.iter().zip(&normals) {
        for v in t.map(|v| v as usize) {
            let known = first[v].get_or_insert(*normal);
            bent[v] |= known.dot(*normal) < BENT;
        }
    }
    (0..mesh.triangles.len() as u32)
        .filter(|face| {
            mesh.triangles[*face as usize]
                .iter()
                .any(|v| bent[*v as usize])
        })
        .collect()
}

/// Where to cut an edge, if it has to be.
fn middle(
    mesh: &Indexed,
    whole: &Nearby<'_>,
    cell: f64,
    ends: Edge,
    faces: [u32; 2],
) -> Option<Vec3> {
    let at = |v: u32| mesh.positions[v as usize];
    let (a, b) = (at(ends.0), at(ends.1));
    let from = (a + b) * 0.5;
    let shape = whole.at(from, cell * (LOST * 2.0 + ASIDE));
    let off = shape.distance(from).abs();
    // Next to a sharp edge, its sides are a little closer than the edge itself.
    if off > cell * LOST || off < cell * OFF * 0.5 {
        return None;
    }
    let along = (b - a).unit_or(Vec3::ZERO);
    let normals = faces.map(|face| {
        let [a, b, c] = mesh.triangles[face as usize].map(at);
        (b - a).cross(c - a).unit_or(Vec3::ZERO)
    });
    let outward = (normals[0] + normals[1]).unit_or(normals[0]);
    // Into each of the faces, away from the edge.
    let tips = faces.map(|face| {
        let t = mesh.triangles[face as usize];
        t.into_iter().find(|v| *v != ends.0 && *v != ends.1)
    });
    let [Some(one), Some(other)] = tips else {
        return None;
    };
    let across = [one, other].map(|v| {
        let way = at(v) - a;
        (way - along * way.dot(along)).unit_or(Vec3::ZERO)
    });
    let step = cell * 1e-3;
    let mut place = from;
    for _ in 0..4 {
        // The surface on both sides, as planes.
        let planes = across.map(|way| {
            let p = place + way * (cell * ASIDE);
            let (normal, off) = shape.plane(p, step);
            (normal, normal.dot(p) - off)
        });
        let [(n, d), (m, e)] = planes;
        let cosine = n.dot(m);
        let (n_off, m_off) = (d - n.dot(place), e - m.dot(place));
        let go = if cosine > SHARP {
            (n * n_off + m * m_off) * 0.5
        } else if cosine > -SHARP {
            // The closest point on both planes.
            let scale = 1.0 / (1.0 - cosine * cosine);
            n * ((n_off - cosine * m_off) * scale) + m * ((m_off - cosine * n_off) * scale)
        } else {
            return None;
        };
        place += go;
        if !place.is_finite() || place.distance(from) > cell * LOST {
            return None;
        }
        if go.size() < cell * 1e-4 {
            break;
        }
    }
    let moved = place.distance(from);
    if moved < cell * OFF
        || moved > a.distance(b) * 0.5
        || shape.distance(place).abs() > cell * OFF * 0.25
        || shape.normal(place, step).dot(outward) < 0.3
    {
        return None;
    }
    // Neither of the new triangles may be turned over.
    let fits = faces.iter().zip(normals).all(|(face, normal)| {
        let t = mesh.triangles[*face as usize];
        [ends.0, ends.1].into_iter().all(|end| {
            let [a, b, c] = t.map(|v| if v == end { place } else { at(v) });
            (b - a).cross(c - a).unit_or(Vec3::ZERO).dot(normal) > 0.3
        })
    });
    fits.then_some(place)
}

/// Cut some triangles along with their edges. New ones are added at the end.
fn cut(mesh: &mut Indexed, shares: &mut Vec<f64>, faces: &[u32], cuts: &HashMap<Edge, u32>) {
    cut_with(mesh, shares, faces, cuts, |_, _, _| {});
}

/// Like `cut`, telling each triangle, its corners before, and what becomes of it.
pub fn cut_with(
    mesh: &mut Indexed,
    shares: &mut Vec<f64>,
    faces: &[u32],
    cuts: &HashMap<Edge, u32>,
    mut tell: impl FnMut(usize, [u32; 3], &[[u32; 3]]),
) {
    for face in faces.iter().map(|face| *face as usize) {
        let new = pieces(mesh, mesh.triangles[face], cuts);
        tell(face, mesh.triangles[face], &new);
        mesh.triangles[face] = new[0];
        mesh.triangles.extend(&new[1..]);
        shares[face] /= new.len() as f64;
        shares.resize(mesh.triangles.len(), shares[face]);
        if let Some(label) = mesh.labels.get(face).copied() {
            mesh.labels.resize(mesh.triangles.len(), label);
        }
    }
}

fn pieces(mesh: &Indexed, t: [u32; 3], cuts: &HashMap<Edge, u32>) -> Vec<[u32; 3]> {
    let found = [0, 1, 2].map(|k| cuts.get(&edge(t[k], t[(k + 1) % 3])).copied());
    let turned = |k: usize| [t[k], t[(k + 1) % 3], t[(k + 2) % 3]];
    match found {
        [None, None, None] => vec![t],
        [Some(x), Some(y), Some(z)] => {
            vec![[t[0], x, z], [x, t[1], y], [z, y, t[2]], [x, y, z]]
        }
        _ if found.iter().flatten().count() == 1 => {
            let k = found.iter().position(Option::is_some).unwrap_or(0);
            let [a, b, c] = turned(k);
            let x = found[k].unwrap_or(a);
            vec![[a, x, c], [x, b, c]]
        }
        _ => {
            // Turned so that the last side is whole.
            let k = (found.iter().position(Option::is_none).unwrap_or(2) + 1) % 3;
            let [a, b, c] = turned(k);
            let (x, y) = (found[k].unwrap_or(a), found[(k + 1) % 3].unwrap_or(b));
            // The shorter way across what is left.
            let far = |p: u32, q: u32| {
                mesh.positions[p as usize].distance_squared(mesh.positions[q as usize])
            };
            if far(a, y) < far(x, c) {
                vec![[x, b, y], [a, x, y], [a, y, c]]
            } else {
                vec![[x, b, y], [a, x, c], [x, y, c]]
            }
        }
    }
}
