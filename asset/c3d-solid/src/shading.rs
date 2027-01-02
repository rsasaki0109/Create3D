use std::collections::HashMap;

use c3d_asset_mesh::{MeshArea, MeshAssetData};
use c3d_core::math::Length;
use c3d_core::parallel::parallel_map;

use crate::local::{At, Nearby};
use crate::paint::Look;
use crate::{Indexed, Surface, Texture, Vec3};

/// Faces meeting at more than this angle get separate normals.
const CREASE_COS: f64 = 0.85;
/// Faces at less than this angle are never looked at closer.
const SMOOTH_COS: f64 = 0.996;
/// So much do exact normals differ on both sides of an edge of the shape.
const JUMP_COS: f64 = 0.985;
/// How far to the sides of an edge to look for that, in cells.
const ASIDE: f64 = 0.1;
/// Faces are flat when the exact normals below them are within 0.1 degrees of each other.
const FLAT_COS: f64 = 1.0 - 1.5e-6;
/// Where all faces around a vertex are this close to their mean, that is good enough.
const ALMOST_FLAT_COS: f64 = 0.9994;
/// Where they are this close, no two of them are far enough apart for an edge.
const NO_EDGE_COS: f64 = 0.999;
/// Where they are this close, the surface is round or has a shallow edge.
const ROUND_COS: f64 = 0.98;
/// How far from a corner to look at the normals of a face, in cells.
const INWARD: f64 = 1.2;
/// How far such a face may be tilted against them.
const TILT_COS: f64 = 0.98;

/// Triangles narrower than this, in cells, are slivers, tilted by the least distance of a
/// corner from the surface.
const SLIVER: f64 = 0.25;
/// How far the normal of a sliver may be off.
const SLIVER_COS: f64 = 0.5;

/// Split vertices along creases and take normals from the exact surface.
///
/// Averaging face normals would leave visible streaks along curved surfaces. The last
/// triangles have `given` normals.
pub fn render_mesh(
    mesh: &Indexed,
    whole: &Nearby<'_>,
    cell: f64,
    texture: Option<&Texture>,
    given: &[[Vec3; 3]],
) -> MeshAssetData {
    let measured = mesh.triangles.len() - given.len();
    let found = Indexed {
        positions: mesh.positions.clone(),
        triangles: mesh.triangles[..measured].to_vec(),
        labels: Vec::new(),
    };
    let mut normals = steady_normals(&found, whole, cell);
    let corners = face_corners(&found);
    let vertices: Vec<usize> = (0..corners.len()).collect();
    let planes = planes(&found, &normals, &corners, whole, cell);
    let split = parallel_map(&vertices, |v| {
        split_vertex(&found, &normals, &planes, &corners[*v], *v, whole, cell)
    });

    let mut split = split;
    normals.extend(
        given
            .iter()
            .map(|[a, b, c]| (*a + *b + *c).unit_or(Vec3::Y)),
    );
    for (face, known) in (measured..).zip(given) {
        for (slot, normal) in known.iter().enumerate() {
            let copies: &mut Vec<(Vec3, Vec<Corner>)> =
                &mut split[mesh.triangles[face][slot] as usize];
            match copies.iter_mut().find(|(other, _)| other == normal) {
                Some((_, users)) => users.push((face, slot)),
                None => copies.push((*normal, vec![(face, slot)])),
            }
        }
    }

    // Triangles of the same look go together, those of the part first.
    let mut order: Vec<usize> = (0..mesh.triangles.len()).collect();
    order.sort_by_key(|face| mesh.labels.get(*face));
    let mut places = vec![0; order.len()];
    for (place, face) in order.into_iter().enumerate() {
        places[face] = place;
    }

    let projection = texture.map(|texture| Projection::new(mesh, texture));
    let mut out = MeshAssetData {
        indices: vec![0; mesh.triangles.len() * 3],
        ..MeshAssetData::default()
    };
    for (vertex, copies) in split.into_iter().enumerate() {
        for (normal, users) in copies {
            // Faces textured from different sides, or with looks of their own, need vertices
            // of their own.
            let side = |face: usize| {
                projection
                    .as_ref()
                    .map_or(0, |_| dominant_side(normals[face]))
            };
            let kind = |face: usize| (side(face), mesh.labels.get(face));
            let mut kinds: Vec<_> = users.iter().map(|(face, _)| kind(*face)).collect();
            kinds.sort_unstable();
            kinds.dedup();
            for wanted in kinds {
                let index = out.positions.len() as u32;
                for (face, slot) in users.iter().filter(|(face, _)| kind(*face) == wanted) {
                    out.indices[places[*face] * 3 + slot] = index;
                }
                let p = mesh.positions[vertex];
                out.positions.push(p.as_vec3().to_array());
                out.normals.push(normal.as_vec3().to_array());
                if let Some(projection) = &projection {
                    out.uvs.push(projection.uv(p, wanted.0));
                }
            }
        }
    }
    out
}

