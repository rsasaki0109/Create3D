//! Parametric solid modeling driven by JSON recipes.
//!
//! A [`Recipe`] is plain data: named parameters plus parts built from
//! constructive solid operations. [`build_recipe`] evaluates it as a signed
//! distance field, so booleans never fail on coplanar or touching faces, and
//! polygonizes the result into closed, edge-manifold triangle meshes with sharp
//! features preserved.

#![warn(missing_docs)]

mod analyze;
mod decimate;
mod expr;
mod mesher;
mod recipe;
mod shading;
mod shape;

use c3d_asset_mesh::MeshAssetData;
use serde::Serialize;
use thiserror::Error;

pub use analyze::{analyze_mesh, MeshReport};
pub use recipe::{Part, Recipe, DEFAULT_RESOLUTION, MAX_RESOLUTION, MIN_RESOLUTION};
pub use shape::Shape;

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
    /// Linear RGBA base color.
    pub color: [f32; 4],
    /// Render mesh with vertices split along creases.
    pub mesh: MeshAssetData,
    /// Measurements of the solid.
    pub report: PartReport,
}

/// Measurements reported back to the author of a part.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartReport {
    /// Topology and size of the final mesh.
    #[serde(flatten)]
    pub mesh: MeshReport,
    /// Edge length of the sampling grid, in meters.
    pub cell_size: f64,
    /// Largest sampled distance between the mesh and the exact shape, in meters.
    pub max_deviation: f64,
    /// Problems worth fixing, such as features too small for the resolution.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Build every part of a recipe.
pub fn build_recipe(recipe: &Recipe) -> Result<Vec<BuiltPart>, SolidError> {
    recipe.parts()?.iter().map(build_part).collect()
}

fn build_part(part: &Part) -> Result<BuiltPart, SolidError> {
    let solid = mesher::polygonize(&part.shape, part.resolution)
        .map_err(|message| SolidError::new(&part.path, message))?;
    let cell_size = solid.cell_size;
    let indexed = decimate::decimate(solid.mesh, cell_size * 0.2);
    let report = analyze::analyze_indexed(&indexed);

    let max_deviation = indexed
        .triangles
        .iter()
        .map(|t| {
            let centroid = t
                .iter()
                .map(|&i| indexed.positions[i as usize])
                .sum::<Vec3>()
                / 3.0;
            centroid
        })
        .chain(indexed.positions.iter().copied())
        .map(|p| part.shape.distance(p).abs())
        .fold(0.0, f64::max);

    let mut warnings = Vec::new();
    let smallest = part.shape.smallest_feature();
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
    let mesh = shading::render_mesh(&indexed, &part.shape, cell_size);
    if report.watertight && !analyze_mesh(&mesh).watertight {
        warnings.push(
            "the solid touches itself along an edge or at a point, which slicers and physics \
             engines may reject. Overlap the pieces slightly or leave a gap."
                .into(),
        );
    }
    Ok(BuiltPart {
        name: part.name.clone(),
        color: part.color,
        mesh,
        report: PartReport {
            mesh: report,
            cell_size,
            max_deviation,
            warnings,
        },
    })
}

pub(crate) use c3d_core::math::DVec3 as Vec3;

/// Triangle mesh with shared vertices, before crease splitting.
#[derive(Debug, Clone, Default)]
pub(crate) struct Indexed {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
}

#[cfg(test)]
mod tests;
