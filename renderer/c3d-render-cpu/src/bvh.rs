//! Ray casting against triangles, four boxes or four triangles at a time.

use c3d_core::math::{Vec3, Vec4};

const LEAF: u32 = 1 << 31;
const EMPTY: u32 = u32::MAX;
const WIDTH: usize = 4;
const BINS: usize = 16;

/// Three coordinates for each of four things.
type Wide3 = [Vec4; 3];

struct Node {
    low: Wide3,
    high: Wide3,
    /// Node index, packet index with [`LEAF`] set, or [`EMPTY`].
    children: [u32; WIDTH],
}

struct Packet {
    corner: Wide3,
    edge1: Wide3,
    edge2: Wide3,
    ids: [u32; WIDTH],
}

/// Bounding volume hierarchy.
pub(crate) struct Bvh {
    nodes: Vec<Node>,
    packets: Vec<Packet>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Ray {
    pub origin: Vec3,
    pub direction: Vec3,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Hit {
    pub distance: f32,
    /// Index of the triangle.
    pub id: u32,
    /// Weights of the triangle's second and third corner.
    pub u: f32,
    pub v: f32,
}

#[derive(Clone, Copy)]
struct Bounds {
    low: Vec3,
    high: Vec3,
}

impl Bounds {
    const NONE: Self = Self {
        low: Vec3::INFINITY,
        high: Vec3::NEG_INFINITY,
    };

    fn join(self, other: Self) -> Self {
        Self {
            low: self.low.min(other.low),
            high: self.high.max(other.high),
        }
    }

    fn half_area(self) -> f32 {
        let size = (self.high - self.low).max(Vec3::ZERO);
        size.x * size.y + size.y * size.z + size.z * size.x
    }
}

struct Builder<'a> {
    triangles: &'a [[Vec3; 3]],
    bounds: Vec<Bounds>,
    order: Vec<u32>,
    nodes: Vec<Node>,
    packets: Vec<Packet>,
}

impl Bvh {
    pub(crate) fn new(triangles: &[[Vec3; 3]]) -> Self {
        let mut builder = Builder {
            triangles,
            bounds: triangles
                .iter()
                .map(|[a, b, c]| Bounds {
                    low: a.min(*b).min(*c),
                    high: a.max(*b).max(*c),
                })
                .collect(),
            order: (0..triangles.len() as u32).collect(),
            nodes: Vec::new(),
            packets: Vec::new(),
        };
        if !triangles.is_empty() {
            builder.node(0, triangles.len());
        }
        Self {
            nodes: builder.nodes,
            packets: builder.packets,
        }
    }

    /// Closest triangle nearer than `limit`.
    pub(crate) fn closest(&self, ray: Ray, limit: f32) -> Option<Hit> {
        let mut best = None;
        self.walk(ray, limit, |packet, limit| {
            if let Some(hit) = packet.closest(ray, *limit) {
                *limit = hit.distance;
                best = Some(hit);
            }
            false
        });
        best
    }

    /// Whether anything is in the way before `limit`.
    pub(crate) fn blocked(&self, ray: Ray, limit: f32) -> bool {
        let mut blocked = false;
        self.walk(ray, limit, |packet, limit| {
            blocked = packet.closest(ray, *limit).is_some();
            blocked
        });
        blocked
    }

    /// Visit packets the ray may hit, nearest first, until `visit` returns true.
    #[inline]
    fn walk(&self, ray: Ray, mut limit: f32, mut visit: impl FnMut(&Packet, &mut f32) -> bool) {
        if self.nodes.is_empty() {
            return;
        }
        // Zero would make 0 * infinity on faces that contain the origin.
        let safe = |v: f32| {
            if v.abs() < 1e-20 {
                1e-20f32.copysign(v)
            } else {
                v
            }
        };
        let d = ray.direction;
        let inverse = [safe(d.x), safe(d.y), safe(d.z)].map(|v| Vec4::splat(1.0 / v));
        let origin = ray.origin.to_array().map(Vec4::splat);
        // Deep enough for any tree: each level adds at most three entries.
        let mut stack = [(0u32, 0.0f32); 192];
        let mut count = 1;
        while count > 0 {
            count -= 1;
            let (index, entry) = stack[count];
            if entry > limit {
                continue;
            }
            if index & LEAF != 0 {
                if visit(&self.packets[(index & !LEAF) as usize], &mut limit) {
                    return;
                }
                continue;
            }
            let node = &self.nodes[index as usize];
            let mut near = Vec4::ZERO;
            let mut far = Vec4::splat(limit);
            for axis in 0..3 {
                let a = (node.low[axis] - origin[axis]) * inverse[axis];
                let b = (node.high[axis] - origin[axis]) * inverse[axis];
                near = near.max(a.min(b));
                far = far.min(a.max(b));
            }
            let mut mask = near.cmple(far * 1.000_001).bitmask();
            let near = near.to_array();
            let first = count;
            while mask != 0 {
                let i = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                if node.children[i] == EMPTY {
                    continue;
                }
                // Keep the nearest child on top.
                let mut slot = count;
                while slot > first && stack[slot - 1].1 < near[i] {
                    stack[slot] = stack[slot - 1];
                    slot -= 1;
                }
                stack[slot] = (node.children[i], near[i]);
                count += 1;
            }
        }
    }
}

fn cross(a: Wide3, b: Wide3) -> Wide3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: Wide3, b: Wide3) -> Vec4 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

