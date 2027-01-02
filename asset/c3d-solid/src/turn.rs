//! Turns edges between two triangles to the other way across both where the surface goes that way.
//!
//! An edge that crosses a sharp edge of the shape cuts it off or bridges it. The other two corners
//! are often on the sharp edge, or at least on the same side of it. Vertices that are beside a
//! sharp edge are moved onto it.

use std::collections::{HashMap, HashSet};

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::field::triangle_distance_squared;
use crate::local::{At, Nearby};
use crate::mesher::{meet, Crossing};
use crate::refine::{edge, Edge};
use crate::{Indexed, Vec3};

/// How often to look again at what is around the turned edges.
const ROUNDS: usize = 4;
/// How much worse, in cells off the surface, one way has to be than the other.
const WORSE: f64 = 0.01;
/// Cosine of the angle between a triangle and the surface up to which it is fine.
const FINE: f64 = 0.8;
/// A vertex may move if one of its triangles is turned away by more than this.
const TURNED: f64 = 0.1;
/// Triangles turned away by more than this are about folded over.
const FOLDED: f64 = 0.5;
/// What a triangle at a right angle to the surface counts like, in cells off it.
const ACROSS: f64 = 0.4;
/// Height of a triangle as a share of its longest side, below which it has no direction.
const FLAT: f64 = 1e-3;

/// How often to move vertices that are beside each other.
const MOVES: usize = 3;
/// How far to look for the surfaces around a vertex, and how far it may move, in cells.
const ASIDE: [f64; 3] = [0.8, 0.3, 0.1];
const FAR: f64 = 1.0;
/// How close to a vertex the surfaces are looked at to see whether it is on an edge, in cells.
const BESIDE: f64 = 0.05;
/// Moving onto a sharp edge may look this much worse at first, in cells. Once its neighbors are
/// there too, edges turned along it make up for that.
const BONUS: f64 = 1.0;

/// A vertex that would move by less than this, in cells, is where it belongs.
const CLOSE: f64 = 0.05;

/// How far outside the shape a vertex may be moved, in cells.
const OUT: f64 = 1e-3;

/// Cosine of the angle between surfaces close to a vertex from which on there is an edge.
const EDGE: f64 = 0.8;

/// Cosine of the angle between faces up to which they are as good as flat.
const SAME: f64 = 0.97;

fn normal_of([a, b, c]: [Vec3; 3]) -> Option<Vec3> {
    let across = (b - a).cross(c - a);
    let long = a.gap(b).max(b.gap(c)).max(c.gap(a));
    (across.size() > long * long * FLAT).then(|| across.unit_or(Vec3::ZERO))
}

/// Whether faces are as good as flat together. No other way to connect them is better then.
fn are_flat(mut normals: impl Iterator<Item = Option<Vec3>>) -> bool {
    let Some(Some(first)) = normals.next() else {
        return false;
    };
    normals.all(|normal| normal.is_some_and(|normal| normal.dot(first) > SAME))
}

fn has_edge(planes: &[Crossing]) -> bool {
    let differ = |a: &Crossing| planes.iter().any(|b| a.normal.dot(b.normal) < EDGE);
    planes.iter().any(differ)
}