fn face_normals(mesh: &Indexed) -> Vec<Vec3> {
    let normal = |t: &[u32; 3]| {
        let [a, b, c] = t.map(|v| mesh.positions[v as usize]);
        (b - a).cross(c - a).unit_or(Vec3::ZERO)
    };
    mesh.triangles.iter().map(normal).collect()
}

/// Distance of a triangle's longest side from its third corner.
fn width(mesh: &Indexed, face: usize) -> f64 {
    let [a, b, c] = mesh.triangles[face].map(|v| mesh.positions[v as usize]);
    let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
    (b - a).cross(c - a).size() / longest.max(f64::MIN_POSITIVE)
}

/// Normals of the faces. Slivers, whose own say little, have that of the surface below them,
/// unless there is an edge.
fn steady_normals(mesh: &Indexed, shape: &Nearby<'_>, cell: f64) -> Vec<Vec3> {
    let mut normals = face_normals(mesh);
    let slivers = (0..normals.len()).filter(|face| width(mesh, *face) <= cell * SLIVER);
    let slivers: Vec<usize> = slivers.collect();
    let exact = parallel_map(&slivers, |face| {
        let corners = mesh.triangles[*face].map(|v| mesh.positions[v as usize]);
        let center = corners.iter().sum::<Vec3>() / 3.0;
        let at = |p: Vec3| shape.at(p, cell * 0.01).normal(p, cell * 1e-3);
        let normal = at(center);
        let is_smooth = corners
            .iter()
            .all(|corner| at((*corner + center) * 0.5).dot(normal) >= JUMP_COS);
        (is_smooth && normal.dot(normals[*face]) >= SLIVER_COS).then_some(normal)
    });
    for (face, normal) in slivers.into_iter().zip(exact) {
        normals[face] = normal.unwrap_or(normals[face]);
    }
    normals
}

/// The corners at each vertex.
fn face_corners(mesh: &Indexed) -> Vec<Vec<Corner>> {
    let mut corners = vec![Vec::new(); mesh.positions.len()];
    for (face, t) in mesh.triangles.iter().enumerate() {
        for (slot, v) in t.iter().enumerate() {
            corners[*v as usize].push((face, slot));
        }
    }
    corners
}

/// Looks of the last triangles from `render_mesh`.
pub fn areas(mesh: &Indexed, looks: &[Look], part: &Surface) -> Vec<MeshArea> {
    let areas = (1..).zip(looks).map(|(label, look)| MeshArea {
        triangles: mesh.labels.iter().filter(|l| **l == label).count() as u32,
        color: look.color,
        metallic: look.metallic.unwrap_or(part.metallic),
        roughness: look.roughness.unwrap_or(part.roughness),
        emissive: look.emissive,
    });
    areas.filter(|area| area.triangles > 0).collect()
}

/// A flat part of the surface that a triangle covers.
#[derive(Clone, Copy)]
struct Plane {
    normal: Vec3,
    wide: bool,
}

/// Planes of the triangles around wide flat ones.
///
/// A corner of a triangle may be a little way down a rounded edge, which tilts it. So this
/// goes by the exact normals below it, not by its own.
fn planes(
    mesh: &Indexed,
    normals: &[Vec3],
    corners: &[Vec<Corner>],
    shape: &Nearby<'_>,
    cell: f64,
) -> Vec<Option<Plane>> {
    let faces: Vec<usize> = (0..mesh.triangles.len()).collect();
    let widths: Vec<f64> = faces.iter().map(|face| width(mesh, *face)).collect();
    let is_wide = |face: usize| widths[face] > cell * 2.0;
    let near = |face: usize| {
        let around = mesh.triangles[face].iter();
        around
            .flat_map(|v| &corners[*v as usize])
            .any(|(face, _)| is_wide(*face))
    };
    let mut planes = parallel_map(&faces, |face| {
        // Slivers have unreliable normals.
        if widths[*face] <= cell * 0.05 || !near(*face) {
            return None;
        }
        let corners = mesh.triangles[*face].map(|v| mesh.positions[v as usize]);
        let center = corners.iter().sum::<Vec3>() / 3.0;
        let places = corners.map(|corner| (corner + center) * 0.5);
        let reach = places
            .iter()
            .map(|p| p.distance(center))
            .fold(0.0, f64::max);
        let shape = shape.at(center, reach + cell * 0.01);
        let exact = |p: Vec3| shape.normal(p, cell * 1e-3);
        let normal = exact(center);
        let flat = normal.dot(normals[*face]) >= TILT_COS
            && places.iter().all(|p| exact(*p).dot(normal) >= FLAT_COS);
        flat.then_some(Plane {
            normal,
            wide: is_wide(*face),
        })
    });
    // Narrow triangles that belong to a wide face reach just as far.
    let joined = parallel_map(&faces, |face| {
        planes[*face].is_some_and(|plane| {
            let around = mesh.triangles[*face].iter();
            around
                .flat_map(|v| &corners[*v as usize])
                .filter_map(|(other, _)| planes[*other])
                .any(|other| other.wide && other.normal.dot(plane.normal) >= FLAT_COS)
        })
    });
    for (plane, joined) in planes.iter_mut().zip(joined) {
        if let Some(plane) = plane {
            plane.wide |= joined;
        }
    }
    planes
}

