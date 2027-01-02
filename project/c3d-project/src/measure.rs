//! Measures gaps between parts, walls, and how much a vessel holds.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::f64::consts::TAU;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use c3d_animation::Clip;
use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{DMat4, DVec2, DVec3, Vec3};
use c3d_core::parallel::parallel_map;
use c3d_core::EntityId;
use c3d_render_cpu::Surface;
use c3d_scene_doc::SceneDoc;
use c3d_solid::{MeshField, Part, Recipe, Shape, SolidError};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::cloud::{Cloud, Search};
use crate::error::{ProjectError, ProjectResult};
use crate::interference::{motions, repeats, steps, Body};
use crate::model::world_matrix;
use crate::relief::{self, OutlineReport, ReliefReport};
use crate::smoothness::{smoothness, Limits, SmoothnessReport};
use crate::Project;

/// Columns along the longer horizontal side when filling a vessel.
const COLUMNS: f64 = 200.0;
/// Separate pools of water listed.
const POOLS: usize = 5;
/// Close points from which the closest place is looked for.
const STARTS: usize = 12;
/// Moments checked between the two next to the closest one.
const FINER: usize = 16;
/// Resolution of a shape that is measured without being a part.
const SHAPE_CELLS: u32 = 192;

/// Smallest distance between two parts, each with everything attached to it.
#[derive(Debug, Clone, Serialize)]
pub struct GapReport {
    /// Names of the parts.
    pub parts: [String; 2],
    /// The pieces that are closest, where these are not the parts themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pieces: Option<[String; 2]>,
    /// Smallest distance in meters; 0 if they overlap.
    pub gap: f64,
    /// Deepest point of one part inside the other, if they overlap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlap: Option<f64>,
    /// Closest points on the first and second part, in the world.
    pub at: [[f64; 3]; 2],
    /// When they are closest, in seconds, for an animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    /// The gap at the moment when it is largest, for an animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub largest_gap: Option<f64>,
}

/// Box around parts, each with everything attached to it.
#[derive(Debug, Clone, Serialize)]
pub struct BoxReport {
    /// Lowest corner in the world, in meters.
    pub min: [f64; 3],
    /// Highest corner.
    pub max: [f64; 3],
    /// Width, height, and depth.
    pub size: [f64; 3],
}

/// Distances from the surface of a part to another part that it faces.
#[derive(Clone, Debug, Serialize)]
pub struct FacingReport {
    /// The longest way from a place on the surface to the closest one of the other part.
    pub farthest: f64,
    /// That place on the first part.
    pub at: [f64; 3],
    /// Half of the surface that faces the other part is closer than this.
    pub median: f64,
    /// Size of the surface that faces the other part.
    pub area: f64,
    /// The same for the flat faces that the other part goes through, such as the ends of
    /// a nut, which the rest leaves out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ends: Option<Box<FacingReport>>,
    /// What was left out as it is farther away than asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub farther: Option<Farther>,
}

/// Surface that faces a part, but is too far away to belong to a fit.
#[derive(Clone, Debug, Serialize)]
pub struct Farther {
    /// Its size.
    pub area: f64,
    /// How close it comes.
    pub closest: f64,
}

/// Thickness of the walls of a part.
#[derive(Debug, Clone, Serialize)]
pub struct ThicknessReport {
    /// Name of the part.
    pub part: String,
    /// Thinnest wall in meters.
    pub thinnest: f64,
    /// Surface points on both sides of it.
    pub at: [[f64; 3]; 2],
    /// Half of the surface has a wall thinner than this behind it.
    pub median: f64,
}

/// Material met along a line.
#[derive(Debug, Clone, Serialize)]
pub struct LineReport {
    /// Material in order, clipped to the line.
    pub solid: Vec<LineSolid>,
}

/// One piece of material on a line.
#[derive(Debug, Clone, Serialize)]
pub struct LineSolid {
    /// Name of the part.
    pub part: String,
    /// Distances from the start of the line where it is entered and left, in meters.
    pub from_to: [f64; 2],
    /// Length of the piece in meters.
    pub length: f64,
    /// Linear RGB where the line enters and leaves, if that is not the color of the part on
    /// both sides; none where it starts or ends inside, and on textures.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colors: Option<[Option<[f32; 3]>; 2]>,
}

/// Where a point of a part goes during an animation.
#[derive(Debug, Clone, Serialize)]
pub struct PathReport {
    /// Name of the part.
    pub part: String,
    /// Seconds.
    pub times: Vec<f64>,
    /// The point in the world at these times.
    pub at: Vec<[f64; 3]>,
    /// Turn of the part since the pose with every joint at 0: degrees, times the direction
    /// of the axis, whole turns since the start included.
    pub turned: Vec<[f64; 3]>,
}

/// What parts hold when filled from above until they run over.
#[derive(Debug, Clone, Serialize)]
pub struct CapacityReport {
    /// All pools together, in cubic meters.
    pub volume: f64,
    /// The same in liters.
    pub liters: f64,
    /// The largest separate pools.
    pub pools: Vec<Pool>,
    /// Spacing of the columns it was measured with, in meters.
    pub cell: f64,
}

/// Water that lies together.
#[derive(Debug, Clone, Serialize)]
pub struct Pool {
    /// In cubic meters.
    pub volume: f64,
    /// Height of the deepest point.
    pub bottom: f64,
    /// Height of the water surface.
    pub surface: f64,
    /// Where it runs over; none if it is closed all around.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spills_at: Option<[f64; 3]>,
}

fn fail(message: String) -> ProjectError {
    ProjectError::Animation(message)
}

/// Length of a line.
fn length(from: DVec3, to: DVec3) -> ProjectResult<f64> {
    let length = from.distance(to);
    if length > 0.0 && length.is_finite() {
        Ok(length)
    } else {
        Err(fail("a line needs two different points".into()))
    }
}

fn smoothness_of(
    name: &str,
    mesh: &MeshAssetData,
    world: DMat4,
    asked: &Smoothness,
    exact: Option<(&Shape, DMat4)>,
) -> ProjectResult<SmoothnessReport> {
    let places = mesh.positions.iter();
    let places = places.map(|p| world.transform_point3(Vec3::from(*p).as_dvec3()));
    let ends = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    let (low, high) = places.fold(ends, |(low, high), p| (low.min(p), high.max(p)));
    let apart = asked.apart.unwrap_or((high - low).max_element() * 0.02);
    if apart <= 0.0 || !apart.is_finite() {
        return Err(fail("`apart` must be greater than 0".into()));
    }
    let margin = asked.margin.unwrap_or(apart * 0.5);
    if !(0.0..f64::INFINITY).contains(&margin) {
        return Err(fail("`margin` must be 0 or more".into()));
    }
    let sorted = |[a, b]: [DVec3; 2]| (a.min(b), a.max(b));
    let (mut except, mut cuts) = (Vec::new(), Vec::new());
    for one in &asked.except {
        match one {
            Except::Box(corners) => except.push(sorted(*corners)),
            Except::Cuts => {
                // Or the shape that is called that.
                let all = exact.and_then(|(shape, _)| shape.used("cuts").or_else(|| shape.cuts()));
                cuts.push(all.ok_or_else(|| fail(format!("nothing is cut out of `{name}`")))?);
            }
            Except::Shape(cut) => {
                let used = exact.and_then(|(shape, _)| shape.used(cut));
                cuts.push(used.ok_or_else(|| {
                    let names = exact.map(|(shape, _)| shape.names()).unwrap_or_default();
                    fail(match names.as_slice() {
                        [] => format!("`{name}` uses none of the `shapes` of a recipe"),
                        names => format!(
                            "`{name}` does not use a shape `{cut}`, only {}",
                            names.join(", ")
                        ),
                    })
                })?);
            }
        }
    }
    let back = exact.map_or(DMat4::IDENTITY, |(_, world)| world.inverse());
    let scale = back.x_axis.length().recip();
    let away = |p: DVec3| {
        let p = back.transform_point3(p);
        let nearest = cuts.iter().map(|cut| cut.distance(p));
        nearest.fold(f64::INFINITY, f64::min) * scale
    };
    let limits = Limits {
        around: asked
            .within
            .map_or((DVec3::NEG_INFINITY, DVec3::INFINITY), sorted),
        except,
        away: if cuts.is_empty() { None } else { Some(&away) },
        margin,
    };
    smoothness(name, mesh, world, apart, &limits)
        .ok_or_else(|| fail(format!("`{name}` has no surface there")))
}

fn find<'a>(bodies: &'a [Body], skipped: &[String], name: &str) -> ProjectResult<&'a Body> {
    bodies
        .iter()
        .find(|body| body.name == name || body.entity.to_string() == name)
        .ok_or_else(|| {
            if skipped.iter().any(|other| other == name) {
                return fail(format!("`{name}` is not solid"));
            }
            let names: Vec<_> = bodies.iter().map(|body| body.name.as_str()).collect();
            fail(format!("no part `{name}`; there are {}", names.join(", ")))
        })
}

/// Two parts, and the solids that belong to each.
type Sides<'a> = ([EntityId; 2], Vec<&'a Body>, Vec<&'a Body>);

/// Something with an outline.
#[derive(Debug, Clone, Copy)]
pub enum Of<'a> {
    /// A part of a model.
    Part(&'a str),
    /// One of the `shapes` of a recipe.
    Shape(&'a str),
}

/// Where and how finely to measure how smooth a surface is.
#[derive(Debug, Clone, Default)]
pub struct Smoothness {
    /// Distance along the surface between the places compared.
    pub apart: Option<f64>,
    /// Corners of a box. Only what is in it counts.
    pub within: Option<[DVec3; 2]>,
    /// What does not count.
    pub except: Vec<Except>,
    /// How far around shapes that do not count nothing does. Half of `apart` if not given.
    pub margin: Option<f64>,
}

/// Places that do not count.
#[derive(Debug, Clone)]
pub enum Except {
    /// Everywhere that one of the `shapes` of the recipe is used in the part, and close to it.
    Shape(String),
    /// Everywhere that something is cut out of the part or follows its surface, and close to it.
    Cuts,
    /// Inside a box given by two corners.
    Box([DVec3; 2]),
}

/// Solid parts of the scene with every joint at 0, ready to be measured.
pub struct Measure<'a> {
    project: &'a Project,
    /// The scene with every joint at 0.
    rest: SceneDoc,
    bodies: Vec<Body>,
    skipped: Vec<String>,
    /// Those that were asked for.
    shapes: RefCell<HashMap<String, Rc<NamedShape>>>,
    /// A recipe with other parameters than the model has, for its shapes.
    tried: Option<Recipe>,
}

/// One of the `shapes` of a recipe.
struct NamedShape {
    exact: Shape,
    built: Arc<Built>,
    world: DMat4,
}

/// The mesh of a shape.
struct Built {
    mesh: MeshAssetData,
    field: MeshField,
}

/// So many shapes are kept, as the same ones are mostly measured again and again while the rest
/// of a model changes.
const KEPT: usize = 8;

/// Shapes that were measured, by the key of the part they make, the latest last.
static MEASURED: Mutex<Vec<(String, Arc<Built>)>> = Mutex::new(Vec::new());

impl Built {
    /// Mesh a part that is visible, if that was not done lately.
    fn of(part: &Part) -> ProjectResult<Arc<Self>> {
        let key = part.key();
        let kept = || MEASURED.lock().unwrap_or_else(PoisonError::into_inner);
        let known = {
            let mut kept = kept();
            let place = kept.iter().position(|(other, _)| *other == key);
            place.map(|place| kept.remove(place).1)
        };
        let built = match known {
            Some(built) => built,
            None => {
                let wrong = |err: SolidError| ProjectError::Recipe(err.to_string());
                let built = part
                    .build()
                    .ok_or_else(|| fail("there is nothing to measure".into()))?;
                let mesh = built.map_err(wrong)?.0;
                let field = MeshField::new(&mesh).map_err(fail)?;
                Arc::new(Self { mesh, field })
            }
        };
        let mut kept = kept();
        kept.push((key, built.clone()));
        let old = kept.len().saturating_sub(KEPT);
        kept.drain(..old);
        Ok(built)
    }
}

