//! Signed distance to an arbitrary triangle mesh.
//!
//! The sign comes from the generalized winding number, so inverted, overlapping
//! and leaky meshes, which are common in downloaded assets, still have an inside.

use std::collections::HashMap;
use std::f64::consts::PI;

use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::DQuat;

use crate::wide::Wide;
use crate::{analyze_mesh, MeshReport, Vec3};

const LEAF: usize = 4;
/// Nodes farther than this many radii are treated as one oriented point.
const FAR: f64 = 2.5;

/// Triangle mesh prepared for use as a solid in recipes.
#[derive(Debug, Clone)]
pub struct MeshField {
    /// Turned by `turn`, so that rays along +Z do not graze axis-aligned geometry.
    triangles: Vec<[Vec3; 3]>,
    turn: DQuat,
    bounds: (Vec3, Vec3),
    nodes: Vec<Node>,
    /// The same groups of triangles, made to be searched quickly.
    wide: Wide,
    /// Around the triangles of each of its leaves.
    discs: Vec<Disc>,
    report: MeshReport,
    /// Hash of the source mesh.
    digest: blake3::Hash,
}

#[derive(Debug, Clone)]
struct Node {
    min: Vec3,
    max: Vec3,
    /// Area-weighted center, and radius around it containing all triangles.
    center: Vec3,
    radius: f64,
    /// Sum of area vectors.
    dipole: Vec3,
    first: u32,
    count: u32,
    /// Second child; the first one directly follows its parent. Zero for leaves.
    right: u32,
}

/// A short cylinder around triangles that face about the same way. Seen from some way off,
/// that is much tighter than a box that is not turned with them.
#[derive(Debug, Clone)]
struct Disc {
    center: Vec3,
    axis: Vec3,
    radius: f64,
    half: f64,
}

impl Disc {
    fn around(triangles: &[[Vec3; 3]]) -> Self {
        let corners = || triangles.iter().flatten();
        let (low, high) = corners().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
            (low.min(*p), high.max(*p))
        });
        let center = (low + high) * 0.5;
        let areas = triangles.iter().map(|[a, b, c]| (*b - *a).cross(*c - *a));
        let axis = areas.sum::<Vec3>().normalize_or(Vec3::Z);
        let (mut radius, mut half) = (0.0_f64, 0.0_f64);
        for p in corners() {
            let way = *p - center;
            let up = way.dot(axis);
            half = half.max(up.abs());
            radius = radius.max((way - axis * up).length());
        }
        // More than what rounding can do.
        let slack = (low.abs().max(high.abs()).max_element() + radius + half) * 1e-12;
        Self {
            center,
            axis,
            radius: radius + slack,
            half: half + slack,
        }
    }

    /// Nothing inside is closer than this, as a squared distance.
    #[inline]
    fn least(&self, p: Vec3) -> f64 {
        let way = p - self.center;
        let up = way.dot(self.axis);
        let over = (up.abs() - self.half).max(0.0);
        let beside = (way.length_squared() - up * up).max(0.0).sqrt();
        let beside = (beside - self.radius).max(0.0);
        (over * over + beside * beside) * (1.0 - 1e-9)
    }
}

fn digest(mesh: &MeshAssetData) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(mesh.positions.len() as u64).to_le_bytes());
    for value in mesh.positions.iter().flatten() {
        hasher.update(&value.to_le_bytes());
    }
    for index in &mesh.indices {
        hasher.update(&index.to_le_bytes());
    }
    hasher.finalize()
}

impl MeshField {
    /// Index a mesh. Fails when no triangle has an area.
    pub fn new(mesh: &MeshAssetData) -> Result<Self, String> {
        Self::with_points(mesh, &|i| Vec3::from(mesh.positions[i].map(f64::from)))
    }

