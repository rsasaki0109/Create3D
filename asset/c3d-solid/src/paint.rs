//! Areas of a part with a look of their own.

use std::collections::HashMap;

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::local::Local;
use crate::shape::normal;
use crate::{Indexed, Shape, Vec3};

/// What counts as on the border of an area, in grid cells.
const BORDER: f64 = 0.01;
/// Borders closer to a corner of a triangle than this, as a share of the side and of a grid
/// cell, go through it.
const CLOSE: f64 = 0.02;
const MOST_ROUNDS: usize = 8;

/// Look of the surface that a shape covers, as far as it differs from that of the part.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub color: [f32; 4],
    pub metallic: Option<f32>,
    pub roughness: Option<f32>,
    pub emissive: [f32; 3],
}

/// Look given to a shape, and where in the recipe.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Paint {
    pub look: Look,
    pub path: String,
}

/// Surface of a part with a look of its own: whatever is in or on a shape.
pub(crate) struct Area {
    pub shape: Shape,
    /// Counts only what is on the surface of the shape, not what is inside.
    pub skin: bool,
    /// It only colors, so it can be as small as it likes.
    pub free: bool,
    pub paint: Paint,
}

impl Area {
    fn distance(&self, p: Vec3) -> f64 {
        let distance = self.shape.distance(p);
        if self.skin {
            distance.abs()
        } else {
            distance
        }
    }
}

/// Divide triangles along the borders of areas and label them. Later areas cover earlier
/// ones. Returns the looks, label 1 being the first, and where areas cover nothing.
pub(crate) fn apply(
    mesh: &mut Indexed,
    solid: &Shape,
    areas: &[Area],
    cell: f64,
) -> (Vec<Look>, Vec<String>) {
    let mut looks: Vec<Look> = Vec::new();
    // Copies of one shape share a path, and only one of them has to be seen.
    let mut seen: Vec<(&str, bool)> = Vec::new();
    mesh.labels = vec![0; mesh.triangles.len()];
    for area in areas {
        let known = looks.iter().position(|look| *look == area.paint.look);
        let label = known.unwrap_or_else(|| {
            looks.push(area.paint.look.clone());
            looks.len() - 1
        });
        let mut work = Work {
            mesh,
            solid: Local::whole(solid),
            area,
            cell,
            values: Vec::new(),
        };
        let found = work.cover(label as u32 + 1);
        match seen.iter_mut().find(|(path, _)| *path == area.paint.path) {
            Some((_, any)) => *any |= found,
            None => seen.push((&area.paint.path, found)),
        }
    }
    let unseen = seen.into_iter().filter(|(_, any)| !any);
    (looks, unseen.map(|(path, _)| path.to_string()).collect())
}

struct Work<'a> {
    mesh: &'a mut Indexed,
    solid: Local<'a>,
    area: &'a Area,
    cell: f64,
    /// For each vertex, positive outside of the area.
    values: Vec<f64>,
}

type Edge = (u32, u32);

enum Crossing {
    /// So close to the end inside that it goes through that.
    AtInner,
    Between(Vec3),
    AtOuter(u32),
}

fn edges([a, b, c]: [u32; 3]) -> [Edge; 3] {
    [(a, b), (b, c), (c, a)].map(|(a, b)| (a.min(b), a.max(b)))
}

