//! Parametric solid modeling driven by JSON recipes.
//!
//! A [`Recipe`] is plain data: named parameters plus parts built from
//! constructive solid operations. [`build_recipe`] evaluates it as a signed
//! distance field, so booleans never fail on coplanar or touching faces, and
//! polygonizes the result into closed, edge-manifold triangle meshes with sharp
//! features preserved.

#![warn(missing_docs)]

mod along;
mod analyze;
mod bends;
mod blend;
mod coil;
mod decimate;
mod ease;
mod expr;
mod field;
mod flat;
mod follow;
mod gear;
mod inflate;
mod letters;
mod local;
mod loft;
mod mend;
mod mesher;
mod on;
mod outline;
mod oval;
mod paint;
mod pattern;
mod polygon;
mod recipe;
mod refine;
mod seam;
mod shading;
mod shape;
mod stamp;
mod thread;
mod triangulate;
mod tube;
mod turn;
mod wide;

use std::collections::HashSet;

use c3d_animation::Clip;
use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::DVec3;
use c3d_core::math::Length;
use c3d_core::parallel::{named, parallel_map};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use analyze::{analyze_mesh, MeshReport};
pub use field::MeshField;
pub use paint::ColorReport;
pub use pattern::{Pattern, Turn};
pub use recipe::{
    Joint, JointKind, Part, PartGearing, PartPin, Recipe, Surface, Texture, TextureSource,
    DEFAULT_RESOLUTION, MAX_RESOLUTION, MIN_RESOLUTION,
};
pub use shape::{MeshSource, Shape};
pub use stamp::TextReport;

/// Failure to parse or build a recipe. Messages carry the JSON path of the fault.
#[derive(Debug, Error, PartialEq, Eq)]
#[error("{path}: {message}")]
pub struct SolidError {
    /// Location inside the recipe, such as `parts[0].shape.children[1]`.
    pub path: String,
    /// What is wrong and, where possible, how to fix it.
    pub message: String,
}

impl SolidError {
    pub(crate) fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// One meshed part.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltPart {
    /// Part name, unique within the recipe.
    pub name: String,
    /// Look of the surface.
    pub surface: Surface,
    /// Part that carries this one.
    pub parent: Option<String>,
    /// How the part moves against its parent.
    pub joint: Option<Joint>,
    /// Parts that it is pinned to.
    pub pins: Vec<PartPin>,
    /// Joints that move in a fixed ratio because of the part.
    pub gearings: Vec<PartGearing>,
    /// Point that the part moves around, see [`Part::pivot`].
    pub pivot: DVec3,
    /// None for an invisible part that only carries others.
    pub solid: Option<BuiltSolid>,
}

/// Mesh of a part.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltSolid {
    /// Stays the same as long as the mesh does, see [`Part::key`].
    pub key: String,
    /// Render mesh with vertices split along creases, and UVs if textured. None if the
    /// caller has it already.
    pub mesh: Option<MeshAssetData>,
    /// Measurements of the solid.
    pub report: PartReport,
}

/// Measurements reported back to the author of a part.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartReport {
    /// Topology and size of the final mesh.
    #[serde(flatten)]
    pub mesh: MeshReport,
    /// Edge length of the sampling grid, in meters.
    pub cell_size: f64,
    /// Largest sampled distance between the mesh and the exact shape, in meters.
    pub max_deviation: f64,
    /// Where that is, if it is more than a small part of a grid cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deviation_at: Option<[f64; 3]>,
    /// Farthest sampled vertex of an imported mesh from the built surface, in meters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_detail_loss: Option<f64>,
    /// What each `paint` and each colored cut covers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<ColorReport>,
    /// All lines of text, whether put on, cut in, or painted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub texts: Vec<TextReport>,
    /// What was done that was not written, such as points that had to move.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Problems worth fixing, such as features too small for the resolution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Everything a recipe describes.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltModel {
    /// Meshed parts in recipe order.
    pub parts: Vec<BuiltPart>,
    /// Motions, with tracks naming parts.
    pub animations: Vec<Clip<String>>,
}

/// Build every part of a recipe, taking `mesh` shapes from `meshes`.
pub fn build_recipe(recipe: &Recipe, meshes: &MeshSource<'_>) -> Result<BuiltModel, SolidError> {
    rebuild_recipe(recipe, meshes, &|_| None)
}