    /// Like [`Self::new`], with more exact places of the vertices.
    pub(crate) fn with_points(
        mesh: &MeshAssetData,
        place: &dyn Fn(usize) -> Vec3,
    ) -> Result<Self, String> {
        mesh.validate().map_err(|err| err.to_string())?;
        if mesh.positions.iter().flatten().any(|v| !v.is_finite()) {
            return Err("the mesh has non-finite positions".into());
        }
        let point = |i: u32| place(i as usize);
        let turn = DQuat::from_xyzw(0.2718, 0.3141, 0.1618, 0.8944).normalize();
        let mut triangles: Vec<[Vec3; 3]> = mesh
            .indices
            .chunks_exact(3)
            .map(|t| [point(t[0]), point(t[1]), point(t[2])])
            .filter(|[a, b, c]| (*b - *a).cross(*c - *a) != Vec3::ZERO)
            .collect();
        if triangles.is_empty() {
            return Err("the mesh has no triangles".into());
        }
        let bounds = triangles
            .iter()
            .flatten()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(*p), hi.max(*p))
            });
        for p in triangles.iter_mut().flatten() {
            *p = turn * *p;
        }
        let mut nodes = Vec::with_capacity(triangles.len());
        split(&mut triangles, 0, &mut nodes);
        let wide = Wide::new(&|i| {
            let node = &nodes[i];
            let halves = (node.right != 0).then_some([i + 1, node.right as usize]);
            let (first, count) = (node.first as usize, node.count as usize);
            (node.min, node.max, halves, first..first + count)
        });
        let discs = wide.leaves();
        let discs = discs.map(|leaf| Disc::around(&triangles[leaf])).collect();
        Ok(Self {
            discs,
            triangles,
            turn,
            bounds,
            nodes,
            wide,
            report: analyze_mesh(mesh),
            digest: digest(mesh),
        })
    }

    pub(crate) fn digest(&self) -> &blake3::Hash {
        &self.digest
    }

    /// Size and topology of the source mesh.
    pub fn report(&self) -> &MeshReport {
        &self.report
    }

    /// Smallest box around the mesh.
    pub fn bounds(&self) -> (Vec3, Vec3) {
        self.bounds
    }

    /// Corners of all triangles.
    pub fn corners(&self) -> impl Iterator<Item = Vec3> + '_ {
        let back = self.turn.inverse();
        self.triangles.iter().flatten().map(move |p| back * *p)
    }

    /// Up to `limit` evenly spread surface vertices.
    pub(crate) fn sample(&self, limit: usize) -> impl Iterator<Item = Vec3> + '_ {
        let step = self.triangles.len().div_ceil(limit);
        self.triangles
            .iter()
            .step_by(step)
            .map(|t| self.turn.conjugate() * t[0])
    }

    /// Lower bound on the distance to the solid's surface; negative inside.
    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        let p = self.turn * p;
        let distance = self.closest_distance(p);
        // For closed meshes one ray gives the same number exactly, and much faster.
        let winding = if self.report.watertight {
            f64::from(self.crossings(p).abs())
        } else {
            self.winding(0, p).abs()
        };
        // Across a hole the winding number passes 1/2 away from any triangle.
        // Shrinking the value there keeps the field continuous, so holes are
        // capped smoothly. The factor is 1 everywhere around closed meshes.
        let certainty = ((winding - 0.5).abs() * 4.0).min(1.0);
        if winding > 0.5 {
            -distance * certainty
        } else {
            distance * certainty
        }
    }

    /// The curved surface that the triangles stand for, which has the `given` normals at
    /// their corners. Triangles that are not given are flat.
    pub(crate) fn curves(&self, given: &[([Vec3; 3], [Vec3; 3])]) -> Curves {
        let key = |p: Vec3| p.to_array().map(f64::to_bits);
        let given: HashMap<_, _> = given
            .iter()
            .map(|(t, normals)| (t.map(|p| key(self.turn * p)), normals))
            .collect();
        let normals = |t: &[Vec3; 3]| {
            let face = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
            let curved = given.get(&t.map(key)).map(|n| n.map(|n| self.turn * n));
            // Slivers say little about the surface that they are on.
            let fits = |n: &[Vec3; 3]| n.iter().all(|n| n.dot(face) > 0.8);
            curved.filter(fits).unwrap_or([face; 3])
        };
        let normals: Vec<[Vec3; 3]> = self.triangles.iter().map(normals).collect();
        // The surface goes on smoothly where triangles have the same normals along an edge.
        let side = |i: usize, k: usize| {
            let end = |k: usize| (key(self.triangles[i][k]), key(normals[i][k]));
            (end(k), end((k + 1) % 3))
        };
        let sides = (0..normals.len()).flat_map(|i| (0..3).map(move |k| (i, k)));
        let sides: HashMap<_, _> = sides.map(|(i, k)| (side(i, k), i as u32)).collect();
        let next = |i: usize| {
            [0, 1, 2].map(|k| {
                let (from, to) = side(i, k);
                sides.get(&(to, from)).copied()
            })
        };
        Curves {
            next: (0..normals.len()).map(next).collect(),
            normals,
        }
    }

    /// Like [`Self::distance`] for a closed mesh, but to a curved surface.
    pub(crate) fn curved_distance(&self, p: Vec3, curves: &Curves) -> f64 {
        let p = self.turn * p;
        let mut best = (f64::INFINITY, 0);
        self.closest(p, &mut best);
        let (distance, first) = (best.0.sqrt(), best.1);
        // The place with a normal that leads to `p` can be on a triangle next to it.
        let (mut triangle, mut before) = (first, first);
        for _ in 0..8 {
            let corners = &self.triangles[triangle];
            let normals = &curves.normals[triangle];
            let Some(shares) = foot(corners, normals, p) else {
                break;
            };
            let least = (0..3).min_by(|a, b| shares[*a].total_cmp(&shares[*b]));
            let least = least.expect("three corners");
            // Exact zero would leave a gap between triangles.
            if shares[least] < -1e-9 {
                let Some(next) = curves.next[triangle][(least + 1) % 3] else {
                    break;
                };
                // On the side between two, each can take it for the other's.
                if next as usize != before {
                    (before, triangle) = (triangle, next as usize);
                    continue;
                }
            }
            let (off, slack) = height(corners, normals, shares, p);
            if (off.abs() - distance).abs() > slack {
                break;
            }
            return off;
        }
        let corners = &self.triangles[first];
        let closest = triangle_closest(corners, p);
        let bulge = bulge(corners, &curves.normals[first], shares(corners, closest));
        if self.crossings(p) == 0 {
            distance - bulge
        } else {
            -distance - bulge
        }
    }

    /// Distance to the surface for points inside the mesh, 0 for points outside.
    pub fn depth(&self, p: Vec3) -> f64 {
        if p.cmplt(self.bounds.0).any() || p.cmpgt(self.bounds.1).any() || !self.contains(p) {
            return 0.0;
        }
        self.unsigned(p)
    }

    /// Whether a point lies inside the mesh.
    pub fn contains(&self, p: Vec3) -> bool {
        let p = self.turn * p;
        if self.report.watertight {
            self.crossings(p) != 0
        } else {
            self.winding(0, p).abs() > 0.5
        }
    }

    /// Points covering the surface, corners and edges included, about `count` or
    /// as many as the mesh has corners.
    pub fn surface_points(&self, count: usize) -> Vec<Vec3> {
        let spacing = (self.report.area / count.max(1) as f64).sqrt();
        let mut points: Vec<Vec3> = Vec::new();
        for [a, b, c] in &self.triangles {
            let longest = (*b - *a)
                .length()
                .max((*c - *b).length())
                .max((*a - *c).length());
            // Long slivers would ask for far more points than their area deserves.
            let height = (*b - *a).cross(*c - *a).length() / longest;
            let steps = (longest / spacing).ceil().clamp(1.0, 256.0) as usize;
            if height < spacing * 0.5 {
                let (from, to) = [(*a, *b), (*b, *c), (*c, *a)]
                    .into_iter()
                    .max_by(|x, y| x.0.distance(x.1).total_cmp(&y.0.distance(y.1)))
                    .expect("three edges");
                points.extend((0..=steps).map(|i| from.lerp(to, i as f64 / steps as f64)));
                points.extend([*a, *b, *c]);
                continue;
            }
            for i in 0..=steps {
                for j in 0..=steps - i {
                    let (u, v) = (i as f64 / steps as f64, j as f64 / steps as f64);
                    points.push(*a + (*b - *a) * u + (*c - *a) * v);
                }
            }
        }
        // Neighboring triangles share corners and edges.
        let cell = spacing * 0.5;
        let mut seen = std::collections::HashSet::new();
        points.retain(|p| seen.insert((*p / cell).round().as_i64vec3().to_array()));
        for p in &mut points {
            *p = self.turn.conjugate() * *p;
        }
        points
    }

    /// Distance to the closest triangle.
    pub fn unsigned(&self, p: Vec3) -> f64 {
        self.closest_distance(self.turn * p)
    }

    /// Distance to the closest triangle, and its number. Starting from the `hint`, a triangle
    /// that is already close, such as the one found for a neighboring point, saves most work.
    pub fn nearest(&self, p: Vec3, hint: usize) -> (f64, usize) {
        let (squared, triangle) = self.nearest_turned(self.turn * p, hint);
        (squared.sqrt(), triangle)
    }

    /// Like [`Self::nearest`], but nothing if the surface is farther away than `reach`,
    /// which is quicker to find out than how far it is.
    pub fn nearest_within(&self, p: Vec3, hint: usize, reach: f64) -> Option<(f64, usize)> {
        let p = self.turn * p;
        let mut best = (triangle_distance_squared(&self.triangles[hint], p), hint);
        let most = reach * reach;
        if best.0 > most {
            best = (most, usize::MAX);
        }
        self.closest(p, &mut best);
        (best.1 != usize::MAX).then(|| (best.0.sqrt(), best.1))
    }

    /// The point of the surface that is closest to `p`, and its triangle.
    /// The `hint` is as for [`Self::nearest`].
    pub fn closest_point(&self, p: Vec3, hint: usize) -> (Vec3, usize) {
        let p = self.turn * p;
        let (_, triangle) = self.nearest_turned(p, hint);
        let closest = triangle_closest(&self.triangles[triangle], p);
        (self.turn.conjugate() * closest, triangle)
    }

    /// Where the line through `from` crosses the surface, in order: the position along
    /// `direction`, which has length 1, and the cosine between that and the normal,
    /// so above 0 where the line leaves the solid.
    pub fn crossings_along(&self, from: Vec3, direction: Vec3) -> Vec<(f64, f64)> {
        let (from, direction) = (self.turn * from, self.turn * direction);
        // As for rays, turning everything alike keeps lines from slipping through edges.
        let upright = DQuat::from_rotation_arc(direction, Vec3::Z);
        let mut found = Vec::new();
        let mut open = vec![0];
        while let Some(index) = open.pop() {
            let node: &Node = &self.nodes[index];
            let (center, half) = ((node.min + node.max) * 0.5, (node.max - node.min) * 0.5);
            let away = (center - from).cross(direction).abs();
            // Separating axes between a line and a box.
            let d = direction.abs();
            let reach = Vec3::new(
                half.y * d.z + half.z * d.y,
                half.x * d.z + half.z * d.x,
                half.x * d.y + half.y * d.x,
            );
            if away.cmpgt(reach + half.length() * 1e-9).any() {
                continue;
            }
            if node.right != 0 {
                open.extend([index + 1, node.right as usize]);
                continue;
            }
            for t in self.leaf(node) {
                let turned = t.map(|v| upright * (v - from));
                if let Some((height, leaves)) = crossing_height(&turned) {
                    let normal = (t[1] - t[0]).cross(t[2] - t[0]).normalize_or_zero();
                    let cosine = normal.dot(direction).abs();
                    found.push((height, if leaves { cosine } else { -cosine }));
                }
            }
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found
    }

    /// Stretches of the line through `from` that are inside the solid, in order.
    pub fn solid_along(&self, from: Vec3, direction: Vec3) -> Vec<[f64; 2]> {
        let mut inside = 0;
        let mut solid: Vec<[f64; 2]> = Vec::new();
        let mut start = 0.0;
        for (at, cosine) in self.crossings_along(from, direction) {
            let before = inside;
            inside += if cosine.is_sign_negative() { 1 } else { -1 };
            if before == 0 {
                start = at;
            } else if inside == 0 {
                solid.push([start, at]);
            }
        }
        solid
    }

    /// About `count` points inside the triangles, with the normal and the area each stands for.
    pub fn surface_samples(&self, count: usize) -> Vec<(Vec3, Vec3, f64)> {
        let spacing = (self.report.area / count.max(1) as f64).sqrt();
        let back = self.turn.conjugate();
        let mut samples = Vec::new();
        for [a, b, c] in &self.triangles {
            let (u, v) = (*b - *a, *c - *a);
            let normal = u.cross(v);
            let area = normal.length() * 0.5;
            let longest = u.length().max(v.length()).max(b.distance(*c));
            // Long slivers would ask for far more points than their area deserves.
            let steps = longest.min((area * 2.0).sqrt() * 3.0) / spacing;
            let steps = steps.ceil().clamp(1.0, 256.0) as usize;
            // Centers of the upright and upside down triangles of an even division.
            let share = area / (steps * steps) as f64;
            for i in 0..steps {
                for j in 0..steps - i {
                    for third in [1.0, 2.0] {
                        if third == 2.0 && i + j + 1 == steps {
                            continue;
                        }
                        let at = |k: usize| (k as f64 + third / 3.0) / steps as f64;
                        let p = *a + u * at(i) + v * at(j);
                        samples.push((back * p, back * normal.normalize(), share));
                    }
                }
            }
        }
        samples
    }

    fn nearest_turned(&self, p: Vec3, hint: usize) -> (f64, usize) {
        let mut best = (triangle_distance_squared(&self.triangles[hint], p), hint);
        self.closest(p, &mut best);
        best
    }

    fn closest_distance(&self, p: Vec3) -> f64 {
        let mut best = (f64::INFINITY, 0);
        self.closest(p, &mut best);
        best.0.sqrt()
    }

    /// Finds the squared distance to the closest triangle, and its index.
    fn closest(&self, p: Vec3, best: &mut (f64, usize)) {
        self.wide.nearest(p, best.0, |leaf, triangles| {
            if self.discs[leaf].least(p) >= best.0 {
                return best.0;
            }
            for i in triangles {
                let distance = triangle_distance_squared(&self.triangles[i], p);
                if distance < best.0 {
                    *best = (distance, i);
                }
            }
            best.0
        });
    }

    /// Signed count of surface crossings on the ray from `p` along +Z.
    fn crossings(&self, p: Vec3) -> i32 {
        let mut count = 0;
        self.wide.above(p, |triangles| {
            for triangle in &self.triangles[triangles] {
                count += crossing(triangle, p);
            }
        });
        count
    }

    /// How many times the surface wraps around `p`: 1 inside a closed mesh, 0 outside.
    fn winding(&self, index: usize, p: Vec3) -> f64 {
        let node = &self.nodes[index];
        let offset = node.center - p;
        let distance = offset.length();
        if distance > node.radius * FAR {
            return node.dipole.dot(offset) / (4.0 * PI * distance.powi(3));
        }
        if node.right == 0 {
            return self
                .leaf(node)
                .iter()
                .map(|t| solid_angle(t, p))
                .sum::<f64>()
                / (4.0 * PI);
        }
        self.winding(index + 1, p) + self.winding(node.right as usize, p)
    }

    fn leaf(&self, node: &Node) -> &[[Vec3; 3]] {
        &self.triangles[node.first as usize..(node.first + node.count) as usize]
    }
}