/// Color where a line crosses a surface at a distance from its start.
fn color_at(
    mesh: &MeshAssetData,
    surface: &Surface,
    from: DVec3,
    along: DVec3,
    at: f64,
) -> Option<[f32; 3]> {
    let p = from + along * at;
    let corner = |i: u32| Vec3::from(mesh.positions[i as usize]).as_dvec3() - p;
    let off = |t: &[u32]| {
        let [a, b, c] = [corner(t[0]), corner(t[1]), corner(t[2])];
        // Squared distance from `p`, which is at 0 here.
        let edge = |a: DVec3, b: DVec3| {
            let side = b - a;
            let share = -a.dot(side) / side.length_squared().max(f64::MIN_POSITIVE);
            (a + side * share.clamp(0.0, 1.0)).length_squared()
        };
        let normal = (b - a).cross(c - a).normalize_or_zero();
        let within = [(a, b), (b, c), (c, a)]
            .into_iter()
            .all(|(a, b)| (b - a).cross(-a).dot(normal) >= 0.0);
        if within && normal != DVec3::ZERO {
            a.dot(normal).powi(2)
        } else {
            edge(a, b).min(edge(b, c)).min(edge(c, a))
        }
    };
    let triangles = mesh.indices.chunks_exact(3).map(off).enumerate();
    let (triangle, _) = triangles.min_by(|a, b| a.1.total_cmp(&b.1))?;
    let looks = mesh.looks();
    let (area, _) = looks.iter().find(|(_, range)| range.contains(&triangle))?;
    match area {
        Some(area) => Some([area.color[0], area.color[1], area.color[2]]),
        None => surface.texture.is_none().then_some(surface.color),
    }
}

impl Project {
    /// The mesh of an entity in the world, and its look.
    fn colored(
        &self,
        rest: &SceneDoc,
        entity: EntityId,
    ) -> ProjectResult<Option<(MeshAssetData, Surface)>> {
        let Some(found) = rest.get(entity) else {
            return Ok(None);
        };
        let Some(mesh) = &found.mesh_ref else {
            return Ok(None);
        };
        let mut mesh = self.mesh_asset(mesh.asset_id)?;
        let world = world_matrix(rest, entity);
        for p in &mut mesh.positions {
            *p = world.transform_point3((*p).into()).into();
        }
        let surface = match &found.material_binding {
            Some(binding) => self.preview_surface(binding.material_id)?,
            None => Surface::default(),
        };
        Ok(Some((mesh, surface)))
    }

    /// Prepare to measure the scene. Everything is in world coordinates.
    pub fn measure(&self) -> ProjectResult<Measure<'_>> {
        let rest = self.rest_scene()?;
        let (bodies, skipped) = self.bodies(&rest)?;
        Ok(Measure {
            project: self,
            rest,
            bodies,
            skipped,
            shapes: RefCell::default(),
            tried: None,
        })
    }
}

