use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use c3d_core::math::{DQuat, DVec2, Length};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::blend::{smooth_min, Blend};
use crate::coil::{Coil, RawCoil};
use crate::follow::{Band, Dome, Strip};
use crate::gear::{Gear, Placed, Teeth};
use crate::inflate::{Inflate, Thickness};
use crate::letters::{Align, Letters};
use crate::local::{Joined, Local};
use crate::loft::{Loft, Section};
use crate::outline::{trace_eased, OutlinePoint};
use crate::paint::{Area, Look, Paint};
use crate::polygon::Polygon;
use crate::seam::{Face, Seam};
use crate::thread::{PlacedThread, RawThread, Thread};
use crate::tube::Tube;
use crate::{expr, MeshField, SolidError, Vec3};

/// Finds an imported mesh by name; the error explains what is available.
pub type MeshSource<'a> = dyn Fn(&str) -> Result<Arc<MeshField>, String> + 'a;

/// Shapes that a recipe gives names to, as written there.
pub(crate) struct Named<'a> {
    shapes: &'a Map<String, Value>,
    /// What expressions in them may use.
    parameters: BTreeMap<String, f64>,
    /// Evaluated ones that were asked for.
    used: BTreeMap<String, Value>,
    /// Those around the one that is read right now.
    around: Vec<String>,
    /// Those that were read before. Some take long to prepare, and may be needed often.
    ready: BTreeMap<String, Ready>,
}

struct Ready {
    shape: Shape,
    /// What it took of the budget.
    cost: usize,
    /// How deep the shapes in it are nested.
    depth: usize,
}

impl<'a> Named<'a> {
    pub(crate) fn new(shapes: &'a Map<String, Value>, parameters: BTreeMap<String, f64>) -> Self {
        Self {
            shapes,
            parameters,
            used: BTreeMap::new(),
            around: Vec::new(),
            ready: BTreeMap::new(),
        }
    }

    /// All that were used, evaluated, as text.
    pub(crate) fn source(&self) -> String {
        let used = self.used.iter();
        used.map(|(name, shape)| format!("\n{name}: {shape}"))
            .collect()
    }

    fn get(&mut self, name: &str) -> Result<Value, SolidError> {
        if let Some(shape) = self.used.get(name) {
            return Ok(shape.clone());
        }
        let Some(shape) = self.shapes.get(name) else {
            let known: Vec<_> = self.shapes.keys().map(String::as_str).collect();
            let message = match known.as_slice() {
                [] => format!("no shape `{name}`: the recipe has no `shapes`"),
                known => format!("no shape `{name}`; `shapes` has {}", known.join(", ")),
            };
            return Err(SolidError::new("", message));
        };
        let mut shape = shape.clone();
        expr::substitute(&mut shape, &self.parameters, &format!("shapes.{name}"))?;
        self.used.insert(name.into(), shape.clone());
        Ok(shape)
    }
}

/// So many shapes of parts are kept, as a recipe is read again for every step of the work on it.
const MOST_KEPT: usize = 16;

/// What was read lately, by all that it depends on, the latest last: the shape, and the named
/// ones that it uses.
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());

type Kept = (String, Shape, BTreeMap<String, Value>);

const MAX_DEPTH: usize = 64;
const MAX_COPIES: u32 = 1024;
const MAX_NODES: usize = 4096;

/// A solid: an operation placed in its parent's space.
///
/// Every operation also bounds the distance to the surface, see `range`. That lets the
/// mesher skip empty space safely.
#[derive(Debug, Clone)]
pub struct Shape {
    at: Vec3,
    inverse_rotation: DQuat,
    rotation: DQuat,
    pub(crate) scale: f64,
    pub(crate) op: Op,
    paint: Option<Arc<Paint>>,
    /// What it is called in the `shapes` of the recipe.
    name: Option<Arc<str>>,
    /// What the author should know about how it was made.
    note: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
pub(crate) enum Op {
    Box {
        half: Vec3,
        round: f64,
    },
    Sphere {
        radius: f64,
    },
    Cylinder {
        radius: f64,
        half: f64,
        round: f64,
    },
    Torus {
        radius: f64,
        tube: f64,
    },
    Capsule {
        from: Vec3,
        to: Vec3,
        radius: f64,
    },
    Tube(Tube),
    Extrude {
        outline: Polygon,
        half: f64,
    },
    Revolve {
        outline: Polygon,
    },
    Text {
        letters: Letters,
        half: f64,
    },
    Loft(Loft),
    Inflate(Inflate),
    Strip(Strip),
    Dome(Dome),
    Gear(Gear),
    Thread(Thread),
    Coil(Coil),
    Union {
        children: Vec<Shape>,
        smooth: Blend,
    },
    Difference {
        children: Vec<Shape>,
        smooth: Blend,
    },
    Intersect {
        children: Vec<Shape>,
        smooth: Blend,
    },
    Shell {
        child: Box<Shape>,
        thickness: f64,
    },
    Offset {
        child: Box<Shape>,
        distance: f64,
    },
    /// `flip` is -1 on mirrored axes.
    Mesh {
        field: Arc<MeshField>,
        flip: Vec3,
    },
}

/// From the space of a shape out to that of the part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    at: Vec3,
    rotation: DQuat,
    pub scale: f64,
}

impl Place {
    pub(crate) const HERE: Self = Self {
        at: Vec3::ZERO,
        rotation: DQuat::IDENTITY,
        scale: 1.0,
    };

    fn of(self, shape: &Shape) -> Self {
        Self {
            at: self.out(shape.at),
            rotation: self.rotation * shape.rotation,
            scale: self.scale * shape.scale,
        }
    }

    pub(crate) fn out(&self, p: Vec3) -> Vec3 {
        self.turn(p * self.scale) + self.at
    }

    pub(crate) fn enter(&self, p: Vec3) -> Vec3 {
        self.rotation.conjugate() * (p - self.at) / self.scale
    }

    pub(crate) fn turn(&self, direction: Vec3) -> Vec3 {
        self.rotation * direction
    }
}

/// A height, and the size there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Level {
    pub z: f64,
    pub size: f64,
}

/// What a text does to the solid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Use {
    Raise,
    Cut,
    Paint,
}

/// A text within a part, or something round that is cut out.
#[derive(Debug, Clone)]
pub(crate) struct Text {
    pub letters: Letters,
    /// How much the letters are enlarged at which height, upwards. Changes at once have the same
    /// height twice.
    pub profile: Vec<Level>,
    pub place: Place,
    pub purpose: Use,
    pub paint: Option<Paint>,
}

/// Sides of the circles that round holes are made of.
const SIDES: u32 = 64;
/// Outlines spun around an axis with more points than this are left alone.
const MOST: usize = 12;

/// The radius of an outline spun around Y, upwards, if there is one at each height.
fn radii(outline: &Polygon) -> Option<Vec<Level>> {
    let points = outline.points();
    let count = points.len();
    if count > MOST {
        return None;
    }
    // The side on the axis comes first.
    let on_axis = |i: usize| points[i % count].x == 0.0;
    let first = (0..count).find(|i| on_axis(*i) && on_axis(i + 1))? + 1;
    let mut profile: Vec<Level> = (0..count)
        .map(|i| points[(first + i) % count])
        .map(|p| Level { z: p.y, size: p.x })
        .collect();
    if profile[0].z > profile[count - 1].z {
        profile.reverse();
    }
    profile
        .windows(2)
        .all(|pair| pair[0].z <= pair[1].z)
        .then_some(profile)
}

/// The largest size at each height. None if there is nothing at one in between.
fn outermost(pieces: &[Vec<Level>]) -> Option<Vec<Level>> {
    let slopes = || pieces.iter().flat_map(|piece| piece.windows(2));
    let slopes: Vec<[Level; 2]> = slopes()
        .filter(|pair| pair[1].z > pair[0].z)
        .map(|pair| [pair[0], pair[1]])
        .collect();
    let size = |[a, b]: &[Level; 2], z: f64| a.size + (b.size - a.size) * (z - a.z) / (b.z - a.z);
    let mut heights: Vec<f64> = slopes.iter().flatten().map(|level| level.z).collect();
    for (i, one) in slopes.iter().enumerate() {
        for other in &slopes[i + 1..] {
            let (low, high) = (one[0].z.max(other[0].z), one[1].z.min(other[1].z));
            if low < high {
                let [a, b] = [low, high].map(|z| size(one, z) - size(other, z));
                if a * b < 0.0 {
                    heights.push(low + (high - low) * a / (a - b));
                }
            }
        }
    }
    heights.sort_by(f64::total_cmp);
    let all = heights.last()? - heights.first()?;
    heights.dedup_by(|a, b| *a - *b < all * 1e-9);
    let mut profile: Vec<Level> = Vec::new();
    for pair in heights.windows(2) {
        let middle = (pair[0] + pair[1]) * 0.5;
        let there = slopes
            .iter()
            .filter(|slope| slope[0].z < middle && middle < slope[1].z);
        let top = there.max_by(|a, b| size(a, middle).total_cmp(&size(b, middle)))?;
        profile.extend([pair[0], pair[1]].map(|z| Level {
            z,
            size: size(top, z),
        }));
    }
    profile.dedup_by(|a, b| a.z == b.z && (a.size - b.size).abs() < 1e-9 * all);
    Some(profile)
}

