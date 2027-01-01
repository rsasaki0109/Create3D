//! Finds where the direction of a surface changes the most.

use std::collections::HashMap;

use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{DMat3, DMat4, DVec3, Vec3};
use c3d_core::parallel::parallel_map;
use serde::Serialize;

/// Most places that ways start from.
const STARTS: f64 = 24_000.0;
/// Directions in which ways go from each of them.
const WAYS: u32 = 8;
/// Normals on both sides of an edge differ by more than this, in degrees.
const EDGE: f64 = 10.0;
/// Triangles that a way may cross.
const LONGEST: usize = 1_000;
/// Places listed.
const SPOTS: usize = 4;

/// How much the direction of a surface changes.
#[derive(Debug, Clone, Serialize)]
pub struct SmoothnessReport {
    /// Name of the part.
    pub part: String,
    /// Length of the ways along the surface, in meters.
    pub apart: f64,
    /// Largest change of direction along such a way that crosses no edge, in degrees.
    pub turn: f64,
    /// Where it turns the most, the most first, in separate places.
    pub spots: Vec<Spot>,
    /// Edges, where the direction jumps; none if there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edges: Option<EdgeReport>,
}

/// A place where a surface turns.
#[derive(Debug, Clone, Serialize)]
pub struct Spot {
    /// Change of direction in degrees.
    pub turn: f64,
    /// In the world.
    pub at: [f64; 3],
}

/// Edges on a surface.
#[derive(Debug, Clone, Serialize)]
pub struct EdgeReport {
    /// Length of all together, in meters.
    pub length: f64,
    /// Largest jump of the direction, in degrees.
    pub sharpest: f64,
    /// Where that is, in the world.
    pub at: [f64; 3],
}

/// What counts.
pub(crate) struct Limits<'a> {
    /// Lowest and highest corner of a box.
    pub around: (DVec3, DVec3),
    /// Boxes that do not count.
    pub except: Vec<(DVec3, DVec3)>,
    /// How far places are from shapes that do not count.
    pub away: Option<&'a (dyn Fn(DVec3) -> f64 + Sync)>,
    /// Places closer to those than this do not count either.
    pub margin: f64,
}

fn is_in(p: DVec3, (low, high): (DVec3, DVec3)) -> bool {
    p.cmpge(low).all() && p.cmple(high).all()
}

impl Limits<'_> {
    fn has(&self, p: DVec3) -> bool {
        is_in(p, self.around) && !self.except.iter().any(|around| is_in(p, *around))
    }

    /// Distance from the shapes that do not count, or what is left of it beyond the margin.
    fn left(&self, p: DVec3) -> f64 {
        self.away
            .map_or(f64::INFINITY, |away| away(p) - self.margin)
    }
}

struct Surface {
    corners: Vec<[DVec3; 3]>,
    normals: Vec<[DVec3; 3]>,
    faces: Vec<DVec3>,
    /// The triangle on the other side of each side, and which of its sides that is.
    next: Vec<[Option<(usize, usize)>; 3]>,
    /// Triangles that may reach something that does not count.
    close: Vec<bool>,
}

fn degrees(a: DVec3, b: DVec3) -> f64 {
    a.cross(b).length().atan2(a.dot(b)).to_degrees()
}

impl Surface {
    fn new(mesh: &MeshAssetData, world: DMat4) -> Self {
        let turn = DMat3::from_mat4(world).inverse().transpose();
        let place =
            |i: u32| world.transform_point3(Vec3::from(mesh.positions[i as usize]).as_dvec3());
        let (mut corners, mut normals, mut faces) = (Vec::new(), Vec::new(), Vec::new());
        // Places are the same if they are in the file, whatever the normals there are.
        let mut numbers: HashMap<[u32; 3], usize> = HashMap::new();
        let mut keys = Vec::new();
        for t in mesh.indices.chunks_exact(3) {
            let places = [t[0], t[1], t[2]].map(place);
            let face = (places[1] - places[0]).cross(places[2] - places[0]);
            let Some(face) = face.try_normalize() else {
                continue;
            };
            let normal = |i: u32| {
                let known = mesh.normals.get(i as usize);
                let known = known.map(|n| turn * Vec3::from(*n).as_dvec3());
                known.and_then(DVec3::try_normalize).unwrap_or(face)
            };
            normals.push([t[0], t[1], t[2]].map(normal));
            corners.push(places);
            faces.push(face);
            keys.push([t[0], t[1], t[2]].map(|i| {
                let key = mesh.positions[i as usize].map(|v| (v + 0.0).to_bits());
                let count = numbers.len();
                *numbers.entry(key).or_insert(count)
            }));
        }
        let mut sides = HashMap::new();
        for (i, t) in keys.iter().enumerate() {
            for k in 0..3 {
                sides.insert((t[k], t[(k + 1) % 3]), (i, k));
            }
        }
        let next = |t: &[usize; 3]| [0, 1, 2].map(|k| sides.get(&(t[(k + 1) % 3], t[k])).copied());
        let next = keys.iter().map(next).collect();
        Self {
            corners,
            normals,
            faces,
            next,
            close: Vec::new(),
        }
    }