impl Measure<'_> {
    /// Measure named shapes as if their model had other parameters. The project, its parts, and
    /// what is measured on them stay as they are. Each call starts from the parameters of the model.
    pub fn try_parameters(&mut self, parameters: &Map<String, Value>) -> ProjectResult<()> {
        let mut found = Vec::new();
        let mut known = Vec::new();
        for name in self.project.model_names()? {
            let recipe = self.project.model_recipe(&name)?;
            if parameters.keys().all(|p| recipe.parameters.contains_key(p)) {
                found.push(recipe);
            } else {
                known.extend(recipe.parameters.keys().cloned());
            }
        }
        let names: Vec<_> = parameters.keys().map(String::as_str).collect();
        let names = names.join("`, `");
        if found.len() > 1 {
            return Err(fail(format!("several models have parameters `{names}`")));
        }
        let Some(mut recipe) = found.pop() else {
            return Err(fail(format!(
                "no model has parameters `{names}`, only {}; give what should vary a name in \
                 `parameters` of the recipe and use it as \"=name\"",
                if known.is_empty() {
                    "none".into()
                } else {
                    known.join(", ")
                }
            )));
        };
        recipe.parameters.extend(parameters.clone());
        self.shapes.get_mut().clear();
        self.tried = Some(recipe);
        Ok(())
    }

    fn find(&self, name: &str) -> ProjectResult<&Body> {
        find(&self.bodies, &self.skipped, name)
    }

    /// A part with everything attached to it that does not move against it.
    fn whole(&self, name: &str, clip: Option<&Clip>) -> ProjectResult<(EntityId, Vec<&Body>)> {
        let entity = match self.find(name) {
            Ok(body) => body.entity,
            // Parts without a shape of their own can carry others.
            Err(err) => self.project.link_entity(name).map_err(|_| err)?,
        };
        let scene = self.project.scene();
        let attached = |body: &&Body| {
            let mut next = Some(body.entity);
            while let Some(id) = next {
                if id == entity {
                    return true;
                }
                if self.project.moves(id, clip) {
                    return false;
                }
                next = scene.get(id).and_then(|entity| entity.parent);
            }
            false
        };
        let bodies: Vec<&Body> = self.bodies.iter().filter(attached).collect();
        if bodies.is_empty() {
            return Err(fail(format!("`{name}` has nothing solid attached")));
        }
        Ok((entity, bodies))
    }

    /// Box around parts with everything attached to them, with every joint at 0 or at a
    /// moment of a clip. No parts mean the whole scene.
    pub fn around(&self, parts: &[&str], pose: Option<(&Clip, f64)>) -> ProjectResult<BoxReport> {
        let clip = pose.map(|(clip, _)| clip);
        let mut bodies: Vec<&Body> = Vec::new();
        for part in parts {
            bodies.extend(self.whole(part, clip)?.1);
        }
        if parts.is_empty() {
            bodies.extend(&self.bodies);
        }
        let scene = pose
            .map(|(clip, time)| {
                if !(0.0..=clip.duration).contains(&time) {
                    return Err(fail(format!("`time` must be 0 to {}", clip.duration)));
                }
                self.project.posed_scene(clip, time)
            })
            .transpose()?;
        let (mut min, mut max) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
        for body in bodies {
            let motion = scene.as_ref().map_or(DMat4::IDENTITY, |scene| {
                motions(std::slice::from_ref(body), scene)[0]
            });
            for corner in body.field.corners() {
                let p = motion.transform_point3(corner);
                (min, max) = (min.min(p), max.max(p));
            }
        }
        if min.cmpgt(max).any() {
            return Err(fail("the scene has no solid parts".into()));
        }
        Ok(BoxReport {
            min: min.to_array(),
            max: max.to_array(),
            size: (max - min).to_array(),
        })
    }

    /// Two parts, each with what is attached to it, unless that belongs to the other one.
    fn sides(&self, parts: [&str; 2], clip: Option<&Clip>) -> ProjectResult<Sides<'_>> {
        let (one, a) = self.whole(parts[0], clip)?;
        let (two, b) = self.whole(parts[1], clip)?;
        if one == two {
            return Err(fail(format!("`{}` is the same part twice", parts[0])));
        }
        // A part attached to the other one is measured against the rest of that.
        let without = |of: &[&Body], other: &[&Body]| -> Vec<usize> {
            let shared = |body: &Body| other.iter().any(|b| b.entity == body.entity);
            let bodies = self.bodies.iter().enumerate();
            bodies
                .filter(|(_, body)| of.iter().any(|b| b.entity == body.entity))
                .filter(|(_, body)| of.len() < other.len() || !shared(body))
                .map(|(i, _)| i)
                .collect()
        };
        let sides = [without(&a, &b), without(&b, &a)];
        if sides.iter().any(Vec::is_empty) {
            return Err(fail(format!(
                "`{}` and `{}` have the same pieces",
                parts[0], parts[1]
            )));
        }
        let pick = |side: &[usize]| side.iter().map(|&i| &self.bodies[i]).collect::<Vec<_>>();
        Ok(([one, two], pick(&sides[0]), pick(&sides[1])))
    }

    /// Smallest distance between two parts, with every joint at 0 or during a clip.
    ///
    /// What is attached to a part belongs to it, unless it belongs to the other one.
    pub fn gap(&self, parts: [&str; 2], clip: Option<&Clip>) -> ProjectResult<GapReport> {
        let ([one, two], a, b) = self.sides(parts, clip)?;
        let sides = [a, b];
        let full = sides
            .each_ref()
            .map(|side| side.iter().map(|body| &body.points).collect::<Vec<_>>());
        let (low, high) = self.bounds();
        let reach = (high - low).length() * 0.5;
        let at =
            |times: &[f64], clip: &Clip, clouds: &[Vec<&Cloud>; 2]| -> ProjectResult<Vec<Found>> {
                let scenes = times
                    .iter()
                    .map(|time| self.project.posed_scene(clip, *time))
                    .collect::<ProjectResult<Vec<_>>>()?;
                // Everything on a side moves alike.
                let moves = scenes.iter().map(|scene| {
                    [sides[0][0], sides[1][0]]
                        .map(|body| motions(std::slice::from_ref(body), scene)[0])
                });
                let moves: Vec<[DMat4; 2]> = moves.collect();
                let relative: Vec<DMat4> = moves.iter().map(|[a, b]| b.inverse() * *a).collect();
                let first = repeats(&relative, (low + high) * 0.5, reach, reach * 2e-6);
                let steps: Vec<usize> = (0..times.len()).filter(|&i| first[i] == i).collect();
                let found = parallel_map(&steps, |&i| closest_pieces(&sides, clouds, moves[i]));
                let place = |i: &usize| steps.binary_search(i).ok().map(|k| found[k]);
                Ok(first.iter().filter_map(place).collect())
            };
        let least = |found: &[Found]| {
            (0..found.len())
                .min_by(|i, j| found[*i].0.gap.total_cmp(&found[*j].0.gap))
                .unwrap_or(0)
        };
        let ((found, pair), time, largest) = if let Some(clip) = clip {
            let steps = steps(self.project.scene(), clip).0;
            let step = clip.duration / steps as f64;
            let times: Vec<f64> = (0..=steps).map(|i| step * i as f64).collect();
            // A few points find the way to the closest places, except to the deepest ones.
            let thin = full
                .each_ref()
                .map(|side| side.iter().map(|cloud| cloud.thinned()).collect::<Vec<_>>());
            let thin = thin.each_ref().map(|side| side.iter().collect::<Vec<_>>());
            let mut coarse = at(&times, clip, &thin)?;
            let spacing = sides.iter().flatten().map(|body| body.spacing);
            if coarse[least(&coarse)].0.gap <= spacing.fold(f64::INFINITY, f64::min) * 1e-2 {
                coarse = at(&times, clip, &full)?;
            }
            let middle = times[least(&coarse)];
            let times: Vec<f64> = (0..=FINER)
                .map(|i| middle + step * (i as f64 / FINER as f64 * 2.0 - 1.0))
                .map(|time| time.clamp(0.0, clip.duration))
                .collect();
            let fine = at(&times, clip, &full)?;
            let best = least(&fine);
            let all = coarse.iter().chain(&fine).map(|found| found.0.gap.max(0.0));
            (fine[best], Some(times[best]), all.reduce(f64::max))
        } else {
            let still = [DMat4::IDENTITY; 2];
            (closest_pieces(&sides, &full, still), None, None)
        };
        let pieces = [sides[0][pair[0]], sides[1][pair[1]]];
        let name = |entity: EntityId, asked: &str| {
            let body = self.bodies.iter().find(|body| body.entity == entity);
            body.map_or_else(|| asked.to_string(), |body| body.name.clone())
        };
        Ok(GapReport {
            parts: [name(one, parts[0]), name(two, parts[1])],
            pieces: (pieces[0].entity != one || pieces[1].entity != two)
                .then(|| pieces.map(|body| body.name.clone())),
            gap: found.gap.max(0.0),
            // Faces that touch are off by rounding.
            overlap: (found.gap < -1e-7).then_some(-found.gap),
            at: found.at.map(|p| p.to_array()),
            time,
            largest_gap: largest,
        })
    }

    /// How far the surface of a part is from another part, wherever the closest place of that
    /// one is in front of it, with every joint at 0 or at a moment of a clip, optionally only inside a box.
    ///
    /// What is attached to a part belongs to it, unless it belongs to the other one. What is
    /// farther away than `up_to` is no part of the fit, and only its area is told.
    pub fn facing(
        &self,
        parts: [&str; 2],
        within: Option<[DVec3; 2]>,
        pose: Option<(&Clip, f64)>,
        up_to: Option<f64>,
    ) -> ProjectResult<FacingReport> {
        if up_to.is_some_and(|most| !(most > 0.0 && most.is_finite())) {
            return Err(fail("`up_to` must be greater than 0".into()));
        }
        let clip = pose.map(|(clip, _)| clip);
        let (_, a, b) = self.sides(parts, clip)?;
        // Everything on a side moves alike, so the other one is what moves.
        let [to_world, to_other] = match pose {
            Some((clip, time)) => {
                if !(0.0..=clip.duration).contains(&time) {
                    return Err(fail(format!("`time` must be 0 to {}", clip.duration)));
                }
                let scene = self.project.posed_scene(clip, time)?;
                let motion = |body| motions(std::slice::from_ref(body), &scene)[0];
                [motion(a[0]), motion(b[0]).inverse() * motion(a[0])]
            }
            None => [DMat4::IDENTITY; 2],
        };
        let inside = |p: DVec3| {
            within.is_none_or(|[one, other]| {
                let p = to_world.transform_point3(p);
                p.cmpge(one.min(other)).all() && p.cmple(one.max(other)).all()
            })
        };
        let back = to_other.inverse();
        let skip = self.size() * 1e-6;
        // Distance of a place, if nothing of the part itself is between it and the other one.
        let faces = |p: DVec3, normal: DVec3| -> Option<f64> {
            let q = to_other.transform_point3(p);
            if b.iter().any(|body| body.field.contains(q)) {
                return Some(0.0);
            }
            let nearest = b.iter().map(|body| body.field.closest_point(q, 0).0);
            let nearest = nearest.min_by(|a, b| a.distance(q).total_cmp(&b.distance(q)))?;
            let distance = nearest.distance(q);
            let along = (back.transform_point3(nearest) - p).normalize_or_zero();
            if distance > skip && along.dot(normal) < AHEAD {
                return None;
            }
            let hidden = a.iter().any(|body| {
                let mut crossings = body.field.crossings_along(p, along).into_iter();
                crossings.any(|c| c.0 > skip && c.0 < distance - skip)
            });
            (!hidden).then_some(distance)
        };
        let moved = |samples: Vec<(DVec3, DVec3, f64)>| {
            let points = samples.into_iter().map(|s| back.transform_point3(s.0));
            points.collect::<Vec<_>>()
        };
        let others = b
            .iter()
            .flat_map(|body| moved(body.field.surface_samples(SAMPLES)));
        let whole = a
            .iter()
            .flat_map(|body| body.field.surface_samples(SAMPLES));
        let ends = pierced(&whole.collect::<Vec<_>>(), &others.collect::<Vec<_>>());
        let (mut places, mut at_ends) = (Vec::new(), Vec::new());
        for body in &a {
            let mut samples = body.field.surface_samples(SAMPLES);
            let share = samples.iter().filter(|s| inside(s.0)).map(|s| s.2);
            let share = share.sum::<f64>() / samples.iter().map(|s| s.2).sum::<f64>();
            if share < 0.5 {
                let count = SAMPLES as f64 / share.max(0.02);
                samples = body.field.surface_samples(count as usize);
            }
            samples.retain(|s| inside(s.0));
            let chunks: Vec<_> = samples.chunks(256).collect();
            let found = parallel_map(&chunks, |chunk| {
                let found = chunk.iter().filter_map(|(p, normal, area)| {
                    let end = ends.iter().any(|end| end.holds(*p, *normal));
                    Some((end, (faces(*p, *normal)?, *p, *area)))
                });
                found.collect::<Vec<_>>()
            });
            for (end, place) in found.into_iter().flatten() {
                if end { &mut at_ends } else { &mut places }.push(place);
            }
        }
        let report = |mut places: Vec<(f64, DVec3, f64)>| {
            places.sort_by(|a, b| a.0.total_cmp(&b.0));
            let last = places.last()?;
            let half = places.iter().map(|place| place.2).sum::<f64>() * 0.5;
            let mut sum = 0.0;
            let median = places.iter().find(|place| {
                sum += place.2;
                sum >= half
            });
            Some(FacingReport {
                farthest: last.0,
                at: to_world.transform_point3(last.1).to_array(),
                median: median.unwrap_or(last).0,
                area: half * 2.0,
                ends: None,
                farther: None,
            })
        };
        let most = up_to.unwrap_or(f64::INFINITY);
        let (places, far): (Vec<_>, Vec<_>) = places.into_iter().partition(|p| p.0 <= most);
        at_ends.retain(|place| place.0 <= most);
        let farther = (!far.is_empty()).then(|| Farther {
            area: far.iter().map(|place| place.2).sum(),
            closest: far.iter().map(|p| p.0).fold(f64::INFINITY, f64::min),
        });
        let ends = report(at_ends);
        match report(places) {
            Some(found) => Ok(FacingReport {
                ends: ends.map(Box::new),
                farther,
                ..found
            }),
            None => ends.ok_or_else(|| {
                fail(format!(
                    "no surface of `{}` faces `{}` there",
                    parts[0], parts[1]
                ))
            }),
        }
    }

    /// Diagonal of the box around everything.
    pub fn size(&self) -> f64 {
        let (low, high) = self.bounds();
        low.distance(high)
    }

    fn bounds(&self) -> (DVec3, DVec3) {
        let bounds = self.bodies.iter().map(|body| body.field.bounds());
        bounds.fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |a, b| {
            (a.0.min(b.0), a.1.max(b.1))
        })
    }

    /// Thinnest wall of a part, optionally only within a ball.
    pub fn thickness(
        &self,
        part: &str,
        within: Option<(DVec3, f64)>,
    ) -> ProjectResult<ThicknessReport> {
        let body = self.find(part)?;
        let inside = |p: DVec3| within.is_none_or(|(center, radius)| p.distance(center) <= radius);
        let samples = body.field.surface_samples(SAMPLES);
        let samples: Vec<_> = samples.into_iter().filter(|s| inside(s.0)).collect();
        let chunks: Vec<_> = samples.chunks(256).collect();
        let mut walls: Vec<(f64, DVec3, DVec3, f64)> = parallel_map(&chunks, |chunk| {
            let walls = chunk.iter().filter_map(|(p, normal, area)| {
                let thickness = wall_behind(&body.field, *p, *normal)?;
                Some((thickness, *p, *p - *normal * thickness, *area))
            });
            walls.collect::<Vec<_>>()
        })
        .concat();
        walls.sort_by(|a, b| a.0.total_cmp(&b.0));
        let Some(first) = walls.first() else {
            return Err(fail(format!("found no wall of `{part}` there")));
        };
        let half = walls.iter().map(|wall| wall.3).sum::<f64>() * 0.5;
        let mut sum = 0.0;
        let median = walls.iter().find(|wall| {
            sum += wall.3;
            sum >= half
        });
        Ok(ThicknessReport {
            part: body.name.clone(),
            thinnest: first.0,
            at: [first.1.to_array(), first.2.to_array()],
            median: median.unwrap_or(first).0,
        })
    }

    /// How much the surface of a part changes its direction over a distance along it.
    pub fn smoothness(&self, part: &str, asked: &Smoothness) -> ProjectResult<SmoothnessReport> {
        let body = self.find(part)?;
        let entity = self.rest.get(body.entity);
        let Some(mesh) = entity.and_then(|entity| entity.mesh_ref.as_ref()) else {
            return Err(fail(format!("`{part}` has no mesh")));
        };
        let mesh = self.project.mesh_asset(mesh.asset_id)?;
        let world = world_matrix(&self.rest, body.entity).as_dmat4();
        let by_name = |one: &Except| !matches!(one, Except::Box(_));
        let exact = match asked.except.iter().any(by_name) {
            true => self.project.model_shape(body.entity)?,
            false => None,
        };
        let exact = exact
            .as_ref()
            .map(|(shape, pivot)| (shape, world * DMat4::from_translation(-*pivot)));
        smoothness_of(&body.name, &mesh, world, asked, exact)
    }

    /// The same for one of the `shapes` of a recipe, where it is in its model.
    pub fn shape_smoothness(
        &self,
        name: &str,
        asked: &Smoothness,
    ) -> ProjectResult<SmoothnessReport> {
        let shape = self.shape(name)?;
        let exact = Some((&shape.exact, shape.world));
        smoothness_of(name, &shape.built.mesh, shape.world, asked, exact)
    }

    /// One of the `shapes` of a recipe, built as a part of its own.
    fn shape(&self, name: &str) -> ProjectResult<Rc<NamedShape>> {
        if let Some(shape) = self.shapes.borrow().get(name) {
            return Ok(shape.clone());
        }
        let (model, short) = name.split_once('.').unzip();
        let (short, mut known) = (short.unwrap_or(name), Vec::new());
        let mut found = Vec::new();
        for other in self.project.model_names()? {
            let tried = self.tried.as_ref().filter(|tried| tried.name == other);
            let recipe = match tried {
                Some(recipe) => recipe.clone(),
                None => self.project.model_recipe(&other)?,
            };
            known.extend(recipe.shapes.keys().cloned());
            if model.is_none_or(|model| model == other) && recipe.shapes.contains_key(short) {
                found.push((other, recipe));
            }
        }
        if found.len() > 1 {
            let names: Vec<_> = (found.iter())
                .map(|(model, _)| format!("`{model}.{short}`"))
                .collect();
            let message = format!(
                "several models have `{short}`; ask for {}",
                names.join(", ")
            );
            return Err(fail(message));
        }
        let Some((model, mut recipe)) = found.pop() else {
            return Err(fail(match known.as_slice() {
                [] => format!("no shape `{name}`: no recipe has `shapes`"),
                known => format!("no shape `{name}`; `shapes` has {}", known.join(", ")),
            }));
        };
        recipe.parts = vec![json!({ "name": short, "shape": short, "resolution": SHAPE_CELLS })];
        recipe.animations.clear();
        let wrong = |err: SolidError| ProjectError::Recipe(err.to_string());
        let source = self.project.solid_source();
        let part = recipe.parts(&source).map_err(wrong)?.pop();
        let solid = part.and_then(|part| Some((part.shape.clone()?, part)));
        let Some((exact, part)) = solid else {
            return Err(fail(format!("`{name}` is not solid")));
        };
        let built = Built::of(&part)?;
        let root = self.project.model_root(&model)?;
        let shape = Rc::new(NamedShape {
            exact,
            built,
            world: world_matrix(&self.rest, root).as_dmat4(),
        });
        let mut shapes = self.shapes.borrow_mut();
        shapes.insert(name.into(), shape.clone());
        Ok(shape)
    }

    /// Where a straight line is inside one of the `shapes` of a recipe.
    pub fn shape_line(&self, name: &str, from: DVec3, to: DVec3) -> ProjectResult<LineReport> {
        let length = length(from, to)?;
        let shape = self.shape(name)?;
        let back = shape.world.inverse();
        let [from, to] = [from, to].map(|p| back.transform_point3(p));
        let inner = from.distance(to);
        let along = (to - from) / inner;
        // The mesh is almost right; the shape itself says where exactly.
        let outside = |at: f64| shape.exact.distance(from + along * at);
        let exactly = |at: f64, way: f64| {
            let near = shape
                .built
                .field
                .report()
                .size
                .into_iter()
                .fold(0.0, f64::max)
                / 200.0;
            let (mut low, mut high) = (at - near * way, at + near * way);
            if outside(low) <= 0.0 || outside(high) >= 0.0 {
                return at;
            }
            for _ in 0..40 {
                let middle = (low + high) * 0.5;
                if outside(middle) > 0.0 {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            high
        };
        let solid = shape.built.field.solid_along(from, along).into_iter();
        let solid = solid.filter_map(|[enter, leave]| {
            let enter = exactly(enter, 1.0).max(0.0);
            let leave = exactly(leave, -1.0).min(inner);
            let from_to = [enter, leave].map(|at| at / inner * length);
            (leave > enter).then(|| LineSolid {
                part: name.into(),
                from_to,
                length: from_to[1] - from_to[0],
                colors: None,
            })
        });
        Ok(LineReport {
            solid: solid.collect(),
        })
    }

    /// Every piece of material on a straight line.
    pub fn line(&self, from: DVec3, to: DVec3) -> ProjectResult<LineReport> {
        let length = length(from, to)?;
        let along = (to - from) / length;
        let mut solid: Vec<LineSolid> = Vec::new();
        for body in &self.bodies {
            let mut surface = None;
            for ends in body.field.solid_along(from, along) {
                let [enter, leave] = [ends[0].max(0.0), ends[1].min(length)];
                if leave > enter {
                    if surface.is_none() {
                        surface = self.project.colored(&self.rest, body.entity)?;
                    }
                    let color = |at: f64| {
                        let inside = (0.0..=length).contains(&at);
                        let (mesh, surface) = surface.as_ref().filter(|_| inside)?;
                        color_at(mesh, surface, from, along, at)
                    };
                    let colors = ends.map(color);
                    let usual = surface.as_ref().map(|(_, surface)| surface.color);
                    let is_told = colors
                        .iter()
                        .any(|color| color.is_some() && *color != usual);
                    solid.push(LineSolid {
                        part: body.name.clone(),
                        from_to: [enter, leave],
                        length: leave - enter,
                        colors: is_told.then_some(colors),
                    });
                }
            }
        }
        solid.sort_by(|a, b| a.from_to[0].total_cmp(&b.from_to[0]));
        Ok(LineReport { solid })
    }

    /// How far the outline of a part, or of one of the `shapes` of a recipe, is from points, and
    /// where it is hollow, seen
    /// along an axis with the number `axis`. Points have the other two coordinates: x and y along
    /// Z, z and y along X, x and z along Y.
    pub fn outline(
        &self,
        of: Of<'_>,
        axis: usize,
        points: &[DVec2],
        within: f64,
    ) -> ProjectResult<OutlineReport> {
        let (shape, body);
        let (field, world) = match of {
            Of::Part(name) => {
                body = self.find(name)?;
                (&body.field, DMat4::IDENTITY)
            }
            Of::Shape(name) => {
                shape = self.shape(name)?;
                (&shape.built.field, shape.world)
            }
        };
        let back = world.inverse();
        let (low, high) = field.bounds();
        let size = (high - low).length();
        let scale = back.x_axis.length().recip();
        let inside = |p: DVec2| {
            let (from, along) = match axis {
                0 => (DVec3::new(0.0, p.y, p.x), DVec3::X),
                1 => (DVec3::new(p.x, 0.0, p.y), DVec3::Y),
                _ => (p.extend(0.0), DVec3::Z),
            };
            let along = back.transform_vector3(along).normalize();
            let solid = field.solid_along(back.transform_point3(from), along);
            !solid.is_empty()
        };
        let corners = (0..8).map(|i| {
            let pick = |bit: usize, low: f64, high: f64| if i >> bit & 1 == 0 { low } else { high };
            let corner = DVec3::new(
                pick(0, low.x, high.x),
                pick(1, low.y, high.y),
                pick(2, low.z, high.z),
            );
            let p = world.transform_point3(corner);
            match axis {
                0 => DVec2::new(p.z, p.y),
                1 => DVec2::new(p.x, p.z),
                _ => p.truncate(),
            }
        });
        let limits = [DVec2::INFINITY, DVec2::NEG_INFINITY];
        let corners = corners.fold(limits, |[low, high], p| [low.min(p), high.max(p)]);
        Ok(relief::outline(
            inside,
            points,
            corners,
            size * scale,
            within,
        ))
    }

    /// What stands out of one of the `shapes` of a recipe or is cut into it, where a line first
    /// meets the parts.
    pub fn relief(&self, name: &str, from: DVec3, to: DVec3) -> ProjectResult<ReliefReport> {
        let along = (to - from) / length(from, to)?;
        let named = self.shape(name)?;
        let back = named.world.inverse();
        let inner = back.transform_vector3(along);
        let scale = inner.length().recip();
        let first = |field: &MeshField, from: DVec3, along: DVec3| {
            let solid = field.solid_along(from, along).into_iter();
            let ahead = solid.filter(|ends| ends[1] > 0.0);
            ahead.map(|ends| ends[0].max(0.0)).min_by(f64::total_cmp)
        };
        let (shape, bodies) = (&named.built.field, &self.bodies);
        let height = |aside: DVec3| {
            let from = from + aside;
            let plain = first(shape, back.transform_point3(from), inner * scale)? * scale;
            let parts = bodies.iter();
            let parts = parts.filter_map(|body| first(&body.field, from, along));
            Some(plain - parts.min_by(f64::total_cmp)?)
        };
        let (low, high) = shape.bounds();
        if height(DVec3::ZERO).is_none() {
            return Err(fail(format!(
                "the line does not meet both `{name}` and a part"
            )));
        }
        relief::relief(height, along, (high - low).length() * scale).ok_or_else(|| {
            fail(format!(
                "the surface is level with `{name}` there, so nothing stands out of it or is cut into it"
            ))
        })
    }

    /// Where a point of a part, given with every joint at 0, goes during a clip, and how the
    /// part turns.
    pub fn path(
        &self,
        part: &str,
        point: DVec3,
        clip: &Clip,
        times: &[f64],
    ) -> ProjectResult<PathReport> {
        let entity = match self.find(part) {
            Ok(body) => body.entity,
            Err(err) => self.project.link_entity(part).map_err(|_| err)?,
        };
        let still = world_matrix(&self.rest, entity).as_dmat4().inverse();
        if !times.iter().all(|t| (0.0..=clip.duration).contains(t)) {
            return Err(fail(format!("times must be 0 to {}", clip.duration)));
        }
        let motion = |time: f64| -> ProjectResult<DMat4> {
            let scene = self.project.posed_scene(clip, time)?;
            Ok(world_matrix(&scene, entity).as_dmat4() * still)
        };
        // Whole turns only show on the way.
        let (count, _) = steps(&self.rest, clip);
        let step = clip.duration / count as f64;
        let mut order: Vec<usize> = (0..times.len()).collect();
        order.sort_by(|a, b| times[*a].total_cmp(&times[*b]));
        let mut at = vec![[0.0; 3]; times.len()];
        let mut turned = at.clone();
        let (mut last, mut passed) = (DVec3::ZERO, 0);
        for i in order {
            while passed < count && step * (passed as f64) < times[i] {
                last = wind(motion(step * passed as f64)?, last);
                passed += 1;
            }
            let motion = motion(times[i])?;
            last = wind(motion, last);
            at[i] = motion.transform_point3(point).to_array();
            turned[i] = last.map(f64::to_degrees).to_array();
        }
        Ok(PathReport {
            part: part.into(),
            times: times.to_vec(),
            at,
            turned,
        })
    }

    /// How much parts hold together, up to where it runs over or up to a height.
    pub fn capacity(&self, parts: &[&str], level: Option<f64>) -> ProjectResult<CapacityReport> {
        let fields: Vec<&MeshField> = parts
            .iter()
            .map(|name| Ok(&self.find(name)?.field))
            .collect::<ProjectResult<_>>()?;
        if fields.is_empty() {
            return Err(fail("`parts` must name what holds the water".into()));
        }
        Ok(fill(&fields, level.unwrap_or(f64::INFINITY)))
    }
}

/// Rotation of a motion as axis times radians, with the whole turns that bring it closest to
/// where it was `last`.
fn wind(motion: DMat4, last: DVec3) -> DVec3 {
    let (_, turn, _) = motion.to_scale_rotation_translation();
    let (axis, angle) = turn.to_axis_angle();
    // After whole turns, every axis is right.
    let axis = if (angle * 0.5).sin().abs() < 1e-5 {
        last.try_normalize().unwrap_or(axis)
    } else {
        axis
    };
    let turns = ((last.dot(axis) - angle) / TAU).round();
    axis * (angle + turns * TAU)
}

/// A plane with the normal that it faces.
struct Plane {
    normal: DVec3,
    at: f64,
    tolerance: f64,
}

impl Plane {
    /// Meshes are a little uneven along thin edges, where narrow triangles are tilted, so this is
    /// not strict.
    fn holds(&self, p: DVec3, normal: DVec3) -> bool {
        normal.dot(self.normal) > 0.9 && (p.dot(self.normal) - self.at).abs() < self.tolerance
    }
}

/// Flat faces that the other part goes through, as a screw does
/// through the ends of a nut. Parts are given as points spread over their surfaces, with normals.
fn pierced(part: &[(DVec3, DVec3, f64)], other: &[DVec3]) -> Vec<Plane> {
    let least = part.len() / 1000;
    let bounds = part
        .iter()
        .fold([DVec3::INFINITY, DVec3::NEG_INFINITY], |[a, b], s| {
            [a.min(s.0), b.max(s.0)]
        });
    let size = bounds[0].distance(bounds[1]);
    let tolerance = size * 5e-4;
    let mut counts: HashMap<[i64; 4], (usize, usize)> = HashMap::new();
    for (i, (p, normal, _)) in part.iter().enumerate() {
        let [x, y, z] = (*normal * 1000.0).round().to_array().map(|v| v as i64);
        let along = (p.dot(*normal) / tolerance * 5.0).round() as i64;
        counts.entry([x, y, z, along]).or_insert((0, i)).0 += 1;
    }
    let mut planes: Vec<Plane> = Vec::new();
    let mut large: Vec<_> = counts.into_values().filter(|c| c.0 > least).collect();
    // The largest first, as others that are a little tilted may lie in it.
    large.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, i) in large {
        let (p, normal, _) = part[i];
        if planes.iter().any(|plane| plane.holds(p, normal)) {
            continue;
        }
        let plane = Plane {
            normal,
            at: p.dot(normal),
            tolerance,
        };
        let (u, v) = normal.any_orthonormal_pair();
        let flat = |p: DVec3| [p.dot(u), p.dot(v)];
        let face = part.iter().filter(|s| plane.holds(s.0, s.1));
        let outline = hull(face.map(|s| flat(s.0)).collect());
        // On both sides of it, close by, within its outline.
        let [mut front, mut behind] = [false; 2];
        for q in other {
            let height = q.dot(normal) - plane.at;
            if height.abs() > tolerance && height.abs() < size * 0.05 && within(&outline, flat(*q))
            {
                front |= height > 0.0;
                behind |= height < 0.0;
            }
        }
        if front && behind {
            planes.push(plane);
        }
    }
    planes
}

