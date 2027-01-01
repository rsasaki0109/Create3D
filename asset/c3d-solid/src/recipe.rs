use std::collections::{BTreeMap, BTreeSet};

use c3d_animation::{
    check_holds, formula_keys, placed, solve, Channel, Clip, Gearing, Goal, Held, Hold, Link,
    LinkJoint, Motion, Pin, Reach, Track,
};
use c3d_core::math::DMat4;
use c3d_texture::Pattern;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::along::{Clock, Led};
use crate::gear::Contact;
use crate::paint::Area;
use crate::shape::Named;
use crate::thread::PlacedThread;
use crate::{expr, MeshAssetData, MeshSource, PartReport, Shape, SolidError, Vec3};

/// Grid cells along the longest axis when a recipe does not say.
pub const DEFAULT_RESOLUTION: u32 = 96;
/// Coarsest accepted resolution.
pub const MIN_RESOLUTION: u32 = 8;
/// Finest accepted resolution.
pub const MAX_RESOLUTION: u32 = 320;
const MAX_PARTS: usize = 256;
/// Threads need so many to have their shape.
const CELLS_PER_PITCH: f64 = 8.0;
/// So many make the ends of holes clean, too.
const BEST_PER_PITCH: f64 = 14.0;
/// How many cells the surface of a part may be in for that.
const SURFACE_CELLS: f64 = 3e5;

/// A parametric model as written by its author, expressions included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// Model name; rebuilding a recipe with the same name updates the model in place.
    pub name: String,
    /// Named numbers or expressions usable anywhere as `"=name * 2"`.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub parameters: Map<String, Value>,
    /// Named shapes, for use by name wherever a shape is expected.
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub shapes: Map<String, Value>,
    /// Default grid resolution for all parts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<u32>,
    /// Parts, each a solid of its own.
    pub parts: Vec<Value>,
    /// Named motions of jointed parts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<Value>,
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
    /// Solid to mesh, in model coordinates with every joint at 0. A part without one is
    /// invisible and only carries others.
    pub shape: Option<Shape>,
    /// Shapes that only color the surface in or on them.
    pub paint: Vec<Shape>,
    /// Part that carries this one.
    pub parent: Option<String>,
    /// How the part moves against its parent.
    pub joint: Option<Joint>,
    /// Parts that it is pinned to, besides hanging off its parent.
    pub pins: Vec<PartPin>,
    /// Joints that move in a fixed ratio because of this part.
    pub gearings: Vec<PartGearing>,
    /// What it is geared to, as written.
    geared: Vec<RawGeared>,
    /// Joints that turn and go along their axis at once.
    screws: Vec<Screw>,
    /// Point that the part moves around: that of its own joint or `move`, or else of the closest
    /// part that carries it and has one.
    pub pivot: Vec3,
    /// The point that a `move` leads.
    led: Option<Vec3>,
    /// The evaluated shape, as text.
    source: String,
    /// Name before `repeat` numbered it, and the number.
    copy: Option<(String, usize)>,
    /// Names of the joints, if given, and the parts that got them.
    joints: Vec<(String, String)>,
    pub(crate) path: String,
}

impl Part {
    /// Mesh it as [`crate::build_recipe`] does. None if it is invisible.
    pub fn build(&self) -> Option<Result<(MeshAssetData, PartReport), SolidError>> {
        let shape = self.shape.as_ref()?;
        Some(crate::build_solid(self, shape))
    }

    /// Areas of the surface with a look of their own.
    pub(crate) fn areas(&self) -> impl Iterator<Item = Area> + '_ {
        let of_shape = self.shape.iter().filter(|shape| shape.has_paint());
        let painted = self.paint.iter().filter_map(Shape::as_paint);
        of_shape.flat_map(Shape::areas).chain(painted)
    }

    /// Name for the mesh and its measurements. Parts with the same key get the same ones,
    /// around their pivots, no matter what the parts are called or look like.
    pub fn key(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        // Another version of this code may build another mesh.
        hasher.update(env!("C3D_SOLID_CODE").as_bytes());
        hasher.update(&self.resolution.to_le_bytes());
        for value in self.pivot.to_array() {
            hasher.update(&value.to_le_bytes());
        }
        // Textures need UVs, which depend on how they are laid out, but not on the picture.
        let layout = self.surface.texture.as_ref().map(|t| (t.size, t.turned));
        hasher.update(format!("{layout:?}\n{}\n", self.source).as_bytes());
        if self.areas().next().is_some() {
            // They take over what they do not say themselves.
            let shared = [self.surface.metallic, self.surface.roughness];
            hasher.update(format!("{shared:?}").as_bytes());
        }
        for mesh in self.shape.iter().chain(&self.paint).flat_map(Shape::meshes) {
            hasher.update(mesh.digest().as_bytes());
        }
        hasher.finalize().to_string()
    }
}

/// Single-axis joint between a part and its parent.
///
/// A part with several joints becomes a chain: an invisible part carries each joint but
/// the last.
#[derive(Debug, Clone, PartialEq)]
pub struct Joint {
    /// Turning or sliding.
    pub kind: JointKind,
    /// A point on the axis, in model coordinates.
    pub at: Vec3,
    /// Unit axis in model coordinates.
    pub axis: Vec3,
    /// Allowed range in radians or meters, always including 0.
    pub limits: Option<[f64; 2]>,
}

/// A point where a part stays together with another one while both move.
#[derive(Debug, Clone, PartialEq)]
pub struct PartPin {
    /// Name of the other part.
    pub to: String,
    /// The point, in model coordinates.
    pub at: Vec3,
    /// Unit direction in which the point may slide, fixed to the other part.
    pub slide: Option<Vec3>,
}

/// Joints that move in a fixed ratio, as through gears, belts, or screws.
#[derive(Debug, Clone, PartialEq)]
pub struct PartGearing {
    /// Name of the other part.
    pub to: String,
    /// Names of parts and factors. The values of their joints, in radians or meters, times
    /// these add up to 0.
    pub terms: Vec<(String, f64)>,
}

/// Motion a joint allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JointKind {
    /// Turns about the axis; recipes use degrees.
    Revolute,
    /// Slides along the axis; recipes use meters.
    Prismatic,
}