/// Normals of a curved surface at the corners of the triangles that stand for it, and the
/// triangles on which it goes on beyond the sides, which are numbered by where they start.
#[derive(Debug, Clone)]
pub(crate) struct Curves {
    normals: Vec<[Vec3; 3]>,
    next: Vec<[Option<u32>; 3]>,
}

/// How much of a point in the plane of a triangle is from each corner.
fn shares([a, b, c]: &[Vec3; 3], q: Vec3) -> [f64; 3] {
    let (u, v) = (*b - *a, *c - *a);
    let across = u.cross(v);
    let y = (q - *a).cross(v).dot(across) / across.length_squared();
    let z = u.cross(q - *a).dot(across) / across.length_squared();
    [1.0 - y - z, y, z]
}

/// How far a curved surface is above its triangle. An arc rises half as high above its chord
/// as the tangents at both ends do.
fn bulge(corners: &[Vec3; 3], normals: &[Vec3; 3], shares: [f64; 3]) -> f64 {
    let sum = |values: &[Vec3; 3]| -> Vec3 { (0..3).map(|k| values[k] * shares[k]).sum() };
    let q = sum(corners);
    let rise = |k: usize| shares[k] * (corners[k] - q).dot(normals[k]);
    (rise(0) + rise(1) + rise(2)) * 0.5
}