/// Takes texts out of a shape, see [`Shape::without_texts`].
struct Taker<'a> {
    left: &'a HashSet<usize>,
    /// Largest radius of round holes to take as well.
    round: f64,
    count: &'a mut usize,
    texts: &'a mut Vec<(usize, Text)>,
}

impl Taker<'_> {
    fn take(&mut self, shape: &Shape, around: Place, paint: Option<&Paint>) -> Shape {
        let place = around.of(shape);
        let paint = shape.paint.as_deref().or(paint);
        let op = match &shape.op {
            Op::Union { children, smooth } if smooth.width == 0.0 => {
                if children.iter().all(Shape::is_text) {
                    return shape.clone();
                }
                let rest = children.iter().filter_map(|child| {
                    if child.is_text() {
                        let is_taken = self.takes(child, place, Use::Raise, paint);
                        return (!is_taken).then(|| child.clone());
                    }
                    Some(self.take(child, place, paint))
                });
                Op::Union {
                    children: rest.collect(),
                    smooth: smooth.clone(),
                }
            }
            Op::Difference { children, smooth } if smooth.width == 0.0 => {
                let mut rest = vec![self.take(&children[0], place, paint)];
                let cut = children[1..].iter();
                let cut = cut.filter(|c| !self.takes(c, place, Use::Cut, None));
                rest.extend(cut.cloned());
                Op::Difference {
                    children: rest,
                    smooth: smooth.clone(),
                }
            }
            _ => return shape.clone(),
        };
        Shape {
            op,
            ..shape.clone()
        }
    }

    /// Take a shape that is only text or round holes, unless it has to stay.
    fn takes(&mut self, shape: &Shape, around: Place, purpose: Use, paint: Option<&Paint>) -> bool {
        let mut found = Vec::new();
        if !shape.find_texts(around, purpose, paint, &mut found) {
            return false;
        }
        let number = *self.count;
        *self.count += 1;
        let radius = |text: &Text| {
            let sizes = text.profile.iter().map(|level| level.size);
            sizes.fold(0.0, f64::max) * text.place.scale
        };
        let is_large = |text: &Text| text.letters.text.is_empty() && radius(text) > self.round;
        if self.left.contains(&number) || found.iter().any(is_large) {
            return false;
        }
        self.texts
            .extend(found.into_iter().map(|text| (number, text)));
        true
    }
}

/// Sees an operation, what leads out of its space, and how much that enlarges it.
type Seer<'a> = dyn FnMut(&Op, &dyn Fn(Vec3) -> Vec3, f64) + 'a;

/// An operation that is fitted to those of other parts.
enum Leaf<'a> {
    Gear(&'a mut Gear),
    Thread(&'a mut Thread),
}

/// JSON form of an operation, after `at`, `rotate` and `scale` are taken off.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum RawOp {
    Box {
        size: [f64; 3],
        #[serde(default)]
        round: f64,
    },
    Sphere {
        radius: f64,
    },
    Cylinder {
        radius: f64,
        height: f64,
        #[serde(default)]
        round: f64,
    },
    Cone {
        radius_bottom: f64,
        #[serde(default)]
        radius_top: f64,
        height: f64,
    },
    Torus {
        radius: f64,
        tube: f64,
    },
    Capsule {
        from: [f64; 3],
        to: [f64; 3],
        radius: f64,
    },
    Tube {
        points: Vec<[f64; 3]>,
        radius: Radius,
        #[serde(default = "yes")]
        curved: bool,
        wall: Option<f64>,
        #[serde(default)]
        ends: Ends,
    },
    Extrude {
        points: Vec<OutlinePoint>,
        height: f64,
        bend: Option<f64>,
    },
    Revolve {
        points: Vec<OutlinePoint>,
        bend: Option<f64>,
    },
    Text {
        text: String,
        size: f64,
        height: f64,
        #[serde(default)]
        bold: bool,
        #[serde(default)]
        align: Align,
        #[serde(default)]
        spacing: f64,
    },
    Inflate {
        points: Vec<OutlinePoint>,
        thickness: Thickness,
        bend: Option<f64>,
    },
    Strip {
        surface: Value,
        points: Vec<[f64; 3]>,
        width: f64,
        height: f64,
        #[serde(default)]
        round: f64,
        #[serde(default = "round_ends")]
        ends: Ends,
    },
    Dome {
        surface: Value,
        from: [f64; 3],
        to: [f64; 3],
        width: f64,
        height: Option<f64>,
        depth: Option<f64>,
    },
    Loft {
        sections: Vec<Section>,
    },
    Gear {
        teeth: u32,
        module: f64,
        height: f64,
        #[serde(default)]
        helix: f64,
        ring: Option<f64>,
        pressure_angle: Option<f64>,
        backlash: Option<f64>,
    },
    Rack {
        teeth: u32,
        module: f64,
        height: f64,
        back: Option<f64>,
        pressure_angle: Option<f64>,
        backlash: Option<f64>,
    },
    Thread(RawThread),
    Coil(RawCoil),
    Union {
        children: Vec<Value>,
        #[serde(default)]
        smooth: f64,
    },
    Difference {
        children: Vec<Value>,
        #[serde(default)]
        smooth: f64,
    },
    Intersect {
        children: Vec<Value>,
        #[serde(default)]
        smooth: f64,
    },
    Shell {
        child: Value,
        thickness: f64,
    },
    Offset {
        child: Value,
        distance: f64,
    },
    Mesh {
        name: String,
    },
    Shape {
        name: String,
    },
    Mirror {
        child: Value,
        axis: Axis,
    },
    LinearArray {
        child: Value,
        count: u32,
        step: [f64; 3],
    },
    PolarArray {
        child: Value,
        count: u32,
        #[serde(default)]
        axis: Axis,
        #[serde(default = "full_turn")]
        angle: f64,
    },
}

#[derive(Deserialize, Clone, Copy, Default)]
#[serde(rename_all = "lowercase")]
enum Axis {
    X,
    #[default]
    Y,
    Z,
}

/// One radius for all of a tube, or one for each of its points.
#[derive(Deserialize)]
#[serde(untagged)]
enum Radius {
    Same(f64),
    Each(Vec<f64>),
}

#[derive(Deserialize, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Ends {
    Round,
    #[default]
    Flat,
}

fn round_ends() -> Ends {
    Ends::Round
}

fn yes() -> bool {
    true
}

fn full_turn() -> f64 {
    360.0
}

impl Axis {
    fn unit(self) -> Vec3 {
        match self {
            Axis::X => Vec3::X,
            Axis::Y => Vec3::Y,
            Axis::Z => Vec3::Z,
        }
    }
}

impl Shape {
    /// Parse and validate a shape; `path` prefixes error locations.
    pub fn parse(value: Value, path: &str, meshes: &MeshSource<'_>) -> Result<Self, SolidError> {
        let none = Map::new();
        Self::parse_named(value, path, meshes, &mut Named::new(&none, BTreeMap::new()))
    }

    /// Parse a shape that may use named ones.
    pub(crate) fn parse_named(
        value: Value,
        path: &str,
        meshes: &MeshSource<'_>,
        named: &mut Named<'_>,
    ) -> Result<Self, SolidError> {
        let mut context = Context {
            budget: MAX_NODES,
            deepest: 0,
            meshes,
            named,
        };
        parse(value, path, 0, &mut context)
    }

