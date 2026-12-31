use std::collections::{BTreeMap, HashMap};

use c3d_asset_mesh::MeshAssetData;
use serde::{Deserialize, Serialize};

use crate::{Indexed, Vec3};

/// Measurements of a triangle mesh in its own space (meters).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeshReport {
    /// Triangle count.
    pub triangles: usize,
    /// Lowest corner of the bounding box.
    pub min: [f64; 3],
    /// Highest corner of the bounding box.
    pub max: [f64; 3],
    /// Bounding box size.
    pub size: [f64; 3],
    /// Surface area in square meters.
    pub area: f64,
    /// Signed enclosed volume in cubic meters; only meaningful when watertight.
    pub volume: f64,
    /// Every edge joins exactly two consistently oriented triangles.
    pub watertight: bool,
    /// Edges with a hole, extra faces, or opposing orientation next to them.
    pub bad_edges: usize,
    /// Separate connected surfaces.
    pub shells: usize,
}

/// Measure any mesh, treating vertices at identical positions as one.
pub fn analyze_mesh(mesh: &MeshAssetData) -> MeshReport {
    let mut ids: HashMap<[u32; 3], u32> = HashMap::new();
    let mut welded = Indexed::default();
    let map: Vec<u32> = mesh
        .positions
        .iter()
        .map(|p| {
            // `+ 0.0` folds negative zero into zero.
            *ids.entry(p.map(|v| (v + 0.0).to_bits()))
                .or_insert_with(|| {
                    welded
                        .positions
                        .push(Vec3::new(p[0].into(), p[1].into(), p[2].into()));
                    welded.positions.len() as u32 - 1
                })
        })
        .collect();
    welded.triangles = mesh
        .indices
        .chunks_exact(3)
        .map(|t| [map[t[0] as usize], map[t[1] as usize], map[t[2] as usize]])
        .collect();
    analyze_indexed(&welded)
}

pub(crate) fn analyze_indexed(mesh: &Indexed) -> MeshReport {
    let mut min = Vec3::INFINITY;
    let mut max = Vec3::NEG_INFINITY;
    let (mut area, mut volume) = (0.0, 0.0);
    // Per undirected edge: uses in each direction.
    let mut edges: BTreeMap<(u32, u32), [u32; 2]> = BTreeMap::new();
    let mut parent: Vec<u32> = (0..mesh.positions.len() as u32).collect();
    let anchor = mesh.positions.first().copied().unwrap_or_default();
    for t in &mesh.triangles {
        let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
        min = min.min(a).min(b).min(c);
        max = max.max(a).max(b).max(c);
        area += (b - a).cross(c - a).length() * 0.5;
        volume += (a - anchor).dot((b - anchor).cross(c - anchor)) / 6.0;
        for (u, v) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            edges.entry((u.min(v), u.max(v))).or_default()[usize::from(u > v)] += 1;
            let (ru, rv) = (root(&mut parent, u), root(&mut parent, v));
            parent[ru.max(rv) as usize] = ru.min(rv);
        }
    }
    let mut roots: Vec<u32> = mesh
        .triangles
        .iter()
        .map(|t| root(&mut parent, t[0]))
        .collect();
    roots.sort_unstable();
    roots.dedup();
    if mesh.triangles.is_empty() {
        (min, max) = (Vec3::ZERO, Vec3::ZERO);
    }
    let bad_edges = edges.values().filter(|uses| **uses != [1, 1]).count();
    MeshReport {
        triangles: mesh.triangles.len(),
        min: min.into(),
        max: max.into(),
        size: (max - min).into(),
        area,
        volume,
        watertight: bad_edges == 0 && !mesh.triangles.is_empty(),
        bad_edges,
        shells: roots.len(),
    }
}

/// One connected surface.
pub(crate) struct Shell {
    /// Signed, so below 0 for a cavity.
    pub(crate) volume: f64,
    pub(crate) min: Vec3,
    pub(crate) max: Vec3,
}

/// All connected surfaces, the largest first.
pub(crate) fn shells(mesh: &Indexed) -> Vec<Shell> {
    let mut parent: Vec<u32> = (0..mesh.positions.len() as u32).collect();
    for t in &mesh.triangles {
        for (u, v) in [(t[0], t[1]), (t[1], t[2])] {
            let (ru, rv) = (root(&mut parent, u), root(&mut parent, v));
            parent[ru.max(rv) as usize] = ru.min(rv);
        }
    }
    let mut shells: BTreeMap<u32, Shell> = BTreeMap::new();
    for t in &mesh.triangles {
        let shell = root(&mut parent, t[0]);
        let anchor = mesh.positions[shell as usize];
        let shell = shells.entry(shell).or_insert(Shell {
            volume: 0.0,
            min: anchor,
            max: anchor,
        });
        let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
        shell.volume += (a - anchor).dot((b - anchor).cross(c - anchor)) / 6.0;
        shell.min = shell.min.min(a).min(b).min(c);
        shell.max = shell.max.max(a).max(b).max(c);
    }
    let mut shells: Vec<Shell> = shells.into_values().collect();
    shells.sort_by(|a, b| b.volume.abs().total_cmp(&a.volume.abs()));
    shells
}

fn root(parent: &mut [u32], mut v: u32) -> u32 {
    while parent[v as usize] != v {
        parent[v as usize] = parent[parent[v as usize] as usize];
        v = parent[v as usize];
    }
    v
}