/// Like [`build_recipe`], but without meshing the parts that `known` has a report for.
///
/// It is asked for the [`Part::key`] of every part. The caller must have the mesh as well,
/// as only the report comes back.
pub fn rebuild_recipe(
    recipe: &Recipe,
    meshes: &MeshSource<'_>,
    known: &dyn Fn(&str) -> Option<PartReport>,
) -> Result<BuiltModel, SolidError> {
    let parts = recipe.parts(meshes)?;
    let animations = recipe.animations(&parts)?;
    let parts: Vec<_> = parts
        .iter()
        .map(|part| {
            let key = part.key();
            let report = part.shape.as_ref().and_then(|_| known(&key));
            (part, key, report)
        })
        .collect();
    // Meshing takes long, so look for mistakes in every part before starting with it.
    let mut mistakes = parallel_map(&parts, |(part, _, report)| {
        let shape = part.shape.as_ref().filter(|_| report.is_none())?;
        let mistake = mesher::check(shape, part.resolution).err()?;
        Some(SolidError::new(&part.path, mistake))
    })
    .into_iter()
    .flatten();
    if let Some(mut first) = mistakes.next() {
        for other in mistakes {
            first.message += &format!("\n{other}");
        }
        return Err(first);
    }
    let parts = parallel_map(&parts, |(part, key, report)| {
        build_part(part, key, report.as_ref())
    })
    .into_iter()
    .collect::<Result<_, _>>()?;
    Ok(BuiltModel { parts, animations })
}

fn build_part(part: &Part, key: &str, known: Option<&PartReport>) -> Result<BuiltPart, SolidError> {
    let solid = part.shape.as_ref().map(|shape| {
        let (mesh, report) = match known {
            Some(report) => (None, report.clone()),
            None => named(&part.name, || build_solid(part, shape))
                .map(|(mesh, report)| (Some(mesh), report))?,
        };
        let key = key.to_string();
        Ok(BuiltSolid { key, mesh, report })
    });
    let solid = solid.transpose()?;
    Ok(BuiltPart {
        name: part.name.clone(),
        surface: part.surface.clone(),
        parent: part.parent.clone(),
        joint: part.joint.clone(),
        pins: part.pins.clone(),
        gearings: part.gearings.clone(),
        pivot: part.pivot,
        solid,
    })
}

/// How often to build a part again without a text or hole that did not fit, before all are left
/// in it.
const RETRIES: usize = 2;

fn build_solid(part: &Part, shape: &Shape) -> Result<(MeshAssetData, PartReport), SolidError> {
    // Texts and holes that have to go the usual way.
    let (mut left, mut failed) = (HashSet::new(), 0);
    loop {
        let plan = stamp::plan(part, shape, &mut left);
        let built = match &plan {
            Some(plan) => mesh_solid(part, &plan.base, &plan.areas, Some((plan, shape)))?,
            None => mesh_solid(part, shape, &part.areas().collect::<Vec<_>>(), None)?,
        };
        match built {
            Ok((mesh, mut report)) => {
                report.texts = stamp::texts(part, shape, plan.as_ref());
                report.notes = shape.notes();
                return Ok((mesh, report));
            }
            Err(number) => left.insert(number),
        };
        failed += 1;
        if failed > RETRIES {
            left.extend(0..usize::from(u16::MAX));
        }
    }
}