    /// Like `parse_named`, but takes what was read lately from the same description.
    pub(crate) fn parse_kept(
        value: Value,
        path: &str,
        meshes: &MeshSource<'_>,
        named: &mut Named<'_>,
    ) -> Result<Self, SolidError> {
        let Named {
            shapes, parameters, ..
        } = &*named;
        let key = format!("{value} {parameters:?} {shapes:?}");
        let kept = || KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut kept = kept();
            if let Some(place) = kept.iter().position(|(other, ..)| *other == key) {
                kept[place..].rotate_left(1);
                let (_, shape, used) = &kept[kept.len() - 1];
                named.used.extend(used.clone());
                return Ok(shape.clone());
            }
        }
        let shape = Self::parse_named(value, path, meshes, named)?;
        // Imported files can change.
        if shape.meshes().is_empty() {
            let mut kept = kept();
            kept.push((key, shape.clone(), named.used.clone()));
            let old = kept.len().saturating_sub(MOST_KEPT);
            kept.drain(..old);
        }
        Ok(shape)
    }

    /// Signed distance to the surface, or a value closer to 0; negative inside. Where
    /// blends run out it can be somewhat too large; `range` never is.
    pub fn distance(&self, point: Vec3) -> f64 {
        self.op.distance(self.enter(point)) * self.scale
    }

    /// A point in the shape's own space.
    pub(crate) fn enter(&self, point: Vec3) -> Vec3 {
        self.inverse_rotation * (point - self.at) / self.scale
    }

    /// Box guaranteed to contain the solid.
    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        let (min, max) = self.op.bounds();
        if min.cmpgt(max).any() {
            return (min, max);
        }
        let mut out = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for corner in 0..8 {
            let pick = |axis: usize| {
                if corner >> axis & 1 == 0 {
                    min[axis]
                } else {
                    max[axis]
                }
            };
            let p = self.rotation * (Vec3::new(pick(0), pick(1), pick(2)) * self.scale) + self.at;
            out = (out.0.min(p), out.1.max(p));
        }
        out
    }

    /// Lowest and highest value that `distance` could have here if blends ran out elsewhere.
    /// Both are bounds: no surface is within the first outside, or the second inside.
    pub(crate) fn range(&self, point: Vec3) -> (f64, f64) {
        let (low, high) = self.op.range(self.enter(point));
        (low * self.scale, high * self.scale)
    }

    /// Smallest declared dimension, used to warn about under-sampling.
    pub(crate) fn smallest_feature(&self) -> f64 {
        let local = match &self.op {
            Op::Box { half, .. } => half.min_element() * 2.0,
            Op::Sphere { radius } => radius * 2.0,
            Op::Cylinder { radius, half, .. } => radius.min(*half) * 2.0,
            Op::Torus { tube, .. } => tube * 2.0,
            Op::Capsule { radius, .. } => radius * 2.0,
            Op::Extrude { half, .. } => half * 2.0,
            Op::Text { letters, half } => letters.stroke().min(half * 2.0),
            Op::Tube(tube) => tube.smallest_feature(),
            Op::Gear(gear) => gear.smallest_feature(),
            Op::Thread(thread) => thread.smallest_feature(),
            Op::Coil(coil) => coil.smallest_feature(),
            Op::Strip(strip) => strip.smallest_feature(),
            Op::Dome(dome) => dome.smallest_feature(),
            // Lost mesh detail is measured after the build instead.
            Op::Revolve { .. } | Op::Loft(_) | Op::Inflate(_) | Op::Mesh { .. } => f64::INFINITY,
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => children
                .iter()
                .map(Shape::smallest_feature)
                .fold(f64::INFINITY, f64::min),
            Op::Shell { child, thickness } => child.smallest_feature().min(*thickness),
            Op::Offset { child, distance } => child.smallest_feature() + distance.max(0.0) * 2.0,
        };
        local * self.scale
    }

    /// What has the [`Shape::smallest_feature`], and the middle of it.
    pub(crate) fn smallest_place(&self) -> (&'static str, Vec3) {
        let children = match &self.op {
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => children.as_slice(),
            Op::Offset { child, .. } => std::slice::from_ref(&**child),
            Op::Shell { child, thickness } if child.smallest_feature() < *thickness => {
                std::slice::from_ref(&**child)
            }
            _ => &[],
        };
        let smallest = children
            .iter()
            .min_by(|a, b| a.smallest_feature().total_cmp(&b.smallest_feature()));
        let (name, at) = smallest.map_or_else(
            || {
                let (low, high) = self.op.bounds();
                (self.op.name(), (low + high) * 0.5)
            },
            Self::smallest_place,
        );
        (name, self.rotation * (at * self.scale) + self.at)
    }

    /// The larger faces that are flat or round about an axis.
    fn faces(&self) -> Vec<Face> {
        let round = |radius: f64| Face::Round(Vec3::ZERO, Vec3::Y, radius);
        let found = match &self.op {
            Op::Box { half, .. } => [Vec3::X, Vec3::Y, Vec3::Z]
                .into_iter()
                .flat_map(|n| [n, -n].map(|n| Face::Flat(n, half.dot(n.abs()))))
                .collect(),
            Op::Cylinder { half, radius, .. } => vec![
                Face::Flat(Vec3::Y, *half),
                Face::Flat(Vec3::NEG_Y, *half),
                round(*radius),
            ],
            Op::Extrude { outline, half } => {
                let sides = outline.long_edges(false).into_iter();
                let sides = sides.map(|(n, d)| Face::Flat(n.extend(0.0), d));
                let ends = [Vec3::Z, Vec3::NEG_Z].map(|n| Face::Flat(n, *half));
                sides.chain(ends).collect()
            }
            Op::Thread(thread) => [Vec3::Y, Vec3::NEG_Y]
                .map(|n| Face::Flat(n, thread.half()))
                .into(),
            Op::Loft(loft) => loft.flat_ends().map(|(n, d)| Face::Flat(n, d)).collect(),
            Op::Revolve { outline } => {
                let edges = outline.long_edges(true).into_iter();
                let face = |(n, d): (DVec2, f64)| {
                    if n.y.abs() > 1.0 - 1e-9 {
                        Some(Face::Flat(Vec3::Y * n.y.signum(), d))
                    } else {
                        (n.x > 1.0 - 1e-9 && d > 0.0).then(|| round(d))
                    }
                };
                edges.filter_map(face).collect()
            }
            Op::Union { children, .. } => children.iter().flat_map(Self::faces).collect(),
            Op::Difference { children, .. } => children[0].faces(),
            _ => Vec::new(),
        };
        let placed = |face: Face| face.placed(|v| self.rotation * v, self.scale, self.at);
        found.into_iter().map(placed).collect()
    }

    /// Vertices of the imported meshes inside this shape, placed in its parent's space.
    pub(crate) fn mesh_points(&self, limit: usize) -> Vec<Vec3> {
        let points = match &self.op {
            Op::Mesh { field, flip } => field.sample(limit).map(|p| p * *flip).collect(),
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => children
                .iter()
                .flat_map(|c| c.mesh_points(limit.div_ceil(children.len())))
                .collect(),
            Op::Shell { child, .. } | Op::Offset { child, .. } => child.mesh_points(limit),
            _ => Vec::new(),
        };
        points
            .into_iter()
            .map(|p| self.rotation * (p * self.scale) + self.at)
            .collect()
    }

    /// Imported meshes inside this shape.
    pub(crate) fn meshes(&self) -> Vec<&MeshField> {
        match &self.op {
            Op::Mesh { field, .. } => vec![field],
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => children.iter().flat_map(Self::meshes).collect(),
            Op::Shell { child, .. } | Op::Offset { child, .. } => child.meshes(),
            Op::Strip(strip) => strip.surface().meshes(),
            Op::Dome(dome) => dome.surface().meshes(),
            _ => Vec::new(),
        }
    }

    /// Gears inside this shape, always in the same order.
    pub(crate) fn gears(&self) -> Vec<Placed> {
        let mut found = Vec::new();
        self.visit(&|p| p, 1.0, &mut |op, place, scale| {
            if let Op::Gear(gear) = op {
                found.push(Placed::new(gear, place, scale));
            }
        });
        found
    }

    /// Threads inside this shape, always in the same order.
    pub(crate) fn threads(&self) -> Vec<PlacedThread> {
        let mut found = Vec::new();
        self.visit(&|p| p, 1.0, &mut |op, place, scale| {
            if let Op::Thread(thread) = op {
                found.push(PlacedThread::new(thread, place, scale));
            }
        });
        found
    }

    /// Show all operations, with what leads from their space out of this shape's.
    fn visit(&self, place: &dyn Fn(Vec3) -> Vec3, scale: f64, see: &mut Seer<'_>) {
        let out = |p: Vec3| place(self.rotation * (p * self.scale) + self.at);
        let scale = scale * self.scale;
        see(&self.op, &out, scale);
        for child in self.parts() {
            child.visit(&out, scale, see);
        }
    }

    fn parts(&self) -> Vec<&Shape> {
        match &self.op {
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => children.iter().collect(),
            Op::Shell { child, .. } | Op::Offset { child, .. } => vec![child],
            _ => Vec::new(),
        }
    }

    pub(crate) fn has_paint(&self) -> bool {
        self.paint.is_some() || self.parts().into_iter().any(Self::has_paint)
    }

    /// Areas of the surface with a look of their own. Later ones cover earlier ones.
    pub(crate) fn areas(&self) -> Vec<Area> {
        let mut found = Vec::new();
        self.find_areas(&|shape| shape, false, &mut found);
        found
    }

    fn find_areas(&self, place: &dyn Fn(Shape) -> Shape, skin: bool, found: &mut Vec<Area>) {
        if let Some(paint) = &self.paint {
            found.push(Area {
                shape: place(self.clone()),
                skin,
                free: false,
                paint: (**paint).clone(),
            });
        }
        let within = |shape: Shape| {
            let op = match &self.op {
                Op::Offset { distance, .. } => Op::Offset {
                    child: Box::new(shape),
                    distance: *distance,
                },
                _ => Op::Union {
                    children: vec![shape],
                    smooth: Blend::default(),
                },
            };
            place(Shape {
                at: self.at,
                scale: self.scale,
                ..Shape::placed(op).with_rotation(self.rotation)
            })
        };
        let cuts = matches!(self.op, Op::Difference { .. } | Op::Intersect { .. });
        for (i, child) in self.parts().into_iter().enumerate() {
            // What cuts colors the cut faces, not what is left inside of it.
            child.find_areas(&within, skin || (cuts && i > 0), found);
        }
    }

    /// The shape without the text that is put on or cut in as it is, and without round holes up
    /// to a radius of `round`, which go to `texts`.
    /// Those with the numbers in `left` stay. All are counted in `count`.
    pub(crate) fn without_texts(
        &self,
        left: &HashSet<usize>,
        round: f64,
        count: &mut usize,
        texts: &mut Vec<(usize, Text)>,
    ) -> Self {
        let mut taker = Taker {
            left,
            round,
            count,
            texts,
        };
        taker.take(self, Place::HERE, None)
    }

    /// The texts of a shape that only colors, if it has nothing else in it.
    pub(crate) fn painted_texts(&self) -> Option<Vec<Text>> {
        let mut texts = Vec::new();
        // Only the color around all of it counts.
        let paint = self.paint.as_deref()?;
        if !self.is_text() {
            return None;
        }
        self.find_texts(Place::HERE, Use::Paint, Some(paint), &mut texts);
        for text in &mut texts {
            text.paint = Some(paint.clone());
        }
        Some(texts)
    }

    /// Whether this is text and nothing else.
    fn is_text(&self) -> bool {
        match &self.op {
            Op::Text { .. } => true,
            Op::Union { children, smooth } => {
                smooth.width == 0.0 && children.iter().all(Self::is_text)
            }
            _ => false,
        }
    }

    /// Returns whether there is nothing else in it. What is cut may also be round.
    fn find_texts(
        &self,
        around: Place,
        purpose: Use,
        paint: Option<&Paint>,
        texts: &mut Vec<Text>,
    ) -> bool {
        let place = around.of(self);
        let paint = self.paint.as_deref().or(paint);
        let mut push = |letters, place, profile| {
            texts.push(Text {
                letters,
                profile,
                place,
                purpose,
                paint: paint.cloned(),
            });
        };
        if let Op::Text { letters, half } = &self.op {
            let level = |z| Level { z, size: 1.0 };
            push(letters.clone(), place, vec![level(-half), level(*half)]);
            return true;
        }
        if let Some((place, profile)) = self.round(around).filter(|_| purpose == Use::Cut) {
            push(Letters::circle(SIDES), place, profile);
            return true;
        }
        match &self.op {
            Op::Union { children, smooth } if smooth.width == 0.0 => children
                .iter()
                .all(|child| child.find_texts(place, purpose, paint, texts)),
            _ => false,
        }
    }

    /// All texts in it, wherever they are.
    pub(crate) fn all_texts(&self, around: Place, texts: &mut Vec<Text>) {
        if let Op::Text { .. } = &self.op {
            self.find_texts(around, Use::Paint, None, texts);
        }
        for child in self.parts() {
            child.all_texts(around.of(self), texts);
        }
    }

    /// The radius along an axis, which is Z of the place, if that is all there is to the shape.
    fn round(&self, around: Place) -> Option<(Place, Vec<Level>)> {
        let place = around.of(self);
        // Y goes to Z.
        let turn = DQuat::from_rotation_x(-std::f64::consts::FRAC_PI_2);
        let upright = Place {
            rotation: place.rotation * turn,
            ..place
        };
        match &self.op {
            Op::Cylinder {
                radius,
                half,
                round,
            } if *round == 0.0 => {
                let level = |z| Level { z, size: *radius };
                Some((upright, vec![level(-half), level(*half)]))
            }
            Op::Revolve { outline } => Some((upright, radii(outline)?)),
            Op::Union { children, smooth } if smooth.width == 0.0 => {
                if children.iter().any(Self::has_paint) {
                    return None;
                }
                let mut all = children.iter().map(|child| child.round(place));
                let (first, profile) = all.next()??;
                let mut pieces = vec![profile];
                for one in all {
                    let (other, profile) = one?;
                    let axis = first.turn(Vec3::Z).dot(other.turn(Vec3::Z));
                    let start = first.enter(other.at);
                    let size = other.scale / first.scale;
                    let reach = profile.iter().fold(0.0, |a: f64, l| a.max(l.size)) * size;
                    if axis.abs() < 1.0 - 1e-12 || start.truncate().length() > reach * 1e-6 {
                        return None;
                    }
                    let level = |level: &Level| Level {
                        z: start.z + level.z * size * axis.signum(),
                        size: level.size * size,
                    };
                    let mut profile: Vec<Level> = profile.iter().map(level).collect();
                    if axis < 0.0 {
                        profile.reverse();
                    }
                    pieces.push(profile);
                }
                Some((first, outermost(&pieces)?))
            }
            _ => None,
        }
    }

    /// A shape that only colors what is in or on it.
    pub(crate) fn as_paint(&self) -> Option<Area> {
        Some(Area {
            shape: self.clone(),
            skin: false,
            free: true,
            paint: (**self.paint.as_ref()?).clone(),
        })
    }

    /// Where tubes fold into themselves and ends of lofts are sharp, in plain sight, in words.
    pub(crate) fn folds(&self, visible: &dyn Fn(Vec3, f64) -> bool) -> Vec<String> {
        let out = |p: Vec3| self.rotation * (p * self.scale) + self.at;
        let mut found = Vec::new();
        let seen = |p: Vec3, size: f64| visible(out(p), size * self.scale);
        match &self.op {
            Op::Tube(tube) => found.extend(tube.folds(&seen)),
            Op::Loft(loft) => found.extend(loft.folds(&seen)),
            _ => {}
        }
        for child in self.parts() {
            for fold in child.folds(&seen) {
                if !found.contains(&fold) {
                    found.push(fold);
                }
            }
        }
        found
    }

    /// What the author should know about the shapes in this one.
    pub(crate) fn notes(&self) -> Vec<String> {
        let mut found: Vec<String> = self.note.iter().map(|note| note.to_string()).collect();
        for child in self.parts() {
            for note in child.notes() {
                if !found.contains(&note) {
                    found.push(note);
                }
            }
        }
        found
    }

    /// Everywhere that one of the `shapes` of the recipe is used in this one, as a shape.
    pub fn used(&self, name: &str) -> Option<Self> {
        let mut children = Vec::new();
        self.find_used(Place::HERE, name, &mut children);
        let smooth = Blend::default();
        (!children.is_empty()).then(|| Self::placed(Op::Union { children, smooth }))
    }

    fn find_used(&self, around: Place, name: &str, found: &mut Vec<Self>) {
        if self.name.as_deref() == Some(name) {
            found.push(self.placed_in(around));
            return;
        }
        for child in self.parts() {
            child.find_used(around.of(self), name, found);
        }
    }

    /// Everything that is cut out of this one, and what follows its surface, as a shape.
    pub fn cuts(&self) -> Option<Self> {
        let mut children = Vec::new();
        self.find_cuts(Place::HERE, &mut children);
        let smooth = Blend::default();
        (!children.is_empty()).then(|| Self::placed(Op::Union { children, smooth }))
    }

    fn find_cuts(&self, around: Place, found: &mut Vec<Self>) {
        if matches!(self.op, Op::Strip(_) | Op::Dome(_)) {
            found.push(self.placed_in(around));
            return;
        }
        let inside = around.of(self);
        let is_cut = matches!(self.op, Op::Difference { .. });
        for (i, child) in self.parts().into_iter().enumerate() {
            if is_cut && i > 0 {
                found.push(child.placed_in(inside));
            } else {
                child.find_cuts(inside, found);
            }
        }
    }

    /// This one at a place.
    fn placed_in(&self, around: Place) -> Self {
        let shape = Self::placed(Op::Union {
            children: vec![self.clone()],
            smooth: Blend::default(),
        });
        Self {
            at: around.at,
            scale: around.scale,
            ..shape.with_rotation(around.rotation)
        }
    }

    /// Names of the `shapes` of the recipe that are used in this one.
    pub fn names(&self) -> Vec<String> {
        let mut found: Vec<String> = self.name.iter().map(|name| name.to_string()).collect();
        found.extend(self.parts().into_iter().flat_map(Self::names));
        found.sort();
        found.dedup();
        found
    }

    /// The same gears as `gears`, to change.
    pub(crate) fn gears_mut(&mut self) -> Vec<&mut Gear> {
        let gear = |op| match op {
            Leaf::Gear(gear) => Some(gear),
            Leaf::Thread(_) => None,
        };
        self.leaves_mut().into_iter().filter_map(gear).collect()
    }

    /// The same threads as `threads`, to change.
    pub(crate) fn threads_mut(&mut self) -> Vec<&mut Thread> {
        let thread = |op| match op {
            Leaf::Thread(thread) => Some(thread),
            Leaf::Gear(_) => None,
        };
        self.leaves_mut().into_iter().filter_map(thread).collect()
    }

    fn leaves_mut(&mut self) -> Vec<Leaf<'_>> {
        match &mut self.op {
            Op::Gear(gear) => vec![Leaf::Gear(gear)],
            Op::Thread(thread) => vec![Leaf::Thread(thread)],
            Op::Union { children, .. }
            | Op::Difference { children, .. }
            | Op::Intersect { children, .. } => {
                children.iter_mut().flat_map(Self::leaves_mut).collect()
            }
            Op::Shell { child, .. } | Op::Offset { child, .. } => child.leaves_mut(),
            _ => Vec::new(),
        }
    }

    fn placed(op: Op) -> Self {
        Self {
            at: Vec3::ZERO,
            inverse_rotation: DQuat::IDENTITY,
            rotation: DQuat::IDENTITY,
            scale: 1.0,
            op,
            paint: None,
            name: None,
            note: None,
        }
    }

    fn with_rotation(mut self, rotation: DQuat) -> Self {
        self.rotation = rotation;
        self.inverse_rotation = rotation.conjugate();
        self
    }

    /// Reflect across the plane through the origin perpendicular to `axis`.
    ///
    /// Reflection cannot be a rotation, so it is pushed down to the primitives.
    fn mirrored(&self, axis: Axis) -> Self {
        let n = axis.unit();
        let flip = |v: Vec3| v - n * (2.0 * v.dot(n));
        // M R M is a rotation: the axis component along n keeps its sign, the others flip.
        let q = self.rotation;
        let v = Vec3::new(q.x, q.y, q.z);
        let v = -flip(v);
        let mut rotation = DQuat::from_xyzw(v.x, v.y, v.z, q.w);
        let all = |children: &[Shape]| children.iter().map(|c| c.mirrored(axis)).collect();
        let op = match &self.op {
            Op::Capsule { from, to, radius } => Op::Capsule {
                from: flip(*from),
                to: flip(*to),
                radius: *radius,
            },
            Op::Tube(tube) => Op::Tube(tube.map(flip)),
            Op::Loft(loft) => Op::Loft(loft.mirrored(flip(Vec3::ONE))),
            Op::Inflate(body) => Op::Inflate(body.mirrored(flip(Vec3::ONE))),
            Op::Strip(strip) => Op::Strip(strip.mirrored(strip.surface().mirrored(axis), flip)),
            Op::Dome(dome) => Op::Dome(dome.mirrored(dome.surface().mirrored(axis), flip)),
            Op::Extrude { outline, half } => Op::Extrude {
                outline: outline.map(|p| {
                    let f = flip(Vec3::new(p.x, p.y, 0.0));
                    DVec2::new(f.x, f.y)
                }),
                half: *half,
            },
            Op::Revolve { outline } => Op::Revolve {
                outline: outline.map(|p| DVec2::new(p.x, flip(Vec3::new(0.0, p.y, 0.0)).y)),
            },
            Op::Text { letters, half } => Op::Text {
                letters: letters.map(|p| {
                    let f = flip(Vec3::new(p.x, p.y, 0.0));
                    DVec2::new(f.x, f.y)
                }),
                half: *half,
            },
            Op::Gear(gear) => {
                if gear.is_rack() && matches!(axis, Axis::Z) {
                    rotation *= DQuat::from_rotation_y(std::f64::consts::PI);
                }
                Op::Gear(gear.mirrored(axis as usize))
            }
            Op::Thread(thread) => Op::Thread(thread.mirrored(axis as usize)),
            Op::Coil(coil) => Op::Coil(coil.flipped(flip(Vec3::ONE))),
            Op::Union { children, smooth } => Op::Union {
                children: all(children),
                smooth: smooth.map(flip),
            },
            Op::Difference { children, smooth } => Op::Difference {
                children: all(children),
                smooth: smooth.map(flip),
            },
            Op::Intersect { children, smooth } => Op::Intersect {
                children: all(children),
                smooth: smooth.map(flip),
            },
            Op::Shell { child, thickness } => Op::Shell {
                child: Box::new(child.mirrored(axis)),
                thickness: *thickness,
            },
            Op::Offset { child, distance } => Op::Offset {
                child: Box::new(child.mirrored(axis)),
                distance: *distance,
            },
            Op::Mesh { field, flip: old } => Op::Mesh {
                field: field.clone(),
                flip: flip(*old),
            },
            symmetric @ (Op::Box { .. }
            | Op::Sphere { .. }
            | Op::Cylinder { .. }
            | Op::Torus { .. }) => symmetric.clone(),
        };
        Self {
            at: flip(self.at),
            scale: self.scale,
            paint: self.paint.clone(),
            name: self.name.clone(),
            note: self.note.clone(),
            ..Self::placed(op).with_rotation(rotation)
        }
    }
}