    fn mark(&mut self, limits: &Limits<'_>) {
        if limits.away.is_none() {
            self.close = vec![false; self.corners.len()];
            return;
        }
        let chunks: Vec<_> = self.corners.chunks(256).collect();
        let close = |t: &[DVec3; 3]| {
            let middle = (t[0] + t[1] + t[2]) / 3.0;
            let size = t.iter().map(|p| p.distance(middle)).fold(0.0, f64::max);
            limits.left(middle) < size
        };
        let found = parallel_map(&chunks, |chunk| chunk.iter().map(close).collect::<Vec<_>>());
        self.close = found.concat();
    }

    /// Whether a point of a triangle counts.
    fn counts(&self, triangle: usize, p: DVec3, limits: &Limits<'_>) -> bool {
        limits.has(p) && (!self.close[triangle] || limits.left(p) >= 0.0)
    }

    /// Direction of the surface at a point of a triangle.
    fn normal(&self, triangle: usize, p: DVec3) -> DVec3 {
        let [a, b, c] = self.corners[triangle];
        let across = (b - a).cross(c - a);
        let y = (p - a).cross(c - a).dot(across) / across.length_squared();
        let z = (b - a).cross(p - a).dot(across) / across.length_squared();
        let [n, o, q] = self.normals[triangle];
        (n * (1.0 - y - z) + o * y + q * z)
            .try_normalize()
            .unwrap_or(self.faces[triangle])
    }

    /// Largest change of direction on the way straight ahead, up to an edge.
    fn along(
        &self,
        start: usize,
        from: DVec3,
        way: DVec3,
        length: f64,
        limits: &Limits<'_>,
    ) -> f64 {
        let first = self.normal(start, from);
        let (mut triangle, mut p, mut way, mut left) = (start, from, way, length);
        let (mut most, mut entered) = (0.0f64, None);
        for _ in 0..LONGEST {
            let (corners, face) = (&self.corners[triangle], self.faces[triangle]);
            // The side where the way leaves the triangle.
            let mut exit: Option<(usize, f64)> = None;
            for k in (0..3).filter(|k| entered != Some(*k)) {
                let side = corners[(k + 1) % 3] - corners[k];
                let out = side.cross(face);
                let speed = way.dot(out);
                if speed > 1e-12 * out.length() {
                    let far = ((corners[k] - p).dot(out) / speed).max(0.0);
                    if exit.is_none_or(|(_, least)| far < least) {
                        exit = Some((k, far));
                    }
                }
            }
            let inside = |p: DVec3| self.counts(triangle, p, limits);
            let Some((k, far)) = exit.filter(|(_, far)| *far < left) else {
                let end = p + way * left;
                if inside(end) {
                    most = most.max(degrees(first, self.normal(triangle, end)));
                }
                break;
            };
            p += way * far;
            left -= far;
            if !inside(p) {
                break;
            }
            let before = self.normal(triangle, p);
            most = most.max(degrees(first, before));
            let Some((other, side)) = self.next[triangle][k] else {
                break;
            };
            let after = self.normal(other, p);
            if degrees(before, after) > EDGE {
                break;
            }
            most = most.max(degrees(first, after));
            // Straight ahead as if both triangles were unfolded into one plane.
            let along = (corners[(k + 1) % 3] - corners[k]).normalize();
            let ahead = way.dot(along.cross(face));
            way = along * way.dot(along) - along.cross(self.faces[other]) * -ahead;
            (triangle, entered) = (other, Some(side));
        }
        most
    }