/// Move vertices of the faces in `open` that are beside the surface, or beside a sharp edge of
/// it, to where they should be.
pub(crate) fn settle(mesh: &mut Indexed, open: &[u32], whole: &Nearby<'_>, cell: f64) {
    let mut rings: HashMap<u32, Vec<[u32; 2]>> = HashMap::new();
    for face in open {
        let [a, b, c] = mesh.triangles[*face as usize];
        for (v, others) in [(a, [b, c]), (b, [c, a]), (c, [a, b])] {
            rings.entry(v).or_default().push(others);
        }
    }
    // Not those with faces that are not open.
    rings.retain(|_, ring| {
        let ends: HashSet<u32> = ring.iter().map(|side| side[1]).collect();
        ring.iter().all(|side| ends.contains(&side[0]))
    });
    let mut look: Vec<u32> = rings.keys().copied().collect();
    look.sort_unstable();
    for _ in 0..MOVES {
        let places = parallel_map(&look, |v| moved(mesh, whole, cell, *v, &rings[v]));
        let mut better: Vec<(f64, u32, Vec3)> = (places.into_iter().zip(&look))
            .filter_map(|(found, v)| found.map(|(gain, place)| (gain, *v, place)))
            .collect();
        better.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let (mut touched, mut next) = (HashSet::new(), HashSet::<u32>::new());
        for (_, v, place) in better {
            next.insert(v);
            if touched.contains(&v) {
                continue;
            }
            mesh.positions[v as usize] = place;
            let around = rings[&v].iter().flatten().copied();
            touched.extend(around.clone());
            next.extend(around.filter(|v| rings.contains_key(v)));
        }
        if next.is_empty() {
            break;
        }
        look = next.into_iter().collect();
        look.sort_unstable();
    }
}

/// A better place for a vertex, if there is one, and how much better it is, in cells.
fn moved(
    mesh: &Indexed,
    whole: &Nearby<'_>,
    cell: f64,
    v: u32,
    ring: &[[u32; 2]],
) -> Option<(f64, Vec3)> {
    let at = |v: u32| mesh.positions[v as usize];
    let from = at(v);
    if are_flat(
        ring.iter()
            .map(|side| normal_of([from, at(side[0]), at(side[1])])),
    ) {
        return None;
    }
    let far = ring.iter().map(|side| at(side[0]).gap(from));
    let far = far.fold(0.0, f64::max);
    let cost = |shape: &At<'_, '_>, place: Vec3| {
        let first = (shape.distance(place).abs() / cell, 0.0);
        ring.iter().fold(first, |(sum, most), [a, b]| {
            let (a, b) = (at(*a), at(*b));
            let off = shape.distance((place + a) * 0.5).abs() / cell;
            let turned = turned(shape, cell, [place, a, b]);
            (sum + off + turned * ACROSS, turned.max(most))
        })
    };
    // The surface on the way to each neighbor.
    let around = |shape: &At<'_, '_>, from: Vec3, aside: f64| -> Vec<Crossing> {
        let planes = ring.iter().map(|side| {
            let way = at(side[0]) - from;
            let p = from + way.unit_or(Vec3::ZERO) * way.size().min(cell * aside);
            let (normal, off) = shape.plane(p, cell * 1e-3);
            Crossing {
                point: p - normal * off,
                normal,
            }
        });
        planes.collect()
    };
    // First with only what is close by.
    let shape = whole.at(from, far.max(cell * ASIDE[0]) + cell * 0.01);
    let (now, worst) = cost(&shape, from);
    if now < WORSE * 2.0 {
        return None;
    }
    let is_on_edge = has_edge(&around(&shape, from, BESIDE));
    // Only to get to an edge are vertices moved that turn nothing away.
    let beside = around(&shape, from, ASIDE[0]);
    if worst < TURNED && (is_on_edge || !has_edge(&beside)) {
        return None;
    }
    // Most are where they belong.
    let is_folded = worst > FOLDED;
    if !is_folded && meet(&beside, from, 0.05).gap(from) < cell * CLOSE {
        return None;
    }
    let shape = whole.at(from, far + cell * (1.01 + FAR));
    // The place where the surfaces around `start` meet.
    let met = |start: Vec3| {
        let mut best = start;
        for aside in ASIDE {
            best = meet(&around(&shape, best, aside), best, 0.05);
            if !best.is_finite() || best.gap(start) > cell * FAR {
                return None;
            }
        }
        Some(best)
    };
    // In the middle of its neighbors, a vertex folds nothing over.
    let middle = ring.iter().map(|side| at(side[0])).sum::<Vec3>() / ring.len() as f64;
    let is_folded = is_folded && middle.gap(from) < cell;
    let starts = [Some(from), is_folded.then_some(middle)];
    let places = starts.into_iter().flatten().filter_map(|start| {
        let place = met(start)?;
        if shape.distance(place) > cell * OUT {
            return None;
        }
        let (then, most) = cost(&shape, place);
        let gets_there = !is_on_edge && has_edge(&around(&shape, place, BESIDE));
        // On a round surface vertices are a little outside, which makes up for what the flat
        // triangles between them lack.
        if worst < TURNED && !gets_there {
            return None;
        }
        let bonus = if gets_there { BONUS } else { 0.0 };
        (most < worst + 0.05 + bonus).then_some((then - bonus, place))
    });
    let (then, best) = places.min_by(|a, b| a.0.total_cmp(&b.0))?;
    (then < now * 0.8 - WORSE).then_some((now - then, best))
}

