//! Finds parts that run into each other when joints move.

use c3d_animation::{drive, Clip, Gearing, Interpolation, Pin, Track};
use c3d_asset_mesh::MeshAssetData;
use c3d_core::math::{DMat4, DVec3, Mat4};
use c3d_core::parallel::parallel_map;
use c3d_core::EntityId;
use c3d_scene_doc::SceneDoc;
use c3d_scene_schema::{RobotJoint, RobotJointType, Transform};
use c3d_solid::MeshField;
use serde::Serialize;

use crate::animation::moving_joint;
use crate::cloud::{Cloud, Search};
use crate::error::{ProjectError, ProjectResult};
use crate::measure::contact;
use crate::model::world_matrix;
use crate::solid_source::append;
use crate::Project;

/// Surface points tested per part.
const POINTS: usize = 3000;
/// Default tolerance as a share of the scene's diagonal.
///
/// Round parts are polygons, whose corners rub in their bearings by up to about
/// 0.4% of the part's size at the default resolution.
const TOLERANCE: f64 = 0.005;
/// Largest turn between two checked moments, unless that takes too many.
const TURN: f64 = 5.0 * std::f64::consts::PI / 180.0;
const MAX_STEPS: usize = 720;
/// Animations are cut into a multiple of this many steps, so that a turn repeated 2, 3,
/// 4, 6, 8, or 12 times comes by the same poses, which are then checked only once.
const REPEATS: f64 = 24.0;
/// Steps when one joint is moved through its range.
const RANGE_STEPS: usize = 90;

/// Result of checking a scene in motion.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InterferenceReport {
    /// Checked animation, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation: Option<String>,
    /// Shallower contacts are ignored, in meters.
    pub tolerance: f64,
    /// Seconds between checked moments of an animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_step: Option<f64>,
    /// Set when the animation turns too fast to check every few degrees.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Parts pushed into each other by motion, deepest first.
    pub collisions: Vec<Collision>,
    /// How far each joint can move alone, when no animation was given.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub joint_ranges: Vec<RangeReport>,
    /// How closely things are held and put down, when an animation does that.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub grips: Vec<GripReport>,
    /// Parts that can move against each other and overlap with every joint at 0. Right
    /// for a pin drawn into its bearing, but else a mistake that motion does not show.
    pub overlaps_at_rest: Vec<Overlap>,
    /// Number of overlapping pairs that never move against each other, such as a handle
    /// sunk into its pot.
    pub joined: usize,
    /// Entities left out because their mesh encloses no volume.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Diagonal of the box around the scene at rest, in meters.
    #[serde(skip)]
    pub diagonal: f64,
    /// Motion and moment of the deepest collision, ready to render.
    #[serde(skip)]
    pub worst: Option<(Clip, f64)>,
}

/// Two parts that motion pushes into each other.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Collision {
    /// Names of the parts.
    pub parts: [String; 2],
    /// Largest new penetration, in meters. Overlap from the rest pose does not count.
    pub depth: f64,
    /// World position of the deepest point.
    pub at: [f64; 3],
    /// Moment of the deepest penetration in an animation, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time: Option<f64>,
    /// First and last colliding moments; there may be free moments in between.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_to: Option<[f64; 2]>,
    /// Joints that move the parts against each other, at the deepest moment.
    pub joints: Vec<JointValue>,
}

/// Position of a joint.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JointValue {
    /// Joint name.
    pub joint: String,
    /// Degrees or meters.
    pub value: f64,
}

/// Free travel of one joint while all others stay at 0, or follow if pins make them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RangeReport {
    /// Joint name.
    pub joint: String,
    /// Checked values, in degrees or meters: the limits, or a full turn.
    pub checked: [f64; 2],
    /// Part of the checked values around 0 without collision, and without pins coming
    /// apart.
    pub free: [f64; 2],
    /// Where parts that are apart with every joint at 0 first touch, each way.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub touches: Vec<Touch>,
    /// Joints that went along because of pins.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub along: Vec<String>,
}

/// Two parts that come into contact.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Touch {
    /// Value of the joint, in degrees or meters.
    pub value: f64,
    /// Names of the parts.
    pub parts: [String; 2],
    /// World position of the contact.
    pub at: [f64; 3],
}

/// Fit of one grip.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GripReport {
    /// What is held.
    pub part: String,
    /// What holds it.
    pub by: String,
    /// Start and end in seconds.
    pub from_to: [f64; 2],
    /// Distance to the holder, or to what it carries, when taken. Should be about 0.
    pub gap_when_taken: Option<f64>,
    /// Distance to the closest other part when let go. If not about 0, it is left
    /// floating. Absent if held to the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gap_when_left: Option<f64>,
}

/// Two parts that overlap.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Overlap {
    /// Names of the parts.
    pub parts: [String; 2],
    /// Largest penetration in meters.
    pub depth: f64,
    /// World position of the deepest point.
    pub at: [f64; 3],
}

/// A mesh in the world coordinates of the rest pose.
pub(crate) struct Body {
    pub(crate) entity: EntityId,
    pub(crate) name: String,
    rest: DMat4,
    pub(crate) field: MeshField,
    pub(crate) points: Cloud,
    /// Distance between neighboring points, about.
    pub(crate) spacing: f64,
}

/// Deepest new penetration of a pair at one moment.
#[derive(Clone, Copy, Default)]
struct Hit {
    depth: f64,
    /// World position.
    at: DVec3,
}

impl Project {
    /// Check for parts that motion pushes into each other.
    ///
    /// With a clip, the whole clip is checked. Without one, each joint is moved
    /// alone through its limits, or a full turn if it has none, taking along what pins
    /// connect; sliding joints without limits are left out unless pins stop them. Overlap that exists with every joint at 0 is
    /// taken as intended, so only what motion adds is reported.
    pub fn check_interference(
        &self,
        clip: Option<&Clip>,
        tolerance: Option<f64>,
    ) -> ProjectResult<InterferenceReport> {
        let rest_scene = self.rest_scene()?;
        let (bodies, skipped) = self.bodies(&rest_scene)?;
        let (min, max) = bodies
            .iter()
            .map(|body| body.field.bounds())
            .fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |a, b| {
                (a.0.min(b.0), a.1.max(b.1))
            });
        if bodies.is_empty() {
            return Err(ProjectError::Animation(
                "the scene has no solid parts to check".into(),
            ));
        }
        let diagonal = (max - min).length();
        let tolerance = tolerance.unwrap_or(diagonal * TOLERANCE);
        if !(tolerance > 0.0 && tolerance.is_finite()) {
            return Err(ProjectError::Animation(
                "`tolerance` must be greater than 0".into(),
            ));
        }
        let frames: Vec<Option<EntityId>> = bodies
            .iter()
            .map(|body| self.frame(body.entity, clip))
            .collect();
        let pairs: Vec<(usize, usize)> = (0..bodies.len())
            .flat_map(|a| (a + 1..bodies.len()).map(move |b| (a, b)))
            .collect();
        let (moving, still): (Vec<_>, Vec<_>) = pairs
            .into_iter()
            .partition(|&(a, b)| frames[a] != frames[b]);
        let solids = Solids {
            bodies: &bodies,
            frames: &frames,
            pairs: &moving,
            tolerance,
            middle: (min + max) * 0.5,
            reach: diagonal * 0.5,
        };