impl Packet {
    fn new(triangles: &[[Vec3; 3]], members: &[u32]) -> Self {
        let mut packet = Self {
            corner: [Vec4::ZERO; 3],
            // Without area, unused places are never hit.
            edge1: [Vec4::ZERO; 3],
            edge2: [Vec4::ZERO; 3],
            ids: [0; WIDTH],
        };
        for (i, id) in members.iter().enumerate() {
            let [a, b, c] = triangles[*id as usize];
            for axis in 0..3 {
                packet.corner[axis][i] = a[axis];
                packet.edge1[axis][i] = b[axis] - a[axis];
                packet.edge2[axis][i] = c[axis] - a[axis];
            }
            packet.ids[i] = *id;
        }
        packet
    }

    /// Möller-Trumbore for four triangles.
    #[inline]
    fn closest(&self, ray: Ray, limit: f32) -> Option<Hit> {
        let direction = ray.direction.to_array().map(Vec4::splat);
        let origin = ray.origin.to_array().map(Vec4::splat);
        let p = cross(direction, self.edge2);
        let scale = dot(self.edge1, p).recip();
        let offset = [0, 1, 2].map(|i| origin[i] - self.corner[i]);
        let u = dot(offset, p) * scale;
        let q = cross(offset, self.edge1);
        let v = dot(direction, q) * scale;
        let t = dot(self.edge2, q) * scale;
        // Comparisons with NaN and infinity, from triangles seen edge-on, are false.
        let inside = u.cmpge(Vec4::ZERO)
            & v.cmpge(Vec4::ZERO)
            & (u + v).cmple(Vec4::ONE)
            & t.cmpgt(Vec4::ZERO)
            & t.cmplt(Vec4::splat(limit));
        let mut mask = inside.bitmask();
        let mut best: Option<Hit> = None;
        while mask != 0 {
            let i = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if best.is_none_or(|best| t[i] < best.distance) {
                best = Some(Hit {
                    distance: t[i],
                    id: self.ids[i],
                    u: u[i],
                    v: v[i],
                });
            }
        }
        best
    }
}