/// Remove triangles that are still folded over, by drawing one end of an edge to the other where
/// that leaves everything around it less turned away.
pub(crate) fn unfold(mesh: &mut Indexed, shares: &mut Vec<f64>, whole: &Nearby<'_>, cell: f64) {
    for _ in 0..ROUNDS {
        let folded = folded(mesh, whole, cell);
        if folded.is_empty() {
            return;
        }
        let near: HashSet<u32> = (folded.iter())
            .flat_map(|face| mesh.triangles[*face as usize])
            .collect();
        // And those around them, for the other ends.
        let mut wide = near.clone();
        for t in &mesh.triangles {
            if t.iter().any(|v| near.contains(v)) {
                wide.extend(t);
            }
        }
        let mut fans: HashMap<u32, Vec<u32>> = HashMap::new();
        for (face, t) in mesh.triangles.iter().enumerate() {
            for v in t.iter().filter(|v| wide.contains(v)) {
                fans.entry(*v).or_default().push(face as u32);
            }
        }
        let mut ends: Vec<(u32, u32)> = near
            .iter()
            .flat_map(|v| fans[v].iter().map(move |face| (*v, *face)))
            .flat_map(|(v, face)| mesh.triangles[face as usize].map(|to| (v, to)))
            .filter(|(v, to)| v != to)
            .collect();
        ends.sort_unstable();
        ends.dedup();
        let gains = parallel_map(&ends, |(v, to)| drawn(mesh, whole, cell, &fans, *v, *to));
        let mut better: Vec<(f64, (u32, u32))> = (gains.into_iter().zip(ends))
            .filter_map(|(gain, ends)| Some((gain?, ends)))
            .collect();
        better.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        if better.is_empty() {
            return;
        }
        let mut touched = HashSet::new();
        for (_, (v, to)) in better {
            let faces = || fans[&v].iter().chain(&fans[&to]);
            if faces().any(|face| touched.contains(face)) {
                continue;
            }
            touched.extend(faces().copied());
            for face in &fans[&v] {
                for corner in &mut mesh.triangles[*face as usize] {
                    if *corner == v {
                        *corner = to;
                    }
                }
            }
        }
        // What was between both ends has no area now.
        let is_kept = |[a, b, c]: [u32; 3]| a != b && b != c && c != a;
        let kept: Vec<bool> = mesh.triangles.iter().map(|t| is_kept(*t)).collect();
        let mut keep = kept.iter();
        shares.retain(|_| keep.next() == Some(&true));
        if !mesh.labels.is_empty() {
            let mut keep = kept.iter();
            mesh.labels.retain(|_| keep.next() == Some(&true));
        }
        mesh.triangles.retain(|t| is_kept(*t));
    }
}

