//! Quadric edge collapse that never changes topology.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};

use c3d_core::math::{DMat3, DVec3, DVec4};
use c3d_core::parallel::parallel_map;

use crate::{Indexed, Vec3};

/// Lines between different labels may move by a quarter of what the surface may.
const BORDER_WEIGHT: f64 = 16.0;

/// Cosine between the faces at an edge that is sharper than about 70 degrees.
const ACUTE: f64 = -0.35;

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

/// Triangles to work on at once. Fewer of them fit into the processor's cache, but have more
/// borders between them.
const BLOCK: usize = 6_000;

/// How far the normals between the vertices may be from those of the surface, about in radians.
const TILT: f64 = 0.2;

/// Share of that which does not matter for the order.
const MINOR: f64 = 0.1;

/// Triangles of less quality than this are only good for trouble.
pub const THIN: f64 = 0.02;

/// Cosine from which on normals are the same.
const SAME: f64 = 1.0 - 1e-7;

/// How the normal changes along some triangles, each taken as linear: the sum of squared
/// distances from `turn * p + start`.
#[derive(Clone, Copy)]
struct Linear {
    turn_turn: [DVec3; 3],
    turn_start: DVec3,
    start_start: f64,
    turn: DMat3,
    start: DVec3,
    count: f64,
}

/// No fan, or none of its triangles is bent.
const NONE: u32 = u32::MAX;

/// The normal of one smooth fan of triangles at a vertex, and those that it has to fit.
#[derive(Clone, Copy)]
struct Fan {
    normal: DVec3,
    /// How many triangles are flat, with just this normal.
    flat: f64,
    /// The others, in `Fans::bent`.
    bent: u32,
    /// The next one of the vertex.
    next: u32,
}

/// Fans of all vertices. The first of each has the number of the vertex.
#[derive(Default)]
struct Fans {
    all: Vec<Fan>,
    bent: Vec<Linear>,
}

impl Linear {
    /// How the normals `n` change over the triangle of the points `p`.
    fn over(p: [DVec3; 3], n: [DVec3; 3], count: f64) -> Option<Self> {
        let (u, v) = (p[1] - p[0], p[2] - p[0]);
        let across = u.cross(v);
        let size = across.length_squared();
        if size <= f64::MIN_POSITIVE {
            return None;
        }
        // Dual to the two sides, in the plane of the triangle.
        let (to_u, to_v) = (v.cross(across) / size, across.cross(u) / size);
        let (du, dv) = (n[1] - n[0], n[2] - n[0]);
        let column = |i: usize| du * to_u[i] + dv * to_v[i];
        let turn = DMat3::from_cols(column(0), column(1), column(2));
        let start = n[0] - turn * p[0];
        let square = turn.transpose() * turn;
        Some(Self {
            turn_turn: [
                square.x_axis * count,
                square.y_axis * count,
                square.z_axis * count,
            ],
            turn_start: turn.transpose() * start * count,
            start_start: start.length_squared() * count,
            turn: turn * count,
            start: start * count,
            count,
        })
    }

    /// Always the same normal.
    fn even(normal: DVec3, count: f64) -> Self {
        Self {
            turn_turn: [DVec3::ZERO; 3],
            turn_start: DVec3::ZERO,
            start_start: normal.length_squared() * count,
            turn: DMat3::ZERO,
            start: normal * count,
            count,
        }
    }

    fn add(&mut self, other: &Self) {
        for (a, b) in self.turn_turn.iter_mut().zip(other.turn_turn) {
            *a += b;
        }
        self.turn_start += other.turn_start;
        self.start_start += other.start_start;
        self.turn += other.turn;
        self.start += other.start;
        self.count += other.count;
    }

    fn error(&self, p: DVec3, normal: DVec3) -> f64 {
        let [x, y, z] = self.turn_turn;
        let square = p.dot(x * p.x + y * p.y + z * p.z) + 2.0 * p.dot(self.turn_start);
        let fit = normal.dot(self.turn * p + self.start);
        square + self.start_start - 2.0 * fit + normal.length_squared() * self.count
    }
}