/// What `stamps` puts on gives the shape next to it. The inner error is the number of a text
/// that does not fit.
fn mesh_solid(
    part: &Part,
    shape: &Shape,
    areas: &[paint::Area],
    stamps: Option<(&stamp::Plan, &Shape)>,
) -> Result<Result<(MeshAssetData, PartReport), usize>, SolidError> {
    let solid = mesher::polygonize(shape, part.resolution)
        .map_err(|message| SolidError::new(&part.path, message))?;
    let cell_size = solid.cell_size;
    let mut warnings = Vec::new();
    let mut fine = solid.mesh;
    let whole = local::Nearby::new(shape, &fine.positions, cell_size);
    let (mut looks, mut colors) = (Vec::new(), Vec::new());
    if !areas.is_empty() {
        let (found, seen, unseen) = paint::apply(&mut fine, &whole, areas, cell_size);
        (looks, colors) = (found, seen);
        warnings.extend(unseen.into_iter().map(|path| {
            format!("the color of `{path}` is not seen: it is on no surface of the part")
        }));
    }
    flat::merge(&mut fine, cell_size);
    let deviation = |mesh: &Indexed| {
        let centers = mesh.triangles.iter().map(|t| {
            let corners = t.iter().map(|&i| mesh.positions[i as usize]);
            corners.sum::<Vec3>() / 3.0
        });
        let points: Vec<Vec3> = centers.chain(mesh.positions.iter().copied()).collect();
        let off = parallel_map(&points, |p| whole.distance(*p).abs());
        let most = off.into_iter().zip(points);
        most.fold((0.0, Vec3::ZERO), |a, b| if b.0 > a.0 { b } else { a })
    };
    let mut shares = refine::refine(&mut fine, &whole, cell_size);
    let mut normals = shading::corner_normals(&fine, &whole, cell_size);
    bends::cut(&mut fine, &mut shares, &mut normals, &whole, cell_size);
    let mut indexed = decimate::decimate(fine.clone(), &shares, cell_size * 0.15, &normals);
    let (mut max_deviation, mut worst) = deviation(&indexed);
    if max_deviation > cell_size * 0.75 {
        // Where thin things cross, the other side is as close as what may be off.
        let careful = decimate::decimate(fine, &shares, cell_size * 0.02, &normals);
        let better = deviation(&careful);
        if better.0 < max_deviation * 0.8 {
            indexed = careful;
            (max_deviation, worst) = better;
        }
    }
    if max_deviation > cell_size * 1.5 {
        warnings.push(format!(
            "the mesh is up to {max_deviation:.6} m off around {}, as with thin things that \
             cross. Raise `resolution` (max {MAX_RESOLUTION}) or make them thicker.",
            place(worst)
        ));
    }
    separate(&mut indexed, cell_size);
    let count = indexed.triangles.len();
    mend::mend(&mut indexed, count, cell_size);
    let mut normals = Vec::new();
    if let Some((stamps, all)) = stamps {
        let stamped = match stamps.apply(&mut indexed, &mut looks, all, cell_size) {
            Ok(stamped) => stamped,
            Err(number) => return Ok(Err(number)),
        };
        normals = stamped.normals;
        colors.extend(stamped.colors);
        mend::mend(&mut indexed, stamped.first, cell_size);
    }
    let report = analyze::analyze_indexed(&indexed);

    warnings.extend(shape.folds(&|p, size| whole.distance(p).abs() < size));
    let smallest = shape.smallest_feature();
    if smallest < cell_size * 2.0 {
        let small = shape.smallest_place();
        warnings.push(format!(
            "smallest feature is {smallest:.6} m, of the {} around {}, but the grid cell is \
             {cell_size:.6} m; \
             it may be missing or distorted. Raise `resolution` (max {MAX_RESOLUTION}) or \
             split the detail into its own part.",
            small.0,
            place(small.1)
        ));
    }
    if report.shells > 1 {
        warnings.push(format!(
            "the part has {} separate surfaces. Besides the largest: {}. Check that this is \
             intended.",
            report.shells,
            others(&indexed)
        ));
    }
    // Compare the other way round too: imported detail finer than the grid is
    // missing from the result, which `max_deviation` cannot see.
    let kept: Vec<Vec3> = shape
        .mesh_points(4000)
        .into_iter()
        .filter(|p| shape.distance(*p).abs() < cell_size * 1e-3)
        .collect();
    let mut mesh = shading::render_mesh(
        &indexed,
        &whole,
        cell_size,
        part.surface.texture.as_ref(),
        &normals,
    );
    mesh.areas = shading::areas(&indexed, &looks, &part.surface);
    if let Some((at, off)) = missing(&solid.lost, &mesh, cell_size) {
        warnings.push(format!(
            "something too thin for the grid is missing around {}, up to \
             {off:.6} m from what was built. Make it thicker than {:.6} m, raise `resolution` \
             (max {MAX_RESOLUTION}), or split it into its own part.",
            place(at),
            cell_size * mesher::THINNEST
        ));
    }
    if report.watertight && !analyze_mesh(&mesh).watertight {
        warnings.push(
            "the solid touches itself along an edge or at a point, which slicers and physics \
             engines may reject. Overlap the pieces slightly or leave a gap."
                .into(),
        );
    }
    let max_detail_loss = if kept.is_empty() {
        None
    } else {
        let built = MeshField::new(&mesh).map_err(|err| SolidError::new(&part.path, err))?;
        Some(kept.iter().map(|p| built.unsigned(*p)).fold(0.0, f64::max))
    };
    if let Some(loss) = max_detail_loss.filter(|loss| *loss > cell_size) {
        warnings.push(format!(
            "imported detail up to {loss:.6} m from the built surface was lost; raise \
             `resolution` (max {MAX_RESOLUTION}) or cut the mesh into several parts."
        ));
    }
    let report = PartReport {
        mesh: report,
        cell_size,
        max_deviation,
        max_deviation_at: (max_deviation > cell_size * 0.1).then(|| worst.to_array()),
        max_detail_loss,
        colors,
        texts: Vec::new(),
        notes: Vec::new(),
        warnings,
    };
    Ok(Ok((mesh, report)))
}