/// Faces that are turned away from the surface so far that they are folded over.
fn folded(mesh: &Indexed, whole: &Nearby<'_>, cell: f64) -> Vec<u32> {
    let corners = |face: u32| mesh.triangles[face as usize].map(|v| mesh.positions[v as usize]);
    let normals: Vec<Option<Vec3>> = (0..mesh.triangles.len() as u32)
        .map(|face| normal_of(corners(face)))
        .collect();
    // Only next to others that look elsewhere.
    let mut sides: HashMap<Edge, usize> = HashMap::with_capacity(normals.len() * 3 / 2);
    let mut look = HashSet::new();
    for (face, t) in mesh.triangles.iter().enumerate() {
        for side in sides_of(*t) {
            let Some(other) = sides.insert(side, face) else {
                continue;
            };
            if let [Some(a), Some(b)] = [normals[face], normals[other]] {
                if a.dot(b) < FINE - FOLDED {
                    look.extend([face as u32, other as u32]);
                }
            }
        }
    }
    let mut look: Vec<u32> = look.into_iter().collect();
    look.sort_unstable();
    let is_folded = parallel_map(&look, |face| {
        let corners = corners(*face);
        let middle = corners.iter().sum::<Vec3>() / 3.0;
        turned(&whole.at(middle, cell * 0.01), cell, corners) > FOLDED
    });
    let mut is_folded = is_folded.into_iter();
    look.retain(|_| is_folded.next() == Some(true));
    look
}

/// How much better it is, in cells, to draw a vertex to one beside it, if it is.
fn drawn(
    mesh: &Indexed,
    whole: &Nearby<'_>,
    cell: f64,
    fans: &HashMap<u32, Vec<u32>>,
    v: u32,
    to: u32,
) -> Option<f64> {
    let faces = &fans[&v];
    let ring = |v: u32| -> HashSet<u32> {
        let corners = fans[&v]
            .iter()
            .flat_map(|face| mesh.triangles[*face as usize]);
        corners.filter(|corner| *corner != v).collect()
    };
    let (around, beside) = (ring(v), ring(to));
    // Otherwise the surface would touch itself.
    if around.len() != faces.len() || around.intersection(&beside).count() != 2 {
        return None;
    }
    let label = |face: &u32| mesh.labels.get(*face as usize);
    if faces.iter().any(|face| label(face) != label(&faces[0])) {
        return None;
    }
    let at = |v: u32| mesh.positions[v as usize];
    let far = around.iter().map(|corner| at(*corner).gap(at(v)));
    let shape = whole.at(at(v), far.fold(0.0, f64::max) + cell * 0.01);
    let cost = |corners: [Vec3; 3]| {
        let [a, b, c] = corners;
        let off = [(a, b), (b, c), (c, a)].map(|(a, b)| shape.distance((a + b) * 0.5).abs());
        // Slivers show less.
        let area = (b - a).cross(c - a).size() * 0.5 / (cell * cell);
        off.iter().sum::<f64>() / cell + turned(&shape, cell, corners) * area.min(1.0)
    };
    let (mut now, mut then, mut left) = (0.0, 0.0, f64::INFINITY);
    for face in faces {
        let t = mesh.triangles[*face as usize];
        now += cost(t.map(at));
        if !t.contains(&to) {
            let corners = t.map(|corner| at(if corner == v { to } else { corner }));
            then += cost(corners);
            left = left.min(triangle_distance_squared(&corners, at(v)));
        }
    }
    // Thin things must not get shorter.
    then += left.sqrt() / cell;
    (then < now * 0.8 - WORSE).then_some(now - then)
}