    /// Places all over the surface, in even steps and on each triangle.
    fn starts(&self, apart: f64, limits: &Limits<'_>) -> Vec<(usize, DVec3)> {
        let areas: Vec<f64> = (self.corners.iter())
            .map(|[a, b, c]| (*b - *a).cross(*c - *a).length() * 0.5)
            .collect();
        let step = apart / 3.0;
        let (least, most) = limits.around;
        let reaches = |t: &[DVec3; 3]| {
            let (low, high) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
            low.cmple(most).all() && high.cmpge(least).all()
        };
        let wanted: f64 = (self.corners.iter().zip(&areas))
            .filter(|(t, _)| reaches(t))
            .map(|(_, area)| area)
            .sum();
        let each = (step * step).max(wanted / STARTS);
        let mut starts = Vec::new();
        let (mut sum, mut count) = (0.0, 0u32);
        for (i, t) in self.corners.iter().enumerate() {
            if !reaches(t) {
                continue;
            }
            let middle = (t[0] + t[1] + t[2]) / 3.0;
            starts.push((i, middle));
            sum += areas[i] / each;
            while sum >= 1.0 {
                sum -= 1.0;
                count += 1;
                // Spread evenly, and the same each time.
                let share = |by: f64| (f64::from(count) * by).fract();
                let (root, v) = (share(0.754_877_666).sqrt(), share(0.569_840_291));
                starts.push((
                    i,
                    t[0] * (1.0 - root) + t[1] * (root * (1.0 - v)) + t[2] * (root * v),
                ));
            }
        }
        let chunks: Vec<_> = starts.chunks(256).collect();
        let counting = parallel_map(&chunks, |chunk| {
            let chunk = chunk.iter().copied();
            let inside = chunk.filter(|(triangle, p)| self.counts(*triangle, *p, limits));
            inside.collect::<Vec<_>>()
        });
        counting.concat()
    }

    fn edges(&self, limits: &Limits<'_>) -> Option<EdgeReport> {
        let (mut length, mut sharpest) = (0.0, (EDGE, DVec3::ZERO));
        for (i, next) in self.next.iter().enumerate() {
            for (k, other) in next.iter().enumerate() {
                let Some((other, side)) = other.filter(|(other, _)| i < *other) else {
                    continue;
                };
                let (a, b) = (self.corners[i][k], self.corners[i][(k + 1) % 3]);
                let middle = (a + b) * 0.5;
                if !self.counts(i, middle, limits) {
                    continue;
                }
                let (one, two) = (&self.normals[i], &self.normals[other]);
                // The middle of a side can only jump if its ends do.
                let normals = [one[k] + one[(k + 1) % 3], two[side] + two[(side + 1) % 3]];
                let jump = degrees(normals[0], normals[1]);
                if jump > EDGE {
                    length += a.distance(b);
                    if jump > sharpest.0 {
                        sharpest = (jump, middle);
                    }
                }
            }
        }
        (length > 0.0).then(|| EdgeReport {
            length,
            sharpest: sharpest.0,
            at: sharpest.1.to_array(),
        })
    }
}

/// How much the direction of the surface of a mesh changes over a distance along it.
pub(crate) fn smoothness(
    part: &str,
    mesh: &MeshAssetData,
    world: DMat4,
    apart: f64,
    limits: &Limits<'_>,
) -> Option<SmoothnessReport> {
    let mut surface = Surface::new(mesh, world);
    surface.mark(limits);
    let starts = surface.starts(apart, limits);
    let chunks: Vec<_> = starts.chunks(256).collect();
    let turn = |(triangle, p): &(usize, DVec3)| {
        let (u, v) = surface.faces[*triangle].any_orthonormal_pair();
        let ways = (0..WAYS).map(|i| f64::from(i) * std::f64::consts::TAU / f64::from(WAYS));
        let turns = ways.map(|angle| {
            let way = u * angle.cos() + v * angle.sin();
            surface.along(*triangle, *p, way, apart, limits)
        });
        (turns.fold(0.0, f64::max), *p)
    };
    let found = parallel_map(&chunks, |chunk| chunk.iter().map(turn).collect::<Vec<_>>());
    let mut turns: Vec<(f64, DVec3)> = found.concat();
    turns.sort_by(|a, b| b.0.total_cmp(&a.0));
    let most = turns.first()?.0;
    let mut spots: Vec<Spot> = Vec::new();
    for (turn, p) in turns {
        // Only those worth looking at.
        if spots.len() == SPOTS || turn < most * 0.5 {
            break;
        }
        if spots
            .iter()
            .all(|s| DVec3::from(s.at).distance(p) > apart * 4.0)
        {
            let at = p.to_array();
            spots.push(Spot { turn, at });
        }
    }
    Some(SmoothnessReport {
        part: part.to_owned(),
        apart,
        turn: most,
        spots,
        edges: surface.edges(limits),
    })
}