        let mut report = InterferenceReport {
            animation: clip.map(|clip| clip.name.clone()),
            tolerance,
            time_step: None,
            note: None,
            collisions: Vec::new(),
            joint_ranges: Vec::new(),
            grips: Vec::new(),
            overlaps_at_rest: overlaps(&bodies, &moving, tolerance),
            joined: overlaps(&bodies, &still, tolerance).len(),
            skipped,
            diagonal,
            worst: None,
        };
        let mut found: Vec<(Collision, Clip, f64)> = Vec::new();
        if let Some(clip) = clip {
            let (steps, turn) = steps(self.scene(), clip);
            if turn > TURN * 1.01 {
                report.note = Some(format!(
                    "Joints turn up to {:.0} degrees between checked moments, so brief contacts \
                     can be missed. Without an animation, joints are checked through a full turn.",
                    turn.to_degrees()
                ));
            }
            report.grips = self.grips(&bodies, clip)?;
            report.time_step = Some(clip.duration / steps as f64);
            let times: Vec<f64> = (0..=steps)
                .map(|i| clip.duration * (i as f64 / steps as f64))
                .collect();
            let scenes = times
                .iter()
                .map(|time| self.posed_scene(clip, *time))
                .collect::<ProjectResult<Vec<_>>>()?;
            for (pair, hits) in solids.collide(&scenes) {
                let colliding = |hit: &Hit| hit.depth > tolerance;
                let (Some(first), Some(last)) = (
                    hits.iter().position(colliding),
                    hits.iter().rposition(colliding),
                ) else {
                    continue;
                };
                let worst = deepest(&hits);
                let time = times[worst];
                let mut collision = self.describe(&bodies, pair, hits[worst], clip, time);
                collision.time = Some(time);
                collision.from_to = Some([times[first], times[last]]);
                found.push((collision, clip.clone(), time));
            }
        } else {
            let linkage = Linkage::new(self, &rest_scene)?;
            let gaps = solids.gaps();
            for (joint, range) in ranges(&rest_scene, &linkage, diagonal) {
                let sweep = linkage.sweep(&rest_scene, joint.0, range)?;
                let Sweep {
                    values,
                    scenes,
                    clip,
                    joints,
                } = sweep;
                let mut free = [
                    values.first().copied().unwrap_or(0.0).max(range[0]),
                    values.last().copied().unwrap_or(0.0).min(range[1]),
                ];
                let unit = unit(joint.1);
                let hits = solids.collide(&scenes);
                let travel = Travel {
                    joint: joint.0,
                    rest: &rest_scene,
                    values: &values,
                    scenes: &scenes,
                    hits: &hits,
                    gaps: &gaps,
                };
                let mut touches = Vec::new();
                // Pairs of which it is known exactly where they stop the joint.
                let mut known: [Vec<(usize, usize)>; 2] = Default::default();
                for (side, way) in [-1.0, 1.0].into_iter().enumerate() {
                    let Contacts { first, pairs } = solids.first_touch(&linkage, &travel, way)?;
                    known[side] = pairs;
                    if let Some((value, (a, b), at)) = first {
                        free[side] = value;
                        touches.push(Touch {
                            value: value / unit,
                            parts: [bodies[a].name.clone(), bodies[b].name.clone()],
                            at: at.to_array(),
                        });
                    }
                }
                for (pair, hits) in hits {
                    for (value, hit) in values.iter().zip(&hits) {
                        if hit.depth > tolerance {
                            let index = usize::from(*value > 0.0);
                            if known[index].contains(&pair) {
                                continue;
                            }
                            free[index] = if index == 1 {
                                free[1].min(previous(&values, *value))
                            } else {
                                free[0].max(next(&values, *value))
                            };
                        }
                    }
                    let worst = deepest(&hits);
                    if hits[worst].depth > tolerance {
                        let time = clip.duration * worst as f64 / (values.len() - 1).max(1) as f64;
                        let collision = self.describe(&bodies, pair, hits[worst], &clip, time);
                        found.push((collision, clip.clone(), time));
                    }
                }
                report.joint_ranges.push(RangeReport {
                    joint: joint.1.joint_name.clone(),
                    checked: range.map(|v| v / unit),
                    // Steps need not hit 0, which is always free.
                    free: [
                        free[0].min(0.0).max(range[0]) / unit,
                        free[1].max(0.0).min(range[1]) / unit,
                    ],
                    touches,
                    along: joints
                        .iter()
                        .map(|id| rest_scene.get(*id).and_then(|e| e.robot_joint.as_ref()))
                        .filter_map(|joint| Some(joint?.joint_name.clone()))
                        .collect(),
                });
            }
        }
        found.sort_by(|a, b| b.0.depth.total_cmp(&a.0.depth));
        report.worst = found.first().map(|(_, clip, time)| (clip.clone(), *time));
        report.collisions = found.into_iter().map(|(collision, ..)| collision).collect();
        Ok(report)
    }

    /// What an entity goes along with: itself or the closest carrier that can move, or
    /// nothing if it stands still.
    pub(crate) fn frame(&self, entity: EntityId, clip: Option<&Clip>) -> Option<EntityId> {
        let mut next = Some(entity);
        while let Some(id) = next {
            if self.moves(id, clip) {
                break;
            }
            next = self.scene().get(id).and_then(|entity| entity.parent);
        }
        next
    }

    /// Whether an entity can move against what it is attached to.
    pub(crate) fn moves(&self, entity: EntityId, clip: Option<&Clip>) -> bool {
        moving_joint(self.scene(), entity).is_some()
            || clip.is_some_and(|clip| {
                clip.holds.iter().any(|hold| hold.target == entity)
                    || clip.paths.iter().any(|path| path.entity == entity)
            })
    }

    /// The scene with every joint at 0, the pose recipes are modeled in.
    pub(crate) fn rest_scene(&self) -> ProjectResult<SceneDoc> {
        let mut scene = self.scene().clone();
        let joints: Vec<_> = scene
            .entities()
            .filter_map(|entity| Some((entity.id, moving_joint(self.scene(), entity.id)?.clone())))
            .collect();
        for (id, mut joint) in joints {
            joint.position = 0.0;
            scene.set_transform(id, joint.motion_transform())?;
        }
        Ok(scene)
    }

    pub(crate) fn bodies(&self, rest: &SceneDoc) -> ProjectResult<(Vec<Body>, Vec<String>)> {
        let mut meshes = Vec::new();
        for entity in rest.entities() {
            let Some(mesh_ref) = &entity.mesh_ref else {
                continue;
            };
            let world = world_matrix(rest, entity.id);
            let mut mesh = MeshAssetData::default();
            append(&mut mesh, &self.mesh_asset(mesh_ref.asset_id)?, world);
            let name = entity
                .name
                .as_ref()
                .map_or_else(|| entity.id.to_string(), |name| name.value.clone());
            meshes.push((entity.id, name, world, mesh));
        }
        // Names should tell parts apart, so add ids where they do not.
        let names: Vec<String> = meshes.iter().map(|m| m.1.clone()).collect();
        for (id, name, ..) in &mut meshes {
            if names.iter().filter(|other| *other == name).count() > 1 {
                *name = format!("{name} ({id})");
            }
        }
        let built = parallel_map(&meshes, |(entity, name, world, mesh)| {
            let field = MeshField::new(mesh).ok().filter(|field| {
                let size = field.report().size;
                field.report().volume.abs() > 1e-9 * size.iter().product::<f64>().max(1e-12)
            });
            field
                .map(|field| Body {
                    entity: *entity,
                    name: name.clone(),
                    rest: world.as_dmat4(),
                    points: Cloud::new(field.surface_points(POINTS)),
                    spacing: (field.report().area / POINTS as f64).sqrt(),
                    field,
                })
                .ok_or_else(|| name.clone())
        });
        let (mut bodies, mut skipped) = (Vec::new(), Vec::new());
        for result in built {
            match result {
                Ok(body) => bodies.push(body),
                Err(name) => skipped.push(name),
            }
        }
        Ok((bodies, skipped))
    }

    fn grips(&self, bodies: &[Body], clip: &Clip) -> ProjectResult<Vec<GripReport>> {
        // Whatever sits on or is held by something goes along with it.
        let carries = |carrier: EntityId, body: &Body, time: f64| {
            let mut next = Some(body.entity);
            while let Some(id) = next {
                if id == carrier {
                    return true;
                }
                let holding = clip
                    .holds
                    .iter()
                    .find(|hold| hold.target == id && (hold.from..=hold.to).contains(&time));
                next = match holding {
                    Some(hold) => Some(hold.by),
                    None => self.scene().get(id).and_then(|entity| entity.parent),
                };
            }
            false
        };
        let mut holds: Vec<_> = clip.holds.iter().collect();
        holds.sort_by(|a, b| a.from.total_cmp(&b.from));
        let mut grips = Vec::new();
        for hold in holds {
            let gap = |time: f64, near: &dyn Fn(&Body) -> bool| -> ProjectResult<Option<f64>> {
                let motion = motions(bodies, &self.posed_scene(clip, time)?);
                let mut closest: Option<f64> = None;
                for (a, held) in bodies.iter().enumerate() {
                    for (b, other) in bodies.iter().enumerate() {
                        if carries(hold.target, held, time)
                            && !carries(hold.target, other, time)
                            && near(other)
                        {
                            let gap = distance(held, other, motion[a], motion[b]);
                            closest = Some(closest.map_or(gap, |closest| closest.min(gap)));
                        }
                    }
                }
                Ok(closest)
            };
            let left = hold.to < clip.duration - 1e-6;
            grips.push(GripReport {
                part: self.label(hold.target),
                by: self.label(hold.by),
                from_to: [hold.from, hold.to],
                gap_when_taken: gap(hold.from, &|body| carries(hold.by, body, hold.from))?,
                gap_when_left: if left {
                    gap(hold.to, &|body| !carries(hold.by, body, hold.to))?
                } else {
                    None
                },
            });
        }
        Ok(grips)
    }

    fn describe(
        &self,
        bodies: &[Body],
        (a, b): (usize, usize),
        hit: Hit,
        clip: &Clip,
        time: f64,
    ) -> Collision {
        let carried = |body: &Body, target: EntityId| {
            let mut next = Some(body.entity);
            while let Some(entity) = next.and_then(|id| self.scene().get(id)) {
                if entity.id == target {
                    return true;
                }
                let holding = clip
                    .holds
                    .iter()
                    .find(|hold| hold.target == entity.id && (hold.from..=hold.to).contains(&time));
                next = holding.map_or(entity.parent, |hold| Some(hold.by));
            }
            false
        };
        let joints = clip
            .tracks
            .iter()
            // A joint that carries both parts does not move them apart.
            .filter(|track| carried(&bodies[a], track.target) != carried(&bodies[b], track.target))
            .filter_map(|track| {
                let joint = moving_joint(self.scene(), track.target)?;
                Some(JointValue {
                    joint: joint.joint_name.clone(),
                    value: track.sample(time, clip.duration) / unit(joint),
                })
            })
            .collect();
        Collision {
            parts: [bodies[a].name.clone(), bodies[b].name.clone()],
            depth: hit.depth,
            at: hit.at.to_array(),
            time: None,
            from_to: None,
            joints,
        }
    }
}

