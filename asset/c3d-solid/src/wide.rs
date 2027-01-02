//! Boxes around groups of triangles, four at a time.
//!
//! Finding the closest triangle spends most of its time on comparing boxes. Four together
//! take about as long as one alone, in single precision, which is made up for.

use std::ops::Range;

use c3d_core::math::Vec4;

use crate::Vec3;

const LANES: usize = 4;
/// Set for children that are triangles.
const LEAF: u32 = 1 << 31;
/// Entries that searches can still have open: three for every level.
const OPEN: usize = 128;
/// Rounding errors, relative to the size of coordinates.
const ERROR: f32 = 4.0 * f32::EPSILON;

#[derive(Debug, Clone)]
pub(crate) struct Wide {
    nodes: Vec<Node>,
    /// Triangles of each leaf.
    leaves: Vec<Range<u32>>,
    /// Largest coordinate.
    size: f32,
}

/// Lowest and highest corners by axis. Lanes without a child have a box nothing is near.
#[derive(Debug, Clone)]
struct Node {
    low: [Vec4; 3],
    high: [Vec4; 3],
    children: [u32; LANES],
}

/// A group of triangles: its box, the two halves it consists of, if any, and its triangles.
type Group = (Vec3, Vec3, Option<[usize; 2]>, Range<usize>);

impl Wide {
    /// Rearrange groups that are split into halves, starting from the one with number 0.
    pub(crate) fn new(group: &impl Fn(usize) -> Group) -> Self {
        let (low, high, ..) = group(0);
        let mut wide = Self {
            nodes: Vec::new(),
            leaves: Vec::new(),
            size: low.abs().max(high.abs()).max_element() as f32,
        };
        wide.add(group, 0);
        wide
    }

    fn add(&mut self, group: &impl Fn(usize) -> Group, whole: usize) -> u32 {
        let index = self.nodes.len();
        self.nodes.push(Node {
            low: [Vec4::INFINITY; 3],
            high: [Vec4::NEG_INFINITY; 3],
            children: [0; LANES],
        });
        let mut members = vec![whole];
        // Split the largest group as long as there is room.
        while members.len() < LANES {
            let count = |i: &usize| {
                let (_, _, halves, triangles) = group(*i);
                halves.map(|halves| (triangles.len(), halves))
            };
            let largest = members.iter().enumerate();
            let largest = largest.filter_map(|(k, i)| count(i).map(|(n, halves)| (n, k, halves)));
            let Some((_, k, [one, two])) = largest.max_by_key(|(n, ..)| *n) else {
                break;
            };
            members[k] = one;
            members.push(two);
        }
        for (lane, member) in members.into_iter().enumerate() {
            let (low, high, halves, triangles) = group(member);
            let child = if halves.is_some() {
                self.add(group, member)
            } else {
                self.leaves
                    .push(triangles.start as u32..triangles.end as u32);
                LEAF | (self.leaves.len() - 1) as u32
            };
            let node = &mut self.nodes[index];
            node.children[lane] = child;
            for axis in 0..3 {
                node.low[axis][lane] = low[axis] as f32;
                node.high[axis][lane] = high[axis] as f32;
            }
        }
        index as u32
    }

    /// Triangles of all leaves, in the order of their numbers.
    pub(crate) fn leaves(&self) -> impl Iterator<Item = Range<usize>> + '_ {
        let leaves = self.leaves.iter();
        leaves.map(|leaf| leaf.start as usize..leaf.end as usize)
    }

    /// Visit leaves closer to `p` than `best`, a squared distance that visits may lower. They
    /// come with their numbers.
    #[inline]
    pub(crate) fn nearest(
        &self,
        p: Vec3,
        mut best: f64,
        mut visit: impl FnMut(usize, Range<usize>) -> f64,
    ) {
        let p = p.as_vec3().to_array();
        let slack = (p[0].abs().max(p[1].abs()).max(p[2].abs()) + self.size) * ERROR;
        let mut open = [(0.0_f32, 0_u32); OPEN];
        let mut count = 1;
        while count > 0 {
            count -= 1;
            let (gap, index) = open[count];
            if f64::from(gap) >= best {
                continue;
            }
            if index & LEAF != 0 {
                best = visit((index & !LEAF) as usize, self.leaf(index));
                continue;
            }
            let node = &self.nodes[index as usize];
            let mut gaps = Vec4::ZERO;
            for ((low, high), p) in node.low.iter().zip(&node.high).zip(p) {
                let p = Vec4::splat(p);
                let gap = ((*low - p).max(p - *high) - slack).max(Vec4::ZERO);
                gaps += gap * gap;
            }
            let gaps = (gaps * (1.0 - ERROR)).to_array();
            // The closest one goes on top.
            let start = count;
            for (gap, child) in gaps.into_iter().zip(node.children) {
                if f64::from(gap) >= best || gap == f32::INFINITY {
                    continue;
                }
                let mut place = count;
                while place > start && open[place - 1].0 < gap {
                    open[place] = open[place - 1];
                    place -= 1;
                }
                open[place] = (gap, child);
                count += 1;
            }
        }
    }

    /// Visit all leaves that the ray from `p` along +Z may cross.
    #[inline]
    pub(crate) fn above(&self, p: Vec3, mut visit: impl FnMut(Range<usize>)) {
        let [x, y, z] = p.as_vec3().to_array();
        let slack = (x.abs().max(y.abs()).max(z.abs()) + self.size) * ERROR;
        let mut open = [0_u32; OPEN];
        let mut count = 1;
        while count > 0 {
            count -= 1;
            let index = open[count];
            if index & LEAF != 0 {
                visit(self.leaf(index));
                continue;
            }
            let node = &self.nodes[index as usize];
            let mut hit = node.high[2].cmpge(Vec4::splat(z - slack));
            for (axis, p) in [x, y].into_iter().enumerate() {
                let (least, most) = (Vec4::splat(p - slack), Vec4::splat(p + slack));
                hit = hit & node.low[axis].cmple(most) & node.high[axis].cmpge(least);
            }
            let mut mask = hit.bitmask();
            while mask != 0 {
                open[count] = node.children[mask.trailing_zeros() as usize];
                mask &= mask - 1;
                count += 1;
            }
        }
    }

    fn leaf(&self, index: u32) -> Range<usize> {
        let Range { start, end } = self.leaves[(index & !LEAF) as usize];
        start as usize..end as usize
    }
}
