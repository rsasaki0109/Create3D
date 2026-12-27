//! Manifold dual contouring.
//!
//! Each grid cell gets one vertex per surface sheet crossing it (not one per
//! cell), placed by minimizing the distance to the tangent planes at the cell's
//! edge crossings so that sharp edges and corners land where they belong.

use std::collections::HashMap;

use crate::{Indexed, Shape, Vec3};

pub struct Polygonized {
    pub mesh: Indexed,
    pub cell_size: f64,
}

/// Cube edges as (corner, axis); corner bits are x=1, y=2, z=4.
const EDGES: [(usize, usize); 12] = [
    (0, 0),
    (2, 0),
    (4, 0),
    (6, 0),
    (0, 1),
    (1, 1),
    (4, 1),
    (5, 1),
    (0, 2),
    (1, 2),
    (2, 2),
    (3, 2),
];

const NO_SHEET: u8 = u8::MAX;

struct Grid<'a> {
    shape: &'a Shape,
    origin: Vec3,
    cell: f64,
    /// Nodes per axis.
    dims: [usize; 3],
    inside: Vec<bool>,
}

#[derive(Clone, Copy)]
struct Crossing {
    point: Vec3,
    normal: Vec3,
}

pub fn polygonize(shape: &Shape, resolution: u32) -> Result<Polygonized, String> {
    let (min, max) = shape.bounds();
    let size = max - min;
    if !size.is_finite() || size.min_element() <= 0.0 {
        return Err("the shape is empty: its pieces do not overlap".into());
    }
    let cell = size.max_element() / f64::from(resolution);
    // Off-grid padding keeps axis-aligned faces from landing on grid nodes.
    let cells = (size / cell + Vec3::splat(2.618)).ceil();
    let dims = [
        cells.x as usize + 1,
        cells.y as usize + 1,
        cells.z as usize + 1,
    ];
    let origin = (min + max) * 0.5 - cells * cell * 0.5 + Vec3::new(0.137, 0.173, 0.119) * cell;
    let mut grid = Grid {
        shape,
        origin,
        cell,
        dims,
        inside: vec![false; dims[0] * dims[1] * dims[2]],
    };
    grid.classify();
    if grid.touches_border() {
        return Err("the shape extends past its computed bounds; reduce `offset` distances".into());
    }
    let mesh = grid.contour();
    if mesh.triangles.is_empty() {
        return Err(
            "nothing was meshed: the shape is empty (pieces do not overlap, or a difference \
             removed everything) or thinner than one grid cell"
                .into(),
        );
    }
    Ok(Polygonized {
        mesh,
        cell_size: cell,
    })
}

/// Sheet index of every edge for a corner configuration, and the sheet count.
fn sheets(config: u8) -> ([u8; 12], u8) {
    let inside = |corner: usize| config >> corner & 1 == 1;
    let crosses = |edge: usize| {
        let (corner, axis) = EDGES[edge];
        inside(corner) != inside(corner | 1 << axis)
    };
    let edge_at = |corner: usize, axis: usize| {
        EDGES
            .iter()
            .position(|e| *e == (corner & !(1 << axis), axis))
            .expect("every corner/axis pair is an edge")
    };
    let mut label = [NO_SHEET; 12];
    for (edge, slot) in label.iter_mut().enumerate() {
        if crosses(edge) {
            *slot = edge as u8;
        }
    }
    let mut join = |a: usize, b: usize| {
        let (from, to) = (label[a].max(label[b]), label[a].min(label[b]));
        label
            .iter_mut()
            .filter(|l| **l == from)
            .for_each(|l| *l = to);
    };
    for axis in 0..3 {
        let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
        for side in 0..2 {
            let base = side << axis;
            let corners = [base, base | 1 << u, base | 1 << u | 1 << w, base | 1 << w];
            let count = corners.iter().filter(|c| inside(**c)).count();
            let diagonal = count == 2 && inside(corners[0]) == inside(corners[2]);
            if diagonal {
                // Ambiguous face: always cut off the inside corners. Both cells
                // sharing the face decide the same way, so sheets stay closed.
                for corner in corners.into_iter().filter(|c| inside(*c)) {
                    join(edge_at(corner, u), edge_at(corner, w));
                }
            } else {
                let mut found = [
                    edge_at(corners[0], u),
                    edge_at(corners[1], w),
                    edge_at(corners[3], u),
                    edge_at(corners[0], w),
                ]
                .into_iter()
                .filter(|e| crosses(*e));
                if let (Some(a), Some(b)) = (found.next(), found.next()) {
                    join(a, b);
                }
            }
        }
    }
    let mut roots: Vec<u8> = label.iter().copied().filter(|l| *l != NO_SHEET).collect();
    roots.sort_unstable();
    roots.dedup();
    for slot in label.iter_mut().filter(|l| **l != NO_SHEET) {
        *slot = roots
            .iter()
            .position(|r| r == slot)
            .expect("label is a root") as u8;
    }
    (label, roots.len() as u8)
}

