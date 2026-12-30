//! Parametric solid modeling driven by JSON recipes.
//!
//! A [`Recipe`] is plain data: named parameters plus parts built from
//! constructive solid operations. [`build_recipe`] evaluates it as a signed
//! distance field, so booleans never fail on coplanar or touching faces, and
//! polygonizes the result into closed, edge-manifold triangle meshes with sharp
//! features preserved.

#![warn(missing_docs)]

mod analyze;
mod blend;
mod decimate;
mod expr;
mod field;
mod gear;
mod local;
mod mesher;
mod outline;
mod paint;
mod polygon;
mod recipe;
mod seam;
mod shading;
mod shape;
mod tube;
mod wide;

use c3d_animation::Clip;
use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::DVec3;
use c3d_core::parallel::parallel_map;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use analyze::{analyze_mesh, MeshReport};
pub use field::MeshField;
pub use recipe::{
    Joint, JointKind, Part, PartGearing, PartPin, Recipe, Surface, Texture, TextureSource,
    DEFAULT_RESOLUTION, MAX_RESOLUTION, MIN_RESOLUTION,
};
pub use shape::{MeshSource, Shape};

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
    /// Farthest sampled vertex of an imported mesh from the built surface, in meters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_detail_loss: Option<f64>,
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
            None => build_solid(part, shape).map(|(mesh, report)| (Some(mesh), report))?,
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

fn build_solid(part: &Part, shape: &Shape) -> Result<(MeshAssetData, PartReport), SolidError> {
    let solid = mesher::polygonize(shape, part.resolution)
        .map_err(|message| SolidError::new(&part.path, message))?;
    let cell_size = solid.cell_size;
    let mut warnings = Vec::new();
    let mut fine = solid.mesh;
    let areas: Vec<_> = part.areas().collect();
    let mut looks = Vec::new();
    if !areas.is_empty() {
        let (found, unseen) = paint::apply(&mut fine, shape, &areas, cell_size);
        looks = found;
        warnings.extend(unseen.into_iter().map(|path| {
            format!("the color of `{path}` is not seen: it is on no surface of the part")
        }));
    }
    let indexed = decimate::decimate(fine, cell_size * 0.2);
    let report = analyze::analyze_indexed(&indexed);

    let centers = indexed.triangles.iter().map(|t| {
        let corners = t.iter().map(|&i| indexed.positions[i as usize]);
        corners.sum::<Vec3>() / 3.0
    });
    let points: Vec<Vec3> = centers.chain(indexed.positions.iter().copied()).collect();
    let max_deviation = parallel_map(&points, |p| shape.distance(*p).abs())
        .into_iter()
        .fold(0.0, f64::max);

    let whole = local::Local::whole(shape);
    warnings.extend(shape.folds(&|p, size| whole.distance(p).abs() < size));
    let smallest = shape.smallest_feature();
    if smallest < cell_size * 2.0 {
        warnings.push(format!(
            "smallest feature is {smallest:.6} m but the grid cell is {cell_size:.6} m; \
             it may be missing or distorted. Raise `resolution` (max {MAX_RESOLUTION}) or \
             split the detail into its own part."
        ));
    }
    if report.shells > 1 {
        warnings.push(format!(
            "the part has {} separate surfaces: either disconnected pieces or closed \
             internal cavities. Check that this is intended.",
            report.shells
        ));
    }
    // Compare the other way round too: imported detail finer than the grid is
    // missing from the result, which `max_deviation` cannot see.
    let kept: Vec<Vec3> = shape
        .mesh_points(4000)
        .into_iter()
        .filter(|p| shape.distance(*p).abs() < cell_size * 1e-3)
        .collect();
    let mut mesh = shading::render_mesh(&indexed, shape, cell_size, part.surface.texture.as_ref());
    mesh.areas = shading::areas(&indexed, &looks, &part.surface);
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
        max_detail_loss,
        warnings,
    };
    Ok((mesh, report))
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