/// Motion of each body since the rest pose.
pub(crate) fn motions(bodies: &[Body], scene: &SceneDoc) -> Vec<DMat4> {
    let motion = |body: &Body| {
        let world: Mat4 = world_matrix(scene, body.entity);
        world.as_dmat4() * body.rest.inverse()
    };
    bodies.iter().map(motion).collect()
}

/// Looks for the point that is deepest inside, or closest to a solid.
struct Deepest {
    depth: f64,
    spot: DVec3,
}

impl Search for Deepest {
    fn wants(&self, _: f64, most: f64) -> bool {
        most > self.depth
    }

    fn reach(&self) -> f64 {
        -self.depth
    }

    fn visit(&mut self, _: DVec3, spot: DVec3, depth: f64) {
        if depth > self.depth {
            (self.depth, self.spot) = (depth, spot);
        }
    }
}

/// Gap between two bodies, 0 if they touch or overlap.
fn distance(a: &Body, b: &Body, move_a: DMat4, move_b: DMat4) -> f64 {
    let a_in_b = move_b.inverse() * move_a;
    let mut deepest = Deepest {
        depth: f64::NEG_INFINITY,
        spot: DVec3::ZERO,
    };
    a.points.search(&b.field, a_in_b, &mut deepest);
    b.points.search(&a.field, a_in_b.inverse(), &mut deepest);
    (-deepest.depth).max(0.0)
}

/// Bodies to be checked against each other in many poses.
struct Solids<'a> {
    bodies: &'a [Body],
    /// What each body goes along with.
    frames: &'a [Option<EntityId>],
    pairs: &'a [(usize, usize)],
    tolerance: f64,
    /// Middle of the scene at rest, and how far it reaches from there.
    middle: DVec3,
    reach: f64,
}

impl Solids<'_> {
    /// Hits of every pair at every pose. Pairs that never collide are left out.
    fn collide(&self, scenes: &[SceneDoc]) -> Vec<((usize, usize), Vec<Hit>)> {
        let motions: Vec<Vec<DMat4>> = parallel_map(scenes, |scene| motions(self.bodies, scene));
        // Bodies that go along with the same thing share their motion.
        let mut kinds: Vec<[Option<EntityId>; 2]> = Vec::new();
        let mut examples: Vec<(usize, usize)> = Vec::new();
        let kind_of: Vec<usize> = self
            .pairs
            .iter()
            .map(|&(a, b)| {
                let frames = [self.frames[a], self.frames[b]];
                let known = kinds.iter().position(|other| *other == frames);
                known.unwrap_or_else(|| {
                    kinds.push(frames);
                    examples.push((a, b));
                    kinds.len() - 1
                })
            })
            .collect();
        let first: Vec<Vec<usize>> = parallel_map(&examples, |(a, b)| {
            let relative: Vec<DMat4> = motions
                .iter()
                .map(|motion| motion[*b].inverse() * motion[*a])
                .collect();
            repeats(&relative, self.middle, self.reach, self.tolerance * 0.01)
        });
        // Some pairs cost far more than others, so every pose of a pair is work of its own.
        let work: Vec<(usize, usize)> = (0..scenes.len())
            .flat_map(|step| (0..self.pairs.len()).map(move |pair| (step, pair)))
            .filter(|&(step, pair)| first[kind_of[pair]][step] == step)
            .collect();
        let found = parallel_map(&work, |&(step, pair)| {
            let (a, b) = self.pairs[pair];
            let motion = &motions[step];
            let bodies = [&self.bodies[a], &self.bodies[b]];
            hit(bodies[0], bodies[1], motion[a], motion[b], self.tolerance)
        });
        let mut hits = vec![vec![Hit::default(); scenes.len()]; self.pairs.len()];
        for ((step, pair), hit) in work.into_iter().zip(found) {
            hits[pair][step] = hit;
        }
        for (hits, kind) in hits.iter_mut().zip(kind_of) {
            for (step, first) in first[kind].iter().enumerate() {
                hits[step] = hits[*first];
            }
        }
        self.pairs
            .iter()
            .copied()
            .zip(hits)
            .filter(|(_, hits): &(_, Vec<Hit>)| hits.iter().any(|hit| hit.depth > self.tolerance))
            .collect()
    }
}

