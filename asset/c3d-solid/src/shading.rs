use std::collections::HashMap;

use c3d_asset_mesh::MeshAssetData;

use crate::mesher::parallel_map;
use crate::{Indexed, Shape, Vec3};

/// Faces meeting at more than this angle get separate normals.
const CREASE_COS: f64 = 0.85;

/// Split vertices along creases and take normals from the exact surface.
///
/// Averaging face normals would leave visible streaks along curved surfaces.
pub fn render_mesh(mesh: &Indexed, shape: &Shape, cell: f64) -> MeshAssetData {
    let normals: Vec<Vec3> = mesh
        .triangles
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
            (b - a).cross(c - a).normalize_or_zero()
        })
        .collect();
    let mut corners: Vec<Vec<(usize, usize)>> = vec![Vec::new(); mesh.positions.len()];
    for (face, t) in mesh.triangles.iter().enumerate() {
        for (slot, v) in t.iter().enumerate() {
            corners[*v as usize].push((face, slot));
        }
    }

    let vertices: Vec<usize> = (0..corners.len()).collect();
    let split = parallel_map(&vertices, |v| {
        split_vertex(mesh, &normals, &corners[*v], *v, shape, cell)
    });

    let mut out = MeshAssetData {
        indices: vec![0; mesh.triangles.len() * 3],
        ..MeshAssetData::default()
    };
    for (vertex, copies) in split.into_iter().enumerate() {
        for (normal, users) in copies {
            let index = out.positions.len() as u32;
            out.positions
                .push(mesh.positions[vertex].as_vec3().to_array());
            out.normals.push(normal.as_vec3().to_array());
            for (face, slot) in users {
                out.indices[face * 3 + slot] = index;
            }
        }
    }
    out
}

/// A (face, slot) reference to one triangle corner.
type Corner = (usize, usize);

/// One normal per smooth fan of faces around a vertex, with the corners using it.
fn split_vertex(
    mesh: &Indexed,
    normals: &[Vec3],
    around: &[Corner],
    vertex: usize,
    shape: &Shape,
    cell: f64,
) -> Vec<(Vec3, Vec<Corner>)> {
    let mut group: Vec<usize> = (0..around.len()).collect();
    let mut by_edge: HashMap<u32, usize> = HashMap::new();
    for (i, (face, slot)) in around.iter().enumerate() {
        let t = mesh.triangles[*face];
        for other in [t[(slot + 1) % 3], t[(slot + 2) % 3]] {
            if let Some(j) = by_edge.insert(other, i) {
                if normals[*face].dot(normals[around[j].0]) >= CREASE_COS {
                    let (from, to) = (group[i].max(group[j]), group[i].min(group[j]));
                    group
                        .iter_mut()
                        .filter(|g| **g == from)
                        .for_each(|g| *g = to);
                }
            }
        }
    }
    let p = mesh.positions[vertex];
    let mut out = Vec::new();
    for id in 0..around.len() {
        let mut normal = Vec3::ZERO;
        let mut users = Vec::new();
        for ((face, slot), _) in around.iter().zip(&group).filter(|(_, g)| **g == id) {
            let t = mesh.triangles[*face];
            let a = mesh.positions[t[(slot + 1) % 3] as usize] - p;
            let b = mesh.positions[t[(slot + 2) % 3] as usize] - p;
            // Sample just inside the face: at a crease the gradient is ambiguous.
            let inward = (a + b) / 3.0;
            let nudge = inward * (cell * 0.25 / inward.length()).min(0.5);
            let exact = shape.normal(p + nudge, cell * 1e-3);
            let facing = normals[*face];
            // Slivers along rims have unreliable face normals; only reject the
            // gradient when it clearly belongs to another surface.
            let usable = exact.dot(facing) >= 0.5;
            normal += if usable { exact } else { facing } * a.angle_between(b);
            users.push((*face, *slot));
        }
        if !users.is_empty() {
            out.push((normal.normalize_or(Vec3::Y), users));
        }
    }
    out
}
