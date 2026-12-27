use std::collections::{BTreeMap, BTreeSet};

use c3d_texture::Pattern;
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
    /// Look of the surface.
    pub surface: Surface,
    /// Grid cells along the longest axis.
    pub resolution: u32,
    /// Solid to mesh.
    pub shape: Shape,
    pub(crate) path: String,
}

/// Look of a part.
#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    /// Linear RGBA base color; multiplies the texture.
    pub color: [f32; 4],
    /// 0 for plastic, wood, paint; 1 for bare metal.
    pub metallic: f32,
    /// 0 for mirror-like, 1 for matte.
    pub roughness: f32,
    /// Linear RGB light given off.
    pub emissive: [f32; 3],
    /// Optional texture, projected from six sides.
    pub texture: Option<Texture>,
}

/// Texture applied to a part.
#[derive(Debug, Clone, PartialEq)]
pub struct Texture {
    /// Where the pixels come from.
    pub source: TextureSource,
    /// Width of one tile in meters; without it, one tile covers each side.
    pub size: Option<f64>,
    /// Quarter turns of the texture on every side.
    pub turned: bool,
}

/// Origin of texture pixels.
#[derive(Debug, Clone, PartialEq)]
pub enum TextureSource {
    /// Generated tile with two linear RGB colors.
    Pattern(Pattern, [[f32; 3]; 2]),
    /// Imported image by name.
    Image(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTexture {
    pattern: Option<Pattern>,
    image: Option<String>,
    colors: Option<[[f32; 3]; 2]>,
    size: Option<f64>,
    #[serde(default)]
    turned: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPart {
    name: String,
    #[serde(default)]
    color: Option<Vec<f32>>,
    #[serde(default)]
    metallic: f32,
    roughness: Option<f32>,
    #[serde(default)]
    emissive: [f32; 3],
    texture: Option<Value>,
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
                None if raw.texture.is_some() => [1.0; 4],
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
            let roughness = raw.roughness.unwrap_or(0.6);
            for (key, value) in [("metallic", raw.metallic), ("roughness", roughness)] {
                if !(0.0..=1.0).contains(&value) {
                    return Err(SolidError::new(
                        format!("{path}.{key}"),
                        format!("must be 0 to 1, got {value}"),
                    ));
                }
            }
            if raw.emissive.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(SolidError::new(
                    format!("{path}.emissive"),
                    "components must be in 0..1",
                ));
            }
            let texture = raw
                .texture
                .map(|value| parse_texture(value, &format!("{path}.texture")))
                .transpose()?;
            parts.push(Part {
                name: raw.name,
                surface: Surface {
                    color,
                    metallic: raw.metallic,
                    roughness,
                    emissive: raw.emissive,
                    texture,
                },
                resolution,
                shape: Shape::parse(raw.shape, &format!("{path}.shape"), meshes)?,
                path,
            });
        }
        Ok(parts)
    }
}

fn parse_texture(value: Value, path: &str) -> Result<Texture, SolidError> {
    let fail = |message: &str| SolidError::new(path, message);
    let raw: RawTexture = serde_json::from_value(value).map_err(|err| fail(&err.to_string()))?;
    let source = match (raw.pattern, raw.image) {
        (Some(pattern), None) => {
            let colors = raw.colors.unwrap_or(pattern.default_colors());
            if colors.iter().flatten().any(|c| !(0.0..=1.0).contains(c)) {
                return Err(fail("`colors` must be in 0..1, not 0..255"));
            }
            TextureSource::Pattern(pattern, colors)
        }
        (None, Some(_)) if raw.colors.is_some() => {
            return Err(fail(
                "`colors` only applies to patterns; tint images with the part's `color`",
            ))
        }
        (None, Some(image)) => TextureSource::Image(image),
        _ => return Err(fail("give either `pattern` or `image`")),
    };
    if raw.size.is_some_and(|size| size <= 0.0) {
        return Err(fail("`size` must be greater than 0"));
    }
    Ok(Texture {
        source,
        size: raw.size,
        turned: raw.turned,
    })
}