/// One joint on its way through its range.
struct Travel<'a> {
    joint: EntityId,
    rest: &'a SceneDoc,
    values: &'a [f64],
    scenes: &'a [SceneDoc],
    /// From `Solids::collide`.
    hits: &'a [((usize, usize), Vec<Hit>)],
    /// From `Solids::gaps`.
    gaps: &'a [f64],
}

/// What a joint makes touch on its way to one end.
#[derive(Default)]
struct Contacts {
    first: Option<FirstTouch>,
    /// All pairs that touch sooner or later.
    pairs: Vec<(usize, usize)>,
}

/// Value of a joint, the bodies that touch there, and the place.
type FirstTouch = (f64, (usize, usize), DVec3);

impl Solids<'_> {
    /// Gaps of all pairs with every joint at 0, below 0 where they overlap.
    fn gaps(&self) -> Vec<f64> {
        parallel_map(self.pairs, |&(a, b)| {
            contact([&self.bodies[a], &self.bodies[b]], [DMat4::IDENTITY; 2]).0
        })
    }

    /// Where one joint, going from 0 toward the end of `values` on the side of `way`, first
    /// makes bodies touch that were apart. Only counts bodies that were more than the
    /// tolerance apart, or get that far into each other: others just run close by.
    fn first_touch(
        &self,
        linkage: &Linkage,
        travel: &Travel<'_>,
        way: f64,
    ) -> ProjectResult<Contacts> {
        let Travel {
            joint,
            rest,
            values,
            scenes,
            hits,
            gaps,
        } = *travel;
        let mut steps: Vec<usize> = (0..values.len())
            .filter(|i| values[*i] * way > 0.0)
            .collect();
        steps.sort_by(|a, b| values[*a].abs().total_cmp(&values[*b].abs()));
        let motions: Vec<Vec<DMat4>> = steps
            .iter()
            .map(|step| motions(self.bodies, &scenes[*step]))
            .collect();
        // Step at which points of one body are first found in the other.
        let pairs: Vec<(usize, (usize, usize))> = self.pairs.iter().copied().enumerate().collect();
        let entered = parallel_map(&pairs, |&(i, (a, b))| {
            let collides = || {
                let hits = hits.iter().find(|(pair, _)| *pair == (a, b));
                hits.is_some_and(|(_, hits)| {
                    steps.iter().any(|step| hits[*step].depth > self.tolerance)
                })
            };
            if gaps[i] <= self.reach * 1e-6 || gaps[i] <= self.tolerance && !collides() {
                return None;
            }
            motions.iter().position(|moves| {
                let relative = moves[b].inverse() * moves[a];
                !relative.abs_diff_eq(DMat4::IDENTITY, 1e-9)
                    && overlap([&self.bodies[a], &self.bodies[b]], [moves[a], moves[b]]) > 0.0
            })
        });
        let first = entered.iter().flatten().min().copied();
        let Some(first) = first else {
            return Ok(Contacts::default());
        };
        let mut best: Option<FirstTouch> = None;
        for ((&(a, b), step), gap) in self.pairs.iter().zip(&entered).zip(gaps) {
            if step.is_none_or(|step| step > first + 1) {
                continue;
            }
            let bodies = [&self.bodies[a], &self.bodies[b]];
            let near = |value: f64| -> ProjectResult<(f64, DVec3)> {
                let scene = linkage.pose(rest, joint, value)?;
                let moves = [a, b].map(|i| {
                    crate::interference::motions(std::slice::from_ref(&self.bodies[i]), &scene)[0]
                });
                Ok(contact(bodies, moves))
            };
            let enough = self.reach * 1e-6;
            // Between a value where they are apart and one where they are not.
            let mut step = step.unwrap_or(0);
            let mut high = values[steps[step]];
            let (mut low, mut gap) = (0.0, *gap);
            while step > 0 {
                step -= 1;
                let value = values[steps[step]];
                let apart = near(value)?.0;
                if apart > enough {
                    (low, gap) = (value, apart);
                    break;
                }
                // They had touched already, where no point was looked at.
                high = value;
            }
            let mut depth = near(high)?.0.min(0.0);
            for round in 0..40 {
                if gap <= enough || (high - low).abs() < high.abs() * 1e-7 {
                    break;
                }
                let guess = if round % 3 == 2 || depth >= 0.0 {
                    0.5
                } else {
                    (gap / (gap - depth)).clamp(0.02, 0.98)
                };
                let value = low + (high - low) * guess;
                let now = near(value)?.0;
                if now > 0.0 {
                    (low, gap) = (value, now);
                } else {
                    (high, depth) = (value, now);
                }
            }
            if best.is_none_or(|(value, ..)| low.abs() < value.abs()) {
                best = Some((low, (a, b), near(low)?.1));
            }
        }
        let found = self.pairs.iter().zip(&entered);
        let found = found.filter_map(|(pair, step)| step.map(|_| *pair));
        Ok(Contacts {
            first: best,
            pairs: found.collect(),
        })
    }
}

/// How deep points of two bodies are in each other, 0 if they are not.
fn overlap([a, b]: [&Body; 2], [move_a, move_b]: [DMat4; 2]) -> f64 {
    let mut deepest = Deepest {
        depth: 0.0,
        spot: DVec3::ZERO,
    };
    let a_in_b = move_b.inverse() * move_a;
    let b_in_a = a_in_b.inverse();
    if may_meet(a, b, a_in_b) && may_meet(b, a, b_in_a) {
        a.points.search(&b.field, a_in_b, &mut deepest);
        b.points.search(&a.field, b_in_a, &mut deepest);
    }
    deepest.depth
}

/// For each motion, the first one that takes everything within `reach` of `middle` to the
/// same places, up to `slack`.
pub(crate) fn repeats(motions: &[DMat4], middle: DVec3, reach: f64, slack: f64) -> Vec<usize> {
    let corners = [DVec3::ZERO, DVec3::X, DVec3::Y, DVec3::Z].map(|v| middle + v * reach);
    let places: Vec<[DVec3; 4]> = motions
        .iter()
        .map(|motion| corners.map(|corner| motion.transform_point3(corner)))
        .collect();
    let mut first: Vec<usize> = Vec::with_capacity(places.len());
    for (i, place) in places.iter().enumerate() {
        let same = |other: &[DVec3; 4]| {
            let apart = place.iter().zip(other).map(|(p, q)| p.distance(*q));
            // The motion of any other point is a mixture of these.
            apart.sum::<f64>() <= slack
        };
        let known = (0..i).find(|&j| first[j] == j && same(&places[j]));
        first.push(known.unwrap_or(i));
    }
    first
}