/// A (face, slot) reference to one triangle corner.
type Corner = (usize, usize);

/// One normal per smooth fan of faces around a vertex, with the corners using it.
fn split_vertex(
    mesh: &Indexed,
    normals: &[Vec3],
    planes: &[Option<Plane>],
    around: &[Corner],
    vertex: usize,
    shape: &Nearby<'_>,
    cell: f64,
) -> Vec<(Vec3, Vec<Corner>)> {
    // Stamps leave vertices without faces.
    if around.is_empty() {
        return Vec::new();
    }
    let p = mesh.positions[vertex];
    // Reduce the shape to what the samples can see.
    let close = shape.at(p, cell * (INWARD * 2.0 + 0.01));
    // Where it is smooth and nothing is flat, that is all there is to find out.
    if !planes.is_empty() && around.iter().all(|(face, _)| planes[*face].is_none()) {
        let mean = around.iter().map(|(face, _)| normals[*face]).sum::<Vec3>();
        let mean = mean.unit_or(Vec3::Y);
        if around
            .iter()
            .all(|(face, _)| normals[*face].dot(mean) >= ROUND_COS)
        {
            let exact = close.normal(p, cell * 1e-3);
            if exact.dot(mean) >= ROUND_COS
                && is_smooth(mesh, &close, around, vertex, [mean, exact], cell)
            {
                return vec![(exact, around.to_vec())];
            }
        }
    }
    let mut group: Vec<usize> = (0..around.len()).collect();
    let mut by_edge: HashMap<u32, usize> = HashMap::new();
    for (i, (face, slot)) in around.iter().enumerate() {
        let t = mesh.triangles[*face];
        for other in [t[(slot + 1) % 3], t[(slot + 2) % 3]] {
            if let Some(j) = by_edge.insert(other, i) {
                let cosine = normals[*face].dot(normals[around[j].0]);
                let jumps = || {
                    let sides = [*face, around[j].0].map(|f| beside(mesh, f, vertex, other, cell));
                    let [n, m] = sides.map(|p| close.normal(p, cell * 1e-3));
                    n.dot(m) < JUMP_COS
                };
                if cosine >= SMOOTH_COS || (cosine >= CREASE_COS && !jumps()) {
                    let (from, to) = (group[i].max(group[j]), group[i].min(group[j]));
                    group
                        .iter_mut()
                        .filter(|g| **g == from)
                        .for_each(|g| *g = to);
                }
            }
        }
    }
    let inward = |face: usize, slot: usize| {
        let t = mesh.triangles[face];
        let a = mesh.positions[t[(slot + 1) % 3] as usize] - p;
        let b = mesh.positions[t[(slot + 2) % 3] as usize] - p;
        ((a + b) / 3.0, a, b)
    };
    let mut out = Vec::new();
    for id in 0..around.len() {
        let mut normal = Vec3::ZERO;
        // The normal of the flat faces, as long as there is only one.
        let mut flat: Option<Vec3> = None;
        let mut flats_agree = true;
        let mut wide = false;
        let mut users = Vec::new();
        for ((face, slot), _) in around.iter().zip(&group).filter(|(_, g)| **g == id) {
            // Sample just inside the face: at a crease the gradient is ambiguous.
            let (inward, a, b) = inward(*face, *slot);
            // Next to a small rounding, the normal of a large face would tint all of it, so
            // go farther in and extend from there what the normals do inside.
            let nudge = inward * (cell * INWARD / inward.size()).min(0.4);
            let at = |far: f64| close.normal(p + nudge * far, cell * 1e-3);
            let exact = (at(1.0) * 2.0 - at(2.0)).unit_or(Vec3::ZERO);
            let facing = normals[*face];
            // Reject the gradient when it belongs to the surface beyond a crease.
            let usable = exact.dot(facing) >= CREASE_COS;
            // Slivers along rims have unreliable normals, but no area.
            let area = a.cross(b).size();
            normal += if usable { exact } else { facing } * a.angle_between(b) * area;
            if let Some(plane) = planes.get(*face).copied().flatten() {
                // Finely divided outlines have flat facets, too, but several of them meet.
                flats_agree &= flat.is_none_or(|flat| flat.dot(plane.normal) >= FLAT_COS);
                flat = Some(plane.normal);
                wide |= plane.wide;
            }
            users.push((*face, *slot));
        }
        if !users.is_empty() {
            // Where a flat face runs into a rounded edge, anything but its own normal would
            // tint it far beyond the edge, as its triangles are large.
            let normal = flat.filter(|_| flats_agree && wide).unwrap_or(normal);
            out.push((normal.unit_or(Vec3::Y), users));
        }
    }
    out
}