fn place(at: Vec3) -> String {
    // Adding 0 makes -0 a plain 0.
    let [x, y, z] = at.to_array().map(|v| (v * 1e4).round() / 1e4 + 0.0);
    format!("[{x:.4}, {y:.4}, {z:.4}]")
}

/// Says what and where the surfaces are, apart from the largest.
fn others(mesh: &Indexed) -> String {
    /// So many are told in full.
    const TOLD: usize = 3;
    let shells = analyze::shells(mesh);
    let mut told: Vec<String> = shells
        .iter()
        .skip(1)
        .take(TOLD)
        .map(|shell| {
            let kind = if shell.volume < 0.0 {
                "a closed cavity"
            } else {
                "a piece on its own"
            };
            let across = (shell.max - shell.min).max_element();
            let at = place((shell.min + shell.max) * 0.5);
            format!("{kind}, {across:.4} m across, around {at}")
        })
        .collect();
    if shells.len() > TOLD + 1 {
        told.push(format!("{} smaller ones", shells.len() - TOLD - 1));
    }
    told.join("; ")
}

/// Move neighbors apart that are at the same place, as the two sides of a tip can be.
/// Triangles between them would have no area.
fn separate(mesh: &mut Indexed, cell: f64) {
    let close = |mesh: &Indexed, a: u32, b: u32| {
        let [a, b] = [a, b].map(|v| mesh.positions[v as usize]);
        a.distance(b) < cell * 1e-4
    };
    let sides = |t: &[u32; 3]| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
    let twins: Vec<_> = (mesh.triangles.iter().flat_map(sides))
        .filter(|(a, b)| a < b && close(mesh, *a, *b))
        .collect();
    for (a, b) in twins {
        if !close(mesh, a, b) {
            continue;
        }
        let around = mesh.triangles.iter().filter(|t| t.contains(&b)).flatten();
        let place = mesh.positions[b as usize];
        let ways = around.map(|v| mesh.positions[*v as usize] - place);
        let way = ways.sum::<Vec3>().unit_or(Vec3::ZERO);
        mesh.positions[b as usize] += way * (cell * 1e-3);
    }
}

/// The place farthest from the mesh, if it is far enough to be missed, and how far.
fn missing(lost: &[Vec3], mesh: &MeshAssetData, cell: f64) -> Option<(Vec3, f64)> {
    if lost.is_empty() {
        return None;
    }
    let field = MeshField::new(mesh).ok()?;
    let off = parallel_map(lost, |p| (*p, field.unsigned(*p)));
    let farthest = off.into_iter().max_by(|a, b| a.1.total_cmp(&b.1));
    farthest.filter(|(_, off)| *off > cell)
}

pub(crate) use c3d_core::math::DVec3 as Vec3;

/// Triangle mesh with shared vertices, before crease splitting.
#[derive(Debug, Clone, Default)]
pub(crate) struct Indexed {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Look of each triangle, 0 being that of the part. Empty if all have that.
    pub labels: Vec<u32>,
}

#[cfg(test)]
mod tests;