fn hit(a: &Body, b: &Body, move_a: DMat4, move_b: DMat4, tolerance: f64) -> Hit {
    let a_in_b = move_b.inverse() * move_a;
    if a_in_b.abs_diff_eq(DMat4::IDENTITY, 1e-5) {
        return Hit::default();
    }
    let mut enter = Enter {
        bodies: [a, b],
        world: move_b,
        tolerance,
        new: [Hit::default(); 2],
    };
    if may_meet(a, b, a_in_b) {
        a.points.search(&b.field, a_in_b, &mut enter);
    }
    enter.bodies = [b, a];
    enter.world = move_a;
    enter.new.swap(0, 1);
    let b_in_a = a_in_b.inverse();
    if may_meet(b, a, b_in_a) {
        b.points.search(&a.field, b_in_a, &mut enter);
    }
    // A pin turning in its hole gets nowhere new, though the part around it does as
    // seen from the pin. So parts only collide if both get somewhere new.
    let [one, other] = enter.new;
    if one.depth < other.depth {
        one
    } else {
        other
    }
}

/// Looks for the deepest points of a mover inside another body, in places new to each.
struct Enter<'a> {
    /// The mover, and the body it may enter.
    bodies: [&'a Body; 2],
    /// Motion of the body it may enter.
    world: DMat4,
    tolerance: f64,
    /// Deepest points in places new to each of `bodies`, as seen from the other.
    new: [Hit; 2],
}

impl Search for Enter<'_> {
    fn wants(&self, _: f64, most: f64) -> bool {
        most > self.tolerance.max(self.new[0].depth.min(self.new[1].depth))
    }

    fn reach(&self) -> f64 {
        0.0
    }

    fn visit(&mut self, point: DVec3, spot: DVec3, depth: f64) {
        if !self.wants(depth, depth) {
            return;
        }
        let at = self.world.transform_point3(spot);
        for (new, (body, place)) in self
            .new
            .iter_mut()
            .zip(self.bodies.into_iter().zip([spot, point]))
        {
            if depth > new.depth && !body.field.contains(place) {
                let depth = depth.min(body.field.unsigned(place));
                if depth > new.depth {
                    *new = Hit { depth, at };
                }
            }
        }
    }
}

/// Whether the box around `mover`, moved relative to `other`, meets the box around that.
fn may_meet(mover: &Body, other: &Body, relative: DMat4) -> bool {
    let (low, high) = other.field.bounds();
    let (from, to) = mover.field.bounds();
    let corners = (0..8).map(|i| {
        let pick = |bit: usize, axis: usize| if i & bit == 0 { from[axis] } else { to[axis] };
        relative.transform_point3(DVec3::new(pick(1, 0), pick(2, 1), pick(4, 2)))
    });
    let (near, far) = corners.fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), p| {
        (lo.min(p), hi.max(p))
    });
    !(near.cmpgt(high).any() || far.cmplt(low).any())
}

fn overlaps(bodies: &[Body], pairs: &[(usize, usize)], tolerance: f64) -> Vec<Overlap> {
    let found = parallel_map(pairs, |&(a, b)| {
        let mut deepest = Deepest {
            depth: tolerance,
            spot: DVec3::ZERO,
        };
        for (a, b) in [(&bodies[a], &bodies[b]), (&bodies[b], &bodies[a])] {
            a.points.search(&b.field, DMat4::IDENTITY, &mut deepest);
        }
        deepest
    });
    let mut overlaps: Vec<_> = pairs
        .iter()
        .zip(found)
        .filter(|(_, found)| found.depth > tolerance)
        .map(|((a, b), found)| Overlap {
            parts: [bodies[*a].name.clone(), bodies[*b].name.clone()],
            depth: found.depth,
            at: found.spot.to_array(),
        })
        .collect();
    overlaps.sort_by(|a, b| b.depth.total_cmp(&a.depth));
    overlaps
}

fn deepest(hits: &[Hit]) -> usize {
    // The first of equally deep ones.
    (0..hits.len())
        .rev()
        .max_by(|a, b| hits[*a].depth.total_cmp(&hits[*b].depth))
        .unwrap_or(0)
}

/// Steps to check a clip in, and the largest turn between two of them.
pub(crate) fn steps(scene: &SceneDoc, clip: &Clip) -> (usize, f64) {
    let frames = (clip.duration * 30.0).ceil().max(24.0);
    let fine = clip.duration / (frames * 4.0);
    let fastest = clip
        .tracks
        .iter()
        .filter(|track| {
            moving_joint(scene, track.target)
                .is_some_and(|joint| joint.joint_type != RobotJointType::Prismatic)
        })
        .flat_map(|track| {
            (0..(frames * 4.0) as usize).map(move |i| {
                let value = |i: usize| track.sample(fine * i as f64, clip.duration);
                (value(i + 1) - value(i)).abs()
            })
        })
        .fold(0.0, f64::max);
    let turning = clip.paths.iter().flat_map(|path| {
        let turned = move |i: usize| {
            let mut transform = Transform::IDENTITY;
            path.apply(fine * i as f64, &mut transform);
            transform.rotation
        };
        (0..(frames * 4.0) as usize)
            .map(move |i| f64::from(turned(i).angle_between(turned(i + 1)).abs()))
    });
    let fastest = turning.fold(fastest, f64::max);
    let total = clip.duration / fine * fastest;
    let steps = frames.max((total / TURN).ceil());
    let steps = ((steps / REPEATS).ceil() * REPEATS).min(MAX_STEPS as f64);
    (steps as usize, total / steps)
}

type NamedJoint<'a> = (EntityId, &'a RobotJoint);

/// The skeleton of a scene, with pins and gears that make joints move together.
struct Linkage {
    entities: Vec<EntityId>,
    links: Vec<c3d_animation::Link>,
    pins: Vec<Pin>,
    gearings: Vec<Gearing>,
}

/// Poses while one joint moves through its range.
struct Sweep {
    /// Values of that joint, increasing. Fewer than wanted if the linkage locks.
    values: Vec<f64>,
    scenes: Vec<SceneDoc>,
    /// The same as an animation, for pictures.
    clip: Clip,
    /// Other joints that move.
    joints: Vec<EntityId>,
}

impl Linkage {
    fn new(project: &Project, rest: &SceneDoc) -> ProjectResult<Self> {
        let entities: Vec<EntityId> = rest.entities().map(|entity| entity.id).collect();
        let index_of = |id: EntityId| entities.iter().position(|other| *other == id);
        let pins = project
            .pins(rest)?
            .into_iter()
            .filter_map(|([a, b], at, slide)| {
                let links = [index_of(a)?, index_of(b)?];
                Some(Pin { links, at, slide })
            })
            .collect();
        let gearings = project
            .gearings(rest)?
            .into_iter()
            .filter_map(|([a, b], terms)| {
                let terms = terms.into_iter().map(|(id, f)| Some((index_of(id)?, f)));
                Some(Gearing {
                    links: [index_of(a)?, index_of(b)?],
                    terms: terms.collect::<Option<_>>()?,
                })
            })
            .collect();
        let mut links = project.links(rest);
        for joint in links.iter_mut().filter_map(|link| link.joint.as_mut()) {
            joint.position = 0.0;
        }
        Ok(Self {
            links,
            pins,
            gearings,
            entities,
        })
    }