/// Twice the area of a triangle, positive if it turns left.
fn turn([a, b, c]: [[f64; 2]; 3]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// The outline around points, turning left.
fn hull(mut points: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let half = |points: &mut dyn Iterator<Item = &[f64; 2]>| {
        let mut chain: Vec<[f64; 2]> = Vec::new();
        for p in points {
            while let [.., a, b] = chain[..] {
                if turn([a, b, *p]) > 0.0 {
                    break;
                }
                chain.pop();
            }
            chain.push(*p);
        }
        chain.pop();
        chain
    };
    let mut outline = half(&mut points.iter());
    outline.extend(half(&mut points.iter().rev()));
    outline
}

fn within(outline: &[[f64; 2]], p: [f64; 2]) -> bool {
    let next = outline.iter().cycle().skip(1);
    outline.len() > 2
        && outline
            .iter()
            .zip(next)
            .all(|(a, b)| turn([*a, *b, p]) >= 0.0)
}

/// Cosine of the angle from the normal of a surface up to which something is in front of it.
const AHEAD: f64 = 0.7;

/// Points from which walls are measured.
const SAMPLES: usize = 20_000;
/// Sides of a wall face away from each other, by at least this cosine. Without it,
/// every corner would count as a wall of no thickness.
const OPPOSITE: f64 = 0.94;
/// The same for walls so thin that they may only be where a wedge ends.
const EVEN: f64 = 0.995;
/// Such walls have to go on this far, as a share of the part's size.
const WALL: f64 = 1e-3;

fn wall_behind(field: &MeshField, p: DVec3, normal: DVec3) -> Option<f64> {
    // The first crossing is `p` itself.
    let crossings = field.crossings_along(p, -normal);
    let start = crossings
        .iter()
        .map(|c| c.0.abs())
        .fold(f64::INFINITY, f64::min);
    let next = crossings.iter().find(|c| c.0 > start.max(1e-9) * 1.001)?;
    let thickness = next.0;
    // Halfway through a wall, its two sides are the closest surface, and it goes on
    // from there. Neither is so where faces only happen to meet along an edge.
    let middle = p - normal * (thickness * 0.5);
    let (u, v) = normal.any_orthonormal_pair();
    let around = |i: u32, far: f64| {
        let (sin, cos) = (std::f64::consts::PI * f64::from(i) / 8.0).sin_cos();
        let step = (u * cos + v * sin) * far;
        [middle + step, middle - step]
    };
    let goes_on = |far: f64| (0..8).any(|i| around(i, far).iter().all(|p| field.contains(*p)));
    // Where a wedge ends, or a few tiny triangles look like a wall, it is thicker next to it.
    let (min, max) = field.bounds();
    let least = min.distance(max) * WALL;
    let gets_thicker = |p: DVec3| {
        let crossings = field.crossings_along(p, -normal);
        field.contains(p) && !crossings.iter().any(|c| c.0 > 0.0 && c.0 < thickness * 2.0)
    };
    let wall = next.1 >= OPPOSITE
        && field.unsigned(middle) >= thickness * 0.4
        && goes_on(thickness)
        && (thickness >= least
            || next.1 >= EVEN
                && goes_on(least)
                && !(0..8).any(|i| around(i, least).into_iter().any(gets_thicker)));
    wall.then_some(thickness)
}

#[derive(Clone, Copy)]
struct Closest {
    /// Negative by the depth of an overlap.
    gap: f64,
    at: [DVec3; 2],
}

/// Looks for the deepest point inside a body, or else for the points closest to it.
struct Near {
    deepest: f64,
    spot: DVec3,
    /// Points this much farther than the closest one may lead to a closer place.
    spacing: f64,
    best: f64,
    /// Distances and places of close points in the world.
    found: Vec<(f64, DVec3)>,
    /// Points farther away than this will not be needed, as there are enough closer ones.
    enough: f64,
    /// Number of close points at which to see again how many are needed.
    review: usize,
    /// Motion of the body that points are measured against.
    world: DMat4,
}

impl Near {
    fn limit(&self) -> f64 {
        // The closest place of all has a point at most this much farther away.
        (self.best + self.spacing).min(self.enough)
    }

    /// The closest points that are not next to each other.
    fn starts(&mut self) -> Vec<(f64, DVec3)> {
        self.found.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut starts: Vec<(f64, DVec3)> = Vec::new();
        for (distance, p) in &self.found {
            if starts.iter().all(|(_, q)| q.distance(*p) >= *distance) {
                starts.push((*distance, *p));
                if starts.len() == STARTS {
                    break;
                }
            }
        }
        starts
    }
}

impl Search for Near {
    fn wants(&self, least: f64, most: f64) -> bool {
        // How close others are no longer matters once there is an overlap.
        most > self.deepest || self.deepest == 0.0 && -most <= self.limit() && least <= 0.0
    }

    fn reach(&self) -> f64 {
        if self.deepest == 0.0 {
            self.limit()
        } else {
            0.0
        }
    }

    fn visit(&mut self, _: DVec3, spot: DVec3, depth: f64) {
        if depth > self.deepest {
            (self.deepest, self.spot) = (depth, self.world.transform_point3(spot));
        }
        self.best = self.best.min(depth.abs());
        if self.deepest == 0.0 && depth.abs() <= self.limit() {
            self.found
                .push((depth.abs(), self.world.transform_point3(spot)));
            if self.found.len() >= self.review {
                if let Some((farthest, _)) = self.starts().get(STARTS - 1) {
                    self.enough = self.enough.min(*farthest);
                }
                let limit = self.limit();
                self.found.retain(|(distance, _)| *distance <= limit);
                self.review = (self.found.len() * 2).max(STARTS * 2);
            }
        }
    }
}

/// Closest places, and which pieces of both sides they are on.
type Found = (Closest, [usize; 2]);

/// Closest points of two sides of several bodies each.
fn closest_pieces(
    sides: &[Vec<&Body>; 2],
    clouds: &[Vec<&Cloud>; 2],
    motions: [DMat4; 2],
) -> Found {
    let boxes = [0, 1].map(|side| {
        let moved = sides[side].iter().map(|body| {
            let (low, high) = body.field.bounds();
            moved_box([low, high], motions[side])
        });
        moved.collect::<Vec<_>>()
    });
    let mut pairs = Vec::new();
    for (i, a) in boxes[0].iter().enumerate() {
        for (j, b) in boxes[1].iter().enumerate() {
            let apart = (a[0] - b[1]).max(b[0] - a[1]).max(DVec3::ZERO);
            let small = (a[1] - a[0]).length().min((b[1] - b[0]).length());
            pairs.push((apart.length(), small, [i, j]));
        }
    }
    // Small pieces in between are often the closest, and quick to look at. Knowing how
    // close they are saves most of the work for the others.
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut best = (
        Closest {
            gap: f64::INFINITY,
            at: [DVec3::ZERO; 2],
        },
        pairs[0].2,
    );
    for (least, _, [i, j]) in pairs {
        if least > best.0.gap.max(0.0) {
            break;
        }
        let found = closest(
            [sides[0][i], sides[1][j]],
            [clouds[0][i], clouds[1][j]],
            motions,
            best.0.gap.max(0.0),
        );
        if found.gap < best.0.gap {
            best = (found, [i, j]);
        }
    }
    best
}

/// Box around a box that was moved.
fn moved_box(corners: [DVec3; 2], motion: DMat4) -> [DVec3; 2] {
    (0..8).fold([DVec3::INFINITY, DVec3::NEG_INFINITY], |[low, high], i| {
        let pick = |axis: usize| corners[i >> axis & 1][axis];
        let p = motion.transform_point3(DVec3::new(pick(0), pick(1), pick(2)));
        [low.min(p), high.max(p)]
    })
}

/// Gap between two bodies that have moved from their rest poses, below 0 if they overlap,
/// and the place where they are closest.
pub(crate) fn contact(bodies: [&Body; 2], moves: [DMat4; 2]) -> (f64, DVec3) {
    let points = bodies.map(|body| &body.points);
    let found = closest(bodies, points, moves, f64::INFINITY);
    (found.gap, (found.at[0] + found.at[1]) * 0.5)
}

/// Closest points of two bodies that have moved from their rest poses.
/// Places farther apart than `known` need not be found; the gap may then be infinite.
fn closest(
    [a, b]: [&Body; 2],
    points: [&Cloud; 2],
    [move_a, move_b]: [DMat4; 2],
    known: f64,
) -> Closest {
    // Fewer points lie farther apart.
    let sparse = points[0].len() < a.points.len();
    let mut search = Near {
        deepest: 0.0,
        spot: DVec3::ZERO,
        spacing: a.spacing.max(b.spacing) * if sparse { 2.0 } else { 1.0 },
        best: known,
        found: Vec::new(),
        enough: f64::INFINITY,
        review: STARTS * 2,
        world: move_b,
    };
    points[0].search(&b.field, move_b.inverse() * move_a, &mut search);
    search.world = move_a;
    points[1].search(&a.field, move_a.inverse() * move_b, &mut search);
    if search.deepest > 0.0 {
        return Closest {
            gap: -search.deepest,
            at: [search.spot; 2],
        };
    }
    let limit = search.limit();
    search.found.retain(|(distance, _)| *distance <= limit);
    let (back_a, back_b) = (move_a.inverse(), move_b.inverse());
    // Neighboring places have neighboring closest triangles.
    let (mut hint_a, mut hint_b) = (0, 0);
    let mut onto_a = |p: DVec3| {
        let (closest, hint) = a.field.closest_point(back_a.transform_point3(p), hint_a);
        hint_a = hint;
        move_a.transform_point3(closest)
    };
    let mut onto_b = |p: DVec3| {
        let (closest, hint) = b.field.closest_point(back_b.transform_point3(p), hint_b);
        hint_b = hint;
        move_b.transform_point3(closest)
    };
    let mut best = Closest {
        gap: f64::INFINITY,
        at: [DVec3::ZERO; 2],
    };
    for (_, p) in search.starts() {
        // Going back and forth between the closest points only ever gets closer.
        let mut on_a = onto_a(p);
        let mut on_b = onto_b(on_a);
        let mut gap = on_a.distance(on_b);
        for _ in 0..100 {
            on_a = onto_a(on_b);
            on_b = onto_b(on_a);
            let closer = on_a.distance(on_b);
            let done = closer > gap * (1.0 - 1e-5);
            gap = closer;
            if done {
                break;
            }
        }
        if gap < best.gap {
            best = Closest {
                gap,
                at: [on_a, on_b],
            };
        }
    }
    best
}

/// Free space in one column, between two heights.
struct Space {
    column: usize,
    low: f64,
    high: f64,
}

/// Fill the space in and around solids that water from above cannot leave.
///
/// The space is cut into vertical columns. Water stands as high as the lowest way out,
/// which a search from the outside finds: a way is as high as its highest point.
fn fill(fields: &[&MeshField], level: f64) -> CapacityReport {
    let (min, max) = fields
        .iter()
        .map(|field| field.bounds())
        .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |a, b| {
            (a.0.min(b.0), a.1.max(b.1))
        });
    let size = max - min;
    let cell = size.x.max(size.z) / COLUMNS;
    // One empty column on every side.
    let wide = (size.x / cell).ceil() as usize + 2;
    let deep = (size.z / cell).ceil() as usize + 2;
    let origin = (min + max) * 0.5 - DVec3::new(wide as f64, 0.0, deep as f64) * 0.5 * cell;
    let center = |column: usize| {
        let (i, k) = (column % wide, column / wide);
        origin + DVec3::new(i as f64 + 0.5, 0.0, k as f64 + 0.5) * cell
    };
    let free = |x: f64, z: f64| -> Vec<[f64; 2]> {
        let start = DVec3::new(x, 0.0, z);
        let mut solid: Vec<[f64; 2]> = fields
            .iter()
            .flat_map(|field| field.solid_along(start, DVec3::Y))
            .collect();
        solid.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let mut low = f64::NEG_INFINITY;
        let mut free = Vec::new();
        for [from, to] in solid {
            if from > low {
                free.push([low, from]);
            }
            low = low.max(to);
        }
        free.push([low, f64::INFINITY]);
        free
    };
    let rows: Vec<usize> = (0..deep).collect();
    let columns: Vec<Vec<[f64; 2]>> = parallel_map(&rows, |k| {
        let row = (0..wide).map(|i| center(k * wide + i));
        row.map(|p| free(p.x, p.z)).collect::<Vec<_>>()
    })
    .concat();
    let mut spaces: Vec<Space> = Vec::new();
    let mut first = vec![0];
    for (column, free) in columns.iter().enumerate() {
        spaces.extend(free.iter().map(|[low, high]| Space {
            column,
            low: *low,
            high: *high,
        }));
        first.push(spaces.len());
    }
    // Ways from one space to the next, with the height of their floor and the place.
    let ways: Vec<(usize, usize, f64, DVec3)> = parallel_map(&rows, |k| {
        let mut ways = Vec::new();
        for i in 0..wide {
            let here = k * wide + i;
            let beside = [(i + 1 < wide, here + 1), (k + 1 < deep, here + wide)];
            for (_, there) in beside.into_iter().filter(|(exists, _)| *exists) {
                for a in first[here]..first[here + 1] {
                    for b in first[there]..first[there + 1] {
                        let (from, to) = (center(here), center(there));
                        if let Some((height, at)) =
                            way(fields, &free, [&spaces[a], &spaces[b]], from, to)
                        {
                            ways.push((a, b, height, at.with_y(height)));
                        }
                    }
                }
            }
        }
        ways
    })
    .concat();
    let mut beside: Vec<Vec<(usize, f64, DVec3)>> = vec![Vec::new(); spaces.len()];
    for (a, b, height, at) in &ways {
        beside[*a].push((*b, *height, *at));
        beside[*b].push((*a, *height, *at));
    }

    let mut levels = vec![f64::INFINITY; spaces.len()];
    let mut spills: Vec<Option<DVec3>> = vec![None; spaces.len()];
    let mut queue = BinaryHeap::new();
    for (index, space) in spaces.iter().enumerate() {
        let (i, k) = (space.column % wide, space.column / wide);
        if i == 0 || k == 0 || i + 1 == wide || k + 1 == deep {
            levels[index] = f64::NEG_INFINITY;
            queue.push(Reverse((Height(f64::NEG_INFINITY), index)));
        }
    }
    while let Some(Reverse((Height(height), index))) = queue.pop() {
        if height > levels[index] {
            continue;
        }
        for (next, floor, at) in &beside[index] {
            let reached = height.max(*floor);
            if reached < levels[*next] {
                levels[*next] = reached;
                spills[*next] = if *floor > height {
                    Some(*at)
                } else {
                    spills[index]
                };
                queue.push(Reverse((Height(reached), *next)));
            }
        }
    }

    let top = |index: usize| levels[index].min(level).min(spaces[index].high);
    let wet = |index: usize| top(index) > spaces[index].low;
    let mut seen = vec![false; spaces.len()];
    let mut pools = Vec::new();
    for start in 0..spaces.len() {
        if seen[start] || !wet(start) {
            continue;
        }
        seen[start] = true;
        let mut pool = Pool {
            volume: 0.0,
            bottom: f64::INFINITY,
            surface: f64::NEG_INFINITY,
            spills_at: None,
        };
        let mut highest = f64::NEG_INFINITY;
        let mut open = vec![start];
        while let Some(index) = open.pop() {
            pool.volume += (top(index) - spaces[index].low) * cell * cell;
            pool.bottom = pool.bottom.min(spaces[index].low);
            pool.surface = pool.surface.max(top(index));
            if levels[index] > highest {
                highest = levels[index];
                pool.spills_at = spills[index].map(|p| p.to_array());
            }
            for (next, floor, _) in &beside[index] {
                if !seen[*next] && wet(*next) && *floor < top(index).min(top(*next)) {
                    seen[*next] = true;
                    open.push(*next);
                }
            }
        }
        pools.push(pool);
    }
    pools.sort_by(|a, b| b.volume.total_cmp(&a.volume));
    let volume: f64 = pools.iter().map(|pool| pool.volume).sum();
    pools.retain(|pool| pool.volume > volume * 1e-3);
    pools.truncate(POOLS);
    CapacityReport {
        volume,
        liters: volume * 1000.0,
        pools,
        cell,
    }
}