impl Builder<'_> {
    /// Build a node over part of `order` and return its index.
    fn node(&mut self, start: usize, end: usize) -> u32 {
        let index = self.nodes.len();
        self.nodes.push(Node {
            low: [Vec4::INFINITY; 3],
            high: [Vec4::NEG_INFINITY; 3],
            children: [EMPTY; WIDTH],
        });
        let mut parts = vec![(start, end, self.bounds_of(start, end))];
        while parts.len() < WIDTH {
            let largest = (0..parts.len())
                .filter(|i| parts[*i].1 - parts[*i].0 > WIDTH)
                .max_by(|a, b| parts[*a].2.half_area().total_cmp(&parts[*b].2.half_area()));
            let Some(i) = largest else {
                break;
            };
            let (start, end, _) = parts.swap_remove(i);
            let middle = self.split(start, end);
            parts.push((start, middle, self.bounds_of(start, middle)));
            parts.push((middle, end, self.bounds_of(middle, end)));
        }
        for (i, (start, end, bounds)) in parts.into_iter().enumerate() {
            let child = if end - start <= WIDTH {
                self.packets
                    .push(Packet::new(self.triangles, &self.order[start..end]));
                LEAF | (self.packets.len() - 1) as u32
            } else {
                self.node(start, end)
            };
            let node = &mut self.nodes[index];
            node.children[i] = child;
            for axis in 0..3 {
                node.low[axis][i] = bounds.low[axis];
                node.high[axis][i] = bounds.high[axis];
            }
        }
        index as u32
    }

    fn bounds_of(&self, start: usize, end: usize) -> Bounds {
        self.order[start..end]
            .iter()
            .fold(Bounds::NONE, |all, id| all.join(self.bounds[*id as usize]))
    }

    /// Reorder a range so that rays have to visit as little as possible, and return
    /// where its second half starts.
    fn split(&mut self, start: usize, end: usize) -> usize {
        let center = |bounds: &Bounds| (bounds.low + bounds.high) * 0.5;
        let (low, high) = self.order[start..end].iter().fold(
            (Vec3::INFINITY, Vec3::NEG_INFINITY),
            |(low, high), id| {
                let c = center(&self.bounds[*id as usize]);
                (low.min(c), high.max(c))
            },
        );
        let size = high - low;
        let mut best = (f32::INFINITY, 0, 0);
        for axis in 0..3 {
            if size[axis] <= 0.0 {
                continue;
            }
            let mut bins = [(Bounds::NONE, 0usize); BINS];
            for id in &self.order[start..end] {
                let bounds = self.bounds[*id as usize];
                let bin = bin_of(center(&bounds)[axis], low[axis], size[axis]);
                bins[bin] = (bins[bin].0.join(bounds), bins[bin].1 + 1);
            }
            let mut right = [0.0; BINS];
            let mut sum = (Bounds::NONE, 0);
            for i in (1..BINS).rev() {
                sum = (sum.0.join(bins[i].0), sum.1 + bins[i].1);
                right[i] = sum.0.half_area() * sum.1 as f32;
            }
            let mut sum = (Bounds::NONE, 0);
            for i in 1..BINS {
                sum = (sum.0.join(bins[i - 1].0), sum.1 + bins[i - 1].1);
                let cost = sum.0.half_area() * sum.1 as f32 + right[i];
                if sum.1 > 0 && sum.1 < end - start && cost < best.0 {
                    best = (cost, axis, i);
                }
            }
        }
        let (cost, axis, bin) = best;
        if !cost.is_finite() {
            // All in one place; any split is as good.
            return (start + end) / 2;
        }
        let bounds = &self.bounds;
        let goes_left =
            |id: &u32| bin_of(center(&bounds[*id as usize])[axis], low[axis], size[axis]) < bin;
        let mut middle = start;
        for i in start..end {
            if goes_left(&self.order[i]) {
                self.order.swap(i, middle);
                middle += 1;
            }
        }
        middle
    }
}

fn bin_of(value: f32, low: f32, size: f32) -> usize {
    (((value - low) / size * BINS as f32) as usize).min(BINS - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Repeatable numbers from 0 to 1.
    fn numbers() -> impl FnMut() -> f32 {
        let mut state = 7u32;
        move || {
            state = state.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
            (state >> 8) as f32 / (1u32 << 24) as f32
        }
    }

    #[test]
    fn finds_the_same_hits_as_trying_every_triangle() {
        let mut next = numbers();
        let mut point =
            |size: f32| Vec3::new(next(), next(), next()) * size - Vec3::splat(size / 2.0);
        let mut triangles: Vec<[Vec3; 3]> = (0..700)
            .map(|_| {
                let at = point(2.0);
                [at, at + point(0.4), at + point(0.4)]
            })
            .collect();
        // Copies in one spot, and one without area.
        triangles.extend([triangles[0]; 20]);
        triangles.push([Vec3::ZERO; 3]);
        let bvh = Bvh::new(&triangles);
        let mut hits = 0;
        for i in 0..2000 {
            let mut direction = point(2.0).normalize();
            if i % 5 == 0 {
                direction = [Vec3::X, Vec3::NEG_Y, Vec3::Z][i % 3];
            }
            let ray = Ray {
                origin: point(3.0),
                direction,
            };
            let expected = triangles
                .iter()
                .filter_map(|t| Packet::new(&[*t], &[0]).closest(ray, f32::INFINITY))
                .map(|hit| hit.distance)
                .fold(f32::INFINITY, f32::min);
            let found = bvh.closest(ray, f32::INFINITY);
            assert_eq!(found.map_or(f32::INFINITY, |hit| hit.distance), expected);
            assert_eq!(bvh.blocked(ray, f32::INFINITY), found.is_some());
            if let Some(hit) = found {
                hits += 1;
                assert!(!bvh.blocked(ray, hit.distance * 0.999));
                let [a, b, c] = triangles[hit.id as usize];
                let on_triangle = a + (b - a) * hit.u + (c - a) * hit.v;
                let on_ray = ray.origin + direction * hit.distance;
                assert!(on_triangle.distance(on_ray) < 1e-3);
            }
        }
        assert!(hits > 300, "{hits}");
    }

    #[test]
    fn empty_scenes_block_nothing() {
        let ray = Ray {
            origin: Vec3::ZERO,
            direction: Vec3::X,
        };
        assert!(!Bvh::new(&[]).blocked(ray, f32::INFINITY));
    }
}