    /// Values of all moving joints while one goes from 0 to `end`.
    fn drive(&self, entity: EntityId, end: f64, steps: usize) -> Vec<Vec<(usize, f64)>> {
        let link = self.entities.iter().position(|other| *other == entity);
        let values: Vec<f64> = (0..=steps)
            .map(|i| end * i as f64 / steps.max(1) as f64)
            .collect();
        link.map_or_else(Vec::new, |link| {
            drive(&self.links, &self.pins, &self.gearings, link, &values)
        })
    }

    /// The scene with one joint at a value, and others where that takes them.
    fn pose(&self, rest: &SceneDoc, entity: EntityId, value: f64) -> ProjectResult<SceneDoc> {
        let simple = self.pins.is_empty() && self.gearings.is_empty();
        let poses = self.drive(entity, value, if simple { 1 } else { RANGE_STEPS / 2 });
        self.posed(rest, poses.last().map_or(&[], Vec::as_slice))
    }

    fn posed(&self, rest: &SceneDoc, joints: &[(usize, f64)]) -> ProjectResult<SceneDoc> {
        let mut scene = rest.clone();
        for (link, value) in joints {
            let id = self.entities[*link];
            if let Some(mut joint) = moving_joint(&scene, id).cloned() {
                joint.position = *value;
                scene.set_transform(id, joint.motion_transform())?;
            }
        }
        Ok(scene)
    }

    /// How far a joint without limits can slide each way before the linkage locks.
    fn stroke(&self, entity: EntityId, far: f64) -> Option<[f64; 2]> {
        let reach = |sign: f64| {
            // Find about where it locks, then more closely.
            let mut end = sign * far;
            for _ in 0..3 {
                let poses = self.drive(entity, end, RANGE_STEPS);
                if poses.first()?.len() < 2 || poses.len() > RANGE_STEPS {
                    return None;
                }
                end *= poses.len() as f64 / RANGE_STEPS as f64;
            }
            Some(end)
        };
        Some([reach(-1.0)?, reach(1.0)?])
    }

    fn sweep(&self, rest: &SceneDoc, entity: EntityId, range: [f64; 2]) -> ProjectResult<Sweep> {
        let width = range[1] - range[0];
        // Outward from 0, where the linkage is known to fit together.
        let side = |end: f64| {
            let steps = (RANGE_STEPS as f64 * end.abs() / width).ceil() as usize;
            self.drive(entity, end, steps)
        };
        let (mut poses, up) = (side(range[0]), side(range[1]));
        poses.reverse();
        poses.extend(up.into_iter().skip(1));
        let mut scenes = Vec::new();
        for joints in &poses {
            scenes.push(self.posed(rest, joints)?);
        }
        let duration = poses.len().max(2) as f64 - 1.0;
        let count = poses.first().map_or(0, Vec::len);
        let tracks = (0..count).map(|k| Track {
            target: self.entities[poses[0][k].0],
            interpolation: Interpolation::Linear,
            keys: poses
                .iter()
                .enumerate()
                .map(|(i, joints)| [i as f64, joints[k].1])
                .collect(),
        });
        let tracks: Vec<Track> = tracks.collect();
        Ok(Sweep {
            values: poses.iter().map(|joints| joints[0].1).collect(),
            scenes,
            joints: tracks
                .iter()
                .skip(1)
                .filter(|track| track.keys.iter().any(|key| key[1] != 0.0))
                .map(|track| track.target)
                .collect(),
            clip: Clip {
                name: "range".into(),
                duration,
                tracks,
                holds: Vec::new(),
                paths: Vec::new(),
            },
        })
    }
}

/// Joints with the values to move them through, in radians or meters.
fn ranges<'a>(scene: &'a SceneDoc, linkage: &Linkage, far: f64) -> Vec<(NamedJoint<'a>, [f64; 2])> {
    scene
        .entities()
        .filter_map(|entity| {
            let joint = moving_joint(scene, entity.id)?;
            let range = match (joint.limits, joint.joint_type) {
                (Some(limits), _) => [limits.lower, limits.upper],
                (None, RobotJointType::Prismatic) => linkage.stroke(entity.id, far)?,
                (None, _) => [-std::f64::consts::PI, std::f64::consts::PI],
            };
            (range[0] < range[1]).then_some(((entity.id, joint), range))
        })
        .collect()
}

fn previous(values: &[f64], value: f64) -> f64 {
    let index = values.partition_point(|v| *v < value);
    values[index.saturating_sub(1)]
}

fn next(values: &[f64], value: f64) -> f64 {
    let index = values.partition_point(|v| *v <= value);
    values[index.min(values.len() - 1)]
}