impl Grid<'_> {
    fn index(&self, n: [usize; 3]) -> usize {
        n[0] + self.dims[0] * (n[1] + self.dims[1] * n[2])
    }

    fn point(&self, n: [usize; 3]) -> Vec3 {
        self.origin + Vec3::new(n[0] as f64, n[1] as f64, n[2] as f64) * self.cell
    }

    /// Mark inside nodes, skipping blocks proven to be uniform by the distance bound.
    fn classify(&mut self) {
        let mut inside = std::mem::take(&mut self.inside);
        let threads = threads();
        // More slabs than threads would need a queue; interleaving balances well enough.
        let depth = 8;
        let slab = self.dims[0] * self.dims[1] * depth;
        let mut work: Vec<Vec<(usize, &mut [bool])>> = (0..threads).map(|_| Vec::new()).collect();
        for (i, chunk) in inside.chunks_mut(slab).enumerate() {
            work[i % threads].push((i * depth, chunk));
        }
        let grid = &*self;
        let run = |jobs: Vec<(usize, &mut [bool])>| {
            for (z0, chunk) in jobs {
                let layers = chunk.len() / (grid.dims[0] * grid.dims[1]);
                for y in (0..grid.dims[1]).step_by(depth) {
                    for x in (0..grid.dims[0]).step_by(depth) {
                        let high = [
                            (x + depth).min(grid.dims[0]),
                            (y + depth).min(grid.dims[1]),
                            z0 + layers,
                        ];
                        grid.classify_block([x, y, z0], high, z0, chunk);
                    }
                }
            }
        };
        if threads == 1 {
            work.into_iter().for_each(run);
        } else {
            std::thread::scope(|scope| {
                for jobs in work {
                    scope.spawn(move || run(jobs));
                }
            });
        }
        self.inside = inside;
    }

    fn classify_block(&self, low: [usize; 3], high: [usize; 3], z0: usize, out: &mut [bool]) {
        let last = [high[0] - 1, high[1] - 1, high[2] - 1];
        let (a, b) = (self.point(low), self.point(last));
        let d = self.shape.distance((a + b) * 0.5);
        let extent = [high[0] - low[0], high[1] - low[1], high[2] - low[2]];
        let uniform = d.abs() > (b - a).length() * 0.5 * (1.0 + 1e-9);
        if uniform || extent == [1, 1, 1] {
            if d < 0.0 {
                for z in low[2]..high[2] {
                    for y in low[1]..high[1] {
                        let row = self.dims[0] * (y + self.dims[1] * (z - z0));
                        out[row + low[0]..row + high[0]].fill(true);
                    }
                }
            }
            return;
        }
        let ranges = |axis: usize| {
            let mid = low[axis] + extent[axis].div_ceil(2);
            [(low[axis], mid), (mid, high[axis])]
        };
        for (z, z1) in ranges(2) {
            for (y, y1) in ranges(1) {
                for (x, x1) in ranges(0) {
                    if x < x1 && y < y1 && z < z1 {
                        self.classify_block([x, y, z], [x1, y1, z1], z0, out);
                    }
                }
            }
        }
    }

    fn touches_border(&self) -> bool {
        let [nx, ny, nz] = self.dims;
        (0..nz).any(|z| {
            (0..ny).any(|y| {
                let row = &self.inside[self.index([0, y, z])..][..nx];
                if z == 0 || z == nz - 1 || y == 0 || y == ny - 1 {
                    row.contains(&true)
                } else {
                    row[0] || row[nx - 1]
                }
            })
        })
    }

    /// Where the surface cuts the edge starting at `n` along `axis`.
    fn crossing(&self, n: [usize; 3], axis: usize) -> Crossing {
        let mut end = n;
        end[axis] += 1;
        let (mut a, mut b) = (self.point(n), self.point(end));
        if !self.inside[self.index(n)] {
            std::mem::swap(&mut a, &mut b);
        }
        // The field is close to linear here, so interpolating beats bisection. A root
        // only counts once the sign flips right around it: seams inside a union also
        // reach zero without being surface.
        let (mut da, mut db) = (self.shape.distance(a), self.shape.distance(b));
        for round in 0..40 {
            let length = a.distance(b);
            if length <= self.cell * 1e-7 {
                break;
            }
            let t = if round % 3 == 2 {
                0.5
            } else {
                // Aim slightly past the root on alternating sides to pull in both ends.
                let nudge = self.cell * 2e-8 / length * if round % 3 == 0 { 1.0 } else { -1.0 };
                (da / (da - db) + nudge).clamp(0.0, 1.0)
            };
            let mid = a + (b - a) * t;
            let d = self.shape.distance(mid);
            if d < 0.0 {
                (a, da) = (mid, d);
            } else {
                (b, db) = (mid, d);
            }
        }
        let point = (a + b) * 0.5;
        Crossing {
            point,
            normal: self.shape.normal(point, self.cell * 1e-4),
        }
    }

    fn contour(&self) -> Indexed {
        let [nx, ny, nz] = self.dims;
        let table: Vec<_> = (0..=255u8).map(sheets).collect();

        // Surface edges in scan order, which fixes the output order.
        let mut edges = Vec::new();
        let mut lookup = HashMap::new();
        for z in 0..nz {
            for y in 0..ny {
                for x in 0..nx {
                    let n = [x, y, z];
                    let here = self.inside[self.index(n)];
                    for axis in 0..3 {
                        let mut m = n;
                        m[axis] += 1;
                        if m[axis] < self.dims[axis] && self.inside[self.index(m)] != here {
                            lookup.insert((self.index(n), axis), edges.len());
                            edges.push((n, axis));
                        }
                    }
                }
            }
        }
        let crossings = parallel_map(&edges, |(n, axis)| self.crossing(*n, *axis));

        // Cells touching the surface, each with a run of vertices.
        let mut cells = Vec::new();
        let mut cell_info = HashMap::new();
        let mut vertex_count = 0u32;
        for z in 0..nz - 1 {
            for y in 0..ny - 1 {
                for x in 0..nx - 1 {
                    let config = (0..8).fold(0u8, |bits, c| {
                        let n = [x + (c & 1), y + (c >> 1 & 1), z + (c >> 2 & 1)];
                        bits | u8::from(self.inside[self.index(n)]) << c
                    });
                    if config != 0 && config != 255 {
                        cell_info.insert(self.index([x, y, z]), (config, vertex_count));
                        cells.push(([x, y, z], config));
                        vertex_count += u32::from(table[config as usize].1);
                    }
                }
            }
        }
        let placed = parallel_map(&cells, |(cell, config)| {
            let (labels, count) = &table[*config as usize];
            (0..*count)
                .map(|sheet| {
                    let samples: Vec<Crossing> = (0..12)
                        .filter(|e| labels[*e] == sheet)
                        .map(|e| {
                            let (corner, axis) = EDGES[e];
                            let n = offset(*cell, corner);
                            crossings[lookup[&(self.index(n), axis)]]
                        })
                        .collect();
                    self.place_vertex(*cell, &samples)
                })
                .collect::<Vec<_>>()
        });
        let mut mesh = Indexed {
            positions: placed.into_iter().flatten().collect(),
            triangles: Vec::with_capacity(edges.len() * 2),
        };

        let mut splits: HashMap<(usize, usize, usize), u32> = HashMap::new();
        for (n, axis) in &edges {
            let (n, axis) = (*n, *axis);
            let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
            let starts_inside = self.inside[self.index(n)];
            let mut inner = n;
            if !starts_inside {
                inner[axis] += 1;
            }
            // The four cells around the edge, counter-clockwise seen from +axis.
            let around: [([usize; 3], usize); 4] =
                [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(du, dw)| {
                    let mut cell = n;
                    cell[u] = cell[u] + du - 1;
                    cell[w] = cell[w] + dw - 1;
                    (cell, (1 - du) << u | (1 - dw) << w)
                });
            let corner = around.map(|(cell, corner)| {
                let (config, first) = cell_info[&self.index(cell)];
                let edge = EDGES
                    .iter()
                    .position(|e| *e == (corner, axis))
                    .expect("cell edge");
                first + u32::from(table[config as usize].0[edge])
            });

            let mut ring = Vec::with_capacity(8);
            for i in 0..4 {
                let j = (i + 1) % 4;
                ring.push(corner[i]);
                // Cells i and j share a face normal to `across`, spanned by `axis` and `other`.
                let (across, other) = if i % 2 == 0 { (u, w) } else { (w, u) };
                let (low, high) = if around[i].0[across] < around[j].0[across] {
                    (around[i].0, around[j].0)
                } else {
                    (around[j].0, around[i].0)
                };
                if !self.pinches(low, high, across, &table, &cell_info) {
                    continue;
                }
                // Two sheets would share this mesh edge; give each its own midpoint.
                let key = (self.index(low), across, self.index(inner));
                let id = match splits.get(&key) {
                    Some(id) => *id,
                    None => {
                        let mut start = inner;
                        start[other] = high[other];
                        let twin = crossings[lookup[&(self.index(start), other)]];
                        let own = crossings[lookup[&(self.index(n), axis)]];
                        mesh.positions.push((own.point + twin.point) * 0.5);
                        let id = mesh.positions.len() as u32 - 1;
                        splits.insert(key, id);
                        id
                    }
                };
                ring.push(id);
            }
            if !starts_inside {
                ring.reverse();
            }
            fan(&mut mesh, &ring);
        }
        mesh
    }

    /// True when both surface strips through the face between two cells connect
    /// the same pair of vertices.
    fn pinches(
        &self,
        low: [usize; 3],
        high: [usize; 3],
        across: usize,
        table: &[([u8; 12], u8)],
        cell_info: &HashMap<usize, (u8, u32)>,
    ) -> bool {
        let (u, w) = ((across + 1) % 3, (across + 2) % 3);
        let same = |cell: [usize; 3], side: usize| {
            let (config, _) = cell_info[&self.index(cell)];
            let labels = &table[config as usize].0;
            let base = side << across;
            let face = [(base, u), (base | 1 << w, u), (base, w), (base | 1 << u, w)]
                .map(|key| labels[EDGES.iter().position(|e| *e == key).expect("face edge")]);
            face[0] != NO_SHEET && face.iter().all(|l| *l == face[0])
        };
        same(low, 1) && same(high, 0)
    }

    fn place_vertex(&self, cell: [usize; 3], samples: &[Crossing]) -> Vec3 {
        let count = samples.len() as f64;
        let mean = samples.iter().map(|s| s.point).sum::<Vec3>() / count;
        let mut matrix = [[0.0; 3]; 3];
        let mut target = Vec3::ZERO;
        for sample in samples {
            let n = sample.normal;
            for (i, row) in matrix.iter_mut().enumerate() {
                for (j, value) in row.iter_mut().enumerate() {
                    *value += n[i] * n[j];
                }
            }
            target += n * n.dot(sample.point - mean);
        }
        let (values, vectors) = eigen(matrix);
        let largest = values.iter().copied().fold(0.0, f64::max);
        let mut vertex = mean;
        for (value, vector) in values.iter().zip(vectors) {
            // Directions with little normal variation are flat; stay centered there.
            if *value > largest * 0.05 {
                vertex += vector * (vector.dot(target) / value);
            }
        }
        // The inset keeps vertices of neighboring cells distinct.
        let low = self.point(cell) + Vec3::splat(self.cell * 1e-3);
        let high = low + Vec3::splat(self.cell * 0.998);
        let clamped = vertex.clamp(low, high);
        if clamped == vertex {
            return vertex;
        }
        let mut best = clamped;
        for _ in 0..3 {
            let step = self.shape.normal(best, self.cell * 1e-4) * self.shape.distance(best);
            best = (best - step).clamp(low, high);
        }
        best
    }
}