impl Work<'_> {
    /// The closest point on the exact surface, for one that is nearly on it.
    fn settle(&self, p: Vec3) -> Vec3 {
        let distance = self.solid.distance(p);
        if distance.abs() < self.cell * 1e-6 || distance.abs() > self.cell {
            return p;
        }
        p - self.solid.normal(p, self.cell * 1e-3) * distance
    }

    fn value(&self, p: Vec3) -> f64 {
        self.area.distance(self.settle(p)) - self.cell * BORDER
    }

    fn at(&self, v: u32) -> Vec3 {
        self.mesh.positions[v as usize]
    }

    /// Returns whether anything is in the area.
    fn cover(&mut self, label: u32) -> bool {
        self.values = parallel_map(&self.mesh.positions, |p| self.value(*p));
        // Small marks need smaller triangles than the solid does.
        let mut target = self.cell * 0.4;
        if self.area.free {
            let small = self.area.shape.smallest_feature() * 0.4;
            target = target.min(small.max(self.cell * 0.05));
        }
        for _ in 0..MOST_ROUNDS {
            if !self.refine(target) {
                break;
            }
        }
        self.cut(label)
    }

    /// Edges of triangles that `wanted` picks, each once.
    fn edges(&self, wanted: impl Fn(Edge) -> bool + Sync) -> Vec<Edge> {
        let all = self.mesh.triangles.iter().flat_map(|t| edges(*t));
        let mut all: Vec<Edge> = all.collect();
        all.sort_unstable();
        all.dedup();
        let wanted = parallel_map(&all, |edge| wanted(*edge));
        let mut wanted = wanted.into_iter();
        all.retain(|_| wanted.next().unwrap_or(false));
        all
    }

    /// Halve long edges near the border. Returns whether there were any.
    fn refine(&mut self, target: f64) -> bool {
        let long = self.edges(|(a, b)| {
            let (pa, pb) = (self.at(a), self.at(b));
            let length = pa.distance(pb);
            if length <= target {
                return false;
            }
            let (va, vb) = (self.values[a as usize], self.values[b as usize]);
            if !self.area.free {
                // A sharp edge between two shapes needs no more than it has.
                return (va > 0.0) != (vb > 0.0) && {
                    let (near, far) = if va > 0.0 { (pb, pa) } else { (pa, pb) };
                    self.value(near.lerp(far, CLOSE)) <= 0.0
                };
            }
            let reach = length * 0.75;
            if va.abs().min(vb.abs()) > reach + length * 0.5 {
                return false;
            }
            let middle = self.value(pa.lerp(pb, 0.5));
            middle.abs() < reach && va.max(vb).max(middle) > 0.0
        });
        if long.is_empty() {
            return false;
        }
        let middles = parallel_map(&long, |(a, b)| {
            let p = self.settle(self.at(*a).lerp(self.at(*b), 0.5));
            (p, self.value(p))
        });
        let mut added: HashMap<Edge, u32> = HashMap::new();
        for (edge, (p, value)) in long.into_iter().zip(middles) {
            added.insert(edge, self.mesh.positions.len() as u32);
            self.mesh.positions.push(p);
            self.values.push(value);
        }
        let old = std::mem::take(&mut self.mesh.triangles);
        let labels = std::mem::take(&mut self.mesh.labels);
        for (t, label) in old.into_iter().zip(labels) {
            let halves = edges(t).map(|edge| added.get(&edge).copied());
            // Turn it so that the first edge is halved, and the last one is not, if any.
            let turn = (0..3).find(|i| halves[*i].is_some() && halves[(i + 2) % 3].is_none());
            let turn = turn.unwrap_or(0);
            let [a, b, c] = [0, 1, 2].map(|i| t[(turn + i) % 3]);
            match [0, 1, 2].map(|i| halves[(turn + i) % 3]) {
                [Some(ab), Some(bc), Some(ca)] => {
                    self.add([a, ab, ca], label);
                    self.add([ab, b, bc], label);
                    self.add([ca, bc, c], label);
                    self.add([ab, bc, ca], label);
                }
                [Some(ab), Some(bc), None] => {
                    self.add([ab, b, bc], label);
                    if self.at(a).distance(self.at(bc)) < self.at(ab).distance(self.at(c)) {
                        self.add([a, ab, bc], label);
                        self.add([a, bc, c], label);
                    } else {
                        self.add([a, ab, c], label);
                        self.add([ab, bc, c], label);
                    }
                }
                [Some(ab), None, _] => {
                    self.add([a, ab, c], label);
                    self.add([ab, b, c], label);
                }
                _ => self.add(t, label),
            }
        }
        true
    }

    fn add(&mut self, triangle: [u32; 3], label: u32) {
        self.mesh.triangles.push(triangle);
        self.mesh.labels.push(label);
    }

    /// Where the border crosses an edge that has one end inside.
    fn crossing(&self, (a, b): Edge) -> Crossing {
        let outer = if self.values[a as usize] > 0.0 { a } else { b };
        let (near, far) = (self.at(if outer == a { b } else { a }), self.at(outer));
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..24 {
            let middle = (low + high) * 0.5;
            if self.value(near.lerp(far, middle)) > 0.0 {
                high = middle;
            } else {
                low = middle;
            }
        }
        // Points any closer than this would end up in the same place after a few areas.
        let close = (self.cell * CLOSE / near.distance(far)).max(CLOSE);
        if low <= close {
            Crossing::AtInner
        } else if low >= 1.0 - close {
            Crossing::AtOuter(outer)
        } else {
            Crossing::Between(near.lerp(far, low))
        }
    }

    /// Divide triangles along the border and label those inside.
    fn cut(&mut self, label: u32) -> bool {
        let outside = |work: &Self, v: u32| work.values[v as usize] > 0.0;
        let (crossing, places) = loop {
            let crossing = self.edges(|(a, b)| outside(self, a) != outside(self, b));
            let places = parallel_map(&crossing, |edge| self.crossing(*edge));
            // Move the border to vertices that it nearly goes through.
            let mut moved = false;
            for place in &places {
                if let Crossing::AtOuter(v) = place {
                    self.values[*v as usize] = 0.0;
                    moved = true;
                }
            }
            if !moved {
                break (crossing, places);
            }
        };
        let mut cuts: HashMap<Edge, u32> = HashMap::new();
        for (edge, place) in crossing.into_iter().zip(places) {
            if let Crossing::Between(place) = place {
                cuts.insert(edge, self.mesh.positions.len() as u32);
                self.mesh.positions.push(place);
            }
        }
        let mut found = false;
        let old = std::mem::take(&mut self.mesh.triangles);
        let labels = std::mem::take(&mut self.mesh.labels);
        for (t, before) in old.into_iter().zip(labels) {
            let out = t.map(|v| outside(self, v));
            let count = out.iter().filter(|out| **out).count();
            if count == 0 || count == 3 {
                let inside = count == 0 && self.is_inside(t);
                found |= inside;
                self.add(t, if inside { label } else { before });
                continue;
            }
            // The corner that is on a side of its own.
            let lone = (0..3).find(|i| out[*i] == (count == 1)).unwrap_or(0);
            let [a, b, c] = [0, 1, 2].map(|i| t[(lone + i) % 3]);
            let lone_is_in = count == 2;
            let [on_ab, _, on_ca] = edges([a, b, c]).map(|edge| cuts.get(&edge).copied());
            let (here, there) = if lone_is_in {
                (label, before)
            } else {
                (before, label)
            };
            match (on_ab, on_ca) {
                (Some(p), Some(q)) => {
                    found = true;
                    if let Some(tip) = self.tip([a, b, c], p, q, lone_is_in) {
                        let x = self.mesh.positions.len() as u32;
                        self.mesh.positions.push(tip);
                        self.add([a, p, x], here);
                        self.add([a, x, q], here);
                        self.add([p, b, x], there);
                        self.add([b, c, x], there);
                        self.add([c, q, x], there);
                    } else {
                        self.add([a, p, q], here);
                        if self.at(p).distance(self.at(c)) < self.at(b).distance(self.at(q)) {
                            self.add([p, b, c], there);
                            self.add([p, c, q], there);
                        } else {
                            self.add([p, b, q], there);
                            self.add([b, c, q], there);
                        }
                    }
                }
                // The border runs through a corner that is inside.
                (Some(p), None) => {
                    found |= !lone_is_in;
                    self.add([a, p, c], before);
                    self.add([p, b, c], if lone_is_in { before } else { label });
                }
                (None, Some(q)) => {
                    found |= !lone_is_in;
                    self.add([a, b, q], before);
                    self.add([b, c, q], if lone_is_in { before } else { label });
                }
                (None, None) => self.add(t, before),
            }
        }
        found
    }

    /// Whether a triangle with all corners in or on the area is inside. It could be the
    /// neighbor of an area that it only touches.
    fn is_inside(&self, t: [u32; 3]) -> bool {
        let border = -2.0 * self.cell * BORDER;
        let touches = |v: &u32| self.area.skin || self.values[*v as usize] > border;
        if !t.iter().all(touches) {
            return true;
        }
        let center = t.iter().map(|v| self.at(*v)).sum::<Vec3>() / 3.0;
        self.value(center) <= 0.0
    }

    /// Corner of the border between the places where it enters and leaves a triangle.
    fn tip(&self, t: [u32; 3], p: u32, q: u32, lone_is_in: bool) -> Option<Vec3> {
        let [a, b, c] = t.map(|v| self.at(v));
        let (p, q) = (self.at(p), self.at(q));
        let face = (b - a).cross(c - a).unit_or(Vec3::ZERO);
        let across = |place: Vec3, end: Vec3| {
            // Look from just outside, as areas can end flush with the surface.
            let out = if lone_is_in { end } else { a };
            let from = place + (out - place).unit_or(Vec3::ZERO) * (self.cell * BORDER * 2.0);
            let n = normal(|p| self.area.distance(p), from, self.cell * 1e-3);
            (n - face * n.dot(face)).unit_or(Vec3::ZERO)
        };
        let (n, m) = (across(p, b), across(q, c));
        let turn = n.cross(m).dot(face);
        if turn.abs() < 0.2 {
            return None;
        }
        // Where the lines through both places meet.
        let along = face.cross(n);
        let tip = p + along * ((q - p).dot(m) / along.dot(m));
        let area = |a: Vec3, b: Vec3| (b - a).cross(tip - a).dot(face);
        let whole = (b - a).cross(c - a).dot(face);
        let inside = [area(a, b), area(b, c), area(c, a)];
        let inside = inside.iter().all(|part| *part > whole * 0.03);
        (inside && self.value(tip).abs() < self.cell * 0.1).then_some(tip)
    }
}
