//! Manifold dual contouring.
//!
//! Each grid cell gets one vertex per surface sheet crossing it (not one per
//! cell), placed by minimizing the distance to the tangent planes at the cell's
//! edge crossings so that sharp edges and corners land where they belong.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::local::Local;
use crate::{Indexed, Shape, Vec3};

pub struct Polygonized {
    pub mesh: Indexed,
    /// Places in parts of the shape that are too thin to be meshed.
    pub lost: Vec<Vec3>,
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

/// Cells per side of the blocks that are looked at with the shape reduced to them.
const BLOCK: usize = 4;
const NO_SHEET: u8 = u8::MAX;
/// How far from the surface, in cells, the tip of a curved edge may be estimated.
const TIP: f64 = 0.05;
/// How far outside its cell, in cells, a vertex may be to be on the edge of a wedge. Nodes are
/// inside of it only from there on.
const REACH: f64 = 2.6;
/// How far nodes may move to get into something thin, in cells. They must not meet.
const MOVE: f64 = 0.49;
/// Things thinner than this, in cells, are left out.
pub const THINNEST: f64 = 0.02;
/// Nodes are sure to be in things thicker than this, the diagonal of a cell.
const WIDEST: f64 = 1.75;
/// Cosine of the angle up to which the sides of something thin count as parallel.
const PARALLEL: f64 = 0.9;
/// Cosine of the angle by which a surface can turn within a cell, away from edges.
const SAME: f64 = 0.9;
/// Cosine of the angle from which on an edge of the shape is sharp.
const SHARP: f64 = 0.8;
/// How much normals have to vary to tell where the tip of a needle is.
const NEEDLE: f64 = 2e-4;
/// Like [`NEEDLE`], for the edge of a wedge.
const WEDGE: f64 = 0.004;
/// Cosine between a triangle and its surface, below which it is folded over.
const FOLDED: f64 = -0.5;

struct Grid<'a> {
    shape: &'a Shape,
    origin: Vec3,
    cell: f64,
    /// Nodes per axis.
    dims: [usize; 3],
    inside: Vec<bool>,
    /// Where nodes are that moved into something thin between the regular ones.
    moved: HashMap<usize, Vec3>,
}

/// Node, whether the sides are nearly parallel, and where to move.
type Thin = ([usize; 3], bool, Vec3);

/// What an outside node finds within its reach.
#[derive(Clone)]
enum Nearby {
    Nothing,
    /// Whether both sides are nearly parallel, not a wedge, and where to go.
    Thin(bool, Vec3),
    TooThin(Vec3),
}

/// Finds the place of a node, and one of its edges, in a list of them in scan order.
struct Sorted {
    row: usize,
    /// Where each row of nodes starts in `keys`.
    rows: Vec<u32>,
    keys: Vec<(usize, u8)>,
}

impl Sorted {
    fn new(row: usize, keys: impl Iterator<Item = (usize, usize)>) -> Self {
        let keys: Vec<(usize, u8)> = keys.map(|(node, axis)| (node, axis as u8)).collect();
        let mut rows = vec![0];
        for (i, (node, _)) in keys.iter().enumerate() {
            while rows.len() <= node / row {
                rows.push(i as u32);
            }
        }
        rows.push(keys.len() as u32);
        Self { row, rows, keys }
    }

    /// The node must be in the list.
    fn find(&self, node: usize, axis: usize) -> usize {
        let row = node / self.row;
        let first = self.rows[row] as usize;
        let row = &self.keys[first..self.rows[row + 1] as usize];
        let place = row.binary_search(&(node, axis as u8));
        first + place.expect("it is in the list")
    }
}

/// Which corners of a cell are inside, and its first vertex.
struct Cells {
    places: Sorted,
    info: Vec<(u8, u32)>,
}