fn offset(cell: [usize; 3], corner: usize) -> [usize; 3] {
    [
        cell[0] + (corner & 1),
        cell[1] + (corner >> 1 & 1),
        cell[2] + (corner >> 2 & 1),
    ]
}

fn fan(mesh: &mut Indexed, ring: &[u32]) {
    let p = |i: usize| mesh.positions[ring[i] as usize];
    let area = |a: usize, b: usize, c: usize| (p(b) - p(a)).cross(p(c) - p(a)).length();
    if ring.len() == 4 {
        // Take the diagonal whose worse triangle is better.
        if area(0, 1, 2).min(area(0, 2, 3)) >= area(1, 2, 3).min(area(1, 3, 0)) {
            mesh.triangles.push([ring[0], ring[1], ring[2]]);
            mesh.triangles.push([ring[0], ring[2], ring[3]]);
        } else {
            mesh.triangles.push([ring[1], ring[2], ring[3]]);
            mesh.triangles.push([ring[1], ring[3], ring[0]]);
        }
        return;
    }
    let center = (0..ring.len()).map(p).sum::<Vec3>() / ring.len() as f64;
    let id = mesh.positions.len() as u32;
    mesh.positions.push(center);
    for i in 0..ring.len() {
        mesh.triangles
            .push([id, ring[i], ring[(i + 1) % ring.len()]]);
    }
}