impl Op {
    pub(crate) fn distance(&self, p: Vec3) -> f64 {
        match self {
            Op::Box { half, round } => {
                let q = p.abs() - (*half - Vec3::splat(*round));
                q.max(Vec3::ZERO).size() + q.max_element().min(0.0) - round
            }
            Op::Sphere { radius } => p.size() - radius,
            Op::Cylinder {
                radius,
                half,
                round,
            } => {
                let q = DVec2::new(
                    DVec2::new(p.x, p.z).size() - (radius - round),
                    p.y.abs() - (half - round),
                );
                q.max(DVec2::ZERO).size() + q.max_element().min(0.0) - round
            }
            Op::Torus { radius, tube } => {
                DVec2::new(DVec2::new(p.x, p.z).size() - radius, p.y).size() - tube
            }
            Op::Capsule { from, to, radius } => {
                let axis = *to - *from;
                let t = ((p - *from).dot(axis) / axis.length_squared()).clamp(0.0, 1.0);
                (p - *from - axis * t).size() - radius
            }
            Op::Tube(tube) => tube.distance(p),
            Op::Loft(loft) => loft.distance(p),
            Op::Inflate(body) => body.distance(p),
            Op::Strip(strip) => strip.distance(p),
            Op::Dome(dome) => dome.distance(p),
            Op::Extrude { outline, half } => {
                let q = DVec2::new(
                    outline.distance(DVec2::new(p.x, p.y), false),
                    p.z.abs() - half,
                );
                q.max(DVec2::ZERO).size() + q.max_element().min(0.0)
            }
            Op::Text { letters, half } => {
                let q = DVec2::new(letters.distance(DVec2::new(p.x, p.y)), p.z.abs() - half);
                q.max(DVec2::ZERO).size() + q.max_element().min(0.0)
            }
            Op::Revolve { outline } => {
                let q = DVec2::new(DVec2::new(p.x, p.z).size(), p.y);
                outline.distance(q, true)
            }
            Op::Gear(gear) => gear.distance(p),
            Op::Thread(thread) => thread.distance(p),
            Op::Coil(coil) => coil.distance(p),
            Op::Union { children, smooth } => joined(children, smooth, Join::Union, p),
            Op::Intersect { children, smooth } => joined(children, smooth, Join::Intersect, p),
            Op::Difference { children, smooth } => joined(children, smooth, Join::Difference, p),
            Op::Shell { child, thickness } => {
                let d = child.distance(p);
                d.max(-(d + thickness))
            }
            Op::Offset { child, distance } => child.distance(p) - distance,
            Op::Mesh { field, flip } => field.distance(p * *flip),
        }
    }