/// Turn edges of the faces in `open`, and of those next to what is turned.
pub(crate) fn turn(
    mesh: &mut Indexed,
    shares: &mut [f64],
    open: &[u32],
    whole: &Nearby<'_>,
    cell: f64,
) {
    let mut sides: HashMap<Edge, [u32; 2]> = HashMap::with_capacity(open.len() * 2);
    for face in open {
        for side in sides_of(mesh.triangles[*face as usize]) {
            let both = sides.entry(side).or_insert([*face, u32::MAX]);
            if both[0] != *face {
                both[1] = *face;
            }
        }
    }
    // Ends that are joined already, also by edges that are not open.
    let near: HashSet<u32> = (open.iter())
        .flat_map(|face| mesh.triangles[*face as usize])
        .collect();
    let all = mesh.triangles.iter().flat_map(|t| sides_of(*t));
    let mut known: HashSet<Edge> = all
        .filter(|(a, b)| near.contains(a) && near.contains(b))
        .collect();
    let mut look: Vec<Edge> = sides.keys().copied().collect();
    look.sort_unstable();
    for _ in 0..ROUNDS {
        let gains = parallel_map(&look, |side| {
            let faces = *sides.get(side)?;
            gain(mesh, whole, cell, *side, faces)
        });
        let mut better: Vec<(f64, Edge)> = (gains.into_iter().zip(&look))
            .filter_map(|(gain, side)| Some((gain?, *side)))
            .collect();
        better.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let (mut touched, mut next) = (HashSet::new(), HashSet::new());
        for (_, side) in better {
            let faces = sides[&side];
            if faces.iter().any(|face| touched.contains(face)) {
                continue;
            }
            let Some([a, b, c, d]) = corners(mesh, side, faces) else {
                continue;
            };
            if known.contains(&edge(c, d)) {
                continue;
            }
            touched.extend(faces);
            known.remove(&side);
            known.insert(edge(c, d));
            sides.remove(&side);
            sides.insert(edge(c, d), faces);
            // Two of the outer sides belong to the other triangle now.
            for (side, old, new) in [
                (edge(b, c), faces[0], faces[1]),
                (edge(a, d), faces[1], faces[0]),
            ] {
                if let Some(both) = sides.get_mut(&side) {
                    for face in both.iter_mut().filter(|face| **face == old) {
                        *face = new;
                    }
                }
            }
            mesh.triangles[faces[0] as usize] = [a, d, c];
            mesh.triangles[faces[1] as usize] = [d, b, c];
            let share = (shares[faces[0] as usize] + shares[faces[1] as usize]) * 0.5;
            for face in faces {
                shares[face as usize] = share;
            }
            next.extend([edge(a, c), edge(a, d), edge(b, c), edge(b, d), edge(c, d)]);
        }
        if next.is_empty() {
            break;
        }
        look = next.into_iter().collect();
        look.sort_unstable();
    }
}

fn sides_of([a, b, c]: [u32; 3]) -> [Edge; 3] {
    [edge(a, b), edge(b, c), edge(c, a)]
}

/// Both ends of an edge, in the order of the first face, and the corners across from it.
fn corners(mesh: &Indexed, side: Edge, faces: [u32; 2]) -> Option<[u32; 4]> {
    if faces[1] == u32::MAX {
        return None;
    }
    let [one, other] = faces.map(|face| mesh.triangles[face as usize]);
    let k = (0..3).find(|k| edge(one[*k], one[(k + 1) % 3]) == side)?;
    let (a, b, c) = (one[k], one[(k + 1) % 3], one[(k + 2) % 3]);
    let d = other.into_iter().find(|v| *v != a && *v != b)?;
    (c != d).then_some([a, b, c, d])
}

/// How much better the other way across two faces is, in cells, if it is.
fn gain(mesh: &Indexed, whole: &Nearby<'_>, cell: f64, side: Edge, faces: [u32; 2]) -> Option<f64> {
    let [a, b, c, d] = corners(mesh, side, faces)?;
    let label = |face: u32| mesh.labels.get(face as usize);
    if label(faces[0]) != label(faces[1]) {
        return None;
    }
    let [a, b, c, d] = [a, b, c, d].map(|v| mesh.positions[v as usize]);
    if are_flat([[a, b, c], [b, a, d]].into_iter().map(normal_of)) {
        return None;
    }
    let middle = (a + b + c + d) * 0.25;
    let reach = [a, b, c, d].map(|p| p.gap(middle)).into_iter();
    let shape = whole.at(middle, reach.fold(0.0, f64::max) + cell * 0.01);
    let now = bad(&shape, cell, [a, b], [[a, b, c], [b, a, d]]);
    if now < WORSE {
        return None;
    }
    let then = bad(&shape, cell, [c, d], [[a, d, c], [d, b, c]]);
    (then < now * 0.8 - WORSE).then_some(now - then)
}