/// How many threads to use. In browsers there is only one, and starting more fails.
fn threads() -> usize {
    if cfg!(target_family = "wasm") {
        return 1;
    }
    std::thread::available_parallelism().map_or(1, |n| n.get().min(16))
}

/// Order-preserving map over scoped threads.
pub fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = threads();
    if threads == 1 {
        return items.iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(&f).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("meshing thread panicked"))
            .collect()
    })
}

/// Eigenvalues and unit eigenvectors of a symmetric 3x3 matrix (cyclic Jacobi).
fn eigen(mut m: [[f64; 3]; 3]) -> ([f64; 3], [Vec3; 3]) {
    let mut vectors = [Vec3::X, Vec3::Y, Vec3::Z];
    for _ in 0..12 {
        for (p, q) in [(0, 1), (0, 2), (1, 2)] {
            if m[p][q].abs() < 1e-14 {
                continue;
            }
            let theta = (m[q][q] - m[p][p]) / (2.0 * m[p][q]);
            let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
            let c = 1.0 / (t * t + 1.0).sqrt();
            let s = t * c;
            for row in &mut m {
                let (a, b) = (row[p], row[q]);
                row[p] = c * a - s * b;
                row[q] = s * a + c * b;
            }
            let (a, b) = (Vec3::from(m[p]), Vec3::from(m[q]));
            m[p] = (a * c - b * s).into();
            m[q] = (a * s + b * c).into();
            let (a, b) = (vectors[p], vectors[q]);
            vectors[p] = a * c - b * s;
            vectors[q] = a * s + b * c;
        }
    }
    ([m[0][0], m[1][1], m[2][2]], vectors)
}