impl JointKind {
    /// Factor from recipe units to radians or meters.
    pub fn unit(self) -> f64 {
        match self {
            JointKind::Revolute => std::f64::consts::PI / 180.0,
            JointKind::Prismatic => 1.0,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawJoint {
    name: Option<String>,
    #[serde(rename = "type")]
    kind: RawKind,
    #[serde(default)]
    at: [f64; 3],
    axis: Value,
    limits: Option<[f64; 2]>,
    pitch: Option<f64>,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum RawKind {
    Revolute,
    Prismatic,
    Screw,
}

/// A `screw` joint is two: one that slides, on an invisible part, and one that turns.
#[derive(Debug, Clone)]
struct Screw {
    /// Names of the parts with these joints.
    slides: String,
    turns: String,
    /// Way per turn, if given.
    pitch: Option<f64>,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPin {
    to: String,
    at: [f64; 3],
    slide: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGeared {
    to: String,
    ratio: Option<f64>,
    joint: Option<Value>,
    to_joint: Option<Value>,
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
    shape: Option<Value>,
    #[serde(default)]
    paint: Vec<Value>,
    parent: Option<String>,
    joint: Option<Value>,
    pin: Option<Value>,
    geared: Option<Value>,
}

pub(crate) const COLOR_FORM: &str = "expected [r, g, b] or [r, g, b, a] in 0..1";

/// Color with opacity, from three or four numbers.
pub(crate) fn color(values: &[f32]) -> Result<[f32; 4], &'static str> {
    let color = match values {
        [r, g, b] => [*r, *g, *b, 1.0],
        [r, g, b, a] => [*r, *g, *b, *a],
        _ => return Err(COLOR_FORM),
    };
    if color.iter().any(|c| !(0.0..=1.0).contains(c)) {
        return Err("components must be in 0..1, not 0..255");
    }
    Ok(color)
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
        if let Some(name) = self.shapes.keys().find(|name| !valid_name(name)) {
            return Err(SolidError::new(
                "shapes",
                format!("`{name}` is no name: use up to 64 letters, digits, `-`, and `_`"),
            ));
        }
        let mut names = BTreeSet::new();
        let mut parts = Vec::with_capacity(self.parts.len());
        for (index, raw) in self.parts.iter().enumerate() {
            let path = format!("parts[{index}]");
            let mut raw = raw.clone();
            let repeat = raw.as_object_mut().and_then(|part| part.remove("repeat"));
            for copy in copies(repeat, &parameters, &path)? {
                let path = copy.map_or(path.clone(), |i| format!("{path}(i={i})"));
                let mut value = raw.clone();
                substitute_copy(&mut value, &parameters, copy, &path)?;
                let mut raw: RawPart = serde_json::from_value(value)
                    .map_err(|err| SolidError::new(&path, err.to_string()))?;
                let base = raw.name.clone();
                if let Some(i) = copy {
                    raw.name = format!("{base}_{i}");
                }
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
                    Some(values) => color(values)
                        .map_err(|message| SolidError::new(format!("{path}.color"), message))?,
                };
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
                let mut source = raw.shape.as_ref().map(Value::to_string).unwrap_or_default();
                if !raw.paint.is_empty() {
                    source += &Value::from(raw.paint.clone()).to_string();
                }
                let mut named = Named::new(&self.shapes, with_copy(&parameters, copy));
                let shape = raw
                    .shape
                    .map(|shape| {
                        Shape::parse_named(shape, &format!("{path}.shape"), meshes, &mut named)
                    })
                    .transpose()
                    .map_err(|err| {
                        SolidError::new(err.path, format!("part `{}`: {}", raw.name, err.message))
                    })?;
                let resolution = shape
                    .as_ref()
                    .map_or(resolution, |shape| for_threads(shape, resolution));
                let paint = raw.paint.into_iter().enumerate().map(|(i, value)| {
                    let path = format!("{path}.paint[{i}]");
                    if shape.is_none() {
                        return Err(SolidError::new(path, "the part has no `shape` to paint"));
                    }
                    let shape = Shape::parse_named(value, &path, meshes, &mut named)?;
                    if shape.as_paint().is_none() {
                        return Err(SolidError::new(path, "needs a `color`"));
                    }
                    Ok(shape)
                });
                let paint = paint.collect::<Result<Vec<_>, _>>()?;
                source += &named.source();
                let mut part = Part {
                    name: raw.name,
                    surface: Surface {
                        color,
                        metallic: raw.metallic,
                        roughness,
                        emissive: raw.emissive,
                        texture,
                    },
                    resolution,
                    shape,
                    paint,
                    parent: raw.parent,
                    joint: None,
                    pins: Vec::new(),
                    gearings: Vec::new(),
                    geared: Vec::new(),
                    screws: Vec::new(),
                    pivot: Vec3::ZERO,
                    led: None,
                    source,
                    copy: copy.map(|i| (base, i)),
                    joints: Vec::new(),
                    path,
                };
                let joints = match raw.joint {
                    Some(Value::Array(joints)) => (joints, true),
                    joint => (joint.into_iter().collect(), false),
                };
                for carrier in chain(&mut part, joints.0, joints.1)? {
                    if !names.insert(carrier.name.clone()) {
                        return Err(SolidError::new(
                            carrier.path,
                            format!(
                                "this joint needs an invisible part `{}`, but there is a part \
                                 with that name; rename one",
                                carrier.name
                            ),
                        ));
                    }
                    parts.push(carrier);
                }
                part.pins = one_or_more(raw.pin, &format!("{}.pin", part.path), parse_pin)?;
                part.geared = one_or_more(
                    raw.geared,
                    &format!("{}.geared", part.path),
                    |value, path| {
                        serde_json::from_value(value)
                            .map_err(|err| SolidError::new(path, err.to_string()))
                    },
                )?;
                parts.push(part);
                if parts.len() > MAX_PARTS {
                    return Err(SolidError::new(
                        &parts[MAX_PARTS].path,
                        format!("over {MAX_PARTS} parts after `repeat` and lists of joints"),
                    ));
                }
            }
        }
        if parts.iter().all(|part| part.shape.is_none()) {
            return Err(SolidError::new(
                "parts",
                "at least one part needs a `shape`",
            ));
        }
        self.lead(&mut parts, &parameters);
        resolve_parents(&mut parts)?;
        resolve_pins(&mut parts)?;
        mesh_threads(&mut parts)?;
        resolve_screws(&mut parts)?;
        mesh_gears(&mut parts)?;
        Ok(parts)
    }

    /// Find the points that are led by a `move`. Parts turn about them, so that those stay on
    /// their way between the samples in files. Faults are told by [`Self::animations`].
    fn lead(&self, parts: &mut [Part], parameters: &BTreeMap<String, f64>) {
        let tracks = self
            .animations
            .iter()
            .filter_map(|clip| clip["tracks"].as_array());
        for track in tracks.flatten() {
            let (name, point) = (&track["part"], &track["move"]["point"]);
            for part in parts
                .iter_mut()
                .filter(|p| p.joint.is_none() && p.led.is_none())
            {
                let base = part.copy.as_ref().map(|copy| &copy.0);
                if *name != part.name && base.is_none_or(|base| name != base) {
                    continue;
                }
                let mut point = point.clone();
                let copy = part.copy.as_ref().map(|copy| copy.1);
                if substitute_copy(&mut point, parameters, copy, "").is_ok() {
                    let point: Option<[f64; 3]> = serde_json::from_value(point).ok();
                    part.led = point.map(Vec3::from);
                }
            }
        }
    }

    /// Evaluate the animations against the parts returned by [`Recipe::parts`].
    pub fn animations(&self, parts: &[Part]) -> Result<Vec<Clip<String>>, SolidError> {
        let parameters = self.parameter_values()?;
        let mut clips: Vec<Clip<String>> = Vec::new();
        for (index, raw) in self.animations.iter().enumerate() {
            let path = format!("animations[{index}]");
            let fail =
                |key: &str, message: String| SolidError::new(format!("{path}{key}"), message);
            let mut raw: RawClip =
                serde_json::from_value(raw.clone()).map_err(|err| fail("", err.to_string()))?;
            if !valid_name(&raw.name) || clips.iter().any(|clip| clip.name == raw.name) {
                return Err(fail(
                    ".name",
                    "must be unique and made of letters, digits, `-` or `_`".into(),
                ));
            }
            expr::substitute(&mut raw.duration, &parameters, &format!("{path}.duration"))?;
            let duration = raw
                .duration
                .as_f64()
                .ok_or_else(|| fail(".duration", "expected seconds".into()))?;
            let mut tracks: Vec<Track<usize>> = Vec::new();
            let mut goals: Vec<Goal> = Vec::new();
            let mut holds: Vec<Hold<usize>> = Vec::new();
            let mut reaching: BTreeSet<usize> = BTreeSet::new();
            let mut paths: Vec<Channel<usize>> = Vec::new();
            let clock = Clock {
                known: &parameters,
                raw: &raw.parameters,
                duration,
                path: format!("{path}.parameters"),
            };
            if !raw.parameters.is_empty() {
                clock.check()?;
            }
            for (index, mut value) in raw.tracks.into_iter().enumerate() {
                let path = format!("{path}.tracks[{index}]");
                let fail = |message: String| SolidError::new(&path, message);
                let name = value.as_object_mut().and_then(|track| track.remove("part"));
                let Some(Value::String(name)) = name else {
                    return Err(fail("needs `part`, the name of a part".into()));
                };
                let wanted = value
                    .as_object_mut()
                    .and_then(|track| track.remove("joint"));
                let numbered = || parts.iter().enumerate();
                let mut targets: Vec<(usize, &Part)> =
                    numbered().filter(|(_, p)| p.name == name).collect();
                if targets.is_empty() {
                    targets = numbered()
                        .filter(|(_, p)| p.copy.as_ref().is_some_and(|c| c.0 == name))
                        .collect();
                }
                if targets.is_empty() {
                    return Err(fail(format!("there is no part `{name}`")));
                }
                let moves = ["held", "reach", "move"]
                    .iter()
                    .all(|k| value.get(k).is_none());
                if moves {
                    for (index, part) in &mut targets {
                        *index = part
                            .moved_by(wanted.as_ref(), parts, *index)
                            .map_err(fail)?;
                        *part = &parts[*index];
                    }
                } else if wanted.is_some() {
                    return Err(fail(
                        "`joint` only goes with `keys`, `wave`, or `formula`".into(),
                    ));
                }
                let held = value.as_object_mut().and_then(|track| track.remove("held"));
                if let Some(held) = held {
                    if value.as_object().is_some_and(|rest| !rest.is_empty()) {
                        return Err(fail("a track with `held` takes only `part`".into()));
                    }
                    for (index, part) in targets {
                        let fail =
                            |message: String| fail(format!("part `{}`: {message}", part.name));
                        if part.joint.is_some() {
                            return Err(fail(
                                "only parts without a `joint` can be held; remove it, or split the \
                                 part"
                                    .into(),
                            ));
                        }
                        let mut held = held.clone();
                        let copy = part.copy.as_ref().map(|c| c.1);
                        substitute_copy(&mut held, &parameters, copy, &format!("{path}.held"))?;
                        let held: Vec<Held> = serde_json::from_value(held)
                            .map_err(|err| fail(format!("`held`: {err}")))?;
                        for held in held {
                            holds.push(Hold {
                                target: index,
                                by: find_part(parts, part, &held.by)
                                    .map_err(|err| fail(format!("`by`: {err}")))?,
                                from: held.from,
                                to: held.to.unwrap_or(duration),
                            });
                        }
                    }
                    continue;
                }
                let led = value.as_object_mut().and_then(|track| track.remove("move"));
                if let Some(led) = led {
                    if value.as_object().is_some_and(|rest| !rest.is_empty()) {
                        return Err(fail(
                            "a track with `move` takes only `part`; put the rest inside `move`"
                                .into(),
                        ));
                    }
                    clock.check()?;
                    for (index, part) in targets {
                        let fail =
                            |message: String| fail(format!("part `{}`: {message}", part.name));
                        if part.joint.is_some() {
                            return Err(fail(
                                "`move` is for parts without a `joint`; remove the joint, or use \
                                 `formula` to give its value"
                                    .into(),
                            ));
                        }
                        if paths.iter().any(|path| path.entity == index) {
                            return Err(fail("already has a `move`".into()));
                        }
                        let copy = part.copy.as_ref().map(|c| c.1);
                        let path = format!("{path}.move");
                        let led = Led::new(led.clone(), &clock, copy, &path)?;
                        let point = led.point - pivot(parts, part);
                        let carrier = part.parent.as_ref();
                        let carrier =
                            carrier.and_then(|name| parts.iter().find(|p| p.name == *name));
                        let origin = carrier.map_or(Vec3::ZERO, |part| pivot(parts, part));
                        let mut wrong = None;
                        let mut place = |time: f64| {
                            let (at, turn) = led.at(time, &clock, copy, &path).map_err(|err| {
                                wrong = Some(err);
                                String::new()
                            })?;
                            Ok((at - origin, turn))
                        };
                        match placed(index, duration, point, &mut place) {
                            Ok(channels) => paths.extend(channels),
                            Err(message) => return Err(wrong.unwrap_or_else(|| fail(message))),
                        }
                    }
                    continue;
                }
                let reach = value
                    .as_object_mut()
                    .and_then(|track| track.remove("reach"));
                if let Some(reach) = reach {
                    if value.as_object().is_some_and(|rest| !rest.is_empty()) {
                        return Err(fail(
                            "a track with `reach` takes only `part`; put the rest inside `reach`"
                                .into(),
                        ));
                    }
                    for (index, part) in targets {
                        if !reaching.insert(index) {
                            return Err(fail(format!(
                                "part `{}` already has a `reach`",
                                part.name
                            )));
                        }
                        let mut reach = reach.clone();
                        let copy = part.copy.as_ref().map(|c| c.1);
                        substitute_copy(&mut reach, &parameters, copy, &format!("{path}.reach"))?;
                        goals.push(
                            reach_goal(parts, index, reach, duration).map_err(|message| {
                                fail(format!("part `{}`: {message}", part.name))
                            })?,
                        );
                    }
                    continue;
                }
                for (index, part) in targets {
                    let Some(joint) = &part.joint else {
                        return Err(fail(format!("part `{}` has no `joint`", part.name)));
                    };
                    if tracks.iter().any(|t| t.target == index) {
                        return Err(fail(format!("part `{}` already has a track", part.name)));
                    }
                    let mut value = value.clone();
                    let copy = part.copy.as_ref().map(|c| c.1);
                    let formula = value.as_object_mut().and_then(|t| t.remove("formula"));
                    let motion: Motion = if let Some(formula) = formula {
                        if value.as_object().is_some_and(|rest| !rest.is_empty()) {
                            return Err(fail(
                                "`formula` goes without `keys`, `wave`, `ease`".into(),
                            ));
                        }
                        clock.check()?;
                        let path = format!("{path}.formula");
                        let mut wrong = None;
                        let keys = formula_keys(duration, &mut |time| {
                            let value = clock.value(&formula, time, copy, &path);
                            value.map_err(|err| {
                                wrong = Some(err);
                                String::new()
                            })
                        });
                        let keys =
                            keys.map_err(|message| wrong.unwrap_or_else(|| fail(message)))?;
                        Motion::dense(keys)
                    } else {
                        substitute_copy(&mut value, &parameters, copy, &path)?;
                        serde_json::from_value(value).map_err(|err| fail(err.to_string()))?
                    };
                    let (interpolation, keys) = motion
                        .keys(duration, joint.kind.unit(), joint.limits)
                        .map_err(|message| fail(format!("part `{}`: {message}", part.name)))?;
                    tracks.push(Track {
                        target: index,
                        interpolation,
                        keys,
                    });
                }
            }
            let links = links(parts);
            let pins = pins(parts);
            let gearings = gearings(parts);
            check_holds(
                &holds,
                duration,
                |part| parts[*part].name.clone(),
                |part| links[*part].parent,
            )
            .map_err(|message| fail(".tracks", message))?;
            if let Some(hold) = (holds.iter()).find(|h| paths.iter().any(|p| p.entity == h.target))
            {
                let name = &parts[hold.target].name;
                return Err(fail(
                    ".tracks",
                    format!("`{name}` cannot have both `held` and `move`"),
                ));
            }
            // What is led along carries its parts with it, whose joints do not notice that.
            let leader = |part: usize| {
                let mut next = Some(part);
                while let Some(part) = next.filter(|n| !paths.iter().any(|p| p.entity == *n)) {
                    next = links[part].parent;
                }
                next
            };
            if let Some(pin) =
                (pins.iter()).find(|pin| leader(pin.links[0]) != leader(pin.links[1]))
            {
                let [a, b] = pin.links.map(|part| &parts[part].name);
                return Err(fail(
                    ".tracks",
                    format!("`move` would tear apart `{a}` and `{b}`, which a `pin` ties"),
                ));
            }
            let held = |part: usize| {
                let mut next = Some(part);
                while let Some(part) = next {
                    if holds.iter().any(|hold| hold.target == part) {
                        return true;
                    }
                    next = links[part].parent;
                }
                false
            };
            if let Some(goal) = reaching.iter().find(|goal| held(**goal)) {
                return Err(fail(".tracks", held_reach(&parts[*goal].name)));
            }
            let pinned = pins.iter().flat_map(|pin| pin.links);
            if let Some(part) = pinned.into_iter().find(|part| held(*part)) {
                let name = &parts[part].name;
                return Err(fail(
                    ".tracks",
                    format!(
                        "`{name}` has a `pin`, so it cannot be held or carried by what is held"
                    ),
                ));
            }
            let geared = gearings.iter().flat_map(|gearing| gearing.links);
            if let Some(part) = geared.into_iter().find(|part| held(*part)) {
                let name = &parts[part].name;
                return Err(fail(
                    ".tracks",
                    format!(
                        "`{name}` is `geared`, so it cannot be held or carried by what is held"
                    ),
                ));
            }
            let solved = solve(&links, &tracks, &goals, &pins, &gearings, duration)
                .map_err(|message| fail(".tracks", message))?;
            tracks.extend(solved);
            if tracks.is_empty() && holds.is_empty() && paths.is_empty() {
                return Err(fail(".tracks", "must not be empty".into()));
            }
            let tracks = tracks
                .into_iter()
                .map(|track| Track {
                    target: parts[track.target].name.clone(),
                    interpolation: track.interpolation,
                    keys: track.keys,
                })
                .collect();
            clips.push(Clip {
                name: raw.name,
                duration,
                tracks,
                holds: holds
                    .into_iter()
                    .map(|hold| Hold {
                        target: parts[hold.target].name.clone(),
                        by: parts[hold.by].name.clone(),
                        from: hold.from,
                        to: hold.to,
                    })
                    .collect(),
                paths: paths
                    .into_iter()
                    .map(|path| Channel {
                        entity: parts[path.entity].name.clone(),
                        times: path.times,
                        values: path.values,
                        step: path.step,
                    })
                    .collect(),
            });
        }
        Ok(clips)
    }
}

impl Part {
    /// The part that gets a track for this one: itself, or the one with the wanted joint.
    fn moved_by(
        &self,
        wanted: Option<&Value>,
        parts: &[Part],
        index: usize,
    ) -> Result<usize, String> {
        let names: Vec<_> = self.joints.iter().map(|(name, _)| name.as_str()).collect();
        let names = names.join(", ");
        match wanted {
            None if self.joints.len() <= 1 => Ok(index),
            None => Err(format!(
                "part `{}` has several joints; add `joint` with one of: {names}",
                self.name
            )),
            Some(_) if self.joints.is_empty() => Err(format!(
                "part `{}` has no named joints; leave out `joint`",
                self.name
            )),
            Some(wanted) => {
                let found = self
                    .joints
                    .iter()
                    .find(|(name, _)| wanted.as_str() == Some(name));
                found
                    .and_then(|(_, part)| parts.iter().position(|p| p.name == *part))
                    .ok_or_else(|| {
                        format!(
                            "part `{}` has no joint {wanted}; its joints: {names}",
                            self.name
                        )
                    })
            }
        }
    }
}

/// Raise the resolution of a part to what its threads need, as far as that does not take much
/// longer than it can without them.
fn for_threads(shape: &Shape, resolution: u32) -> u32 {
    let threads = shape.threads();
    let finest = |threads: &mut dyn Iterator<Item = &PlacedThread>| {
        let pitches = threads.map(PlacedThread::pitch);
        pitches.fold(f64::INFINITY, f64::min)
    };
    // Ridges of holes run out on the face around them, in a sharp edge.
    let holes = finest(&mut threads.iter().filter(|thread| thread.is_hole()));
    let finest = finest(&mut threads.iter());
    if finest.is_infinite() {
        return resolution;
    }
    let (low, high) = shape.bounds();
    let size = (high - low).max_element();
    let share = (high - low) / size;
    let nodes = f64::from(MAX_RESOLUTION) / (share.x * share.y * share.z).cbrt();
    let sides = (share.x * share.y + share.y * share.z + share.z * share.x) * 2.0;
    let good = (size / finest * CELLS_PER_PITCH).min(nodes);
    let best = (size / holes * BEST_PER_PITCH).min(nodes * 1.26);
    let wanted = good.max(best.min((SURFACE_CELLS / sides).sqrt()));
    resolution.max(wanted.min(f64::from(MAX_RESOLUTION * 4)).ceil() as u32)
}

/// Give a part its joints, and return the invisible parts that carry it by all but the last.
fn chain(part: &mut Part, joints: Vec<Value>, listed: bool) -> Result<Vec<Part>, SolidError> {
    let list = format!("{}.joint", part.path);
    if joints.is_empty() && listed {
        return Err(SolidError::new(list, "must not be an empty list"));
    }
    let mut carriers: Vec<Part> = Vec::new();
    let mut carry = |part: &mut Part, name: &str, joint: Joint, path: &str| {
        // As for all copies, the number comes last.
        let copy = part
            .copy
            .as_ref()
            .map(|(base, i)| (format!("{base}_{name}"), *i));
        let carrier = Part {
            name: match &copy {
                Some((base, i)) => format!("{base}_{i}"),
                None => format!("{}_{name}", part.name),
            },
            shape: None,
            paint: Vec::new(),
            source: String::new(),
            joint: Some(joint),
            copy,
            joints: Vec::new(),
            pins: Vec::new(),
            geared: Vec::new(),
            screws: Vec::new(),
            path: path.into(),
            ..part.clone()
        };
        let name = carrier.name.clone();
        part.parent = Some(name.clone());
        carriers.push(carrier);
        name
    };
    let count = joints.len();
    for (index, value) in joints.into_iter().enumerate() {
        let path = if listed {
            format!("{list}[{index}]")
        } else {
            list.clone()
        };
        let RecipeJoint { name, joint, screw } = parse_joint(value, &path)?;
        let fresh =
            |name: &String| valid_name(name) && part.joints.iter().all(|(other, _)| other != name);
        if listed && !name.as_ref().is_some_and(fresh) {
            return Err(SolidError::new(
                &path,
                "each joint in a list needs its own `name` of letters, digits, `-` or `_`, \
                 for animations to use",
            ));
        }
        let slides = screw.map(|pitch| {
            let slide = Joint {
                kind: JointKind::Prismatic,
                limits: None,
                ..joint.clone()
            };
            let name = match &name {
                Some(name) if listed => format!("{name}_advance"),
                _ => "advance".into(),
            };
            (carry(part, &name, slide, &path), pitch)
        });
        let holder = if index + 1 == count {
            part.joint = Some(joint);
            part.name.clone()
        } else {
            let name = name.as_deref().unwrap_or_default();
            carry(part, name, joint, &path)
        };
        if let Some((slides, pitch)) = slides {
            part.screws.push(Screw {
                slides,
                turns: holder.clone(),
                pitch,
                path,
            });
        }
        part.joints.extend(name.map(|name| (name, holder)));
    }
    Ok(carriers)
}

fn held_reach(name: &str) -> String {
    format!(
        "`{name}` is held in this animation, so `reach` cannot move it; use `reach` on what holds it"
    )
}

/// Find a part by name, or the copy with the same number as `near`.
fn find_part(parts: &[Part], near: &Part, name: &str) -> Result<usize, String> {
    let numbered = near.copy.as_ref().map(|(_, i)| format!("{name}_{i}"));
    let find = |name: &str| parts.iter().position(|p| p.name == name);
    find(name)
        .or_else(|| numbered.and_then(|name| find(&name)))
        .ok_or_else(|| format!("there is no part `{name}`"))
}

/// Links of parts that meet beyond what carries them.
fn pins(parts: &[Part]) -> Vec<Pin> {
    let index_of = |name: &String| parts.iter().position(|p| p.name == *name);
    let pinned = parts.iter().enumerate();
    pinned
        .flat_map(|(index, part)| part.pins.iter().map(move |pin| (index, pin)))
        .filter_map(|(index, pin)| {
            Some(Pin {
                links: [index, index_of(&pin.to)?],
                at: pin.at,
                slide: pin.slide,
            })
        })
        .collect()
}

/// Joints that move in a fixed ratio.
fn gearings(parts: &[Part]) -> Vec<Gearing> {
    let index_of = |name: &String| parts.iter().position(|p| p.name == *name);
    let geared = parts.iter().enumerate();
    geared
        .flat_map(|(index, part)| part.gearings.iter().map(move |g| (index, g)))
        .filter_map(|(index, gearing)| {
            let terms = gearing.terms.iter();
            Some(Gearing {
                links: [index, index_of(&gearing.to)?],
                terms: terms
                    .map(|(name, factor)| Some((index_of(name)?, *factor)))
                    .collect::<Option<_>>()?,
            })
        })
        .collect()
}

/// Skeleton for inverse kinematics; recipes already describe the pose with every joint at 0.
fn links(parts: &[Part]) -> Vec<Link> {
    let index_of = |name: &String| parts.iter().position(|p| p.name == *name);
    let link = |part: &Part| Link {
        name: part.name.clone(),
        parent: part.parent.as_ref().and_then(index_of),
        joint: part.joint.as_ref().map(|joint| LinkJoint {
            turns: joint.kind == JointKind::Revolute,
            at: joint.at,
            axis: joint.axis,
            limits: joint.limits,
            position: 0.0,
        }),
    };
    parts.iter().map(link).collect()
}

fn reach_goal(parts: &[Part], index: usize, reach: Value, duration: f64) -> Result<Goal, String> {
    let reach: Reach = serde_json::from_value(reach).map_err(|err| format!("`reach`: {err}"))?;
    let point = reach
        .point
        .ok_or("`reach` needs `point`, the point of the part to move, in model coordinates")?;
    let from = match &reach.from {
        None => None,
        Some(name) => {
            Some(find_part(parts, &parts[index], name).map_err(|err| format!("`from`: {err}"))?)
        }
    };
    reach.goal(index, from, point, DMat4::IDENTITY, duration)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawClip {
    name: String,
    duration: Value,
    /// Helpers for what is a function of time.
    #[serde(default)]
    parameters: Map<String, Value>,
    tracks: Vec<Value>,
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Numbers to build a part for: one unnumbered part, or `0..repeat`.
fn copies(
    repeat: Option<Value>,
    parameters: &BTreeMap<String, f64>,
    path: &str,
) -> Result<Vec<Option<usize>>, SolidError> {
    let Some(mut repeat) = repeat else {
        return Ok(vec![None]);
    };
    let path = format!("{path}.repeat");
    expr::substitute(&mut repeat, parameters, &path)?;
    if parameters.contains_key("i") {
        return Err(SolidError::new(
            path,
            "`i` counts the copies; rename the parameter `i`",
        ));
    }
    match repeat.as_u64() {
        Some(count) if (1..=MAX_PARTS as u64).contains(&count) => {
            Ok((0..count as usize).map(Some).collect())
        }
        _ => Err(SolidError::new(
            path,
            format!("must be a whole number from 1 to {MAX_PARTS}, got {repeat}"),
        )),
    }
}

/// Evaluate expressions, with `i` standing for the number of the copy.
fn substitute_copy(
    value: &mut Value,
    parameters: &BTreeMap<String, f64>,
    copy: Option<usize>,
    path: &str,
) -> Result<(), SolidError> {
    expr::substitute(value, &with_copy(parameters, copy), path)
}

/// The parameters, and `i` for the number of the copy.
fn with_copy(parameters: &BTreeMap<String, f64>, copy: Option<usize>) -> BTreeMap<String, f64> {
    let mut parameters = parameters.clone();
    parameters.extend(copy.map(|i| ("i".into(), i as f64)));
    parameters
}

/// Replace parent names by names of actual parts and reject loops.
///
/// Copies of a repeated part belong to the parent copy with the same number.
fn resolve_parents(parts: &mut [Part]) -> Result<(), SolidError> {
    let names: BTreeSet<String> = parts.iter().map(|p| p.name.clone()).collect();
    for part in parts.iter_mut() {
        let Some(parent) = &part.parent else {
            continue;
        };
        let numbered = part.copy.as_ref().map(|(_, i)| format!("{parent}_{i}"));
        let found = names
            .get(parent)
            .or_else(|| numbered.and_then(|name| names.get(&name)));
        let Some(found) = found else {
            return Err(SolidError::new(
                format!("{}.parent", part.path),
                format!(
                    "there is no part `{parent}`; parts: {}",
                    names.iter().cloned().collect::<Vec<_>>().join(", ")
                ),
            ));
        };
        part.parent = Some(found.clone());
    }
    let parent_of: BTreeMap<&str, &str> = parts
        .iter()
        .filter_map(|p| Some((p.name.as_str(), p.parent.as_deref()?)))
        .collect();
    for part in parts.iter() {
        let mut next = parent_of.get(part.name.as_str());
        for _ in 0..parts.len() {
            next = next.and_then(|name| parent_of.get(name));
        }
        if next.is_some() {
            return Err(SolidError::new(
                format!("{}.parent", part.path),
                format!("`{}` ends up carrying itself", part.name),
            ));
        }
    }
    let pivots: Vec<Vec3> = parts.iter().map(|part| pivot(parts, part)).collect();
    for (part, pivot) in parts.iter_mut().zip(pivots) {
        part.pivot = pivot;
    }
    Ok(())
}

/// Replace the names in pins by those of actual parts, and reject pins without effect.
fn resolve_pins(parts: &mut [Part]) -> Result<(), SolidError> {
    let mut resolved = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        for (number, pin) in part.pins.iter().enumerate() {
            let fail = |message: String| SolidError::new(format!("{}.pin", part.path), message);
            let to = find_part(parts, part, &pin.to).map_err(|err| fail(format!("`to`: {err}")))?;
            // What a part goes along with: itself or a carrier, if that has a joint.
            let mover = |mut part: usize| loop {
                if parts[part].joint.is_some() {
                    return Some(part);
                }
                let parent = parts[part].parent.as_ref()?;
                part = parts.iter().position(|p| p.name == *parent)?;
            };
            if mover(index) == mover(to) {
                return Err(fail(format!(
                    "`{}` and `{}` cannot move against each other, so there is nothing to pin; \
                     use `pin` to close a loop of parts with a `joint`",
                    part.name, parts[to].name
                )));
            }
            resolved.push((index, number, parts[to].name.clone()));
        }
    }
    for (index, number, name) in resolved {
        parts[index].pins[number].to = name;
    }
    Ok(())
}

/// Put the ridges of rods into the grooves of the holes that they are in, or in line with.
fn mesh_threads(parts: &mut [Part]) -> Result<(), SolidError> {
    let threads = |parts: &[Part], part: usize| {
        let shape = parts[part].shape.as_ref();
        shape.map(Shape::threads).unwrap_or_default()
    };
    let all: Vec<(usize, usize, PlacedThread)> = (0..parts.len())
        .flat_map(|part| {
            let found = threads(parts, part).into_iter().enumerate();
            found.map(move |(index, thread)| (part, index, thread))
        })
        .collect();
    let mut pairs: Vec<(usize, usize, f64)> = Vec::new();
    for (a, (part, _, rod)) in all.iter().enumerate() {
        for (b, (other, _, hole)) in all.iter().enumerate() {
            if rod.is_hole() || part == other || !rod.mates(hole) {
                continue;
            }
            let apart = rod.apart(hole);
            match rod.misfit(hole) {
                None => pairs.push((a, b, apart)),
                Some(reason) if apart == 0.0 => {
                    return Err(SolidError::new(
                        format!("{}.shape", parts[*part].path),
                        format!(
                            "the thread of `{}` does not fit that of `{}`: {reason}",
                            parts[*part].name, parts[*other].name
                        ),
                    ))
                }
                Some(_) => {}
            }
        }
    }
    // Those that are in each other matter most.
    pairs.sort_by(|a, b| a.2.total_cmp(&b.2));
    let mut settled: BTreeSet<usize> = BTreeSet::new();
    while !pairs.is_empty() {
        let next = pairs
            .iter()
            .position(|(a, b, _)| settled.contains(a) != settled.contains(b));
        let (rod, hole, _) = pairs.remove(next.unwrap_or(0));
        let (moved, fixed) = if settled.contains(&rod) {
            (hole, rod)
        } else {
            (rod, hole)
        };
        settled.insert(fixed);
        if !settled.insert(moved) {
            continue;
        }
        let [own, other] = [moved, fixed].map(|thread| {
            let (part, index, _) = all[thread];
            threads(parts, part).swap_remove(index)
        });
        let shift = own.shift_onto(&other);
        let (part, index, _) = all[moved];
        let part = &mut parts[part];
        let shape = part.shape.as_mut().expect("has threads");
        shape.threads_mut()[index].shift_by(shift);
        // Moved ridges are part of the shape.
        part.source += &format!("\nthread {index} moved by {shift:e}");
    }
    Ok(())
}

/// Tie together the two joints of each screw.
fn resolve_screws(parts: &mut [Part]) -> Result<(), SolidError> {
    for index in 0..parts.len() {
        for screw in std::mem::take(&mut parts[index].screws) {
            let fail = |message: &str| SolidError::new(&screw.path, message);
            let joint = parts.iter().find(|part| part.name == screw.turns);
            let joint = joint.and_then(|part| part.joint.as_ref());
            let joint = joint.expect("made together with the screw");
            let threads = parts[index].shape.as_ref().map(Shape::threads);
            let own = threads.unwrap_or_default().into_iter();
            let mut rises = own
                .filter(|thread| thread.is_about(joint.at, joint.axis))
                .map(|thread| thread.rise());
            let rise =
                match (screw.pitch, rises.next()) {
                    (Some(pitch), _) => pitch / std::f64::consts::TAU,
                    (None, Some(rise)) => {
                        if rises.any(|other| (other - rise).abs() > 1e-6 * rise.abs()) {
                            return Err(fail(
                            "the part has several threads about this axis; give `pitch`, the way \
                             per turn in meters, negative for left-hand threads",
                        ));
                        }
                        rise
                    }
                    (None, None) => return Err(fail(
                        "give `pitch`, the way per turn in meters, as the part has no `thread` \
                         about this axis; check `at` and `axis` if it should have",
                    )),
                };
            let part = &mut parts[index];
            part.gearings.push(PartGearing {
                to: part.name.clone(),
                terms: vec![(screw.slides, 1.0), (screw.turns, -rise)],
            });
        }
    }
    Ok(())
}

/// How the joints of two parts go along with each other through their threads.
fn thread_terms(
    parts: &[Part],
    sides: [usize; 2],
    threads: [&[PlacedThread]; 2],
) -> Result<Vec<(String, f64)>, String> {
    let names = sides.map(|side| &parts[side].name);
    let pairs = threads[0]
        .iter()
        .flat_map(|a| threads[1].iter().map(move |b| (a, b)));
    let fits = |(a, b): &(&PlacedThread, &PlacedThread)| a.mates(b) && a.misfit(b).is_none();
    let Some((thread, _)) = pairs.into_iter().find(fits) else {
        return Err(format!(
            "no thread of `{}` fits one of `{}`: one has to be a rod and the other one have \
             `\"hole\": true`, with the same size on the same axis",
            names[0], names[1]
        ));
    };
    let terms = path_between(parts, sides).into_iter().map(|(part, first)| {
        let joint = parts[part].joint.as_ref()?;
        let straight = joint.axis.dot(thread.axis);
        if straight.abs() < 1.0 - 1e-6 {
            return None;
        }
        let way = match joint.kind {
            JointKind::Prismatic => straight.signum(),
            JointKind::Revolute if thread.is_about(joint.at, joint.axis) => {
                -thread.rise() * straight.signum()
            }
            JointKind::Revolute => return None,
        };
        Some((parts[part].name.clone(), if first { way } else { -way }))
    });
    let terms = terms.collect::<Option<Vec<_>>>().ok_or_else(|| {
        format!(
            "`{}` and `{}` may only move by joints along or about the axis of their threads",
            names[0], names[1]
        )
    })?;
    if terms.len() < 2 {
        return Err(format!(
            "`{}` and `{}` need two joints between them, one that turns about the axis of their \
             threads and one that slides along it. For a part that does both, use a `screw` \
             joint without `geared`",
            names[0], names[1]
        ));
    }
    Ok(terms)
}

/// Turn gears so that their teeth fit into each other, and find out how joints go along.
fn mesh_gears(parts: &mut [Part]) -> Result<(), SolidError> {
    struct Mesh {
        part: usize,
        to: usize,
        path: String,
        /// Parts whose joints are named, though the gears tell which ones move.
        named: Vec<usize>,
    }
    let mut waiting: Vec<Mesh> = Vec::new();
    for index in 0..parts.len() {
        for (number, geared) in parts[index].geared.clone().into_iter().enumerate() {
            let part = &parts[index];
            let path = format!("{}.geared[{number}]", part.path);
            let fail = |message: String| SolidError::new(&path, message);
            let to =
                find_part(parts, part, &geared.to).map_err(|err| fail(format!("`to`: {err}")))?;
            let name = parts[to].name.clone();
            let Some(ratio) = geared.ratio else {
                if to == index {
                    return Err(fail(
                        "a part cannot be geared to itself without `ratio`".into(),
                    ));
                }
                let mut named = Vec::new();
                for (wanted, part) in [(&geared.joint, index), (&geared.to_joint, to)] {
                    if wanted.is_some() {
                        let mover = parts[part].moved_by(wanted.as_ref(), parts, part);
                        named.push(mover.map_err(&fail)?);
                    }
                }
                waiting.push(Mesh {
                    part: index,
                    to,
                    path,
                    named,
                });
                continue;
            };
            let mover = |wanted: Option<&Value>, part: usize| {
                let mover = parts[part]
                    .moved_by(wanted, parts, part)
                    .map_err(|err| fail(err.replace("add `joint`", "add `joint` or `to_joint`")))?;
                let joint = parts[mover].joint.as_ref().ok_or_else(|| {
                    fail(format!(
                        "`{}` has no `joint` that `ratio` could apply to",
                        parts[part].name
                    ))
                })?;
                Ok((mover, joint.kind.unit()))
            };
            let (own, unit) = mover(geared.joint.as_ref(), index)?;
            let (other, other_unit) = mover(geared.to_joint.as_ref(), to)?;
            if own == other {
                return Err(fail("a joint cannot be geared to itself".into()));
            }
            if ratio == 0.0 {
                return Err(fail("`ratio` must not be 0".into()));
            }
            let terms = vec![
                (parts[own].name.clone(), 1.0),
                (parts[other].name.clone(), -ratio * unit / other_unit),
            ];
            parts[index].gearings.push(PartGearing { to: name, terms });
        }
    }

    // Start with gears that others are fitted to.
    let mut settled: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut turned: BTreeMap<usize, String> = BTreeMap::new();
    while !waiting.is_empty() {
        let ready = waiting
            .iter()
            .position(|mesh| waiting.iter().all(|other| other.part != mesh.to));
        let mesh = waiting.remove(ready.unwrap_or(0));
        let fail = |message: String| SolidError::new(&mesh.path, message);
        let threads = [mesh.part, mesh.to].map(|part| {
            let shape = parts[part].shape.as_ref();
            shape.map(Shape::threads).unwrap_or_default()
        });
        let toothed = |part: usize| {
            let shape = parts[part].shape.as_ref();
            shape.is_some_and(|shape| !shape.gears().is_empty())
        };
        let screwed = threads.iter().all(|threads| !threads.is_empty());
        if screwed && !(toothed(mesh.part) && toothed(mesh.to)) {
            let sides = [mesh.part, mesh.to];
            let terms = thread_terms(parts, sides, threads.each_ref().map(Vec::as_slice));
            let terms = terms.map_err(fail)?;
            let to = parts[mesh.to].name.clone();
            parts[mesh.part].gearings.push(PartGearing { to, terms });
            continue;
        }
        let gears = |part: usize| {
            let shape = parts[part].shape.as_ref();
            let gears = shape.map(Shape::gears).unwrap_or_default();
            if gears.is_empty() {
                return Err(fail(format!(
                    "`{}` has no `gear` or `rack` in its shape, nor do both parts have a \
                     `thread`. For belts and bevel gears, give `ratio`",
                    parts[part].name
                )));
            }
            Ok(gears)
        };
        let (own, others) = (gears(mesh.part)?, gears(mesh.to)?);
        let mut reason = (0, String::new());
        let mut contacts = Vec::new();
        for (i, gear) in own.iter().enumerate() {
            for (k, other) in others.iter().enumerate() {
                match gear.meet(other) {
                    Ok(contact) => contacts.push((i, k, contact)),
                    Err(error) if error.0 >= reason.0 => reason = error,
                    Err(_) => {}
                }
            }
        }
        let Some((_, _, contact)) = contacts.first() else {
            return Err(fail(format!(
                "`{}` does not fit `{}`: {}",
                parts[mesh.part].name, parts[mesh.to].name, reason.1
            )));
        };
        let terms = gear_terms(parts, [mesh.part, mesh.to], contact).map_err(fail)?;
        for part in &mesh.named {
            let name = &parts[*part].name;
            if !terms.iter().any(|(moved, _)| moved == name) {
                return Err(fail(format!(
                    "the joint of `{name}` does not turn these gears against each other; leave \
                     out `joint` and `to_joint`, or give `ratio`"
                )));
            }
        }
        for (i, k, _) in &contacts {
            // The gears may have been turned since, by an earlier contact.
            let gear = |part: usize, index: usize| {
                let shape = parts[part].shape.as_ref();
                shape
                    .map(Shape::gears)
                    .unwrap_or_default()
                    .swap_remove(index)
            };
            let sides = [(mesh.part, *i), (mesh.to, *k)];
            let flip = settled.contains(&sides[0]) && !settled.contains(&sides[1]);
            let [own, other] = if flip { [sides[1], sides[0]] } else { sides };
            let contact = gear(own.0, own.1).meet(&gear(other.0, other.1));
            let contact = contact.map_err(|(_, message)| fail(message))?;
            settled.insert(other);
            if settled.insert(own) {
                let shape = parts[own.0].shape.as_mut().expect("has gears");
                shape.gears_mut()[own.1].turn_by(contact.turn);
                let note = format!("\ngear {} turned by {:e}", own.1, contact.turn);
                turned.entry(own.0).or_default().push_str(&note);
            } else if contact.off.abs() > 0.01 {
                return Err(fail(format!(
                    "the teeth of `{}` and `{}` cannot fit, as other gears hold both: they are \
                     off by {:.0}% of a tooth. Change numbers of teeth or positions. For equal \
                     planets spread evenly around a sun, the teeth of sun and ring added must be \
                     divisible by the number of planets",
                    parts[mesh.part].name,
                    parts[mesh.to].name,
                    contact.off.abs() * 100.0
                )));
            }
        }
        if !terms.is_empty() {
            let to = parts[mesh.to].name.clone();
            parts[mesh.part].gearings.push(PartGearing { to, terms });
        }
    }
    // Turned teeth are part of the shape.
    for (part, note) in turned {
        parts[part].source += &note;
    }
    Ok(())
}

/// How two gears in contact tie together the joints that move them.
///
/// Seen from what keeps their axes in place, such as the carrier of a planet, teeth of both
/// move equally fast where they meet.
fn gear_terms(
    parts: &[Part],
    sides: [usize; 2],
    contact: &Contact,
) -> Result<Vec<(String, f64)>, String> {
    let path = path_between(parts, sides);

    // How fast teeth of a side go where the gears meet, per unit of a joint, if the joint
    // leaves the axis of the gear in place.
    let speed = |part: usize, side: usize| -> Option<f64> {
        let joint = parts[part].joint.as_ref()?;
        match (contact.radii[side], joint.kind) {
            (Some(radius), JointKind::Revolute) => {
                let away = joint.at - contact.centers[side];
                let beside = away - contact.axis * away.dot(contact.axis);
                let straight = joint.axis.dot(contact.axis);
                let same = straight.abs() > 1.0 - 1e-6 && beside.length() < 1e-3 * radius;
                let tooth = contact.axis.cross(contact.toward[side]).dot(contact.along);
                same.then_some(radius * tooth * straight.signum())
            }
            (None, JointKind::Prismatic) => {
                let along = joint.axis.dot(contact.along);
                (along.abs() > 1.0 - 1e-6).then_some(along)
            }
            _ => None,
        }
    };
    // With all joints about one axis, one gear could only go around with the other.
    let splits = if path.len() < 2 {
        0..path.len() + 1
    } else {
        1..path.len()
    };
    let split = splits.into_iter().find_map(|split| {
        let terms = path.iter().enumerate().map(|(i, (part, first))| {
            let side = usize::from(i >= split);
            let sign = if *first { 1.0 } else { -1.0 };
            Some((parts[*part].name.clone(), sign * speed(*part, side)?))
        });
        terms.collect::<Option<Vec<_>>>()
    });
    split.ok_or_else(|| {
        let [a, b] = [0, 1].map(|side| {
            let name = &parts[sides[side]].name;
            let kind = if contact.radii[side].is_some() {
                "center of teeth"
            } else {
                "pitch line"
            };
            let [x, y, z] = contact.centers[side].to_array();
            format!("`{name}` ({kind} at [{x:.5}, {y:.5}, {z:.5}])")
        });
        format!(
            "{a} and {b} would not stay in mesh when they move. Each gear needs a `revolute` \
             joint `at` its center and along its axis, a rack a `prismatic` one along its \
             teeth, on parts that keep these axes where they are"
        )
    })
}

/// Parts with joints that lie between two parts, and whether each carries the first one.
fn path_between(parts: &[Part], sides: [usize; 2]) -> Vec<(usize, bool)> {
    let carriers = |part: usize| {
        let mut chain = vec![part];
        while let Some(parent) = parts[chain[chain.len() - 1]].parent.as_ref() {
            chain.extend(parts.iter().position(|p| p.name == *parent));
        }
        chain
    };
    let [first, second] = sides.map(carriers);
    let only = |chain: &[usize], other: &[usize]| -> Vec<usize> {
        let own = chain.iter().filter(|part| !other.contains(part));
        own.copied()
            .filter(|part| parts[*part].joint.is_some())
            .collect()
    };
    // From the first part down to what carries both, and up to the second.
    let up = only(&first, &second);
    let mut down = only(&second, &first);
    down.reverse();
    up.into_iter()
        .map(|part| (part, true))
        .chain(down.into_iter().map(|part| (part, false)))
        .collect()
}

fn pivot(parts: &[Part], part: &Part) -> Vec3 {
    let mut next = Some(part);
    while let Some(part) = next {
        if let Some(joint) = &part.joint {
            return joint.at;
        }
        if let Some(led) = part.led {
            return led;
        }
        let parent = part.parent.as_ref();
        next = parent.and_then(|name| parts.iter().find(|p| p.name == *name));
    }
    Vec3::ZERO
}

/// Unit vector from a letter or numbers.
fn direction(value: &Value) -> Option<Vec3> {
    match value {
        Value::String(name) => match name.as_str() {
            "x" => Some(Vec3::X),
            "y" => Some(Vec3::Y),
            "z" => Some(Vec3::Z),
            _ => None,
        },
        value => serde_json::from_value::<[f64; 3]>(value.clone())
            .ok()
            .and_then(|axis| Vec3::from(axis).try_normalize()),
    }
}

/// Parse a value or a list of them.
fn one_or_more<T>(
    raw: Option<Value>,
    path: &str,
    parse: impl Fn(Value, &str) -> Result<T, SolidError>,
) -> Result<Vec<T>, SolidError> {
    match raw {
        None => Ok(Vec::new()),
        Some(Value::Array(list)) => list
            .into_iter()
            .enumerate()
            .map(|(i, value)| parse(value, &format!("{path}[{i}]")))
            .collect(),
        Some(value) => Ok(vec![parse(value, path)?]),
    }
}

fn parse_pin(value: Value, path: &str) -> Result<PartPin, SolidError> {
    let fail = |message: &str| SolidError::new(path, message);
    let raw: RawPin = serde_json::from_value(value).map_err(|err| fail(&err.to_string()))?;
    let slide =
        match &raw.slide {
            None => None,
            Some(value) => Some(direction(value).ok_or_else(|| {
                fail("`slide` must be \"x\", \"y\", \"z\" or a non-zero [x, y, z]")
            })?),
        };
    Ok(PartPin {
        to: raw.to,
        at: raw.at.into(),
        slide,
    })
}

/// A joint as written. For a screw it is the one that turns.
struct RecipeJoint {
    name: Option<String>,
    joint: Joint,
    /// For a screw, its pitch, if given.
    screw: Option<Option<f64>>,
}

fn parse_joint(value: Value, path: &str) -> Result<RecipeJoint, SolidError> {
    let fail = |message: &str| SolidError::new(path, message);
    let raw: RawJoint = serde_json::from_value(value).map_err(|err| fail(&err.to_string()))?;
    let axis = direction(&raw.axis)
        .ok_or_else(|| fail("`axis` must be \"x\", \"y\", \"z\" or a non-zero [x, y, z]"))?;
    if raw
        .limits
        .is_some_and(|[low, high]| !(low <= 0.0 && high >= 0.0 && low < high))
    {
        return Err(fail(
            "`limits` are [low, high] around 0, the pose the part is modeled in",
        ));
    }
    let screw = raw.kind == RawKind::Screw;
    if raw.pitch.is_some_and(|pitch| !screw || pitch == 0.0) {
        return Err(fail(
            "`pitch` goes with the type `screw`: the way per turn in meters, not 0",
        ));
    }
    let kind = match raw.kind {
        RawKind::Prismatic => JointKind::Prismatic,
        RawKind::Revolute | RawKind::Screw => JointKind::Revolute,
    };
    Ok(RecipeJoint {
        name: raw.name,
        joint: Joint {
            kind,
            at: Vec3::from(raw.at),
            axis,
            limits: raw.limits.map(|l| l.map(|v| v * kind.unit())),
        },
        screw: screw.then_some(raw.pitch),
    })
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