    pub(crate) fn range(&self, p: Vec3) -> (f64, f64) {
        match self {
            Op::Union { children, smooth } => range_of(children, smooth.width, Join::Union, p),
            Op::Intersect { children, smooth } => {
                range_of(children, smooth.width, Join::Intersect, p)
            }
            Op::Difference { children, smooth } => {
                range_of(children, smooth.width, Join::Difference, p)
            }
            Op::Shell { child, thickness } => {
                let (low, high) = child.range(p);
                (low.max(-(high + thickness)), high.max(-(low + thickness)))
            }
            Op::Offset { child, distance } => {
                let (low, high) = child.range(p);
                (low - distance, high - distance)
            }
            // These can change somewhat faster than the way goes.
            Op::Strip(_) | Op::Dome(_) => loose(self.distance(p)),
            _ => {
                let distance = self.distance(p);
                (distance, distance)
            }
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Op::Box { .. } => "box",
            Op::Sphere { .. } => "sphere",
            Op::Cylinder { .. } => "cylinder",
            Op::Torus { .. } => "torus",
            Op::Capsule { .. } => "capsule",
            Op::Tube(_) => "tube",
            Op::Loft(_) => "loft",
            Op::Inflate(_) => "inflate",
            Op::Strip(_) => "strip",
            Op::Dome(_) => "dome",
            Op::Gear(_) => "gear",
            Op::Thread(_) => "thread",
            Op::Coil(_) => "coil",
            Op::Extrude { .. } => "extrude",
            Op::Revolve { .. } => "revolve",
            Op::Text { .. } => "text",
            Op::Mesh { .. } => "mesh",
            Op::Shell { .. } => "shell",
            _ => "shape",
        }
    }