/// Radians or meters per reported unit.
fn unit(joint: &RobotJoint) -> f64 {
    match joint.joint_type {
        RobotJointType::Revolute | RobotJointType::Continuous => 1f64.to_radians(),
        RobotJointType::Fixed | RobotJointType::Prismatic => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::UlidGenerator;
    use c3d_solid::Recipe;
    use serde_json::{json, Value};

    fn check(parts: Value, keys: Option<Value>) -> InterferenceReport {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path(), "t").expect("project");
        let animations = keys.map_or(json!([]), |keys| {
            json!([{ "name": "go", "duration": 1,
                "tracks": [{ "part": "arm", "keys": keys, "ease": "linear" }] }])
        });
        let recipe = Recipe::from_value(json!({
            "name": "m", "resolution": 96, "parts": parts, "animations": animations
        }))
        .expect("recipe");
        project
            .build_model(&mut UlidGenerator::new(), &recipe)
            .expect("build");
        let clip = project.animations().expect("clips").pop();
        project
            .check_interference(clip.as_ref(), Some(0.01))
            .expect("check")
    }

    /// An arm of length 2 on a round hub sunk into a base, with a wall at 90 degrees.
    fn machine(wall: bool) -> Value {
        let mut parts = json!([
            { "name": "base", "shape": { "op": "box", "size": [0.6, 0.6, 0.4], "at": [0, 0, -0.2] } },
            { "name": "arm", "parent": "base",
              "joint": { "type": "revolute", "axis": "z", "limits": [-120, 120] },
              "shape": { "op": "union", "children": [
                { "op": "cylinder", "radius": 0.2, "height": 0.4, "rotate": [90, 0, 0] },
                { "op": "box", "size": [2, 0.2, 0.1], "at": [1, 0, 0.15] } ] } }
        ]);
        if wall {
            let wall = json!({ "name": "wall", "parent": "base",
                "shape": { "op": "box", "size": [2, 0.4, 0.4], "at": [0, 1.5, 0.1] } });
            parts.as_array_mut().expect("parts").push(wall);
        }
        parts
    }

    #[test]
    fn bearings_are_not_collisions() {
        let report = check(machine(false), Some(json!([[0, 0], [1, 120]])));
        assert_eq!(report.collisions, []);
        // The hub does sit in the base, which is reported apart.
        assert_eq!(report.overlaps_at_rest.len(), 1);
        assert!((report.overlaps_at_rest[0].depth - 0.2).abs() < 0.02);
    }

    #[test]
    fn repeated_poses_are_found_and_attached_parts_told_apart() {
        let turn = |degrees: f64| DMat4::from_rotation_y(degrees.to_radians());
        let motions: Vec<DMat4> = (0..=8).map(|i| turn(f64::from(i) * 90.0)).collect();
        let first = repeats(&motions, DVec3::X, 2.0, 1e-6);
        assert_eq!(first, [0, 1, 2, 3, 0, 1, 2, 3, 0]);
        let near = [turn(0.0), turn(0.001)];
        assert_eq!(repeats(&near, DVec3::X, 2.0, 1e-6), [0, 1]);

        let mut parts = machine(false);
        parts
            .as_array_mut()
            .expect("parts")
            .push(json!({ "name": "knob", "parent": "arm",
            "shape": { "op": "sphere", "radius": 0.1, "at": [2, 0, 0.2] } }));
        // Three turns, so that most poses are there three times.
        parts[1]["joint"]
            .as_object_mut()
            .expect("joint")
            .remove("limits");
        let report = check(parts.clone(), Some(json!([[0, 0], [1, 1080]])));
        assert_eq!(report.collisions, []);
        // The knob is attached to the arm; the arm's hub turns in the base.
        assert_eq!((report.overlaps_at_rest.len(), report.joined), (1, 1));
        assert_eq!(report.overlaps_at_rest[0].parts, ["base", "arm"]);
        parts
            .as_array_mut()
            .expect("parts")
            .push(json!({ "name": "wall",
            "shape": { "op": "box", "size": [2, 0.4, 0.4], "at": [0, 1.5, 0.1] } }));
        let report = check(parts, Some(json!([[0, 0], [1, 1080]])));
        // Hit in every turn, and first in the first one.
        let collision = &report.collisions[0];
        let [from, to] = collision.from_to.expect("times");
        assert!(from < 0.09 && to > 0.75, "{collision:?}");
        assert!(collision.time.expect("time") < 0.34, "{collision:?}");
    }

    #[test]
    fn half_sunk_hubs_may_turn_but_square_ones_may_not() {
        let mut parts = machine(false);
        // The hub now straddles an edge of the base.
        parts[0]["shape"]["at"] = json!([-0.3, 0, -0.2]);
        let keys = json!([[0, 0], [1, 120]]);
        assert_eq!(check(parts.clone(), Some(keys.clone())).collisions, []);
        parts[1]["shape"]["children"][0] = json!({ "op": "box", "size": [0.4, 0.4, 0.4] });
        assert_eq!(check(parts, Some(keys)).collisions.len(), 1);
    }

    #[test]
    fn small_parts_inside_big_ones_collide() {
        let parts = json!([
            { "name": "block", "shape": { "op": "box", "size": [1, 1, 1], "at": [2, 0, 0] } },
            { "name": "arm", "joint": { "type": "prismatic", "axis": "x" },
              "shape": { "op": "sphere", "radius": 0.1 } }
        ]);
        let report = check(parts, Some(json!([[0, 0], [1, 2]])));
        assert!(
            (report.collisions[0].depth - 0.5).abs() < 0.03,
            "{report:?}"
        );
    }

    #[test]
    fn collisions_name_time_place_and_joint() {
        let report = check(machine(true), Some(json!([[0, 0], [1, 90]])));
        assert_eq!(report.collisions.len(), 1, "{report:?}");
        let collision = &report.collisions[0];
        assert_eq!(collision.parts, ["arm", "wall"]);
        // At 90 degrees the bar, 0.2 x 0.1 across, is fully inside the wall.
        assert!((collision.depth - 0.2).abs() < 0.03, "{collision:?}");
        let [from, to] = collision.from_to.expect("times");
        // The bar's upper side meets the wall's corner at (1, 1.3).
        let expected = 1.3f64.atan2(1.0) - (0.1 / 1.3f64.hypot(1.0)).asin();
        let expected = expected.to_degrees() / 90.0;
        assert!(
            (0.0..0.05).contains(&(from - expected)),
            "{from} {expected}"
        );
        assert_eq!(to, 1.0);
        assert_eq!(collision.joints[0].joint, "m/arm");
        assert!((collision.at[1] - 1.5).abs() < 0.21);
        assert!(report.worst.is_some());
    }

    #[test]
    fn ranges_stop_at_the_obstacle() {
        let report = check(machine(true), None);
        let range = &report.joint_ranges[0];
        assert_eq!(range.checked.map(f64::round), [-120.0, 120.0]);
        assert_eq!(range.free[0].round(), -120.0);
        // The side of the arm comes to the corner of the wall at (1, 1.3).
        assert!((range.free[1] - 48.93).abs() < 0.2, "{range:?}");
        let [touch] = &range.touches[..] else {
            panic!("{range:?}");
        };
        assert_eq!(touch.value, range.free[1]);
        assert_eq!(touch.parts, ["arm", "wall"]);
        let at = DVec3::from(touch.at);
        assert!((at - DVec3::new(1.0, 1.3, at.z)).length() < 0.02, "{at}");
        assert_eq!(report.collisions.len(), 1);
    }

    #[test]
    fn fast_spins_are_not_stepped_over() {
        // A thin post is only hit for a moment of each turn.
        let mut parts = machine(false);
        parts
            .as_array_mut()
            .expect("parts")
            .push(json!({ "name": "post",
            "shape": { "op": "cylinder", "radius": 0.05, "height": 0.4, "rotate": [90, 0, 0],
                       "at": [-1.9, 0, 0.1] } }));
        parts[1]["joint"]
            .as_object_mut()
            .expect("joint")
            .remove("limits");
        let report = check(parts, Some(json!([[0, 0], [1, 1800]])));
        assert_eq!(report.collisions.len(), 1);
        assert_eq!(report.collisions[0].parts, ["arm", "post"]);
        assert_eq!(report.note, None);
    }

    #[test]
    fn carried_parts_follow_exactly_and_loose_grips_show() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let mut build = |cup_at: f64, holds: Value| {
            let recipe = Recipe::from_value(json!({ "name": "m", "resolution": 16, "parts": [
                { "name": "arm", "joint": { "type": "revolute", "axis": "z", "at": [0.5, 0, 0] },
                  "shape": { "op": "box", "size": [1, 0.1, 0.1], "at": [1, 0, 0] } },
                { "name": "tray", "shape": { "op": "box", "size": [0.4, 0.4, 0.4], "at": [cup_at, 0, 0] } },
                { "name": "cup", "shape": { "op": "box", "size": [0.2, 0.2, 0.2], "at": [cup_at, 0.3, 0] } }
              ], "animations": [{ "name": "go", "duration": 4, "tracks": [
                { "part": "arm", "keys": [[0, 0], [1, 0], [2, 90], [3, 90], [4, 0]], "ease": "linear" },
                { "part": "tray", "held": holds },
                { "part": "cup", "held": [{ "by": "tray", "from": 0 }] }] }] }))
            .expect("recipe");
            project
                .build_model(&mut UlidGenerator::new(), &recipe)
                .expect("build");
            let clip = project.animations().expect("clips").pop().expect("clip");
            let report = project
                .check_interference(Some(&clip), None)
                .expect("check");
            let place = |name: &str, time: f64| {
                let id = project.link_entity(name).expect("part");
                let scene = project.posed_scene(&clip, time).expect("pose");
                world_matrix(&scene, id)
            };
            let places = [0.5, 1.5, 2.5, 4.0].map(|t| {
                // Parts without a joint have their origin at the model's.
                place("cup", t).transform_point3(c3d_core::math::Vec3::new(cup_at as f32, 0.3, 0.0))
            });
            // Exported keys must describe the same motion.
            let baked = project.bake_clip(&clip);
            let id = project.link_entity("cup").expect("cup");
            let worst = baked
                .channels
                .iter()
                .filter(|channel| channel.entity == id)
                .filter_map(|channel| match &channel.values {
                    c3d_animation::Values::Translation(values) => Some((&channel.times, values)),
                    _ => None,
                })
                .flat_map(|(times, values)| {
                    (0..=333).map(move |i| {
                        let t = i as f32 * 4.0 / 333.0;
                        let next = times.partition_point(|k| *k <= t).clamp(1, times.len() - 1);
                        let s = (t - times[next - 1]) / (times[next] - times[next - 1]);
                        (t, values[next - 1].lerp(values[next], s))
                    })
                })
                .map(|(t, value)| {
                    let origin = place("cup", f64::from(t)).w_axis.truncate();
                    origin.distance(value)
                })
                .fold(0.0, f32::max);
            assert!(worst < 1e-3, "{worst}");
            (places, report)
        };
        let grip = json!([{ "by": "arm", "from": 1, "to": 2.5 }]);
        let (places, report) = build(1.7, grip.clone());
        // The cup on the tray starts 1.2 beside the pivot and 0.3 above it.
        let expected = [[1.7, 0.3], [0.0, 0.0], [0.2, 1.2], [0.2, 1.2]];
        for (i, cup) in places.iter().enumerate() {
            let expected = if i == 1 {
                // Half-way, turned by 45 degrees.
                let half = 0.5f32.sqrt();
                [0.5 + (1.2 - 0.3) * half, (1.2 + 0.3) * half]
            } else {
                expected[i]
            };
            assert!((cup.x - expected[0]).abs() < 1e-4, "{i} {cup:?}");
            assert!((cup.y - expected[1]).abs() < 1e-4, "{i} {cup:?}");
        }
        assert_eq!(report.collisions, [], "{report:?}");
        let tray = report
            .grips
            .iter()
            .find(|g| g.part == "tray")
            .expect("grip");
        assert!(tray.gap_when_taken.expect("gap") < 0.01);

        // The cup on the tray does not count as something the tray stands on.
        assert_eq!(tray.gap_when_left, None);

        let (_, report) = build(2.2, grip);
        let tray = report
            .grips
            .iter()
            .find(|g| g.part == "tray")
            .expect("grip");
        assert!(
            (tray.gap_when_taken.expect("gap") - 0.5).abs() < 0.02,
            "{tray:?}"
        );
    }

    #[test]
    fn geared_joints_go_along_and_wrong_ratios_collide() {
        let check = |geared: Value| {
            let temp = tempfile::tempdir().expect("tempdir");
            let mut project = Project::create(temp.path().join("p"), "t").expect("project");
            let recipe = Recipe::from_value(json!({ "name": "g", "resolution": 64, "parts": [
                { "name": "a", "joint": { "type": "revolute", "axis": "y" },
                  "shape": { "op": "gear", "teeth": 12, "module": 0.1, "height": 0.2 } },
                { "name": "b", "geared": geared,
                  "joint": { "type": "revolute", "axis": "y", "at": [1.8, 0, 0], "limits": [-60, 60] },
                  "shape": { "op": "gear", "teeth": 24, "module": 0.1, "height": 0.2, "at": [1.8, 0, 0] } }
              ], "animations": [{ "name": "run", "duration": 1, "tracks": [
                { "part": "a", "keys": [[0, 0], [1, 90]] }] }] }))
            .expect("recipe");
            project
                .build_model(&mut UlidGenerator::new(), &recipe)
                .expect("build");
            let clip = project.animations().expect("clips").pop();
            [None, clip.as_ref()]
                .map(|clip| project.check_interference(clip, Some(0.01)).expect("check"))
        };
        let [alone, run] = check(json!({ "to": "a" }));
        assert_eq!(run.collisions, []);
        assert_eq!(run.overlaps_at_rest, []);
        assert_eq!(alone.collisions, []);
        let range = &alone.joint_ranges[0];
        assert_eq!(range.along, ["g/b"]);
        // The second gear stops the first at its limits.
        assert!(
            (range.free[1] - 120.0).abs() < 6.0,
            "stops at {}",
            range.free[1]
        );
        let [_, run] = check(json!([{ "to": "a", "ratio": -0.4 }]));
        assert!(!run.collisions.is_empty() || !run.overlaps_at_rest.is_empty());
    }

    #[test]
    fn pinned_joints_go_along_until_the_linkage_locks() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let bar =
            |y: f64, z: f64| json!({ "op": "box", "size": [0.02, 0.1, 0.01], "at": [0, y, z] });
        let recipe = Recipe::from_value(json!({
            "name": "engine", "resolution": 16, "parts": [
                { "name": "crank", "shape": bar(0.05, 0.0),
                  "joint": { "type": "revolute", "axis": "z" } },
                { "name": "rod", "parent": "crank", "pin": { "to": "piston", "at": [0, 0.4, 0] },
                  "joint": { "type": "revolute", "axis": "z", "at": [0, 0.1, 0] },
                  "shape": { "op": "box", "size": [0.02, 0.3, 0.01], "at": [0, 0.25, 0.02] } },
                { "name": "piston", "joint": { "type": "prismatic", "axis": "y" },
                  "shape": { "op": "box", "size": [0.06, 0.06, 0.06], "at": [0, 0.45, 0] } }
            ],
            "animations": [{ "name": "run", "duration": 2, "tracks": [
                { "part": "crank", "keys": [[0, 0], [2, 720]], "ease": "linear" }] }]
        }))
        .expect("recipe");
        project
            .build_model(&mut UlidGenerator::new(), &recipe)
            .expect("build");
        // The model may stand anywhere.
        let root = project.scene().entities().find(|e| e.parent.is_none());
        let root = root.expect("root").id;
        let place = c3d_scene_schema::Transform {
            translation: c3d_core::math::Vec3::new(1.0, 2.0, 3.0),
            rotation: c3d_core::math::Quat::from_rotation_x(0.7),
            ..c3d_scene_schema::Transform::IDENTITY
        };
        project
            .scene_mut()
            .set_transform(root, place)
            .expect("move");
        let report = project.check_interference(None, None).expect("check");
        let range = |name: &str| {
            let mut ranges = report.joint_ranges.iter();
            ranges.find(|r| r.joint.contains(name)).expect("joint")
        };
        assert_eq!(range("crank").along.len(), 2);
        assert_eq!(range("crank").checked.map(f64::round), [-180.0, 180.0]);
        // Without limits, the crank ends the stroke of the piston.
        let piston = range("piston");
        assert!((piston.free[0] + 0.2).abs() < 0.005, "{piston:?}");
        assert!(piston.free[1].abs() < 0.005, "{piston:?}");

        let clip = project.animation("run").expect("clip");
        assert_eq!(clip.tracks.len(), 3);
        let run = project
            .check_interference(Some(&clip), None)
            .expect("check");
        assert_eq!(run.collisions, report.collisions);
    }
}