/// Where in the plane of a triangle the normal of the curved surface leads to `p`. None if
/// that is beyond the center of the curve.
fn foot(corners: &[Vec3; 3], normals: &[Vec3; 3], p: Vec3) -> Option<[f64; 3]> {
    let [a, b, c] = *corners;
    let face = (b - a).cross(c - a).normalize();
    // How far the normals lean from the face, and how steeply that changes along it.
    let lean = normals.map(|n| n / n.dot(face) - face);
    let height = (p - a).dot(face);
    let along = b - a + (lean[1] - lean[0]) * height;
    let beside = c - a + (lean[2] - lean[0]) * height;
    let way = p - face * height - a - lean[0] * height;
    let size = along.cross(beside).dot(face);
    if size <= 0.0 {
        return None;
    }
    let y = way.cross(beside).dot(face) / size;
    let z = along.cross(way).dot(face) / size;
    Some([1.0 - y - z, y, z])
}

/// Height of `p` above the curved surface, and how far that can be from the distance to the
/// triangle.
fn height(corners: &[Vec3; 3], normals: &[Vec3; 3], shares: [f64; 3], p: Vec3) -> (f64, f64) {
    let sum = |values: &[Vec3; 3]| -> Vec3 { (0..3).map(|k| values[k] * shares[k]).sum() };
    // The same along a side for the triangles on both, so that there is no step.
    let normal = sum(normals).normalize();
    let off = (p - sum(corners)).dot(normal) - bulge(corners, normals, shares);
    let [a, b, c] = *corners;
    let longest = (b - a).length().max((c - b).length()).max((a - c).length());
    let face = (b - a).cross(c - a).normalize();
    let lean = normals.map(|n| (n - face).length());
    let most = lean.into_iter().fold(0.0, f64::max);
    (off, longest * most + off.abs() * (most * most + 1e-9))
}