/// The lowest way between spaces in neighboring columns: the height of its floor.
fn way(
    fields: &[&MeshField],
    free: &impl Fn(f64, f64) -> Vec<[f64; 2]>,
    [a, b]: [&Space; 2],
    from: DVec3,
    to: DVec3,
) -> Option<(f64, DVec3)> {
    let (floor, ceiling) = (a.low.max(b.low), a.high.min(b.high));
    let middle = (from + to) * 0.5;
    if floor >= ceiling {
        return None;
    }
    if floor == f64::NEG_INFINITY {
        return Some((floor, middle));
    }
    // A wall thinner than a column may stand between the two.
    let width = from.distance(to);
    let height = floor + (ceiling - floor).min(width) * 0.1;
    let walls = fields.iter().flat_map(|field| {
        let walls = field.solid_along(from.with_y(height), (to - from) / width);
        walls.into_iter()
    });
    let walls: Vec<_> = walls.filter(|w| w[1] > 0.0 && w[0] < width).collect();
    if walls.is_empty() {
        return Some((floor, middle));
    }
    let mut lowest = floor;
    let mut spot = middle;
    for [enter, leave] in walls {
        let p = from + (to - from) * ((enter.max(0.0) + leave.min(width)) * 0.5 / width);
        let above = free(p.x, p.z)
            .into_iter()
            .filter(|[low, high]| low.max(floor) < high.min(ceiling))
            .map(|[low, _]| low.max(floor))
            .fold(f64::INFINITY, f64::min);
        if above > lowest {
            (lowest, spot) = (above, p);
        }
    }
    lowest.is_finite().then_some((lowest, spot))
}

