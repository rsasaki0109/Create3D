use std::collections::HashMap;

use c3d_asset_mesh::MeshAssetData;
use c3d_core::parallel::parallel_map;

use crate::{Indexed, Shape, Texture, Vec3};

/// Faces meeting at more than this angle get separate normals.
const CREASE_COS: f64 = 0.85;
/// Normals this far, 20 degrees, from those of a flat face are clearly visible.
const MISSHADED_COS: f64 = 0.94;
/// Faces are flat when the exact normal is within 0.1 degrees of their own.
const FLAT_COS: f64 = 1.0 - 1.5e-6;

/// Split vertices along creases and take normals from the exact surface.
///
/// Averaging face normals would leave visible streaks along curved surfaces.
pub fn render_mesh(
    mesh: &Indexed,
    shape: &Shape,
    cell: f64,
    texture: Option<&Texture>,
) -> MeshAssetData {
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

    let projection = texture.map(|texture| Projection::new(mesh, texture));
    let mut out = MeshAssetData {
        indices: vec![0; mesh.triangles.len() * 3],
        ..MeshAssetData::default()
    };
    for (vertex, copies) in split.into_iter().enumerate() {
        for (normal, users) in copies {
            // Faces textured from different sides need vertices of their own.
            let side = |face: usize| {
                projection
                    .as_ref()
                    .map_or(0, |_| dominant_side(normals[face]))
            };
            for wanted in 0..6 {
                let index = out.positions.len() as u32;
                let mut used = false;
                for (face, slot) in users.iter().filter(|(face, _)| side(*face) == wanted) {
                    out.indices[face * 3 + slot] = index;
                    used = true;
                }
                if used {
                    let p = mesh.positions[vertex];
                    out.positions.push(p.as_vec3().to_array());
                    out.normals.push(normal.as_vec3().to_array());
                    if let Some(projection) = &projection {
                        out.uvs.push(projection.uv(p, wanted));
                    }
                }
            }
        }
    }
    out
}

/// Share of the surface that looks bent though it is flat, as normals from beside it reach in.
pub fn misshaded(mesh: &MeshAssetData, shape: &Shape, cell: f64) -> f64 {
    let point = |i: u32| Vec3::from(mesh.positions[i as usize].map(f64::from));
    let normal = |i: u32| Vec3::from(mesh.normals[i as usize].map(f64::from));
    let triangles: Vec<&[u32]> = mesh.indices.chunks_exact(3).collect();
    let areas = parallel_map(&triangles, |t| {
        let [a, b, c] = [t[0], t[1], t[2]].map(point);
        let area = (b - a).cross(c - a);
        let facing = area.normalize_or_zero();
        let bent = t.iter().any(|i| normal(*i).dot(facing) < MISSHADED_COS)
            && shape.normal((a + b + c) / 3.0, cell * 1e-3).dot(facing) > 0.999;
        (area.length(), if bent { area.length() } else { 0.0 })
    });
    let (all, bent) = areas
        .into_iter()
        .fold((0.0, 0.0), |sum, area| (sum.0 + area.0, sum.1 + area.1));
    bent / all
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
        // The normal of the flat faces, as long as there is only one.
        let mut flat: Option<Vec3> = None;
        let mut flats_agree = true;
        let mut wide = false;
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
            // Reject the gradient when it belongs to the surface beyond a crease.
            let usable = exact.dot(facing) >= CREASE_COS;
            // Slivers along rims have unreliable normals, but no area.
            let area = a.cross(b).length();
            normal += if usable { exact } else { facing } * a.angle_between(b) * area;
            // The vertex itself may already be a little way up the rounded edge.
            let is_flat = |share: f64| {
                let exact = shape.normal(p + inward * share, cell * 1e-3);
                exact.dot(facing) >= FLAT_COS
            };
            let width = area / a.length().max(b.length()).max(a.distance(b));
            if width > cell * 0.05 && is_flat(0.5) && is_flat(1.0) {
                // Finely divided outlines have flat facets, too, but several of them meet.
                flats_agree &= flat.is_none_or(|flat| flat.dot(facing) >= FLAT_COS);
                flat = Some(facing);
                wide |= width > cell * 2.0;
            }
            users.push((*face, *slot));
        }
        if !users.is_empty() {
            // Where a flat face runs into a rounded edge, anything but its own normal would
            // tint it far beyond the edge, as its triangles are large.
            let normal = flat.filter(|_| flats_agree && wide).unwrap_or(normal);
            out.push((normal.normalize_or(Vec3::Y), users));
        }
    }
    out
}

/// Right and down directions of an image seen upright on +X, -X, +Y, -Y, +Z, -Z.
///
/// The top reads upright from the front, the bottom from below with +Z up.
const SIDES: [(Vec3, Vec3); 6] = [
    (Vec3::NEG_Z, Vec3::NEG_Y),
    (Vec3::Z, Vec3::NEG_Y),
    (Vec3::X, Vec3::Z),
    (Vec3::X, Vec3::NEG_Z),
    (Vec3::X, Vec3::NEG_Y),
    (Vec3::NEG_X, Vec3::NEG_Y),
];

fn dominant_side(normal: Vec3) -> usize {
    let size = normal.abs();
    // The margins settle 45 degree faces the same way everywhere.
    let axis = if size.y >= size.x - 1e-6 && size.y >= size.z - 1e-6 {
        1
    } else if size.z >= size.x - 1e-6 {
        2
    } else {
        0
    };
    axis * 2 + usize::from(normal[axis] < 0.0)
}

/// Texture coordinates by projecting from the side each face looks at.
struct Projection {
    min: Vec3,
    max: Vec3,
    size: Option<f64>,
    turned: bool,
}

impl Projection {
    fn new(mesh: &Indexed, texture: &Texture) -> Self {
        let (min, max) = mesh
            .positions
            .iter()
            .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(*p), hi.max(*p))
            });
        Self {
            min,
            max,
            size: texture.size,
            turned: texture.turned,
        }
    }

    fn uv(&self, p: Vec3, side: usize) -> [f32; 2] {
        let (mut right, mut down) = SIDES[side];
        if self.turned {
            (right, down) = (down, -right);
        }
        let along = |direction: Vec3| {
            let (a, b) = (self.min.dot(direction), self.max.dot(direction));
            let start = a.min(b);
            let length = self.size.unwrap_or((a - b).abs().max(f64::MIN_POSITIVE));
            ((p.dot(direction) - start) / length) as f32
        };
        [along(right), along(down)]
    }
}