/// Whether the shape has no edge at a vertex, where it has the `exact` normal and the faces
/// have that of `mean`.
fn is_smooth(
    mesh: &Indexed,
    close: &At<'_, '_>,
    around: &[Corner],
    vertex: usize,
    [mean, exact]: [Vec3; 2],
    cell: f64,
) -> bool {
    let p = mesh.positions[vertex];
    // An edge has some of these on its other side.
    spread(mesh, around, vertex, mean).into_iter().all(|way| {
        let beside = close.normal(p + way * (cell * ASIDE), cell * 1e-3);
        beside.dot(exact) >= JUMP_COS
    })
}

/// A place in a face just beside its edge from `vertex` to `other`, close to `vertex`.
fn beside(mesh: &Indexed, face: usize, vertex: usize, other: u32, cell: f64) -> Vec3 {
    let t = mesh.triangles[face];
    let p = mesh.positions[vertex];
    let along = mesh.positions[other as usize] - p;
    let third = t.into_iter().find(|v| *v as usize != vertex && *v != other);
    let way = third.map_or(Vec3::ZERO, |v| mesh.positions[v as usize] - p);
    let unit = along.unit_or(Vec3::ZERO);
    let across = (way - unit * way.dot(unit)).unit_or(Vec3::ZERO);
    p + unit * (cell * ASIDE * 0.5).min(along.size() * 0.5) + across * (cell * ASIDE)
}

/// Three ways along the surface from a vertex, evenly around it.
fn spread(mesh: &Indexed, around: &[Corner], vertex: usize, normal: Vec3) -> [Vec3; 3] {
    let (face, slot) = around[0];
    let next = mesh.triangles[face][(slot + 1) % 3];
    let way = mesh.positions[next as usize] - mesh.positions[vertex];
    let x = (way - normal * way.dot(normal)).unit_or(Vec3::ZERO);
    let y = normal.cross(x) * 0.75f64.sqrt();
    [x, y - x * 0.5, -y - x * 0.5]
}

/// Exact normals at the corners of the triangles of a fine mesh. Where the surface is almost
/// flat, those of the faces do.
pub(crate) fn corner_normals(mesh: &Indexed, shape: &Nearby<'_>, cell: f64) -> Vec<[Vec3; 3]> {
    let normals = face_normals(mesh);
    let corners = face_corners(mesh);
    let vertices: Vec<usize> = (0..corners.len()).collect();
    let steady = steady_normals(mesh, shape, cell);
    let fans = parallel_map(&vertices, |v| {
        let around = &corners[*v];
        let mean = around.iter().map(|(face, _)| normals[*face]).sum::<Vec3>();
        let mean = mean.unit_or(Vec3::Y);
        let farthest = |cosine: f64, (face, _): &Corner| cosine.min(normals[*face].dot(mean));
        let closest = around.iter().fold(1.0, farthest);
        if closest >= ALMOST_FLAT_COS {
            return vec![(mean, around.clone())];
        }
        let p = mesh.positions[*v];
        let close = shape.at(p, cell * (ASIDE + 0.01));
        let exact = close.normal(p, cell * 1e-3);
        let smooth = || is_smooth(mesh, &close, around, *v, [mean, exact], cell);
        if (closest >= NO_EDGE_COS || smooth()) && exact.dot(mean) >= CREASE_COS {
            return vec![(exact, around.clone())];
        }
        split_vertex(mesh, &steady, &[], around, *v, shape, cell)
    });
    let mut out = vec![[Vec3::Y; 3]; mesh.triangles.len()];
    for (normal, users) in fans.into_iter().flatten() {
        for (face, slot) in users {
            out[face][slot] = normal;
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