fn split(triangles: &mut [[Vec3; 3]], first: usize, nodes: &mut Vec<Node>) {
    let (mut min, mut max) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let (mut center, mut dipole, mut total) = (Vec3::ZERO, Vec3::ZERO, 0.0);
    for [a, b, c] in triangles.iter() {
        min = min.min(*a).min(*b).min(*c);
        max = max.max(*a).max(*b).max(*c);
        let area = (*b - *a).cross(*c - *a) * 0.5;
        dipole += area;
        center += (*a + *b + *c) / 3.0 * area.length();
        total += area.length();
    }
    let center = center / total;
    let radius = triangles
        .iter()
        .flatten()
        .map(|p| p.distance(center))
        .fold(0.0, f64::max);
    let index = nodes.len();
    nodes.push(Node {
        min,
        max,
        center,
        radius,
        dipole,
        first: first as u32,
        count: triangles.len() as u32,
        right: 0,
    });
    if triangles.len() <= LEAF {
        return;
    }
    let size = max - min;
    let axis = (0..3)
        .max_by(|a, b| size[*a].total_cmp(&size[*b]))
        .unwrap_or(0);
    let middle = triangles.len() / 2;
    let key = |t: &[Vec3; 3]| t[0][axis] + t[1][axis] + t[2][axis];
    triangles.select_nth_unstable_by(middle, |a, b| key(a).total_cmp(&key(b)));
    let (low, high) = triangles.split_at_mut(middle);
    split(low, first, nodes);
    nodes[index].right = nodes.len() as u32;
    split(high, first + middle, nodes);
}