/// Heights are never NaN.
#[derive(PartialEq, Clone, Copy)]
struct Height(f64);
impl Eq for Height {}
impl PartialOrd for Height {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Height {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::UlidGenerator;
    use c3d_scene_ops::{apply_operations, SceneOperation};
    use c3d_scene_schema::Transform;
    use c3d_solid::Recipe;
    use serde_json::Value;
    use std::f64::consts::PI;

    fn build(parts: Value, animations: Value) -> (tempfile::TempDir, Project) {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = Recipe::from_value(json!({
            "name": "m", "resolution": 128, "parts": parts, "animations": animations
        }))
        .expect("recipe");
        project
            .build_model(&mut UlidGenerator::new(), &recipe)
            .expect("build");
        (temp, project)
    }

    fn near(value: f64, expected: f64, tolerance: f64) {
        assert!((value - expected).abs() <= tolerance, "{value} {expected}");
    }

    #[test]
    fn gap_between_edges_and_while_moving() {
        // Two boxes whose edges cross in midair, where no corner is close.
        let parts = json!([
            { "name": "a", "resolution": 160, "shape": { "op": "box", "size": [2, 0.2, 0.2], "rotate": [45, 0, 0] } },
            { "name": "b", "resolution": 160, "joint": { "type": "prismatic", "axis": "y" },
              "shape": { "op": "box", "size": [0.2, 0.2, 2], "rotate": [0, 0, 45], "at": [0.13, 1, 0.21] } }
        ]);
        let animations = json!([{ "name": "go", "duration": 1, "tracks": [
            { "part": "b", "keys": [[0, 0], [0.4, -0.7], [1, 0]] }] }]);
        let (_temp, project) = build(parts, animations);
        let measure = project.measure().expect("measure");
        let diagonal = 0.2 * 2f64.sqrt();
        let rest = measure.gap(["a", "b"], None).expect("gap");
        near(rest.gap, 1.0 - diagonal, 1e-4);
        near(rest.at[0][0], 0.13, 1e-2);
        let clip = project.animations().expect("clips").pop();
        let moving = measure.gap(["b", "a"], clip.as_ref()).expect("gap");
        near(moving.gap, 0.3 - diagonal, 1e-4);
        near(moving.time.expect("time"), 0.4, 0.01);
        near(moving.largest_gap.expect("largest"), 1.0 - diagonal, 1e-4);
        assert!(moving.overlap.is_none());
        let message = measure.gap(["a", "c"], None).expect_err("name").to_string();
        assert!(message.contains("no part `c`"), "{message}");
    }

    #[test]
    fn surfaces_that_face_each_other() {
        // A pin in a hole, out of the middle.
        let parts = json!([
            { "name": "block", "resolution": 128, "shape": { "op": "difference", "children": [
                { "op": "box", "size": [0.04, 0.02, 0.04] },
                { "op": "cylinder", "radius": 0.01, "height": 0.03 }] } },
            { "name": "pin", "resolution": 128, "joint": { "type": "prismatic", "axis": "x" },
              "shape": { "op": "cylinder", "radius": 0.009, "height": 0.06, "at": [0.0005, 0, 0] } }
        ]);
        let animations = json!([{ "name": "go", "duration": 1, "tracks": [
            { "part": "pin", "keys": [[0, 0], [1, -0.0005]] }] }]);
        let (_temp, project) = build(parts, animations);
        let measure = project.measure().expect("measure");
        let found = measure
            .facing(["block", "pin"], None, None, None)
            .expect("facing");
        near(found.farthest, 0.0015, 2e-5);
        near(found.at[0], -0.01, 2e-4);
        near(found.area, std::f64::consts::TAU * 0.01 * 0.02, 1e-5);
        let clip = project.animations().expect("clips").pop().expect("clip");
        let pose = Some((&clip, 1.0));
        let middle = measure
            .facing(["block", "pin"], None, pose, None)
            .expect("facing");
        near(middle.farthest, 0.001, 4e-5);
        near(middle.median, 0.001, 4e-5);
        let half = [DVec3::new(0.0, -1.0, -1.0), DVec3::ONE];
        let half = measure.facing(["block", "pin"], Some(half), None, None);
        let half = half.expect("facing");
        near(half.farthest, 0.0010125, 3e-5);
        near(half.area, std::f64::consts::PI * 0.01 * 0.02, 2e-5);
        let nowhere = [DVec3::ONE, DVec3::splat(2.0)];
        let error = measure.facing(["block", "pin"], Some(nowhere), None, None);
        assert!(error
            .expect_err("fails")
            .to_string()
            .contains("faces `pin`"));
    }