    fn bounds(&self) -> (Vec3, Vec3) {
        let centered = |half: Vec3| (-half, half);
        let polygon = |outline: &Polygon| {
            outline
                .points()
                .iter()
                .fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(lo, hi), p| {
                    (lo.min(*p), hi.max(*p))
                })
        };
        match self {
            Op::Box { half, .. } => centered(*half),
            Op::Sphere { radius } => centered(Vec3::splat(*radius)),
            Op::Cylinder { radius, half, .. } => centered(Vec3::new(*radius, *half, *radius)),
            Op::Torus { radius, tube } => centered(Vec3::new(radius + tube, *tube, radius + tube)),
            Op::Capsule { from, to, radius } => (
                from.min(*to) - Vec3::splat(*radius),
                from.max(*to) + Vec3::splat(*radius),
            ),
            Op::Tube(tube) => tube.bounds(),
            Op::Loft(loft) => loft.bounds(),
            Op::Inflate(body) => body.bounds(),
            Op::Strip(strip) => strip.bounds(),
            Op::Dome(dome) => dome.bounds(),
            Op::Gear(gear) => gear.bounds(),
            Op::Thread(thread) => thread.bounds(),
            Op::Coil(coil) => coil.bounds(),
            Op::Extrude { outline, half } => {
                let (lo, hi) = polygon(outline);
                (lo.extend(-half), hi.extend(*half))
            }
            Op::Text { letters, half } => {
                let (lo, hi) = letters.bounds();
                (lo.extend(-half), hi.extend(*half))
            }
            Op::Revolve { outline } => {
                let (lo, hi) = polygon(outline);
                (Vec3::new(-hi.x, lo.y, -hi.x), Vec3::new(hi.x, hi.y, hi.x))
            }
            Op::Union { children, smooth } => {
                let (lo, hi) = children.iter().map(Shape::bounds).fold(
                    (Vec3::INFINITY, Vec3::NEG_INFINITY),
                    |(lo, hi), (a, b)| {
                        if a.cmpgt(b).any() {
                            (lo, hi)
                        } else {
                            (lo.min(a), hi.max(b))
                        }
                    },
                );
                // Blends bulge by at most this much each.
                let grow = Vec3::splat(smooth.width * 0.25 * (children.len() - 1) as f64);
                (lo - grow, hi + grow)
            }
            Op::Difference { children, .. } => children[0].bounds(),
            Op::Intersect { children, .. } => children
                .iter()
                .map(Shape::bounds)
                .fold((Vec3::NEG_INFINITY, Vec3::INFINITY), |(lo, hi), (a, b)| {
                    (lo.max(a), hi.min(b))
                }),
            Op::Mesh { field, flip } => {
                let (a, b) = field.bounds();
                ((a * *flip).min(b * *flip), (a * *flip).max(b * *flip))
            }
            Op::Shell { child, .. } => child.bounds(),
            Op::Offset { child, distance } => {
                let (lo, hi) = child.bounds();
                // Field values underestimate distance outside booleans, so sharp
                // corners can move further than `distance` along the diagonal.
                let grow = Vec3::splat(if *distance > 0.0 { distance * 2.0 } else { 0.0 });
                (lo - grow, hi + grow)
            }
        }
    }
}

/// Outward unit normal from differences at the corners of a small tetrahedron.
pub(crate) fn normal(distance: impl FnMut(Vec3) -> f64, p: Vec3, step: f64) -> Vec3 {
    slope(distance, p, step).0
}

