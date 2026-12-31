//! Quadric edge collapse that never changes topology.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use c3d_core::math::DVec4;

use crate::{Indexed, Vec3};

/// Lines between different labels may move by a quarter of what the surface may.
const BORDER_WEIGHT: f64 = 16.0;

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

/// Candidates, cheapest first.
///
/// Millions of them in one heap would miss the processor's cache at every step. So only the
/// cheapest few are in the heap, and the others wait in groups of similar cost.
#[derive(Default)]
struct Queue {
    heap: BinaryHeap<Collapse>,
    /// The group that the heap was filled from.
    current: u64,
    groups: BTreeMap<u64, Vec<Collapse>>,
}

impl Queue {
    fn push(&mut self, collapse: Collapse) {
        // The bits of positive numbers are in the same order as the numbers.
        let group = collapse.cost.to_bits() >> 42;
        if group <= self.current {
            self.heap.push(collapse);
        } else {
            self.groups.entry(group).or_default().push(collapse);
        }
    }

    /// Take the cheapest one. Those that are not `valid` any more may be left out.
    fn pop(&mut self, valid: impl Fn(&Collapse) -> bool) -> Option<Collapse> {
        while self.heap.is_empty() {
            let (group, mut waiting) = self.groups.pop_first()?;
            self.current = group;
            waiting.retain(&valid);
            self.heap = waiting.into();
        }
        self.heap.pop()
    }
}

struct Work {
    positions: Vec<Vec3>,
    labels: Vec<u32>,
    triangles: Vec<Option<[u32; 3]>>,
    faces: Vec<Vec<u32>>,
    quadrics: Vec<Quadric>,
    stamps: Vec<u32>,
}

/// Remove vertices while every merged plane stays within `tolerance`.
///
/// Survivors keep their original positions, so nothing drifts off the surface. `shares` are the
/// weights of the planes, 1 if there are none.
pub fn decimate(mesh: Indexed, shares: &[f64], tolerance: f64) -> Indexed {
    // Work near the origin: quadrics lose precision for far-away models.
    let center = mesh.positions.iter().sum::<Vec3>() / mesh.positions.len().max(1) as f64;
    let count = mesh.positions.len();
    let mut work = Work {
        positions: mesh.positions.iter().map(|p| *p - center).collect(),
        labels: mesh.labels.clone(),
        triangles: mesh.triangles.iter().copied().map(Some).collect(),
        faces: vec![Vec::new(); count],
        quadrics: vec![Quadric::default(); count],
        stamps: vec![0; count],
    };
    for (i, t) in mesh.triangles.iter().enumerate() {
        let [a, b, c] = t.map(|v| work.positions[v as usize]);
        let normal = (b - a).cross(c - a).normalize_or_zero();
        let mut quadric = Quadric::plane(normal, -normal.dot(a));
        let share = shares.get(i).copied().unwrap_or(1.0);
        quadric.0.iter_mut().for_each(|v| *v *= share);
        for v in t {
            work.faces[*v as usize].push(i as u32);
            work.quadrics[*v as usize].add(&quadric);
        }
    }

    work.keep_borders(&mesh);

    let limit = tolerance * tolerance;
    let mut queue = Queue::default();
    for v in 0..count as u32 {
        work.queue(v, limit, &mut queue);
    }
    while let Some(next) = queue.pop(|next| work.is_current(next)) {
        if !work.is_current(&next)
            || work.faces[next.from as usize].is_empty()
            || work.faces[next.to as usize].is_empty()
            || !work.allowed(next.from, next.to)
        {
            continue;
        }
        work.collapse(next.from, next.to);
        for v in work.neighbors(next.to) {
            work.queue_pair(v, next.to, limit, &mut queue);
            work.queue_pair(next.to, v, limit, &mut queue);
        }
    }

    let mut remap = vec![u32::MAX; count];
    let mut out = Indexed::default();
    for (i, t) in work.triangles.into_iter().enumerate() {
        let Some(t) = t else {
            continue;
        };
        out.labels.extend(mesh.labels.get(i));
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
    /// Whether nothing has changed at its ends since it was queued.
    fn is_current(&self, collapse: &Collapse) -> bool {
        let stamp = |v: u32| self.stamps[v as usize];
        collapse.stamp == stamp(collapse.from).wrapping_add(stamp(collapse.to))
    }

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

    fn queue(&self, v: u32, limit: f64, queue: &mut Queue) {
        for n in self.neighbors(v) {
            self.queue_pair(v, n, limit, queue);
        }
    }

    fn queue_pair(&self, from: u32, to: u32, limit: f64, queue: &mut Queue) {
        let target = self.positions[to as usize];
        let mut quadric = self.quadrics[from as usize];
        quadric.add(&self.quadrics[to as usize]);
        let error = quadric.error(target);
        if error <= limit {
            // On flat areas every error is zero; prefer short edges for even triangles.
            let length = self.positions[from as usize].distance_squared(target);
            queue.push(Collapse {
                cost: error + length * 1e-6,
                from,
                to,
                stamp: self.stamps[from as usize].wrapping_add(self.stamps[to as usize]),
            });
        }
    }

    /// Give the lines between different labels a price to move, higher than for the surface.
    fn keep_borders(&mut self, mesh: &Indexed) {
        let mut sides = HashMap::new();
        for (i, t) in mesh.triangles.iter().enumerate().take(self.labels.len()) {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let Some(other) = sides.insert((a.min(b), a.max(b)), i) else {
                    continue;
                };
                if self.labels[i] == self.labels[other] {
                    continue;
                }
                let corners = t.map(|v| self.positions[v as usize]);
                let (p, q) = (self.positions[a as usize], self.positions[b as usize]);
                let across = unit_normal(corners).cross(q - p).normalize_or_zero();
                let mut quadric = Quadric::plane(across, -across.dot(p));
                quadric.0.iter_mut().for_each(|v| *v *= BORDER_WEIGHT);
                self.quadrics[a as usize].add(&quadric);
                self.quadrics[b as usize].add(&quadric);
            }
        }
    }

    /// Vertices that lines between different labels lead to from here.
    fn border(&self, v: u32) -> Vec<u32> {
        let mut ends: Vec<(u32, u32)> = Vec::new();
        for f in &self.faces[v as usize] {
            let t = self.triangles[*f as usize].expect("live face");
            let label = self.labels[*f as usize];
            ends.extend(t.into_iter().filter(|n| *n != v).map(|n| (n, label)));
        }
        ends.sort_unstable();
        let pairs = ends.chunk_by(|a, b| a.0 == b.0);
        let borders = pairs.filter(|pair| pair.iter().any(|(_, label)| *label != pair[0].1));
        borders.map(|pair| pair[0].0).collect()
    }

    fn allowed(&self, from: u32, to: u32) -> bool {
        if !self.labels.is_empty() {
            // Lines may only get shorter along themselves, and not lose their ends.
            let border = self.border(from);
            if !border.is_empty() && (border.len() != 2 || !border.contains(&to)) {
                return false;
            }
        }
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