impl Cells {
    fn at(&self, cell: usize) -> (u8, u32) {
        self.info[self.places.find(cell, 0)]
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Crossing {
    pub(crate) point: Vec3,
    pub(crate) normal: Vec3,
}

const EMPTY: &str = "nothing was meshed: the shape is empty (pieces do not overlap, or a \
    difference removed everything) or thinner than one grid cell";

/// Find out quickly whether `polygonize` will find anything.
pub fn check(shape: &Shape, resolution: u32) -> Result<(), String> {
    let mut grid = Grid::new(shape, resolution)?;
    let whole = Local::whole(shape);
    let found = grid.visit(&whole, 0.0, [0; 3], grid.dims, &mut |_, _, inside| inside);
    if found || {
        grid.classify();
        !grid.moved.is_empty()
    } {
        Ok(())
    } else {
        Err(EMPTY.into())
    }
}

pub fn polygonize(shape: &Shape, resolution: u32) -> Result<Polygonized, String> {
    let mut grid = Grid::new(shape, resolution)?;
    let lost = grid.classify();
    if grid.touches_border() {
        return Err("the shape extends past its computed bounds; reduce `offset` distances".into());
    }

    let mesh = grid.contour();
    if mesh.triangles.is_empty() {
        return Err(EMPTY.into());
    }
    Ok(Polygonized {
        mesh,
        lost,
        cell_size: grid.cell,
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

impl<'a> Grid<'a> {
    fn new(shape: &'a Shape, resolution: u32) -> Result<Self, String> {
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
        Ok(Grid {
            shape,
            origin,
            cell,
            dims,
            inside: Vec::new(),
            moved: HashMap::new(),
        })
    }

    fn index(&self, n: [usize; 3]) -> usize {
        n[0] + self.dims[0] * (n[1] + self.dims[1] * n[2])
    }

    fn point(&self, n: [usize; 3]) -> Vec3 {
        if !self.moved.is_empty() {
            if let Some(moved) = self.moved.get(&self.index(n)) {
                return *moved;
            }
        }
        self.regular(n)
    }

    fn regular(&self, n: [usize; 3]) -> Vec3 {
        self.origin + Vec3::new(n[0] as f64, n[1] as f64, n[2] as f64) * self.cell
    }

    /// Mark inside nodes, skipping blocks proven to be uniform by the distance bound. Where
    /// something thin runs between the nodes, the closest ones move into it. Returns places
    /// in what is too thin even for that.
    fn classify(&mut self) -> Vec<Vec3> {
        let mut inside = vec![false; self.dims[0] * self.dims[1] * self.dims[2]];
        let depth = 8;
        let slab = self.dims[0] * self.dims[1] * depth;
        let slabs: Vec<_> = inside.chunks_mut(slab).map(Mutex::new).collect();
        let slabs: Vec<_> = slabs.iter().enumerate().collect();
        let grid = &*self;
        let whole = Local::whole(grid.shape);
        let margin = self.cell * MOVE * 3f64.sqrt();
        let close = parallel_map(&slabs, |(i, chunk)| {
            let mut close = Vec::new();
            let mut chunk = chunk.lock().expect("each slab is used once");
            let z0 = i * depth;
            let layers = chunk.len() / (grid.dims[0] * grid.dims[1]);
            for y in (0..grid.dims[1]).step_by(depth) {
                for x in (0..grid.dims[0]).step_by(depth) {
                    let high = [
                        (x + depth).min(grid.dims[0]),
                        (y + depth).min(grid.dims[1]),
                        z0 + layers,
                    ];
                    grid.visit(
                        &whole,
                        margin,
                        [x, y, z0],
                        high,
                        &mut |low, high, inside| {
                            if !inside {
                                close.push(low);
                                return false;
                            }
                            for z in low[2]..high[2] {
                                for y in low[1]..high[1] {
                                    let row = grid.dims[0] * (y + grid.dims[1] * (z - z0));
                                    chunk[row + low[0]..row + high[0]].fill(true);
                                }
                            }
                            false
                        },
                    );
                }
            }
            close
        });
        self.inside = inside;
        let close: Vec<_> = close.into_iter().flatten().collect();
        let nearby = self.near(&close, |n| *n, |shape, n| self.nearby(shape, *n));
        let (mut thin, mut lost) = (Vec::new(), Vec::new());
        for (n, nearby) in close.into_iter().zip(nearby) {
            match nearby {
                Nearby::Nothing => {}
                Nearby::Thin(flat, place) => thin.push((n, flat, place)),
                Nearby::TooThin(place) => lost.push(place),
            }
        }
        let slim: Vec<_> = thin.iter().map(|(n, ..)| *n).collect();
        for (n, _, place) in self.needed(thin) {
            let index = self.index(n);
            self.moved.insert(index, place);
            self.inside[index] = true;
        }
        self.bridge(&slim);
        lost
    }

    /// Join inside nodes that are only next to each other across a corner, where something
    /// thin goes through that corner. Cells would keep them apart. `slim` are the nodes that
    /// were outside and close to something thin, whether they moved or not.
    fn bridge(&mut self, slim: &[[usize; 3]]) {
        let mut known = HashSet::new();
        let mut open = Vec::new();
        for n in slim {
            for step in around().chain([[0; 3]]) {
                let next = self.step(*n, step);
                if let Some(m) = next.filter(|m| self.inside[self.index(*m)]) {
                    if known.insert(self.index(m)) {
                        open.push(m);
                    }
                }
            }
        }
        while let Some(n) = open.pop() {
            for step in around() {
                let Some(m) = self.step(n, step).filter(|m| self.inside[self.index(*m)]) else {
                    continue;
                };
                let axes = (0..3).filter(|axis| step[*axis] != 0);
                let between: Vec<[usize; 3]> = axes
                    .map(|axis| {
                        let mut corner = n;
                        corner[axis] = m[axis];
                        corner
                    })
                    .collect();
                if between.len() < 2 || between.iter().any(|n| self.inside[self.index(*n)]) {
                    continue;
                }
                let middle = (self.point(n) + self.point(m)) * 0.5;
                let slack = Vec3::splat(self.cell * 0.1);
                let whole = Local::whole(self.shape);
                let middle = self.enter(&whole, middle, middle - slack, middle + slack);
                let Some(middle) = middle else {
                    continue;
                };
                let off = |n: &[usize; 3]| self.regular(*n).distance(middle);
                let nearest = between.into_iter().min_by(|a, b| off(a).total_cmp(&off(b)));
                if let Some(corner) = nearest {
                    let index = self.index(corner);
                    self.moved.insert(index, middle);
                    self.inside[index] = true;
                    open.extend([n, corner]);
                    break;
                }
            }
        }
    }

    fn step(&self, n: [usize; 3], step: [isize; 3]) -> Option<[usize; 3]> {
        let mut to = n;
        for axis in 0..3 {
            to[axis] = n[axis].checked_add_signed(step[axis])?;
            if to[axis] >= self.dims[axis] {
                return None;
            }
        }
        Some(to)
    }

    /// Choose the nodes that have to move so that nothing thin is missing. Regular nodes
    /// make better sharp edges, and vertices reach the last bit of those by themselves.
    fn needed(&self, thin: Vec<Thin>) -> Vec<Thin> {
        if thin.is_empty() {
            return thin;
        }
        let beside = |n, step: [isize; 3]| self.step(n, step).map(|n| self.index(n));
        let steps: Vec<_> = around().collect();
        let inside = |n, step: &[isize; 3]| beside(n, *step).is_some_and(|i| self.inside[i]);
        // Those that are more than a cell away from everything that is there, the ones next
        // to them, and those in gaps.
        let far: HashSet<usize> = (thin.iter())
            .filter(|(n, ..)| !steps.iter().any(|step| inside(*n, step)))
            .map(|(n, ..)| self.index(*n))
            .collect();
        let mut kept = thin;
        kept.retain(|(n, flat, _)| {
            let near = |step: &[isize; 3]| beside(*n, *step).is_some_and(|i| far.contains(&i));
            *flat
                || far.contains(&self.index(*n))
                || steps.iter().any(near)
                || steps
                    .iter()
                    .any(|step| inside(*n, step) && inside(*n, &step.map(|s| -s)))
        });
        // Crumbs that nothing joins to the rest would only be in the way.
        let places: HashMap<usize, usize> = (kept.iter().enumerate())
            .map(|(i, (n, ..))| (self.index(*n), i))
            .collect();
        let mut crumb = vec![false; kept.len()];
        let mut seen = vec![false; kept.len()];
        for start in 0..kept.len() {
            if std::mem::replace(&mut seen[start], true) {
                continue;
            }
            let mut group = vec![start];
            let (mut joined, mut touches) = (false, false);
            let mut next = 0;
            while next < group.len() {
                let n = kept[group[next]].0;
                next += 1;
                for step in &steps {
                    let direct = step.iter().map(|s| s.abs()).sum::<isize>() == 1;
                    let Some(index) = beside(n, *step) else {
                        continue;
                    };
                    joined |= direct && self.inside[index];
                    touches |= self.inside[index];
                    match places.get(&index) {
                        Some(i) if direct => {
                            if !std::mem::replace(&mut seen[*i], true) {
                                group.push(*i);
                            }
                        }
                        Some(i) => touches |= !group.contains(i) && group.len() < 9,
                        None => {}
                    }
                }
            }
            if touches && !joined && group.len() <= 3 {
                group.iter().for_each(|i| crumb[*i] = true);
            }
        }
        let mut crumb = crumb.into_iter();
        kept.retain(|_| !crumb.next().unwrap_or(false));
        kept
    }

    /// A place just inside the shape, in a box around an outside one.
    fn enter(&self, shape: &Local<'_>, from: Vec3, low: Vec3, high: Vec3) -> Option<Vec3> {
        let mut p = from;
        let mut distance = shape.distance(p);
        for _ in 0..12 {
            if distance < 0.0 {
                return Some(p);
            }
            let into = -shape.normal(p, self.cell * 1e-4);
            p = (p + into * (distance + self.cell * THINNEST * 0.25)).clamp(low, high);
            distance = shape.distance(p);
        }
        (distance < 0.0).then_some(p)
    }

    /// Look for something thinner than a cell around an outside node.
    fn nearby(&self, shape: &Local<'_>, n: [usize; 3]) -> Nearby {
        let node = self.regular(n);
        let reach = Vec3::splat(self.cell * MOVE);
        let into = |p: Vec3| -shape.normal(p, self.cell * 1e-4);
        let distance = shape.distance(node);
        // Most surfaces have a lot below them. The nodes around tell roughly where that is.
        let deep = |p: Vec3| shape.distance(p) < self.cell * WIDEST * -0.49;
        let below = around().filter(|step| {
            let beside = self.step(n, *step).map(|n| self.index(n));
            beside.is_some_and(|i| self.inside[i])
        });
        let below = below.map(|step| Vec3::from_array(step.map(|s| s as f64)));
        let below = below.sum::<Vec3>().unit_or(Vec3::ZERO);
        if deep(node + below * (distance + self.cell * (WIDEST * 0.5 + 0.2))) {
            return Nearby::Nothing;
        }
        let deep_down = into(node) * (distance + self.cell * WIDEST * 0.5);
        if deep(node + deep_down) {
            return Nearby::Nothing;
        }
        let Some(entry) = self.enter(shape, node, node - reach, node + reach) else {
            return Nearby::Nothing;
        };
        let into = into(entry);
        let outside = |t: f64| shape.distance(entry + into * (self.cell * t)) >= 0.0;
        let steps = (1..).map(|i| f64::from(i) * 0.05);
        let mut steps = steps.take_while(|t| *t <= WIDEST);
        let Some(mut high) = steps.find(|t| outside(*t)) else {
            return Nearby::Nothing;
        };
        let mut low = high - 0.05;
        for _ in 0..10 {
            let middle = (low + high) * 0.5;
            if outside(middle) {
                high = middle;
            } else {
                low = middle;
            }
        }
        if low < THINNEST {
            return Nearby::TooThin(entry);
        }
        let middle = entry + into * (self.cell * low * 0.5);
        let middle = middle.clamp(node - reach, node + reach);
        let deeper = shape.distance(middle) < shape.distance(entry);
        let exit = shape.normal(entry + into * (self.cell * low), self.cell * 1e-4);
        Nearby::Thin(
            exit.dot(into) > PARALLEL,
            if deeper { middle } else { entry },
        )
    }

    /// Call `found` with every block of inside nodes, and with outside nodes no farther than
    /// `margin` from the shape one by one, until it returns true.
    fn visit(
        &self,
        shape: &Local<'_>,
        margin: f64,
        low: [usize; 3],
        high: [usize; 3],
        found: &mut dyn FnMut([usize; 3], [usize; 3], bool) -> bool,
    ) -> bool {
        let last = [high[0] - 1, high[1] - 1, high[2] - 1];
        let (a, b) = (self.point(low), self.point(last));
        let center = (a + b) * 0.5;
        let extent = [high[0] - low[0], high[1] - low[1], high[2] - low[2]];
        let radius = (b - a).size() * 0.5 * (1.0 + 1e-9);
        let single = extent == [1, 1, 1];
        let (local, (least, most)) = if single {
            (None, (0.0, 0.0))
        } else {
            let (local, range) = shape.within(center, radius);
            (Some(local), range)
        };
        if single {
            let distance = shape.distance(center);
            return distance < margin.max(f64::MIN_POSITIVE) && found(low, high, distance < 0.0);
        }
        if least > radius + margin || most < -radius {
            return most < -radius && found(low, high, true);
        }
        let local = local.as_ref().unwrap_or(shape);
        let ranges = |axis: usize| {
            let mid = low[axis] + extent[axis].div_ceil(2);
            [(low[axis], mid), (mid, high[axis])]
        };
        for (z, z1) in ranges(2) {
            for (y, y1) in ranges(1) {
                for (x, x1) in ranges(0) {
                    if x < x1
                        && y < y1
                        && z < z1
                        && self.visit(local, margin, [x, y, z], [x1, y1, z1], found)
                    {
                        return true;
                    }
                }
            }
        }
        false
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
    fn crossing(&self, shape: &Local<'_>, n: [usize; 3], axis: usize) -> Crossing {
        let mut end = n;
        end[axis] += 1;
        let (mut a, mut b) = (self.point(n), self.point(end));
        if !self.inside[self.index(n)] {
            std::mem::swap(&mut a, &mut b);
        }
        // The field is close to linear here, so interpolating beats bisection. A root
        // only counts once the sign flips right around it: seams inside a union also
        // reach zero without being surface.
        let (mut da, mut db) = (shape.distance(a), shape.distance(b));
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
            let d = shape.distance(mid);
            if d < 0.0 {
                (a, da) = (mid, d);
            } else {
                (b, db) = (mid, d);
            }
        }
        let point = (a + b) * 0.5;
        Crossing {
            point,
            normal: shape.side(point, self.cell * 1e-4),
        }
    }

    /// Do something for every item, with the shape reduced to its surroundings.
    fn near<T: Sync, R: Send + Clone>(
        &self,
        items: &[T],
        cell: impl Fn(&T) -> [usize; 3] + Sync,
        run: impl Fn(&Local<'_>, &T) -> R + Sync,
    ) -> Vec<R> {
        let mut blocks: HashMap<[usize; 3], Vec<usize>> = HashMap::new();
        for (index, item) in items.iter().enumerate() {
            let block = cell(item).map(|n| n / BLOCK);
            blocks.entry(block).or_default().push(index);
        }
        let blocks: Vec<_> = blocks.into_iter().collect();
        let whole = Local::whole(self.shape);
        // Vertices may lie up to a cell outside of theirs.
        let beyond = if self.moved.is_empty() {
            1.1
        } else {
            1.1 + MOVE
        };
        let radius = (BLOCK as f64 * 0.5 + beyond) * 3f64.sqrt() * self.cell;
        let close = (0.5 + beyond) * 3f64.sqrt() * self.cell;
        let done = parallel_map(&blocks, |(block, indices)| {
            let center = self.regular(block.map(|n| n * BLOCK)) + self.cell * BLOCK as f64 * 0.5;
            let local = whole.within(center, radius).0;
            let results = indices.iter().map(|index| {
                let item = &items[*index];
                let middle = self.regular(cell(item)) + self.cell * 0.5;
                run(&local.closer(middle, close), item)
            });
            results.collect::<Vec<_>>()
        });
        let mut results: Vec<Option<R>> = vec![None; items.len()];
        for ((_, indices), done) in blocks.iter().zip(done) {
            for (index, result) in indices.iter().zip(done) {
                results[*index] = Some(result);
            }
        }
        let results = results.into_iter();
        results
            .map(|r| r.expect("every item is in a block"))
            .collect()
    }

    fn contour(&self) -> Indexed {
        let [nx, ny, nz] = self.dims;
        let table: Vec<_> = (0..=255u8).map(sheets).collect();

        // Surface edges in scan order, which fixes the output order.
        let layers: Vec<usize> = (0..nz).collect();
        let edges = parallel_map(&layers, |z| {
            let mut edges = Vec::new();
            for y in 0..ny {
                for x in 0..nx {
                    let n = [x, y, *z];
                    let index = self.index(n);
                    let here = self.inside[index];
                    for (axis, step) in [1, nx, nx * ny].into_iter().enumerate() {
                        if n[axis] + 1 < self.dims[axis] && self.inside[index + step] != here {
                            edges.push((n, axis));
                        }
                    }
                }
            }
            edges
        })
        .concat();
        let lookup = Sorted::new(nx, edges.iter().map(|(n, axis)| (self.index(*n), *axis)));

        let crossings = self.near(
            &edges,
            |(n, _)| *n,
            |shape, (n, axis)| self.crossing(shape, *n, *axis),
        );

        // Cells touching the surface, each with a run of vertices.
        let corners: [usize; 8] =
            std::array::from_fn(|c| (c & 1) + nx * ((c >> 1 & 1) + ny * (c >> 2 & 1)));
        let cells = parallel_map(&layers[..nz - 1], |z| {
            let mut cells = Vec::new();
            for y in 0..ny - 1 {
                for x in 0..nx - 1 {
                    let index = self.index([x, y, *z]);
                    let bit = |c: usize| u8::from(self.inside[index + corners[c]]) << c;
                    let config = (0..8).fold(0u8, |bits, c| bits | bit(c));
                    if config != 0 && config != 255 {
                        cells.push(([x, y, *z], config));
                    }
                }
            }
            cells
        })
        .concat();
        let mut vertex_count = 0u32;
        let info = cells.iter().map(|(_, config)| {
            let first = vertex_count;
            vertex_count += u32::from(table[*config as usize].1);
            (*config, first)
        });
        let info = info.collect();
        let places = Sorted::new(nx, cells.iter().map(|(cell, _)| (self.index(*cell), 0)));
        let cell_info = Cells { places, info };

        let mut placed = self.near(
            &cells,
            |(cell, _)| *cell,
            |shape, (cell, config)| {
                let (labels, count) = &table[*config as usize];
                (0..*count)
                    .map(|sheet| {
                        let samples: Vec<Crossing> = (0..12)
                            .filter(|e| labels[*e] == sheet)
                            .map(|e| {
                                let (corner, axis) = EDGES[e];
                                let n = offset(*cell, corner);
                                crossings[lookup.find(self.index(n), axis)]
                            })
                            .collect();
                        self.place_vertex(shape, *cell, &samples)
                    })
                    .collect::<Vec<_>>()
            },
        );

        // Only one vertex can be the tip of a needle, or it would touch itself there.
        let mut tips: HashMap<usize, Vec<Vec3>> = HashMap::new();
        for ((cell, _), vertices) in cells.iter().zip(&mut placed) {
            for (vertex, other) in vertices {
                let Some(other) = other else {
                    continue;
                };
                let near = around().chain([[0; 3]]);
                let near = near.filter_map(|step| tips.get(&self.index(self.step(*cell, step)?)));
                let mut near = near.flatten();
                if near.any(|tip| tip.distance(*vertex) < self.cell * 0.1) {
                    *vertex = *other;
                } else {
                    let tips = tips.entry(self.index(*cell)).or_default();
                    tips.push(*vertex);
                }
            }
        }
        let homes = cells.iter().zip(&placed);
        let beyond = homes.flat_map(|((cell, _), vertices)| {
            let (low, high) = self.room(*cell);
            let is_beyond = move |vertex: Vec3| vertex != vertex.clamp(low, high);
            vertices.iter().map(move |(vertex, _)| is_beyond(*vertex))
        });
        let beyond: Vec<bool> = beyond.collect();
        let placed = placed.into_iter().flatten().map(|(vertex, _)| vertex);
        let mut mesh = Indexed {
            positions: placed.collect(),
            triangles: Vec::with_capacity(edges.len() * 2),
            labels: Vec::new(),
        };

        let mut rings = Vec::with_capacity(edges.len());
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
                let (config, first) = cell_info.at(self.index(cell));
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
                        let twin = crossings[lookup.find(self.index(start), other)];
                        let own = crossings[lookup.find(self.index(n), axis)];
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
            rings.push((ring, crossings[lookup.find(self.index(n), axis)].normal));
        }

        untangle(&mut mesh.positions, &rings, &beyond);

        for (ring, normal) in &rings {
            fan(&mut mesh, ring, *normal);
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
        cell_info: &Cells,
    ) -> bool {
        let (u, w) = ((across + 1) % 3, (across + 2) % 3);
        let same = |cell: [usize; 3], side: usize| {
            let (config, _) = cell_info.at(self.index(cell));
            let labels = &table[config as usize].0;
            let base = side << across;
            let face = [(base, u), (base | 1 << w, u), (base, w), (base | 1 << u, w)]
                .map(|key| labels[EDGES.iter().position(|e| *e == key).expect("face edge")]);
            face[0] != NO_SHEET && face.iter().all(|l| *l == face[0])
        };
        same(low, 1) && same(high, 0)
    }

    /// Returns the vertex and, for one at the tip of a needle, where it could be instead.
    fn place_vertex(
        &self,
        shape: &Local<'_>,
        cell: [usize; 3],
        samples: &[Crossing],
    ) -> (Vec3, Option<Vec3>) {
        let count = samples.len() as f64;
        let mean = samples.iter().map(|s| s.point).sum::<Vec3>() / count;
        let solve = |least: f64| meet(samples, mean, least);
        // The sides of a needle are nearly parallel, and still meet somewhere.
        let mut needle = None;
        let mut pairs = samples
            .iter()
            .flat_map(|a| samples.iter().map(move |b| (a, b)));
        if pairs.any(|(a, b)| a.normal.dot(b.normal) < -PARALLEL * 0.5) {
            let tip = solve(NEEDLE);
            needle = self.tip_beyond(shape, cell, tip).then_some(tip);
        }
        // Directions with little normal variation are flat; stay centered there.
        let vertex = self.keep_in(shape, cell, samples, solve(0.05));
        match needle {
            Some(tip) => (tip, Some(vertex)),
            None => {
                let vertex = self.settle(shape, cell, vertex);
                (self.sharpen(shape, cell, samples, vertex), None)
            }
        }
    }

    /// Put a vertex that is off the surface onto it. In a rounding as small as a cell, it is
    /// where the sides would meet without the rounding.
    fn settle(&self, shape: &Local<'_>, cell: [usize; 3], vertex: Vec3) -> Vec3 {
        let off = shape.distance(vertex).abs();
        // Tips of curved edges are only estimated, but better than a place beside them.
        if off <= self.cell * TIP {
            return vertex;
        }
        let (low, high) = self.room(cell);
        let mut best = vertex;
        for _ in 0..4 {
            let step = shape.normal(best, self.cell * 1e-3) * shape.distance(best);
            best = (best - step).clamp(low, high);
        }
        if shape.distance(best).abs() < off * 0.1 {
            best
        } else {
            vertex
        }
    }

    /// Move a vertex on a sharp edge or corner to where the surfaces really meet. Between the
    /// crossings, which can be a cell away, they may be curved.
    fn sharpen(
        &self,
        shape: &Local<'_>,
        cell: [usize; 3],
        samples: &[Crossing],
        vertex: Vec3,
    ) -> Vec3 {
        if !has_edge(samples) {
            return vertex;
        }
        let (low, high) = self.room(cell);
        let mut best = vertex;
        for near in [0.3, 0.1, 0.03] {
            let next = self.closer(shape, samples, best, near);
            // One that was beyond its cell may stay there.
            let (low, high) = (low.min(vertex), high.max(vertex));
            if !next.is_finite() || next.distance(vertex) > self.cell * 0.25 {
                return vertex;
            }
            best = if self.tip_beyond(shape, cell, next) {
                next
            } else {
                next.clamp(low, high)
            };
        }
        if shape.distance(best).abs() <= shape.distance(vertex).abs().max(self.cell * 1e-3) {
            best
        } else {
            vertex
        }
    }

    /// Where the surfaces at the crossings meet, judged by how they are closer to `best`, at a
    /// share of the way to the crossings.
    fn closer(&self, shape: &Local<'_>, samples: &[Crossing], best: Vec3, near: f64) -> Vec3 {
        let planes = samples.iter().map(|sample| {
            let from = best + (sample.point - best) * near;
            let normal = shape.normal(from, self.cell * 1e-4);
            // Right next to the edge, it is that of the edge.
            if normal.dot(sample.normal) < SAME {
                return *sample;
            }
            Crossing {
                point: from - normal * shape.distance(from),
                normal,
            }
        });
        meet(&planes.collect::<Vec<_>>(), best, 0.05)
    }

    /// Pull a vertex back into its cell, along the surface.
    fn keep_in(
        &self,
        shape: &Local<'_>,
        cell: [usize; 3],
        samples: &[Crossing],
        vertex: Vec3,
    ) -> Vec3 {
        // The inset keeps vertices of neighboring cells distinct.
        let (low, high) = self.room(cell);
        let inset = Vec3::splat(self.cell * 1e-3);
        let (low, high) = (low + inset, high - inset);
        let clamped = vertex.clamp(low, high);
        if clamped == vertex {
            return vertex;
        }
        // Where surfaces are curved, their tip is not quite where the crossings point.
        let mut tip = vertex;
        for near in [0.5, 0.3, 0.1] {
            if self.tip_beyond(shape, cell, tip) {
                return tip;
            }
            tip = self.closer(shape, samples, tip, near);
        }
        if self.tip_beyond(shape, cell, tip) {
            return tip;
        }
        let mut best = clamped;
        for _ in 0..3 {
            let step = shape.normal(best, self.cell * 1e-4) * shape.distance(best);
            best = (best - step).clamp(low, high);
        }
        best
    }
}

impl Grid<'_> {
    /// Box around a cell.
    fn room(&self, cell: [usize; 3]) -> (Vec3, Vec3) {
        let low = self.regular(cell);
        let high = low + Vec3::splat(self.cell);
        if self.moved.is_empty() {
            return (low, high);
        }
        let corners = (0..8).map(|corner| self.point(offset(cell, corner)));
        corners.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(low, high), p| {
            (low.min(p), high.max(p))
        })
    }

    /// Whether a vertex outside its cell is the tip of an edge or corner of the shape that
    /// pokes out between the nodes, where pulling it back would cut it off.
    fn tip_beyond(&self, shape: &Local<'_>, cell: [usize; 3], vertex: Vec3) -> bool {
        let (low, high) = self.room(cell);
        let beyond = (vertex - vertex.clamp(low, high)).abs();
        beyond.max_element() < self.cell * REACH && shape.distance(vertex).abs() < self.cell * TIP
    }
}

/// Steps to the 26 nodes around one.
fn around() -> impl Iterator<Item = [isize; 3]> {
    let steps = (0..27).map(|i| [i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1]);
    steps.filter(|step| *step != [0; 3])
}

fn offset(cell: [usize; 3], corner: usize) -> [usize; 3] {
    [
        cell[0] + (corner & 1),
        cell[1] + (corner >> 1 & 1),
        cell[2] + (corner >> 2 & 1),
    ]
}

/// Size of a triangle, below 0 if it lies on its face, folded back over the one beside it.
/// It is part of a surface with a `normal`.
fn area(corners: [Vec3; 3], normal: Vec3) -> f64 {
    let across = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
    let size = across.size();
    if across.dot(normal) < size * FOLDED {
        -size
    } else {
        size
    }
}

/// Along a sharp edge, vertices that are far outside their cells can be in the wrong order.
/// Swap those where that leaves less folded over.
fn untangle(positions: &mut [Vec3], rings: &[(Vec<u32>, Vec3)], beyond: &[bool]) {
    let is_beyond = |v: u32| beyond.get(v as usize).copied().unwrap_or(false);
    let mut around: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, (ring, _)) in rings.iter().enumerate() {
        for v in ring.iter().filter(|v| is_beyond(**v)) {
            around.entry(*v).or_default().push(i);
        }
    }
    let folded = |positions: &[Vec3], i: usize| {
        let (ring, normal) = &rings[i];
        if ring.len() != 4 {
            return 0.0;
        }
        let part = |corners: [usize; 3]| {
            let corners = corners.map(|k| positions[ring[k] as usize]);
            (-area(corners, *normal)).max(0.0)
        };
        let one = part([0, 1, 2]) + part([0, 2, 3]);
        one.min(part([1, 2, 3]) + part([1, 3, 0]))
    };
    let mut open: Vec<usize> = around.values().flatten().copied().collect();
    open.sort_unstable();
    open.dedup();
    for _ in 0..4 {
        let mut changed = Vec::new();
        for i in open {
            if folded(positions, i) == 0.0 {
                continue;
            }
            let ring = &rings[i].0;
            for k in 0..4 {
                let (a, b) = (ring[k], ring[(k + 1) % 4]);
                let (Some(near), Some(others)) = (around.get(&a), around.get(&b)) else {
                    continue;
                };
                let mut near: Vec<usize> = near.iter().chain(others).copied().collect();
                near.sort_unstable();
                near.dedup();
                let all = |positions: &[Vec3]| -> f64 {
                    near.iter().map(|i| folded(positions, *i)).sum()
                };
                let before = all(positions);
                positions.swap(a as usize, b as usize);
                if all(positions) < before * 0.99 {
                    changed.extend(near);
                } else {
                    positions.swap(a as usize, b as usize);
                }
            }
        }
        changed.sort_unstable();
        changed.dedup();
        open = changed;
    }
}

/// Fill a ring with triangles. It is part of a surface with a `normal`.
fn fan(mesh: &mut Indexed, ring: &[u32], normal: Vec3) {
    let p = |i: usize| mesh.positions[ring[i] as usize];
    if ring.len() == 4 {
        let area = |a: usize, b: usize, c: usize| area([p(a), p(b), p(c)], normal);
        let (one, other) = (
            area(0, 1, 2).abs().min(area(0, 2, 3).abs()),
            area(1, 2, 3).abs().min(area(1, 3, 0).abs()),
        );
        let is_folded = |least: f64| least < 0.0;
        let (one_folds, other_folds) = (
            is_folded(area(0, 1, 2).min(area(0, 2, 3))),
            is_folded(area(1, 2, 3).min(area(1, 3, 0))),
        );
        // Take the diagonal without folds, or else that whose worse triangle is better.
        if other_folds && !one_folds || one_folds == other_folds && one >= other {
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

/// Whether there are surfaces that meet at a sharp edge.
fn has_edge(samples: &[Crossing]) -> bool {
    let mut pairs = samples
        .iter()
        .flat_map(|a| samples.iter().map(move |b| (a, b)));
    pairs.any(|(a, b)| a.normal.dot(b.normal) < SHARP)
}

/// The point closest to the planes at all crossings. In directions in which they say little,
/// it is where `middle` is.
pub(crate) fn meet(samples: &[Crossing], middle: Vec3, least: f64) -> Vec3 {
    let mut matrix = [[0.0; 3]; 3];
    let mut target = Vec3::ZERO;
    for sample in samples {
        let n = sample.normal;
        for (i, row) in matrix.iter_mut().enumerate() {
            for (j, value) in row.iter_mut().enumerate() {
                *value += n[i] * n[j];
            }
        }
        target += n * n.dot(sample.point - middle);
    }
    let (values, vectors) = eigen(matrix);
    let mut order = values;
    order.sort_by(|a, b| b.total_cmp(a));
    let [largest, second, _] = order;
    // The sides of a thin wedge face almost opposite ways, and still say where its edge is.
    let is_wedge = has_edge(samples);
    let mut vertex = middle;
    for (value, vector) in values.iter().zip(vectors) {
        let least = if is_wedge && *value == second {
            least.min(WEDGE)
        } else {
            least
        };
        if *value > largest * least {
            vertex += vector * (vector.dot(target) / value);
        }
    }
    vertex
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