/// The same, and how fast the distance changes that way.
pub(crate) fn slope(mut distance: impl FnMut(Vec3) -> f64, p: Vec3, step: f64) -> (Vec3, f64) {
    let sum = [
        Vec3::new(1.0, 1.0, 1.0),
        Vec3::new(1.0, -1.0, -1.0),
        Vec3::new(-1.0, 1.0, -1.0),
        Vec3::new(-1.0, -1.0, 1.0),
    ]
    .into_iter()
    .map(|d| d * distance(p + d * step))
    .sum::<Vec3>();
    (sum.unit_or(Vec3::ZERO), sum.size() / (4.0 * step))
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Join {
    Union,
    Difference,
    Intersect,
}

impl Join {
    /// Whether child `index` counts with its inside out, for all to be joined as a union.
    fn turns(self, index: usize) -> bool {
        match self {
            Join::Union => false,
            Join::Intersect => true,
            Join::Difference => index == 0,
        }
    }

    /// Join children, given their numbers and the distance to one of them at a place.
    pub(crate) fn all(
        self,
        blend: &Blend,
        children: impl Iterator<Item = usize>,
        distance: impl Fn(usize, Vec3) -> f64,
        p: Vec3,
    ) -> f64 {
        let turned = |i: usize, p: Vec3| {
            let distance = distance(i, p);
            if self.turns(i) {
                -distance
            } else {
                distance
            }
        };
        let least = blend.least(children, turned, p, self == Join::Union);
        if self == Join::Union {
            least
        } else {
            -least
        }
    }
}

/// Range for a distance that can change up to twice as fast as the way goes.
pub(crate) fn loose(distance: f64) -> (f64, f64) {
    (distance.min(distance * 0.5), distance.max(distance * 0.5))
}

/// Distance to children taken together.
fn joined(children: &[Shape], blend: &Blend, join: Join, p: Vec3) -> f64 {
    join.all(blend, 0..children.len(), |i, p| children[i].distance(p), p)
}

/// See `Shape::range`.
fn range_of(children: &[Shape], width: f64, join: Join, p: Vec3) -> (f64, f64) {
    ranges_joined(children.iter().map(|child| child.range(p)), width, join)
}

/// Range of children taken together, given those of each.
pub(crate) fn ranges_joined(
    mut ranges: impl Iterator<Item = (f64, f64)>,
    width: f64,
    join: Join,
) -> (f64, f64) {
    let least = |a: f64, b: f64| smooth_min(a, b, width);
    let first = ranges.next().expect("at least one child");
    ranges.fold(first, |(low, high), (child_low, child_high)| match join {
        Join::Union => (least(low, child_low), high.min(child_high)),
        Join::Intersect => (low.max(child_low), -least(-high, -child_high)),
        Join::Difference => (low.max(-child_high), -least(-high, child_low)),
    })
}

/// Find out where a blend belongs.
fn blended(children: &[Shape], width: f64, join: Join) -> Blend {
    let mut blend = Blend {
        width,
        seams: Vec::new(),
    };
    if width <= 0.0 {
        return blend;
    }
    let mut before = Joined::new(join, &children[0]);
    let mut around = children[0].bounds();
    let mut faces = children[0].faces();
    for (i, child) in children.iter().enumerate().skip(1) {
        let (low, high) = child.bounds();
        let more = child.faces();
        let is_shared = |face: &Face| {
            let same = |known: &Face| known.is_same(face, 1e-9, width * 1e-5);
            matches!(face, Face::Flat(..)) && faces.iter().any(same)
        };
        // In a union, the other one can also end below a face.
        let (shared, mut single): (Vec<Face>, Vec<Face>) =
            more.iter().copied().partition(is_shared);
        single.extend(&faces);
        if join != Join::Union {
            single.clear();
        }
        faces.extend(more);
        let seam = Seam::find(
            &before,
            &Local::whole(child),
            (around.0.max(low), around.1.min(high)),
            (&shared, &single),
            width,
        );
        blend.seams.push(seam);
        before.push(i, child);
        if join == Join::Union {
            around = (around.0.min(low), around.1.max(high));
        }
    }
    blend
}

struct Context<'a, 'n> {
    /// Shapes left before the part counts as too complex.
    budget: usize,
    /// How deep shapes were nested so far.
    deepest: usize,
    meshes: &'a MeshSource<'a>,
    named: &'a mut Named<'n>,
}

fn parse(
    mut value: Value,
    path: &str,
    depth: usize,
    context: &mut Context<'_, '_>,
) -> Result<Shape, SolidError> {
    let fail = |message: String| SolidError::new(path, message);
    if let Value::String(name) = &value {
        return parse_by_name(name, path, depth, context);
    }
    if depth > MAX_DEPTH {
        return Err(fail(format!("shapes are nested deeper than {MAX_DEPTH}")));
    }
    context.deepest = context.deepest.max(depth);
    spend(context, 1, path)?;
    let Some(object) = value.as_object_mut() else {
        return Err(fail(
            "expected a shape object with an `op` field, or the name of one in `shapes`".into(),
        ));
    };
    let vector = |raw: Option<Value>, key: &str| -> Result<Vec3, SolidError> {
        match raw {
            None => Ok(Vec3::ZERO),
            Some(raw) => serde_json::from_value::<[f64; 3]>(raw)
                .map(Vec3::from)
                .map_err(|_| SolidError::new(format!("{path}.{key}"), "expected [x, y, z]")),
        }
    };
    let at = vector(object.remove("at"), "at")?;
    let rotate = vector(object.remove("rotate"), "rotate")?;
    let scale = match object.remove("scale") {
        None => 1.0,
        Some(raw) => raw
            .as_f64()
            .filter(|s| *s > 0.0)
            .ok_or_else(|| fail("`scale` must be one positive number (uniform)".into()))?,
    };
    let paint = parse_paint(object, path)?.map(Arc::new);
    let on = match object.remove("on") {
        Some(on) => Some(crate::on::place(
            on,
            &format!("{path}.on"),
            |shape, path| only_looked_at(shape, path, depth, context),
        )?),
        None => None,
    };
    let raw: RawOp = serde_json::from_value(value).map_err(|err| fail(err.to_string()))?;

    let positive = |values: &[(&str, f64)]| -> Result<(), SolidError> {
        match values.iter().find(|(_, v)| *v <= 0.0) {
            Some((key, v)) => Err(SolidError::new(
                path,
                format!("`{key}` must be greater than 0, got {v}"),
            )),
            None => Ok(()),
        }
    };
    let rounding = |round: f64, limit: f64| -> Result<(), SolidError> {
        if (0.0..=limit).contains(&round) {
            Ok(())
        } else {
            Err(SolidError::new(
                path,
                format!("`round` must be 0 to {limit} (half the smallest side), got {round}"),
            ))
        }
    };
    let blend = |smooth: f64| -> Result<(), SolidError> {
        if smooth >= 0.0 {
            Ok(())
        } else {
            Err(SolidError::new(path, "`smooth` must not be negative"))
        }
    };
    let mut list = |children: Vec<Value>| -> Result<Vec<Shape>, SolidError> {
        if children.is_empty() {
            return Err(SolidError::new(path, "`children` is empty"));
        }
        children
            .into_iter()
            .enumerate()
            .map(|(i, c)| parse(c, &format!("{path}.children[{i}]"), depth + 1, context))
            .collect()
    };

    let mut note = None;
    let op = match raw {
        RawOp::Box { size, round } => {
            positive(&[
                ("size.x", size[0]),
                ("size.y", size[1]),
                ("size.z", size[2]),
            ])?;
            let half = Vec3::from(size) * 0.5;
            rounding(round, half.min_element())?;
            Op::Box { half, round }
        }
        RawOp::Sphere { radius } => {
            positive(&[("radius", radius)])?;
            Op::Sphere { radius }
        }
        RawOp::Cylinder {
            radius,
            height,
            round,
        } => {
            positive(&[("radius", radius), ("height", height)])?;
            let half = height * 0.5;
            rounding(round, half.min(radius))?;
            Op::Cylinder {
                radius,
                half,
                round,
            }
        }
        RawOp::Cone {
            radius_bottom,
            radius_top,
            height,
        } => {
            positive(&[
                ("height", height),
                ("radius_bottom + radius_top", radius_bottom + radius_top),
            ])?;
            if radius_bottom < 0.0 || radius_top < 0.0 {
                return Err(fail("cone radii must not be negative".into()));
            }
            let half = height * 0.5;
            let mut points = vec![DVec2::new(0.0, -half)];
            if radius_bottom > 0.0 {
                points.push(DVec2::new(radius_bottom, -half));
            }
            if radius_top > 0.0 {
                points.push(DVec2::new(radius_top, half));
            }
            points.push(DVec2::new(0.0, half));
            Op::Revolve {
                outline: Polygon::new(points),
            }
        }
        RawOp::Torus { radius, tube } => {
            positive(&[("radius", radius), ("tube", tube)])?;
            Op::Torus { radius, tube }
        }
        RawOp::Capsule { from, to, radius } => {
            positive(&[("radius", radius)])?;
            if from == to {
                return Err(fail("`from` and `to` are equal; use a sphere".into()));
            }
            Op::Capsule {
                from: from.into(),
                to: to.into(),
                radius,
            }
        }
        RawOp::Tube {
            points,
            radius,
            curved,
            wall,
            ends,
        } => {
            spend(context, points.len(), path)?;
            let points: Vec<Vec3> = points.into_iter().map(Vec3::from).collect();
            if points.len() < 2 {
                return Err(fail("`points` needs at least 2 points".into()));
            }
            if let Some(i) = points.windows(2).position(|w| w[0] == w[1]) {
                return Err(fail(format!("`points` {i} and {} are equal", i + 1)));
            }
            let radii = match radius {
                Radius::Same(radius) => vec![radius; points.len()],
                Radius::Each(radii) => radii,
            };
            if radii.len() != points.len() {
                return Err(fail(format!(
                    "`radius` must be one number or one for each of the {} points, got {}",
                    points.len(),
                    radii.len()
                )));
            }
            let thinnest = radii.iter().copied().fold(f64::INFINITY, f64::min);
            positive(&[("radius", thinnest)])?;
            if let Some(wall) = wall {
                positive(&[("wall", wall)])?;
                if wall >= thinnest {
                    return Err(fail(format!(
                        "`wall` must be less than the smallest radius {thinnest}, got {wall}"
                    )));
                }
                if ends == Ends::Round {
                    return Err(fail(
                        "a tube with a `wall` is open and has flat ends".into(),
                    ));
                }
            }
            Op::Tube(Tube::new(&points, &radii, curved, wall, ends == Ends::Flat))
        }
        RawOp::Extrude {
            points,
            height,
            bend,
        } => {
            positive(&[("height", height)])?;
            spend(context, points.len(), path)?;
            let (outline, moved) = trace_eased(&points, false, bend).map_err(fail)?;
            note = eased(&moved, bend, "extrude");
            Op::Extrude {
                outline,
                half: height * 0.5,
            }
        }
        RawOp::Revolve { points, bend } => {
            spend(context, points.len(), path)?;
            let (outline, moved) = trace_eased(&points, true, bend).map_err(fail)?;
            note = eased(&moved, bend, "revolve");
            Op::Revolve { outline }
        }
        RawOp::Text {
            text,
            size,
            height,
            bold,
            align,
            spacing,
        } => {
            positive(&[("size", size), ("height", height)])?;
            spend(context, text.chars().count(), path)?;
            Op::Text {
                letters: Letters::new(&text, size, bold, align, spacing).map_err(fail)?,
                half: height * 0.5,
            }
        }
        RawOp::Inflate {
            points,
            thickness,
            bend,
        } => {
            spend(context, points.len(), path)?;
            let (body, moved) = Inflate::new(&points, &thickness, bend).map_err(fail)?;
            note = eased(&moved, bend, "inflate");
            Op::Inflate(body)
        }
        RawOp::Strip {
            surface,
            points,
            width,
            height,
            round,
            ends,
        } => {
            positive(&[("width", width), ("height", height)])?;
            rounding(round, height.min(width * 0.5))?;
            spend(context, points.len(), path)?;
            let surface = only_looked_at(surface, &format!("{path}.surface"), depth, context)?;
            let points: Vec<Vec3> = points.into_iter().map(Vec3::from).collect();
            let band = Band {
                width,
                height,
                round,
                has_flat_ends: ends == Ends::Flat,
            };
            let (strip, moved) = Strip::new(surface, &points, &band).map_err(fail)?;
            let far: Vec<String> = (moved.iter().enumerate())
                .filter(|(_, by)| **by > width)
                .map(|(point, by)| format!("{point} by {by:.6}"))
                .collect();
            note = (!far.is_empty()).then(|| {
                let far = far.join(", ");
                // The report already tells which part it is.
                let (part, rest) = path.split_once('.').unwrap_or(("", path));
                let path = if part.starts_with("parts[") {
                    rest
                } else {
                    path
                };
                format!(
                    "the `strip` at `{path}` moves `points` {far} m, to the closest places on \
                     its surface"
                )
                .into()
            });
            Op::Strip(strip)
        }
        RawOp::Dome {
            surface,
            from,
            to,
            width,
            height,
            depth: inward,
        } => {
            let (height, is_hollow) =
                match (height, inward) {
                    (Some(height), None) => (height, false),
                    (None, Some(depth)) => (depth, true),
                    _ => return Err(fail(
                        "give either `height`, for a bulge to add, or `depth`, for a hollow to \
                         cut out"
                            .into(),
                    )),
                };
            positive(&[
                ("width", width),
                (if is_hollow { "depth" } else { "height" }, height),
            ])?;
            let surface = only_looked_at(surface, &format!("{path}.surface"), depth, context)?;
            let line = (from.into(), to.into());
            Op::Dome(Dome::new(surface, line, width, height, is_hollow).map_err(fail)?)
        }
        RawOp::Loft { sections } => {
            let points = sections.iter().map(|s| s.points.len()).sum();
            spend(context, points, path)?;
            Op::Loft(Loft::new(&sections).map_err(fail)?)
        }
        RawOp::Gear {
            teeth,
            module,
            height,
            helix,
            ring,
            pressure_angle,
            backlash,
        } => {
            let teeth = Teeth {
                teeth,
                module,
                height,
                pressure_angle,
                backlash,
            };
            let gear = match ring {
                Some(radius) => Gear::ring(&teeth, helix, radius),
                None => Gear::wheel(&teeth, helix),
            };
            Op::Gear(gear.map_err(fail)?)
        }
        RawOp::Rack {
            teeth,
            module,
            height,
            back,
            pressure_angle,
            backlash,
        } => {
            let teeth = Teeth {
                teeth,
                module,
                height,
                pressure_angle,
                backlash,
            };
            Op::Gear(Gear::rack(&teeth, back.unwrap_or(2.0 * module)).map_err(fail)?)
        }
        RawOp::Thread(raw) => Op::Thread(Thread::new(&raw).map_err(fail)?),
        RawOp::Coil(raw) => Op::Coil(Coil::new(&raw).map_err(fail)?),
        RawOp::Union { children, smooth } => {
            blend(smooth)?;
            let children = list(children)?;
            Op::Union {
                smooth: blended(&children, smooth, Join::Union),
                children,
            }
        }
        RawOp::Difference { children, smooth } => {
            blend(smooth)?;
            let children = list(children)?;
            Op::Difference {
                smooth: blended(&children, smooth, Join::Difference),
                children,
            }
        }
        RawOp::Intersect { children, smooth } => {
            blend(smooth)?;
            let children = list(children)?;
            Op::Intersect {
                smooth: blended(&children, smooth, Join::Intersect),
                children,
            }
        }
        RawOp::Shell { child, thickness } => {
            positive(&[("thickness", thickness)])?;
            Op::Shell {
                child: Box::new(parse(child, &format!("{path}.child"), depth + 1, context)?),
                thickness,
            }
        }
        RawOp::Offset { child, distance } => Op::Offset {
            child: Box::new(parse(child, &format!("{path}.child"), depth + 1, context)?),
            distance,
        },
        RawOp::Mesh { name } => Op::Mesh {
            field: (context.meshes)(&name).map_err(fail)?,
            flip: Vec3::ONE,
        },
        RawOp::Shape { name } => Op::Union {
            children: vec![parse_by_name(&name, path, depth, context)?],
            smooth: Blend::default(),
        },
        RawOp::Mirror { child, axis } => {
            let before = context.budget;
            let child = parse(child, &format!("{path}.child"), depth + 1, context)?;
            spend(context, before - context.budget, path)?;
            Op::Union {
                children: vec![child.mirrored(axis), child],
                smooth: Blend::default(),
            }
        }
        RawOp::LinearArray { child, count, step } => {
            copies(child, count, path, depth, context, |i| Shape {
                at: Vec3::from(step) * f64::from(i),
                ..Shape::placed(Op::Sphere { radius: 1.0 })
            })?
        }
        RawOp::PolarArray {
            child,
            count,
            axis,
            angle,
        } => {
            // A full turn must not place the last copy on top of the first.
            let gaps = if (angle.abs() - 360.0).abs() < 1e-9 {
                count
            } else {
                count.saturating_sub(1).max(1)
            };
            let step = angle.to_radians() / f64::from(gaps.max(1));
            copies(child, count, path, depth, context, |i| {
                Shape::placed(Op::Sphere { radius: 1.0 })
                    .with_rotation(DQuat::from_axis_angle(axis.unit(), step * f64::from(i)))
            })?
        }
    };

    let r = rotate * std::f64::consts::PI / 180.0;
    // Rotate about X, then Y, then Z in the parent's fixed axes.
    let rotation =
        DQuat::from_rotation_z(r.z) * DQuat::from_rotation_y(r.y) * DQuat::from_rotation_x(r.x);
    let (at, rotation) = match on {
        Some((place, turn)) => (place + turn * at, turn * rotation),
        None => (at, rotation),
    };
    Ok(Shape {
        at,
        scale,
        paint,
        note,
        ..Shape::placed(op).with_rotation(rotation)
    })
}

/// Parse a shape that does not become a piece of the part.
fn only_looked_at(
    shape: Value,
    path: &str,
    depth: usize,
    context: &mut Context<'_, '_>,
) -> Result<Shape, SolidError> {
    let before = context.budget;
    let shape = parse(shape, path, depth + 1, context);
    context.budget = before;
    shape
}

/// Parse a shape of the recipe's `shapes`.
fn parse_by_name(
    name: &str,
    path: &str,
    depth: usize,
    context: &mut Context<'_, '_>,
) -> Result<Shape, SolidError> {
    if context.named.around.iter().any(|other| other == name) {
        let way = context.named.around.join("` -> `");
        return Err(SolidError::new(
            path,
            format!("a shape cannot be made of itself: `{way}` -> `{name}`"),
        ));
    }
    let shape = context.named.get(name).map_err(|mut err| {
        if err.path.is_empty() {
            err.path = path.into();
        }
        err
    })?;
    if let Some(ready) = context.named.ready.get(name) {
        if depth + ready.depth <= MAX_DEPTH {
            let (shape, cost) = (ready.shape.clone(), ready.cost);
            context.deepest = context.deepest.max(depth + ready.depth);
            spend(context, cost, path)?;
            return Ok(shape);
        }
    }
    let (budget, deepest) = (context.budget, context.deepest);
    context.deepest = depth;
    context.named.around.push(name.into());
    let shape = parse(shape, &format!("shapes.{name}"), depth + 1, context);
    context.named.around.pop();
    let mut shape = shape?;
    shape.name = Some(name.into());
    let ready = Ready {
        shape: shape.clone(),
        cost: budget - context.budget,
        depth: context.deepest - depth,
    };
    context.named.ready.insert(name.into(), ready);
    context.deepest = context.deepest.max(deepest);
    Ok(shape)
}

/// What was done to keep to a `bend`, in words.
fn eased(moved: &[(usize, f64)], bend: Option<f64>, op: &str) -> Option<Arc<str>> {
    let least = bend? * 0.01;
    let moved: Vec<String> = (moved.iter())
        .filter(|(_, by)| *by >= least)
        .map(|(point, by)| format!("{point} by {by:.6}"))
        .collect();
    let all = moved.join(", ");
    (!moved.is_empty()).then(|| format!("`bend` leads the `{op}` past `points` {all} m").into())
}

/// Take the look of a shape out of its description.
fn parse_paint(object: &mut Map<String, Value>, path: &str) -> Result<Option<Paint>, SolidError> {
    let mut take = |key: &str| object.remove(key);
    let fields = ["color", "metallic", "roughness", "emissive"].map(|key| (key, take(key)));
    let [(_, color), others @ ..] = fields;
    let Some(color) = color else {
        return match others.iter().find(|(_, value)| value.is_some()) {
            Some((key, _)) => Err(SolidError::new(
                path,
                format!("`{key}` of a shape needs a `color` too, or belongs to the part"),
            )),
            None => Ok(None),
        };
    };
    let fail = |key: &str, message: &str| SolidError::new(format!("{path}.{key}"), message);
    let color = serde_json::from_value::<Vec<f32>>(color)
        .map_err(|_| fail("color", crate::recipe::COLOR_FORM))?;
    let color = crate::recipe::color(&color).map_err(|message| fail("color", message))?;
    let unit = |v: &f32| (0.0..=1.0).contains(v);
    let [metallic, roughness, (_, emissive)] = others;
    let part = |(key, value): (&str, Option<Value>)| {
        let Some(value) = value else {
            return Ok(None);
        };
        let number = value.as_f64().map(|v| v as f32).filter(unit);
        number.map(Some).ok_or_else(|| fail(key, "must be 0 to 1"))
    };
    let emissive = match emissive {
        None => [0.0; 3],
        Some(value) => serde_json::from_value::<[f32; 3]>(value)
            .ok()
            .filter(|light| light.iter().all(unit))
            .ok_or_else(|| fail("emissive", "expected [r, g, b] in 0..1"))?,
    };
    Ok(Some(Paint {
        look: Look {
            color,
            metallic: part(metallic)?,
            roughness: part(roughness)?,
            emissive,
        },
        path: path.into(),
    }))
}

fn copies(
    child: Value,
    count: u32,
    path: &str,
    depth: usize,
    context: &mut Context<'_, '_>,
    place: impl Fn(u32) -> Shape,
) -> Result<Op, SolidError> {
    if !(1..=MAX_COPIES).contains(&count) {
        return Err(SolidError::new(
            path,
            format!("`count` must be 1 to {MAX_COPIES}, got {count}"),
        ));
    }
    let before = context.budget;
    let child = parse(child, &format!("{path}.child"), depth + 1, context)?;
    spend(
        context,
        (before - context.budget) * (count as usize - 1),
        path,
    )?;
    Ok(Op::Union {
        children: (0..count)
            .map(|i| {
                let mut copy = place(i);
                copy.op = Op::Union {
                    children: vec![child.clone()],
                    smooth: Blend::default(),
                };
                copy
            })
            .collect(),
        smooth: Blend::default(),
    })
}

fn spend(context: &mut Context<'_, '_>, amount: usize, path: &str) -> Result<(), SolidError> {
    context.budget = context.budget.checked_sub(amount).ok_or_else(|| {
        SolidError::new(
            path,
            format!("part expands to more than {MAX_NODES} shapes; split it into several parts"),
        )
    })?;
    Ok(())
}