    #[test]
    fn only_what_goes_through_makes_ends() {
        let cube = |size: [f64; 3], at: [f64; 3]| json!({ "op": "box", "size": size, "at": at });
        let slot = json!([
            cube([3.0, 1.0, 3.0], [0.0, 0.0, 0.0]),
            cube([1.1, 2.0, 1.1], [0.0, 0.0, 0.0])
        ]);
        let parts = json!([
            { "name": "table", "shape": cube([4.0, 1.0, 4.0], [0.0, -1.01, 0.0]) },
            { "name": "frame", "shape": { "op": "difference", "children": slot } },
            { "name": "peg", "shape": { "op": "union", "children": [
                cube([1.0, 2.0, 1.0], [0.0, 0.6, 0.0]), cube([2.0, 0.5, 2.0], [0.0, 1.35, 0.0])] } }
        ]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let facing = |a, b| measure.facing([a, b], None, None, None).expect("facing");
        // A plate on another one, and the sides of a peg, which the frame is around.
        let plate = facing("frame", "table");
        near(plate.farthest, 0.01, 1e-4);
        assert!(plate.ends.is_none() && facing("peg", "frame").ends.is_none());
        // The head of the peg sits on the upper end.
        let frame = facing("frame", "peg");
        near(frame.median, 0.05, 1e-3);
        near(frame.ends.expect("ends").median, 0.6, 0.1);
    }

    #[test]
    fn the_end_of_a_nut_is_no_loose_fit() {
        let thread = |length: f64, hole: bool| {
            json!({ "op": "thread", "form": "trapezoid", "diameter": 0.016, "pitch": 0.004,
                "length": length, "hole": hole, "chamfer": "none" })
        };
        let parts = json!([
            { "name": "nut", "shape": { "op": "difference", "children": [
                { "op": "box", "size": [0.03, 0.012, 0.03] }, thread(0.014, true)] } },
            { "name": "screw", "shape": thread(0.04, false), "joint": { "type": "screw", "axis": "y" } }
        ]);
        let animations = json!([{ "name": "go", "duration": 2, "tracks": [
            { "part": "screw", "keys": [[0, 0], [1, 1800], [2, 0]], "ease": "sine" }] }]);
        let (_temp, project) = build(parts, animations);
        let measure = project.measure().expect("measure");
        let found = measure
            .facing(["nut", "screw"], None, None, None)
            .expect("facing");
        assert!(found.farthest < 0.00035, "{}", found.farthest);
        let ends = found.ends.expect("ends");
        assert!(ends.farthest > 0.001, "{}", ends.farthest);
        near(found.median, 0.00016, 2e-5);
        // What belongs to no fit can be left out.
        let fit = measure.facing(["nut", "screw"], None, None, Some(0.001));
        let fit = fit.expect("fit");
        assert!(fit.farther.is_none() && fit.ends.is_none_or(|ends| ends.farthest <= 0.001));
        let close = measure.facing(["nut", "screw"], None, None, Some(0.0002));
        let close = close.expect("close");
        let farther = close.farther.expect("farther");
        assert!(close.farthest <= 0.0002 && farther.closest > 0.0002);
        near(close.area + farther.area, found.area, 1e-9);
        // And all its turns are counted.
        let clip = project.animations().expect("clips").pop().expect("clip");
        let times = [1.0, 0.5, 2.0, 0.0];
        let path = measure.path("screw", DVec3::X, &clip, &times);
        let turned = path.expect("path").turned;
        for (turned, degrees) in turned.iter().zip([1800.0, 900.0, 0.0, 0.0]) {
            near(turned[1].abs(), degrees, 0.01);
            near(turned[0].hypot(turned[2]), 0.0, 0.01);
        }
    }

    #[test]
    fn whole_parts_with_what_is_attached() {
        let cube =
            |size: f64, at: [f64; 3]| json!({ "op": "box", "size": [size, size, size], "at": at });
        let parts = json!([
            { "name": "frame", "shape": cube(1.0, [0.0, 0.0, 0.0]) },
            { "name": "knob", "parent": "frame", "shape": cube(0.2, [0.7, 0.0, 0.0]) },
            { "name": "carrier", "parent": "frame", "joint": { "type": "prismatic", "axis": "x" } },
            { "name": "slide", "parent": "carrier", "shape": cube(0.4, [3.0, 0.0, 0.0]) },
            { "name": "tip", "parent": "slide", "shape": cube(0.2, [2.5, 0.0, 0.0]) },
            { "name": "flap", "parent": "slide", "joint": { "type": "revolute", "axis": "y" },
              "shape": cube(0.2, [1.2, 2.0, 0.0]) }
        ]);
        let animations = json!([{ "name": "go", "duration": 1, "tracks": [
            { "part": "carrier", "keys": [[0, 0], [0.5, -1], [1, 0]] }] }]);
        let (_temp, project) = build(parts, animations);
        let measure = project.measure().expect("measure");
        // From the knob on the frame to the tip on the slide.
        for name in ["slide", "carrier"] {
            let gap = measure.gap(["frame", name], None).expect("gap");
            near(gap.gap, 2.4 - 0.8, 1e-4);
            assert_eq!(gap.parts, ["frame", name]);
            assert_eq!(gap.pieces.expect("pieces"), ["knob", "tip"]);
        }
        let clip = project.animations().expect("clips").pop().expect("clip");
        let moving = measure.gap(["slide", "frame"], Some(&clip)).expect("gap");
        near(moving.gap, 0.6, 1e-4);
        near(moving.largest_gap.expect("largest"), 1.6, 1e-4);
        assert_eq!(moving.pieces.expect("pieces"), ["tip", "knob"]);
        // Pieces of the same part are measured against each other.
        let inner = measure.gap(["knob", "frame"], None).expect("gap");
        near(inner.gap, 0.1, 1e-4);
        assert!(inner.pieces.is_none());
        let outer = measure.gap(["tip", "slide"], None).expect("gap");
        near(outer.gap, 0.2, 1e-4);
        assert!(measure.gap(["slide", "carrier"], None).is_err());
        // The flap moves on its own, so it does not belong to the slide.
        let wide = measure.around(&["slide"], None).expect("box");
        near(wide.size[0], 0.8, 1e-4);
        near(wide.max[1], 0.2, 1e-4);
        let half = measure.around(&["slide"], Some((&clip, 0.5)));
        near(half.expect("box").min[0], 1.4, 1e-4);
        near(measure.around(&[], None).expect("box").max[1], 2.1, 1e-4);
        assert!(measure.around(&[], Some((&clip, 2.0))).is_err());
        assert!(measure.around(&["nothing"], None).is_err());
    }

    #[test]
    fn overlap_and_lines() {
        let parts = json!([
            { "name": "a", "shape": { "op": "box", "size": [1, 1, 1] } },
            { "name": "b", "shape": { "op": "box", "size": [1, 0.5, 0.5], "at": [0.9, 0, 0] } }
        ]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let gap = measure.gap(["a", "b"], None).expect("gap");
        assert_eq!(gap.gap, 0.0);
        near(gap.overlap.expect("overlap"), 0.1, 1e-4);
        let line = measure
            .line(DVec3::new(0.0, 0.1, 0.1), DVec3::new(3.0, 0.1, 0.1))
            .expect("line");
        let found: Vec<_> = line
            .solid
            .iter()
            .map(|s| (s.part.as_str(), s.from_to))
            .collect();
        assert_eq!(found.len(), 2, "{found:?}");
        near(found[0].1[1], 0.5, 1e-4);
        near(found[1].1[0], 0.4, 1e-4);
        near(line.solid[1].length, 1.0, 1e-4);
    }

    #[test]
    fn thinnest_wall() {
        // A box with walls 0.1 thick, but 0.04 at the bottom, and chamfers that are no walls.
        let parts = json!([{ "name": "tray", "resolution": 160, "shape": { "op": "difference", "children": [
            { "op": "box", "size": [1, 0.5, 1], "round": 0.02 },
            { "op": "box", "size": [0.8, 0.5, 0.8], "at": [0, 0.04, 0] } ] } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let wall = measure.thickness("tray", None).expect("wall");
        near(wall.thinnest, 0.04, 1e-3);
        near(wall.at[0][1].min(wall.at[1][1]), -0.25, 2e-3);
        let side = measure
            .thickness("tray", Some((DVec3::new(0.5, 0.1, 0.0), 0.12)))
            .expect("wall");
        near(side.thinnest, 0.1, 1e-3);
    }

    fn asked(apart: Option<f64>, within: Option<[DVec3; 2]>) -> Smoothness {
        Smoothness {
            apart,
            within,
            ..Smoothness::default()
        }
    }

    #[test]
    fn outlines_and_reliefs_of_models() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = json!({ "name": "m", "resolution": 100,
            "shapes": { "block": { "op": "box", "size": [0.1, 0.06, 0.04], "at": [0.1, 0, 0] } },
            "parts": [
                { "name": "body", "shape": { "op": "difference", "children": ["block",
                    { "op": "cylinder", "radius": 0.006, "height": 0.02, "rotate": [90, 0, 0],
                        "at": [0.12, 0, 0.02] },
                    { "op": "box", "size": [0.004, 0.2, 0.006], "at": [0.08, 0, 0.02] }] } },
                { "name": "eye", "parent": "body",
                    "shape": { "op": "sphere", "radius": 0.008, "at": [0.1, 0.01, 0.02] } }] });
        let recipe = Recipe::from_value(recipe).expect("recipe");
        let built = project.build_model(&mut UlidGenerator::new(), &recipe);
        built.expect("build");
        let measure = project.measure().expect("measure");
        let at = |x: f64, y: f64| {
            let found = measure.relief("block", DVec3::new(x, y, 0.1), DVec3::new(x, y, 0.0));
            found.map_err(|err: ProjectError| err.to_string())
        };
        let hole = at(0.12, 0.0).expect("hole");
        near(hole.height, -0.01, 1e-4);
        near(hole.width, 0.012, 1e-4);
        near(hole.length, 0.012, 1e-4);
        let groove = at(0.08, 0.0).expect("groove");
        near(groove.height, -0.003, 1e-4);
        near(groove.width, 0.004, 1e-4);
        near(groove.length, 0.06, 1e-3);
        let eye = at(0.1, 0.01).expect("eye");
        near(eye.height, 0.008, 1e-4);
        near(eye.width, 0.016, 2e-4);
        assert!(at(0.06, 0.0).expect_err("flat").contains("nothing"));
        assert!(at(0.9, 0.0).is_err());
        let corners = [[0.05, 0.03], [0.15, 0.03], [0.149, 0.0]].map(DVec2::from);
        for of in [Of::Part("body"), Of::Shape("block")] {
            let outline = measure.outline(of, 2, &corners, 5e-4).expect("outline");
            near(outline.most_off.expect("points"), 0.001, 1e-5);
            assert_eq!(outline.beyond.len(), 1, "{outline:?}");
        }
        let side = [DVec2::new(0.02, 0.0), DVec2::new(0.0, 0.03)];
        let side = measure.outline(Of::Part("body"), 0, &side, 1e-4);
        near(side.expect("side").most_off.expect("points"), 0.0, 1e-5);
    }

    #[test]
    fn cuts_can_be_left_out_of_smoothness() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = json!({ "name": "m", "resolution": 64,
            "shapes": { "pit": { "op": "sphere", "radius": 0.01 },
                "other": { "op": "sphere", "radius": 0.01 } },
            "parts": [{ "name": "base", "shape": { "op": "box", "size": [1, 0.1, 1], "at": [0, -1, 0] } },
                { "name": "ball", "parent": "base",
                "joint": { "type": "revolute", "axis": "y", "at": [0.3, 0, 0] },
                "shape": { "op": "difference", "children": [
                    { "op": "sphere", "radius": 0.05, "at": [0.3, 0, 0] },
                    { "op": "mirror", "axis": "z", "child":
                        { "op": "shape", "name": "pit", "at": [0.3, 0, 0.05] } }] } }] });
        let recipe = Recipe::from_value(recipe).expect("recipe");
        let built = project.build_model(&mut UlidGenerator::new(), &recipe);
        built.expect("build");
        let measure = project.measure().expect("measure");
        let all = measure.smoothness("ball", &asked(Some(0.004), None));
        assert!(all.expect("all").edges.is_some());
        let without = |except: Vec<Except>| {
            let asked = Smoothness {
                except,
                ..asked(Some(0.004), None)
            };
            measure.smoothness("ball", &asked)
        };
        let named = without(vec![Except::Shape("pit".into())]).expect("named");
        assert!(named.edges.is_none(), "{named:?}");
        near(named.turn, 0.08f64.to_degrees(), 0.5);
        let cuts = without(vec![Except::Cuts]).expect("cuts");
        assert!(cuts.edges.is_none(), "{cuts:?}");
        near(cuts.turn, named.turn, 1e-9);
        let far = Smoothness {
            except: vec![Except::Cuts],
            margin: Some(1.0),
            ..asked(Some(0.004), None)
        };
        assert!(measure.smoothness("ball", &far).is_err());
        let none = measure.smoothness("base", &far).expect_err("no cuts");
        assert!(none.to_string().contains("nothing is cut"), "{none}");
        let around = |z: f64| {
            let at = DVec3::new(0.3, 0.0, z);
            Except::Box([at - DVec3::splat(0.012), at + DVec3::splat(0.012)])
        };
        let boxed = without(vec![around(0.05), around(-0.05)]).expect("boxed");
        assert!(boxed.edges.is_none(), "{boxed:?}");
        assert!(without(vec![around(0.05)]).expect("one").edges.is_some());
        let err = without(vec![Except::Shape("other".into())]).expect_err("not used");
        assert!(err.to_string().contains("only pit"), "{err}");
    }

    #[test]
    fn smooth_surfaces_and_edges() {
        let parts = json!([
            { "name": "ball", "shape": { "op": "sphere", "radius": 0.05 } },
            { "name": "box", "shape":
                { "op": "box", "size": [0.1, 0.1, 0.1], "round": 0.01, "at": [0.3, 0, 0] } },
            { "name": "can", "shape":
                { "op": "cylinder", "radius": 0.02, "height": 0.1, "at": [0.6, 0, 0] } }
        ]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let ball = measure
            .smoothness("ball", &asked(Some(0.005), None))
            .expect("ball");
        near(ball.turn, 0.1f64.to_degrees(), 0.4);
        assert!(ball.edges.is_none(), "{ball:?}");
        // A third of the way around a rounding.
        let rounded = measure
            .smoothness("box", &asked(Some(0.005), None))
            .expect("box");
        near(rounded.turn, 0.5f64.to_degrees(), 3.0);
        assert!(rounded.edges.is_none(), "{rounded:?}");
        let on_rounding = |at: [f64; 3]| {
            let far = (DVec3::from(at) - DVec3::new(0.3, 0.0, 0.0)).abs();
            (far.to_array().iter()).filter(|v| **v > 0.039).count() >= 2
        };
        assert!(
            rounded.spots.iter().all(|s| on_rounding(s.at)),
            "{rounded:?}"
        );
        let side = [DVec3::new(0.2, -0.03, -0.03), DVec3::new(0.3, 0.03, 0.03)];
        let flat = measure
            .smoothness("box", &asked(Some(0.005), Some(side)))
            .expect("side");
        near(flat.turn, 0.0, 0.1);
        let can = measure
            .smoothness("can", &asked(Some(0.005), None))
            .expect("can");
        near(can.turn, 0.25f64.to_degrees(), 1.0);
        let edges = can.edges.expect("edges");
        near(edges.sharpest, 90.0, 1.0);
        near(edges.length, 2.0 * PI * 0.04, 0.002);
        assert!(measure.smoothness("can", &asked(Some(0.0), None)).is_err());
        let nowhere = [DVec3::splat(5.0), DVec3::splat(6.0)];
        assert!(measure
            .smoothness("can", &asked(None, Some(nowhere)))
            .is_err());
    }

    #[test]
    fn named_shapes_are_measured_uncut_and_in_place() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let mut ids = UlidGenerator::new();
        let model = |name: &str, at: f64| {
            Recipe::from_value(json!({
                "name": name, "resolution": 32, "parameters": { "r": 0.05 },
                "shapes": { "ball": { "op": "sphere", "radius": "=r", "at": [at, 0, 0] } },
                "parts": [{ "name": "half", "shape": { "op": "intersect", "children": [
                    "ball", { "op": "box", "size": [1, 0.04, 1], "at": [0, 0.02, 0] }] } }]
            }))
            .expect("recipe")
        };
        let built = project.build_model(&mut ids, &model("m", 0.1));
        let root = built.expect("build").root;
        let moved = SceneOperation::SetTransform {
            entity_id: root,
            transform: Transform {
                translation: Vec3::new(0.0, 1.0, 0.0),
                scale: Vec3::splat(2.0),
                ..Transform::IDENTITY
            },
        };
        apply_operations(project.scene_mut(), &[moved]).expect("moved");
        let measure = project.measure().expect("measure");
        // Twice as large as in the recipe.
        let ball = measure.shape_smoothness("ball", &asked(Some(0.01), None));
        let ball = ball.expect("ball");
        near(ball.turn, 0.1f64.to_degrees(), 0.4);
        assert!(ball.edges.is_none(), "{ball:?}");
        let cut = measure
            .smoothness("half", &asked(Some(0.01), None))
            .expect("cut");
        assert!(cut.edges.is_some());
        let line = |x: f64| {
            let ends = [DVec3::new(0.2 + x, 2.0, 0.0), DVec3::new(0.2 + x, 0.0, 0.0)];
            measure.shape_line("ball", ends[0], ends[1]).expect("line")
        };
        let [from, to] = line(0.06).solid[0].from_to;
        near(from, 0.92, 1e-9);
        near(to, 1.08, 1e-9);
        assert!(line(0.2).solid.is_empty());
        let message = |name: &str, measure: &Measure| {
            let answer = measure.shape_smoothness(name, &asked(None, None));
            answer.expect_err("unknown").to_string()
        };
        let unknown = message("bal", &measure);
        assert!(unknown.contains("`shapes` has ball"), "{unknown}");
        drop(measure);
        let other = project.build_model(&mut ids, &model("n", 0.5));
        other.expect("build");
        let measure = project.measure().expect("measure");
        let several = message("ball", &measure);
        assert!(several.contains("`m.ball`, `n.ball`"), "{several}");
        let far = measure
            .shape_smoothness("n.ball", &asked(None, None))
            .expect("n");
        near(far.spots[0].at[0], 0.5, 0.05);
    }

    #[test]
    fn shapes_are_measured_with_other_parameters() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = Recipe::from_value(json!({
            "name": "m", "resolution": 32, "parameters": { "r": 0.05, "x": "=2 * r" },
            "shapes": { "ball": { "op": "sphere", "radius": "=r", "at": ["=x", 0, 0] } },
            "parts": [{ "name": "ball", "shape": "ball" }]
        }));
        project
            .build_model(&mut UlidGenerator::new(), &recipe.expect("recipe"))
            .expect("build");
        let mut measure = project.measure().expect("measure");
        let enter = |measure: &Measure| {
            let line = measure.shape_line("ball", DVec3::ZERO, DVec3::X);
            line.expect("line").solid[0].from_to[0]
        };
        near(enter(&measure), 0.05, 1e-9);
        let set = |name: &str, value: f64| Map::from_iter([(name.to_string(), json!(value))]);
        measure.try_parameters(&set("r", 0.08)).expect("r");
        near(enter(&measure), 0.08, 1e-9);
        // From the start again.
        measure.try_parameters(&set("x", 0.3)).expect("x");
        near(enter(&measure), 0.25, 1e-9);
        let unknown = measure.try_parameters(&set("y", 1.0)).expect_err("y");
        assert!(unknown.to_string().contains("only r, x"), "{unknown}");
        let kept = project.model_recipe("m").expect("recipe");
        assert_eq!(kept.parameters["r"], json!(0.05));
    }

    #[test]
    fn edges_of_holes_are_no_walls() {
        // A half cylinder on a plate, cut open along a hole through it. The colors divide the
        // surface into tiny triangles at the edges.
        for resolution in [100, 118, 140] {
            let hole = |shape: Value| {
                let mut shape = shape;
                shape["color"] = json!([0.0, 0.5, 0.1]);
                shape
            };
            let parts = json!([{ "name": "body", "resolution": resolution, "shape": { "op": "difference", "children": [
                { "op": "union", "smooth": 0.003, "children": [
                    { "op": "box", "size": [0.08, 0.008, 0.08], "at": [0, 0.004, 0] },
                    { "op": "cylinder", "radius": 0.023, "height": 0.1, "at": [0, 0.05, 0] },
                    { "op": "cylinder", "radius": 0.01, "height": 0.084, "rotate": [0, 0, 90], "at": [0, 0.026, 0] } ] },
                hole(json!({ "op": "cylinder", "radius": 0.0152, "height": 0.084, "at": [0, 0.062, 0] })),
                hole(json!({ "op": "cylinder", "radius": 0.005, "height": 0.2, "rotate": [0, 0, 90], "at": [0, 0.026, 0] })),
                hole(json!({ "op": "cylinder", "radius": 0.0026, "height": 0.03, "at": [0.03, 0, -0.03] })),
                hole(json!({ "op": "box", "size": [0.2, 0.24, 0.08], "at": [0, 0.1, 0.04] })) ] } }]);
            let (_temp, project) = build(parts, json!([]));
            let wall = project.measure().expect("measure");
            let wall = wall.thickness("body", None).expect("wall");
            assert!(wall.thinnest > 0.004, "{resolution}: {wall:?}");
        }
    }

    #[test]
    fn foils_are_walls() {
        let parts = json!([{ "name": "foil", "resolution": 320, "shape":
            { "op": "box", "size": [1, 0.0009, 0.1] } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let wall = measure.thickness("foil", None).expect("wall");
        near(wall.thinnest, 0.0009, 1e-5);
        // The end of a wedge is thin, but not a wall of no thickness.
        let parts = json!([{ "name": "hand", "resolution": 160, "shape": { "op": "extrude",
            "points": [[0, -0.1], [1, 0], [0, 0.1]], "height": 0.05 } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let wall = measure.thickness("hand", None).expect("wall");
        assert!(wall.thinnest > 1e-3, "{wall:?}");
    }

    #[test]
    fn a_vessel_runs_over_at_its_lowest_way_out() {
        // A jar, 1 high inside, with a hole of radius 0.05 in its side at height 0.6.
        let jar = |hole: bool| {
            let mut children = vec![
                json!({ "op": "cylinder", "radius": 0.5, "height": 1.1, "at": [0, 0.45, 0] }),
                json!({ "op": "cylinder", "radius": 0.4, "height": 1.2, "at": [0, 0.6, 0] }),
            ];
            if hole {
                children.push(json!({ "op": "cylinder", "radius": 0.05, "height": 0.4,
                    "rotate": [0, 0, 90], "at": [0.5, 0.65, 0] }));
            }
            json!({ "name": "jar", "shape": { "op": "difference", "children": children } })
        };
        let lid = json!({ "name": "lid", "shape": { "op": "cylinder", "radius": 0.5, "height": 0.1, "at": [0, 1.04, 0] } });
        let area = PI * 0.16;
        let (_temp, project) = build(json!([jar(false), lid.clone()]), json!([]));
        let measure = project.measure().expect("measure");
        let full = measure.capacity(&["jar"], None).expect("capacity");
        near(full.volume, area, area * 0.01);
        near(full.pools[0].surface, 1.0, 1e-3);
        assert_eq!(full.pools.len(), 1);
        let half = measure.capacity(&["jar"], Some(0.5)).expect("capacity");
        near(half.volume, area * 0.5, area * 0.01);
        let closed = measure.capacity(&["jar", "lid"], None).expect("capacity");
        assert!(closed.pools[0].spills_at.is_none());
        let (_temp, project) = build(json!([jar(true), lid]), json!([]));
        let measure = project.measure().expect("measure");
        for parts in [&["jar"][..], &["jar", "lid"]] {
            let holed = measure.capacity(parts, None).expect("capacity");
            near(holed.volume, area * 0.6, area * 0.02);
            let spot = holed.pools[0].spills_at.expect("spills");
            near(spot[1], 0.6, 0.01);
            assert!(spot[0] > 0.38, "{spot:?}");
        }
    }

    #[test]
    fn thin_walls_do_not_leak() {
        // Walls are 0.004 thick, columns 0.0102 wide.
        let parts = json!([{ "name": "cup", "resolution": 320, "shape": { "op": "difference", "children": [
            { "op": "box", "size": [0.4, 0.4, 0.4] },
            { "op": "box", "size": [0.392, 0.4, 0.392], "at": [0, 0.01, 0] } ] } },
            { "name": "far", "shape": { "op": "box", "size": [0.1, 0.1, 0.1], "at": [2, 0, 0] } }]);
        let (_temp, project) = build(parts, json!([]));
        let measure = project.measure().expect("measure");
        let cup = measure.capacity(&["cup", "far"], None).expect("capacity");
        assert!(cup.cell > 0.01);
        near(
            cup.volume,
            0.392 * 0.392 * 0.39,
            0.392 * 0.392 * 0.39 * 0.04,
        );
    }
}