impl Fans {
    /// Fill with those of some vertices of others, in this order.
    fn take<'a>(&mut self, vertices: impl Iterator<Item = (&'a Fans, u32)> + Clone) {
        let bent = |all: &mut Vec<Linear>, from: &Fans, fan: Fan| {
            let Some(bent) = from.bent.get(fan.bent as usize) else {
                return NONE;
            };
            all.push(*bent);
            all.len() as u32 - 1
        };
        let known = vertices.filter(|(from, _)| !from.all.is_empty());
        for (from, v) in known.clone() {
            let fan = from.all[v as usize];
            let bent = bent(&mut self.bent, from, fan);
            let next = NONE;
            self.all.push(Fan { bent, next, ..fan });
        }
        for (i, (from, v)) in known.enumerate() {
            for fan in from.of(v).skip(1).map(|fan| from.all[fan as usize]) {
                let bent = bent(&mut self.bent, from, fan);
                let next = self.all[i].next;
                self.all[i].next = self.all.len() as u32;
                self.all.push(Fan { bent, next, ..fan });
            }
        }
    }

    fn of(&self, vertex: u32) -> impl Iterator<Item = u32> + '_ {
        let known = |i: u32| (i != NONE).then_some(i);
        std::iter::successors(Some(vertex), move |i| known(self.all[*i as usize].next))
    }

    /// The one at a vertex whose normal is closest.
    fn closest(&self, vertex: u32, normal: DVec3) -> u32 {
        let mut best = vertex;
        for i in self.of(vertex).skip(1) {
            let cosine = |i: u32| self.all[i as usize].normal.dot(normal);
            if cosine(i) > cosine(best) {
                best = i;
            }
        }
        best
    }

    /// By how much normals would be off if the vertex of a fan had this place and normal.
    fn error(&self, fan: u32, p: DVec3, normal: DVec3) -> f64 {
        let fan = &self.all[fan as usize];
        let flat = fan.normal.distance_squared(normal) * fan.flat;
        let bent = self.bent.get(fan.bent as usize);
        flat + bent.map_or(0.0, |bent| bent.error(p, normal).max(0.0))
    }

    fn add_bent(&mut self, to: u32, bent: Linear) {
        let place = &mut self.all[to as usize].bent;
        if let Some(known) = self.bent.get_mut(*place as usize) {
            known.add(&bent);
        } else {
            *place = self.bent.len() as u32;
            self.bent.push(bent);
        }
    }

    fn add_flat(&mut self, to: u32, normal: DVec3, count: f64) {
        let fan = &mut self.all[to as usize];
        if count == 0.0 || fan.normal.dot(normal) > SAME {
            fan.flat += count;
        } else {
            self.add_bent(to, Linear::even(normal, count));
        }
    }

    /// Add what the fans of one vertex have to fit to those of another.
    fn merge(&mut self, from: u32, to: u32) {
        let mut next = from;
        while next != NONE {
            let fan = self.all[next as usize];
            let target = self.closest(to, fan.normal);
            self.add_flat(target, fan.normal, fan.flat);
            if self.all[target as usize].bent == NONE {
                self.all[target as usize].bent = fan.bent;
            } else if fan.bent != NONE {
                self.add_bent(target, self.bent[fan.bent as usize]);
            }
            next = fan.next;
        }
    }
}