/// How badly two triangles with an edge between them follow the surface, in cells.
fn bad(shape: &At<'_, '_>, cell: f64, [a, b]: [Vec3; 2], faces: [[Vec3; 3]; 2]) -> f64 {
    let off = shape.distance((a + b) * 0.5).abs() / cell;
    let turned = faces.map(|corners| turned(shape, cell, corners));
    off + (turned[0] + turned[1]) * ACROSS
}

/// How far a triangle is turned away from the surface, 0 if it is fine.
fn turned(shape: &At<'_, '_>, cell: f64, [a, b, c]: [Vec3; 3]) -> f64 {
    let across = (b - a).cross(c - a);
    let long = a.gap(b).max(b.gap(c)).max(c.gap(a));
    if across.size() < long * long * FLAT {
        return 1.0;
    }
    let normal = shape.normal((a + b + c) / 3.0, cell * 1e-3);
    (FINE - across.unit_or(Vec3::ZERO).dot(normal)).max(0.0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::shape::Shape;
    use crate::{build_recipe, Recipe, Vec3};
    use c3d_core::math::Length;

    /// Pits with a rim at a slant, some with a floor that comes out of the surface.
    #[test]
    fn slanted_rims_are_clean() {
        let ball = json!({ "op": "sphere", "radius": 50 });
        let mut children = vec![ball.clone()];
        for (i, y) in [-15.0, -7.5, 0.0, 7.5, 15.0].into_iter().enumerate() {
            for x in [16.0f64, 24.0, 31.0, 37.5] {
                let z = (2500.0 - x * x - y * y).sqrt();
                children.push(match i {
                    0 | 1 => json!({ "op": "cylinder", "radius": 2.2, "height": 100,
                        "rotate": [90, 0, 0], "at": [x, y, z + 48.0 + i as f64] }),
                    _ => json!({ "op": "dome", "surface": ball, "width": 4.4, "depth": i - 1,
                        "from": [x, y, 100], "to": [x, y, 0] }),
                });
            }
        }
        let shape = json!({ "op": "difference", "children": children });
        let recipe = json!({ "name": "t", "resolution": 200,
            "parts": [{ "name": "ball", "shape": shape }] });
        let recipe = Recipe::from_value(recipe).expect("recipe");
        let model = build_recipe(&recipe, &|_| unreachable!()).expect("build");
        let solid = model.parts[0].solid.as_ref().expect("solid");
        assert!(solid.report.mesh.watertight);
        let mesh = solid.mesh.as_ref().expect("mesh");
        let shape = Shape::parse(shape, "s", &|_| unreachable!()).expect("shape");
        let mut turned = 0.0;
        for t in mesh.indices.chunks_exact(3) {
            let corner = |i: usize| {
                let p = mesh.positions[t[i] as usize].map(f64::from);
                Vec3::from(p)
            };
            let (a, b, c) = (corner(0), corner(1), corner(2));
            let across = (b - a).cross(c - a);
            let normal = crate::shape::normal(|p| shape.distance(p), (a + b + c) / 3.0, 1e-3);
            if across.unit_or(Vec3::ZERO).dot(normal) < 0.6 {
                turned += across.size() * 0.5;
            }
        }
        // It was 2.25 before edges were turned and vertices moved, and 1.3 before folds were
        // removed.
        assert!(turned < 0.3, "{turned}");
    }
}