/// 1 when the ray from `p` along +Z leaves through the triangle, -1 when it enters.
fn crossing(t: &[Vec3; 3], p: Vec3) -> i32 {
    match crossing_height(&t.map(|v| v - p)) {
        Some((height, leaves)) if height > 0.0 => [-1, 1][usize::from(leaves)],
        _ => 0,
    }
}

/// Height at which the Z axis crosses a triangle, and whether it leaves there.
fn crossing_height(&[a, b, c]: &[Vec3; 3]) -> Option<(f64, bool)> {
    // Swapping the arguments negates the result exactly, zero counts as positive
    // on one side only, so triangles sharing an edge never both miss or both hit.
    let side = |a: Vec3, b: Vec3| {
        let forward = (a.x, a.y) < (b.x, b.y);
        let value = a.x * b.y - a.y * b.x;
        (value, value > 0.0 || (value == 0.0 && forward))
    };
    let ((ab, sab), (bc, sbc), (ca, sca)) = (side(a, b), side(b, c), side(c, a));
    let area = ab + bc + ca;
    if sab != sbc || sbc != sca || area == 0.0 {
        return None;
    }
    Some(((bc * a.z + ca * b.z + ab * c.z) / area, sab))
}

/// Signed solid angle of a triangle seen from `p` (Van Oosterom and Strackee).
fn solid_angle(t: &[Vec3; 3], p: Vec3) -> f64 {
    let [a, b, c] = t.map(|v| v - p);
    let (la, lb, lc) = (a.length(), b.length(), c.length());
    let numerator = a.dot(b.cross(c));
    let denominator = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
    2.0 * numerator.atan2(denominator)
}

