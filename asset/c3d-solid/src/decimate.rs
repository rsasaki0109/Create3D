//! Quadric edge collapse that never changes topology.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use c3d_core::math::DVec4;

use crate::{Indexed, Vec3};

/// Symmetric 4x4 quadric: sum of squared distances to a set of planes.
#[derive(Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(n: Vec3, d: f64) -> Self {
        let p = DVec4::new(n.x, n.y, n.z, d);
        let mut q = [0.0; 10];
        let mut slot = 0;
        for i in 0..4 {
            for j in i..4 {
                q[slot] = p[i] * p[j];
                slot += 1;
            }
        }
        Self(q)
    }

    fn add(&mut self, other: &Self) {
        self.0.iter_mut().zip(other.0).for_each(|(a, b)| *a += b);
    }

    fn error(&self, p: Vec3) -> f64 {
        let q = &self.0;
        let square = q[0] * p.x * p.x + q[4] * p.y * p.y + q[7] * p.z * p.z + q[9];
        let cross = q[1] * p.x * p.y + q[2] * p.x * p.z + q[5] * p.y * p.z;
        let linear = q[3] * p.x + q[6] * p.y + q[8] * p.z;
        (square + 2.0 * (cross + linear)).max(0.0)
    }
}

/// Candidate: move `from` onto `to`.
struct Collapse {
    cost: f64,
    from: u32,
    to: u32,
    stamp: u32,
}

impl Ord for Collapse {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed for a min-heap; ids break ties so results are reproducible.
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| (other.from, other.to).cmp(&(self.from, self.to)))
    }
}
impl PartialOrd for Collapse {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Collapse {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Collapse {}

struct Work {
    positions: Vec<Vec3>,
    triangles: Vec<Option<[u32; 3]>>,
    faces: Vec<Vec<u32>>,
    quadrics: Vec<Quadric>,
    stamps: Vec<u32>,
}

/// Remove vertices while every merged plane stays within `tolerance`.
///
/// Survivors keep their original positions, so nothing drifts off the surface.
pub fn decimate(mesh: Indexed, tolerance: f64) -> Indexed {
    // Work near the origin: quadrics lose precision for far-away models.
    let center = mesh.positions.iter().sum::<Vec3>() / mesh.positions.len().max(1) as f64;
    let count = mesh.positions.len();
    let mut work = Work {
        positions: mesh.positions.iter().map(|p| *p - center).collect(),
        triangles: mesh.triangles.iter().copied().map(Some).collect(),
        faces: vec![Vec::new(); count],
        quadrics: vec![Quadric::default(); count],
        stamps: vec![0; count],
    };
    for (i, t) in mesh.triangles.iter().enumerate() {
        let [a, b, c] = t.map(|v| work.positions[v as usize]);
        let normal = (b - a).cross(c - a).normalize_or_zero();
        let quadric = Quadric::plane(normal, -normal.dot(a));
        for v in t {
            work.faces[*v as usize].push(i as u32);
            work.quadrics[*v as usize].add(&quadric);
        }
    }

    let limit = tolerance * tolerance;
    let mut heap = BinaryHeap::new();
    for v in 0..count as u32 {
        work.queue(v, limit, &mut heap);
    }
    while let Some(next) = heap.pop() {
        if next.stamp != work.stamps[next.from as usize].wrapping_add(work.stamps[next.to as usize])
            || work.faces[next.from as usize].is_empty()
            || work.faces[next.to as usize].is_empty()
            || !work.allowed(next.from, next.to)
        {
            continue;
        }
        work.collapse(next.from, next.to);
        for v in work.neighbors(next.to) {
            work.queue_pair(v, next.to, limit, &mut heap);
            work.queue_pair(next.to, v, limit, &mut heap);
        }
    }

    let mut remap = vec![u32::MAX; count];
    let mut out = Indexed::default();
    for t in work.triangles.into_iter().flatten() {
        out.triangles.push(t.map(|v| {
            let slot = &mut remap[v as usize];
            if *slot == u32::MAX {
                *slot = out.positions.len() as u32;
                out.positions.push(mesh.positions[v as usize]);
            }
            *slot
        }));
    }
    out
}

impl Work {
    fn neighbors(&self, v: u32) -> Vec<u32> {
        let mut out: Vec<u32> = self.faces[v as usize]
            .iter()
            .filter_map(|f| self.triangles[*f as usize])
            .flatten()
            .filter(|n| *n != v)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    fn queue(&self, v: u32, limit: f64, heap: &mut BinaryHeap<Collapse>) {
        for n in self.neighbors(v) {
            self.queue_pair(v, n, limit, heap);
        }
    }

    fn queue_pair(&self, from: u32, to: u32, limit: f64, heap: &mut BinaryHeap<Collapse>) {
        let target = self.positions[to as usize];
        let mut quadric = self.quadrics[from as usize];
        quadric.add(&self.quadrics[to as usize]);
        let error = quadric.error(target);
        if error <= limit {
            // On flat areas every error is zero; prefer short edges for even triangles.
            let length = self.positions[from as usize].distance_squared(target);
            heap.push(Collapse {
                cost: error + length * 1e-6,
                from,
                to,
                stamp: self.stamps[from as usize].wrapping_add(self.stamps[to as usize]),
            });
        }
    }

    fn allowed(&self, from: u32, to: u32) -> bool {
        // Link condition: anything but two shared neighbors would pinch the surface.
        let (a, b) = (self.neighbors(from), self.neighbors(to));
        if a.iter().filter(|v| b.binary_search(v).is_ok()).count() != 2 || a.len() + b.len() <= 6 {
            return false;
        }
        let mut worst_before = f64::INFINITY;
        let mut worst_after = f64::INFINITY;
        for f in &self.faces[from as usize] {
            let t = self.triangles[*f as usize].expect("live face");
            let before = t.map(|v| self.positions[v as usize]);
            worst_before = worst_before.min(quality(before));
            if t.contains(&to) {
                continue;
            }
            let after = t.map(|v| self.positions[if v == from { to } else { v } as usize]);
            let (n0, n1) = (unit_normal(before), unit_normal(after));
            if n1 == Vec3::ZERO || n0.dot(n1) < 0.8 {
                return false;
            }
            worst_after = worst_after.min(quality(after));
        }
        worst_after >= 0.02 || worst_after >= worst_before
    }

    fn collapse(&mut self, from: u32, to: u32) {
        for f in std::mem::take(&mut self.faces[from as usize]) {
            let t = self.triangles[f as usize].expect("live face");
            if t.contains(&to) {
                self.triangles[f as usize] = None;
                for v in t.into_iter().filter(|v| *v != from) {
                    self.faces[v as usize].retain(|g| *g != f);
                }
            } else {
                self.triangles[f as usize] = Some(t.map(|v| if v == from { to } else { v }));
                self.faces[to as usize].push(f);
            }
        }
        let quadric = self.quadrics[from as usize];
        self.quadrics[to as usize].add(&quadric);
        self.stamps[to as usize] += 1;
    }
}

fn unit_normal([a, b, c]: [Vec3; 3]) -> Vec3 {
    (b - a).cross(c - a).normalize_or_zero()
}

/// 1 for equilateral triangles, 0 for degenerate ones.
fn quality([a, b, c]: [Vec3; 3]) -> f64 {
    let sides = a.distance_squared(b) + b.distance_squared(c) + c.distance_squared(a);
    2.0 * 3f64.sqrt() * (b - a).cross(c - a).length() / sides.max(f64::MIN_POSITIVE)
}
