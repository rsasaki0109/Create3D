use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{expr, MeshSource, Shape, SolidError};

/// Grid cells along the longest axis when a recipe does not say.
pub const DEFAULT_RESOLUTION: u32 = 96;
/// Coarsest accepted resolution.
pub const MIN_RESOLUTION: u32 = 8;
/// Finest accepted resolution.
pub const MAX_RESOLUTION: u32 = 320;
const MAX_PARTS: usize = 256;

/// A parametric model as written by its author, expressions included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Model name; rebuilding a recipe with the same name updates the model in place.
    pub name: String,
    /// Named numbers or expressions usable anywhere as `"=name * 2"`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub parameters: Map<String, Value>,
    /// Default grid resolution for all parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<u32>,
    /// Parts, each a single-material solid.
    pub parts: Vec<Value>,
}

/// One part with every expression evaluated.
#[derive(Debug, Clone)]
pub struct Part {
    /// Part name.
    pub name: String,
    /// Linear RGBA base color.
    pub color: [f32; 4],
    /// Grid cells along the longest axis.
    pub resolution: u32,
    /// Solid to mesh.
    pub shape: Shape,
    pub(crate) path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPart {
    name: String,
    #[serde(default)]
    color: Option<Vec<f32>>,
    #[serde(default)]
    resolution: Option<u32>,
    shape: Value,
}

impl Recipe {
    /// Parse a recipe from JSON.
    pub fn from_value(value: Value) -> Result<Self, SolidError> {
        serde_json::from_value(value).map_err(|err| SolidError::new("recipe", err.to_string()))
    }

    /// Evaluated parameter values.
    pub fn parameter_values(&self) -> Result<BTreeMap<String, f64>, SolidError> {
        expr::resolve_parameters(&self.parameters)
    }

    /// Evaluate expressions and validate every part.
    pub fn parts(&self, meshes: &MeshSource<'_>) -> Result<Vec<Part>, SolidError> {
        if self.name.trim().is_empty() {
            return Err(SolidError::new("name", "must not be empty"));
        }
        if self.parts.is_empty() || self.parts.len() > MAX_PARTS {
            return Err(SolidError::new(
                "parts",
                format!("expected 1 to {MAX_PARTS} parts, got {}", self.parts.len()),
            ));
        }
        let parameters = self.parameter_values()?;
        let mut names = BTreeSet::new();
        let mut parts = Vec::with_capacity(self.parts.len());
        for (index, raw) in self.parts.iter().enumerate() {
            let path = format!("parts[{index}]");
            let mut value = raw.clone();
            expr::substitute(&mut value, &parameters, &path)?;
            let raw: RawPart = serde_json::from_value(value)
                .map_err(|err| SolidError::new(&path, err.to_string()))?;
            if raw.name.trim().is_empty() || !names.insert(raw.name.clone()) {
                return Err(SolidError::new(
                    format!("{path}.name"),
                    format!(
                        "part names must be unique and non-empty, got `{}`",
                        raw.name
                    ),
                ));
            }
            let resolution = raw
                .resolution
                .or(self.resolution)
                .unwrap_or(DEFAULT_RESOLUTION);
            if !(MIN_RESOLUTION..=MAX_RESOLUTION).contains(&resolution) {
                return Err(SolidError::new(
                    format!("{path}.resolution"),
                    format!("must be {MIN_RESOLUTION} to {MAX_RESOLUTION}, got {resolution}"),
                ));
            }
            let color = match raw.color.as_deref() {
                None => [0.72, 0.74, 0.78, 1.0],
                Some([r, g, b]) => [*r, *g, *b, 1.0],
                Some([r, g, b, a]) => [*r, *g, *b, *a],
                Some(_) => {
                    return Err(SolidError::new(
                        format!("{path}.color"),
                        "expected [r, g, b] or [r, g, b, a] in 0..1",
                    ))
                }
            };
            if color.iter().any(|c| !(0.0..=1.0).contains(c)) {
                return Err(SolidError::new(
                    format!("{path}.color"),
                    "components must be in 0..1, not 0..255",
                ));
            }
            parts.push(Part {
                name: raw.name,
                color,
                resolution,
                shape: Shape::parse(raw.shape, &format!("{path}.shape"), meshes)?,
                path,
            });
        }
        Ok(parts)
    }
}