/// Closest point on a triangle by Voronoi region (Ericson).
pub(crate) fn triangle_distance_squared(triangle: &[Vec3; 3], p: Vec3) -> f64 {
    p.distance_squared(triangle_closest(triangle, p))
}

fn triangle_closest([a, b, c]: &[Vec3; 3], p: Vec3) -> Vec3 {
    let (ab, ac, ap) = (*b - *a, *c - *a, p - *a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    'found: {
        if d1 <= 0.0 && d2 <= 0.0 {
            break 'found *a;
        }
        let bp = p - *b;
        let (d3, d4) = (ab.dot(bp), ac.dot(bp));
        if d3 >= 0.0 && d4 <= d3 {
            break 'found *b;
        }
        let vc = d1 * d4 - d3 * d2;
        if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            break 'found *a + ab * (d1 / (d1 - d3));
        }
        let cp = p - *c;
        let (d5, d6) = (ab.dot(cp), ac.dot(cp));
        if d6 >= 0.0 && d5 <= d6 {
            break 'found *c;
        }
        let vb = d5 * d2 - d1 * d6;
        if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            break 'found *a + ac * (d2 / (d2 - d6));
        }
        let va = d3 * d6 - d5 * d4;
        if va <= 0.0 && d4 >= d3 && d5 >= d6 {
            break 'found *b + (*c - *b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
        }
        let sum = va + vb + vc;
        *a + ab * (vb / sum) + ac * (vc / sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{build_recipe, Recipe};

    #[test]
    fn searches_miss_nothing() {
        // Far from the origin, where single precision is coarse.
        let recipe = Recipe::from_value(serde_json::json!({ "name": "t", "resolution": 24,
            "parts": [{ "name": "a", "shape": { "op": "torus", "radius": 0.5, "tube": 0.2,
                "rotate": [20, 0, 0], "at": [300, -40, 7] } }] }))
        .expect("recipe");
        let model = build_recipe(&recipe, &|_| Err("none".into())).expect("build");
        let solid = model.parts[0].solid.as_ref().expect("solid");
        let field = MeshField::new(solid.mesh.as_ref().expect("mesh")).expect("field");
        let points = field.surface_points(1500);
        let middle = Vec3::new(300.0, -40.0, 7.0);
        for (i, p) in points.iter().enumerate().step_by(7) {
            let p = middle + (*p - middle) * (0.8 + f64::from(i as u32 % 50) * 0.01);
            let (distance, triangle) = field.nearest(p, 0);
            let (closest, _) = field.closest_point(p, triangle);
            assert!((closest.distance(p) - distance).abs() < 1e-9);
            let turned = field.turn * p;
            let all = field.triangles.iter();
            let least = all.map(|t| triangle_distance_squared(t, turned));
            let least = least.fold(f64::INFINITY, f64::min).sqrt();
            assert!((least - distance).abs() < 1e-12, "{p}");
            // From a triangle on the other side as well.
            let other = field.nearest(p, field.corners().count() / 6).0;
            assert!((other - distance).abs() < 1e-12);
            let local = c3d_core::math::DQuat::from_rotation_x(-20f64.to_radians()) * (p - middle);
            let ring = Vec3::new(local.x, 0.0, local.z).length() - 0.5;
            let depth = 0.2 - ring.hypot(local.y);
            if depth.abs() > 0.01 {
                assert_eq!(field.contains(p), depth > 0.0, "{p}");
            }
        }
    }
}