/// Candidate: move `from` onto `to`.
struct Collapse {
    cost: f64,
    from: u32,
    to: u32,
    stamp: u32,
    /// Whether the cost includes that of the normals, which takes long to find out.
    complete: bool,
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

#[derive(Default)]
struct Work {
    positions: Vec<Vec3>,
    /// Numbers of the vertices in the mesh.
    origins: Vec<u32>,
    labels: Vec<u32>,
    triangles: Vec<Option<[u32; 3]>>,
    faces: Vec<Vec<u32>>,
    quadrics: Vec<Quadric>,
    fans: Fans,
    stamps: Vec<u32>,
}

/// Remove vertices while every merged plane stays within `tolerance`.
///
/// Survivors keep their original positions, so nothing drifts off the surface. `shares` are the
/// weights of the planes, 1 if there are none.
/// `normals` are those of the corners of each triangle; without any, they are free.
pub fn decimate(mesh: Indexed, shares: &[f64], tolerance: f64, normals: &[[Vec3; 3]]) -> Indexed {
    // Work near the origin: quadrics lose precision for far-away models.
    let center = mesh.positions.iter().sum::<Vec3>() / mesh.positions.len().max(1) as f64;
    let count = mesh.positions.len();
    let mut work = Work {
        positions: mesh.positions.iter().map(|p| *p - center).collect(),
        origins: (0..count as u32).collect(),
        labels: mesh.labels.clone(),
        triangles: mesh.triangles.iter().copied().map(Some).collect(),
        faces: vec![Vec::new(); count],
        quadrics: vec![Quadric::default(); count],
        fans: Fans::default(),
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
    work.keep_tips(&mesh);
    work.keep_normals(&mesh, shares, normals);

    let limit = tolerance * tolerance;
    let blocks = work.blocks();
    if blocks.len() > 1 {
        // Everything but the borders between blocks is done at once.
        let parts = parallel_map(&blocks, |faces| {
            let mut part = work.part(faces);
            let free = |v: usize| part.faces[v].len() == work.faces[part.origins[v] as usize].len();
            let free: Vec<bool> = (0..part.positions.len()).map(free).collect();
            part.reduce(limit, &free);
            (part, free)
        });
        work = work.join(&parts);
    }
    let free = vec![true; work.positions.len()];
    work.reduce(limit, &free);

    let mut remap = vec![u32::MAX; work.positions.len()];
    let mut out = Indexed::default();
    for (i, t) in work.triangles.iter().enumerate() {
        let Some(t) = t else {
            continue;
        };
        out.labels.extend(work.labels.get(i));
        out.triangles.push(t.map(|v| {
            let slot = &mut remap[v as usize];
            if *slot == u32::MAX {
                *slot = out.positions.len() as u32;
                out.positions
                    .push(mesh.positions[work.origins[v as usize] as usize]);
            }
            *slot
        }));
    }
    out
}

impl Work {
    /// Triangles in groups of about the same number that are close to each other.
    fn blocks(&self) -> Vec<Vec<u32>> {
        let middle = |f: u32| {
            let t = self.triangles[f as usize].expect("live face");
            t.iter().map(|v| self.positions[*v as usize]).sum::<Vec3>()
        };
        let all: Vec<(Vec3, u32)> = (0..self.triangles.len() as u32)
            .map(|f| (middle(f), f))
            .collect();
        let (mut open, mut done) = (vec![all], Vec::new());
        while let Some(mut group) = open.pop() {
            if group.len() <= BLOCK {
                let mut faces: Vec<u32> = group.into_iter().map(|(_, f)| f).collect();
                faces.sort_unstable();
                done.push(faces);
                continue;
            }
            let ends = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            let (low, high) = (group.iter()).fold(ends, |(a, b), (p, _)| (a.min(*p), b.max(*p)));
            let size = high - low;
            let axis = (0..3).fold(0, |a, b| if size[b] > size[a] { b } else { a });
            let half = group.len() / 2;
            group.select_nth_unstable_by(half, |a, b| {
                a.0[axis].total_cmp(&b.0[axis]).then(a.1.cmp(&b.1))
            });
            open.push(group.split_off(half));
            open.push(group);
        }
        done
    }

    /// Take over a vertex of another one, without its triangles and fans.
    fn add_vertex(&mut self, from: &Self, v: u32, origin: u32) -> u32 {
        self.positions.push(from.positions[v as usize]);
        self.origins.push(origin);
        self.quadrics.push(from.quadrics[v as usize]);
        self.faces.push(Vec::new());
        self.stamps.push(0);
        self.positions.len() as u32 - 1
    }

    fn add_triangle(&mut self, t: [u32; 3], label: Option<&u32>) {
        for v in t {
            self.faces[v as usize].push(self.triangles.len() as u32);
        }
        self.triangles.push(Some(t));
        self.labels.extend(label);
    }

    /// Only some of the triangles, with `origins` being the numbers of the vertices here.
    fn part(&self, faces: &[u32]) -> Self {
        let mut part = Self::default();
        let corners = |f: &u32| self.triangles[*f as usize].expect("live face");
        let mut used: Vec<u32> = faces.iter().flat_map(corners).collect();
        used.sort_unstable();
        used.dedup();
        for v in &used {
            part.add_vertex(self, *v, *v);
        }
        for f in faces {
            let at = |v: u32| used.binary_search(&v).unwrap_or(0) as u32;
            part.add_triangle(corners(f).map(at), self.labels.get(*f as usize));
        }
        part.fans.take(used.iter().map(|v| (&self.fans, *v)));
        part
    }

    /// What is left of all parts. Vertices that are not free are as they were.
    fn join(&self, parts: &[(Self, Vec<bool>)]) -> Self {
        let mut all = Self::default();
        let mut fans = Vec::new();
        let mut shared = vec![u32::MAX; self.positions.len()];
        for (part, free) in parts {
            let mut own = vec![u32::MAX; free.len()];
            for (i, t) in part.triangles.iter().enumerate() {
                let Some(t) = t else {
                    continue;
                };
                let t = t.map(|v| {
                    let origin = part.origins[v as usize];
                    let (slot, from, at) = if free[v as usize] {
                        (&mut own[v as usize], part, v)
                    } else {
                        (&mut shared[origin as usize], self, origin)
                    };
                    if *slot == u32::MAX {
                        *slot = all.add_vertex(from, at, self.origins[origin as usize]);
                        fans.push((&from.fans, at));
                    }
                    *slot
                });
                all.add_triangle(t, part.labels.get(i));
            }
        }
        all.fans.take(fans.into_iter());
        all
    }

    /// Remove vertices that are free onto others that are.
    fn reduce(&mut self, limit: f64, free: &[bool]) {
        let mut queue = Queue::default();
        let mut around = Vec::new();
        for v in (0..free.len() as u32).filter(|v| free[*v as usize]) {
            self.neighbors(v, &mut around);
            for n in around.iter().filter(|n| free[**n as usize]) {
                self.queue_pair(v, *n, limit, &mut queue);
            }
        }
        let (mut near, mut nearer) = (Vec::new(), Vec::new());
        while let Some(mut next) = queue.pop(|next| self.is_current(next)) {
            if !next.complete && self.is_current(&next) {
                let tilt = self.tilt(next.from, next.to) / (TILT * TILT);
                if tilt > MINOR {
                    next.cost += tilt * limit;
                    next.complete = true;
                    if tilt <= 1.0 || self.is_thin(next.from, next.to) {
                        queue.push(next);
                    }
                    continue;
                }
            }
            if !self.is_current(&next)
                || self.faces[next.from as usize].is_empty()
                || self.faces[next.to as usize].is_empty()
                || !self.allowed(next.from, next.to, &mut near, &mut nearer)
            {
                continue;
            }
            self.collapse(next.from, next.to);
            self.neighbors(next.to, &mut near);
            for v in near.iter().copied().filter(|v| free[*v as usize]) {
                self.queue_pair(v, next.to, limit, &mut queue);
                self.queue_pair(next.to, v, limit, &mut queue);
            }
        }
    }

    /// Whether nothing has changed at its ends since it was queued.
    fn is_current(&self, collapse: &Collapse) -> bool {
        let stamp = |v: u32| self.stamps[v as usize];
        collapse.stamp == stamp(collapse.from).wrapping_add(stamp(collapse.to))
    }

    /// Sorted. `out` only saves getting new memory each time.
    fn neighbors(&self, v: u32, out: &mut Vec<u32>) {
        out.clear();
        for f in &self.faces[v as usize] {
            let corners = self.triangles[*f as usize].iter().flatten();
            out.extend(corners.filter(|n| **n != v));
        }
        out.sort_unstable();
        out.dedup();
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
                complete: false,
            });
        }
    }

    /// Give a price to normals that change in another way between the vertices than before.
    fn keep_normals(&mut self, mesh: &Indexed, shares: &[f64], normals: &[[Vec3; 3]]) {
        if normals.is_empty() {
            return;
        }
        let empty = Fan {
            normal: Vec3::ZERO,
            flat: 0.0,
            bent: NONE,
            next: NONE,
        };
        self.fans.all = vec![empty; self.positions.len()];
        for (face, (t, n)) in mesh.triangles.iter().zip(normals).enumerate() {
            let count = shares.get(face).copied().unwrap_or(1.0);
            let is_flat = n.iter().all(|m| m.dot(n[0]) > SAME);
            let p = t.map(|v| self.positions[v as usize]);
            let bent = Linear::over(p, *n, count).filter(|_| !is_flat);
            for (v, normal) in t.iter().zip(n) {
                let mut fan = self.fans.closest(*v, *normal);
                let known = self.fans.all[fan as usize].normal;
                if known == Vec3::ZERO {
                    self.fans.all[fan as usize].normal = *normal;
                } else if known.dot(*normal) <= SAME {
                    fan = self.fans.all.len() as u32;
                    let next = self.fans.all[*v as usize].next;
                    self.fans.all[*v as usize].next = fan;
                    let normal = *normal;
                    self.fans.all.push(Fan {
                        normal,
                        next,
                        ..empty
                    });
                }
                if is_flat {
                    self.fans.add_flat(fan, *normal, count);
                } else if let Some(bent) = bent {
                    self.fans.add_bent(fan, bent);
                }
            }
        }
    }

    /// By how much normals would be off if `from` went to `to`.
    fn tilt(&self, from: u32, to: u32) -> f64 {
        let fans = &self.fans;
        if fans.all.is_empty() {
            return 0.0;
        }
        let (a, b) = (fans.all[from as usize], fans.all[to as usize]);
        let bent = [a.bent, b.bent, a.next, b.next];
        if bent == [NONE; 4] && a.normal.dot(b.normal) > SAME {
            return 0.0;
        }
        let p = self.positions[to as usize];
        let normal = |fan: u32| fans.all[fan as usize].normal;
        let moved = fans.of(from).map(|fan| {
            let target = fans.closest(to, normal(fan));
            fans.error(fan, p, normal(target))
        });
        let there = fans.of(to).map(|fan| fans.error(fan, p, normal(fan)));
        moved.chain(there).sum()
    }

    /// Whether a triangle that would go away is thin.
    fn is_thin(&self, from: u32, to: u32) -> bool {
        let faces = self.faces[from as usize].iter();
        let mut gone =
            faces.filter_map(|f| self.triangles[*f as usize].filter(|t| t.contains(&to)));
        gone.any(|t| quality(t.map(|v| self.positions[v as usize])) < THIN)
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

    /// Hold acute edges in place as well as the surface. Cutting off much of a thin edge moves
    /// the faces beside it only little.
    fn keep_tips(&mut self, mesh: &Indexed) {
        let normal = |t: &[u32; 3]| unit_normal(t.map(|v| self.positions[v as usize]));
        let normals: Vec<Vec3> = mesh.triangles.iter().map(normal).collect();
        let sides = |i: usize| {
            let t = mesh.triangles[i];
            [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])].map(|side| (side, i))
        };
        let sides: HashMap<(u32, u32), usize> = (0..normals.len()).flat_map(sides).collect();
        for (i, t) in mesh.triangles.iter().enumerate() {
            for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
                let Some(other) = sides.get(&(b, a)).filter(|_| a < b) else {
                    continue;
                };
                // Where both are opposite, one is folded over the other, with no tip.
                let tip = normals[i] + normals[*other];
                if normals[i].dot(normals[*other]) > ACUTE || tip.length() < 0.05 {
                    continue;
                }
                let tip = tip.normalize();
                let quadric = Quadric::plane(tip, -tip.dot(self.positions[a as usize]));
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

    fn allowed(&self, from: u32, to: u32, a: &mut Vec<u32>, b: &mut Vec<u32>) -> bool {
        if !self.labels.is_empty() {
            // Lines may only get shorter along themselves, and not lose their ends.
            let border = self.border(from);
            if !border.is_empty() && (border.len() != 2 || !border.contains(&to)) {
                return false;
            }
        }
        // Link condition: anything but two shared neighbors would pinch the surface.
        self.neighbors(from, a);
        self.neighbors(to, b);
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
        worst_after >= THIN || worst_after >= worst_before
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
        if !self.fans.all.is_empty() {
            self.fans.merge(from, to);
        }
        self.stamps[to as usize] += 1;
    }
}

fn unit_normal([a, b, c]: [Vec3; 3]) -> Vec3 {
    (b - a).cross(c - a).normalize_or_zero()
}

/// 1 for equilateral triangles, 0 for degenerate ones.
pub fn quality([a, b, c]: [Vec3; 3]) -> f64 {
    let sides = a.distance_squared(b) + b.distance_squared(c) + c.distance_squared(a);
    2.0 * 3f64.sqrt() * (b - a).cross(c - a).length() / sides.max(f64::MIN_POSITIVE)
}
