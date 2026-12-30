use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use c3d_animation::{
    bake, check_holds, solve, Clip, Goal, Hold, Link, LinkJoint, NodeAnimation, Reach, Track,
};
use c3d_core::math::DVec3;
use c3d_core::EntityId;
use c3d_render_cpu::{render_frames, render_sheet, Focus, Instance, Look, View};
use c3d_scene_doc::SceneDoc;
use c3d_scene_schema::{RobotJoint, RobotJointType};
use serde::{Deserialize, Serialize};

use crate::carry::Poser;
use crate::error::{ProjectError, ProjectResult};
use crate::Project;

const SUFFIX: &str = ".c3danim.json";
/// Most frames in one GIF.
const MAX_FRAMES: f64 = 900.0;

#[derive(Serialize, Deserialize)]
struct ClipDocument {
    version: u32,
    /// Model whose recipe wrote the clip, and rewrites it on every build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(flatten)]
    clip: Clip,
}

impl Project {
    /// All playable clips, by name. Tracks and holds of deleted entities are left out.
    pub fn animations(&self) -> ProjectResult<Vec<Clip>> {
        let mut clips: Vec<_> = self
            .clip_documents()?
            .into_iter()
            .map(|document| document.clip)
            .collect();
        for clip in &mut clips {
            clip.tracks
                .retain(|track| moving_joint(self.scene(), track.target).is_some());
            clip.holds.retain(|hold| {
                self.scene().get(hold.target).is_some() && self.scene().get(hold.by).is_some()
            });
            clip.paths
                .retain(|path| self.scene().get(path.entity).is_some());
        }
        clips.retain(|clip| {
            !clip.tracks.is_empty() || !clip.holds.is_empty() || !clip.paths.is_empty()
        });
        Ok(clips)
    }

    /// Find a clip by name. The model prefix of `model.clip` may be left out if
    /// that leaves no doubt.
    pub fn animation(&self, name: &str) -> ProjectResult<Clip> {
        let mut clips = self.animations()?;
        let exact = clips.iter().position(|clip| clip.name == name);
        let short = |clip: &Clip| {
            clip.name
                .split_once('.')
                .is_some_and(|(_, rest)| rest == name)
        };
        let index = exact.or_else(|| {
            let first = clips.iter().position(short)?;
            (clips.iter().filter(|clip| short(clip)).count() == 1).then_some(first)
        });
        match index {
            Some(index) => Ok(clips.swap_remove(index)),
            None => {
                let names: Vec<_> = clips.into_iter().map(|clip| clip.name).collect();
                Err(ProjectError::Animation(format!(
                    "no single animation `{name}`; animations: [{}]",
                    names.join(", ")
                )))
            }
        }
    }

    /// Save a clip, replacing one with the same name.
    pub fn save_animation(&self, clip: Clip) -> ProjectResult<()> {
        let valid = (1..=64).contains(&clip.name.len())
            && clip
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(ProjectError::Animation(format!(
                "animation name `{}` must be 1-64 letters, digits, `-` or `_`",
                clip.name
            )));
        }
        let name = |id: &EntityId| self.label(*id);
        for hold in &clip.holds {
            if moving_joint(self.scene(), hold.target).is_some() {
                return Err(ProjectError::Animation(format!(
                    "`{}` has a joint, which decides where it is, so it cannot be held",
                    name(&hold.target)
                )));
            }
        }
        check_holds(&clip.holds, clip.duration, name, |id| {
            self.scene().get(*id).and_then(|entity| entity.parent)
        })
        .map_err(ProjectError::Animation)?;
        self.write_clip(None, clip)
    }

    /// Tracks for all joints needed to take points of entities along paths.
    ///
    /// `reach.point` and `reach.aim.axis` are in the entity's own coordinates,
    /// positions in the world's. Joints with a track in `tracks` follow it, and
    /// joints that nothing moves stay at their current position.
    pub fn reach(
        &self,
        reaches: &[(EntityId, Reach)],
        tracks: &[Track],
        holds: &[Hold],
        duration: f64,
    ) -> ProjectResult<Vec<Track>> {
        let fail = ProjectError::Animation;
        let rest = self.rest_scene()?;
        let entities: Vec<_> = rest.entities().collect();
        let index_of = |id: EntityId| entities.iter().position(|entity| entity.id == id);
        let links = self.links(&rest);
        let mut goals: Vec<Goal> = Vec::new();
        for (entity, reach) in reaches {
            let find = |id| index_of(id).ok_or_else(|| fail(format!("no entity {id}")));
            let link = find(*entity)?;
            let mut next = Some(*entity);
            while let Some(id) = next {
                if holds.iter().any(|hold| hold.target == id) {
                    return Err(fail(format!(
                        "`{}` is held in this animation, so `reach` cannot move it; use `reach` \
                         on what holds it",
                        links[link].name
                    )));
                }
                next = self.scene().get(id).and_then(|entity| entity.parent);
            }
            let from = match &reach.from {
                None => None,
                Some(name) => Some(find(self.link_entity(name)?)?),
            };
            let place = crate::model::world_matrix(&rest, *entity).as_dmat4();
            let point = reach.point.unwrap_or_default();
            let goal = reach.goal(link, from, point, place, duration);
            goals.push(goal.map_err(|err| fail(format!("`{}`: {err}", links[link].name)))?);
        }
        let known: Vec<Track<usize>> = tracks
            .iter()
            .filter_map(|track| {
                Some(Track {
                    target: index_of(track.target)?,
                    interpolation: track.interpolation,
                    keys: track.keys.clone(),
                })
            })
            .collect();
        let solved = solve(&links, &known, &goals, &[], &[], duration).map_err(fail)?;
        Ok(solved
            .into_iter()
            .map(|track| Track {
                target: entities[track.target].id,
                interpolation: track.interpolation,
                keys: track.keys,
            })
            .collect())
    }

    /// All entities in the order of the scene, as a skeleton with every joint at 0.
    pub(crate) fn links(&self, rest: &SceneDoc) -> Vec<Link> {
        let entities: Vec<_> = rest.entities().collect();
        let index_of = |id: EntityId| entities.iter().position(|entity| entity.id == id);
        entities
            .iter()
            .map(|entity| {
                let world = crate::model::world_matrix(rest, entity.id).as_dmat4();
                let joint = moving_joint(self.scene(), entity.id).map(|joint| {
                    // The joint's axis does not move when the joint does.
                    let axis = DVec3::from(joint.axis).normalize_or_zero();
                    let axis = world.transform_vector3(axis);
                    let turns = joint.joint_type != RobotJointType::Prismatic;
                    LinkJoint {
                        turns,
                        at: world.transform_point3(DVec3::ZERO),
                        axis: if turns {
                            axis.normalize_or_zero()
                        } else {
                            axis
                        },
                        limits: joint.limits.map(|l| [l.lower, l.upper]),
                        position: joint.position,
                    }
                });
                Link {
                    name: self.label(entity.id),
                    parent: entity.parent.and_then(index_of),
                    joint,
                }
            })
            .collect()
    }

    /// Name for messages.
    pub(crate) fn label(&self, id: EntityId) -> String {
        let name = self.scene().get(id).and_then(|entity| entity.name.as_ref());
        name.map_or_else(|| id.to_string(), |name| name.value.clone())
    }

    /// Find an entity by id, or by a name that only one entity has.
    pub fn link_entity(&self, name: &str) -> ProjectResult<EntityId> {
        let named = |entity: &&c3d_scene_doc::Entity| {
            entity.id.to_string() == name || entity.name.as_ref().is_some_and(|n| n.value == name)
        };
        let mut found = self.scene().entities().filter(named);
        match (found.next(), found.next()) {
            (Some(entity), None) => Ok(entity.id),
            (None, _) => Err(ProjectError::Animation(format!("no entity `{name}`"))),
            _ => Err(ProjectError::Animation(format!(
                "several entities are named `{name}`; use the entity id"
            ))),
        }
    }

    /// Delete a clip saved with [`Project::save_animation`].
    pub fn delete_animation(&self, name: &str) -> ProjectResult<()> {
        let found = self
            .clip_documents()?
            .into_iter()
            .find(|document| document.clip.name == name);
        match found {
            None => Err(ProjectError::Animation(format!("no animation `{name}`"))),
            Some(document) if document.model.is_some() => Err(ProjectError::Animation(format!(
                "`{name}` comes from a recipe; remove it there"
            ))),
            Some(_) => Ok(fs::remove_file(self.clip_path(name))?),
        }
    }

    /// Replace the clips that a model's recipe describes.
    pub(crate) fn store_model_clips(&self, model: &str, clips: Vec<Clip>) -> ProjectResult<()> {
        let stale = self
            .clip_documents()?
            .into_iter()
            .filter(|document| document.model.as_deref() == Some(model))
            .map(|document| document.clip.name)
            .filter(|name| clips.iter().all(|clip| clip.name != *name));
        for name in stale {
            fs::remove_file(self.clip_path(&name))?;
        }
        for clip in clips {
            self.write_clip(Some(model.into()), clip)?;
        }
        Ok(())
    }

    /// Clips as transforms, for exporters.
    pub(crate) fn baked_animations(&self) -> ProjectResult<Vec<NodeAnimation>> {
        let clips = self.animations()?;
        Ok(clips.iter().map(|clip| self.bake_clip(clip)).collect())
    }

    pub(crate) fn bake_clip(&self, clip: &Clip) -> NodeAnimation {
        let mut baked = bake(clip, |entity| moving_joint(self.scene(), entity));
        let mut poser = Poser::new(self.scene(), clip);
        for held in poser.held() {
            baked.channels.extend(poser.channels(held));
        }
        baked
    }

    /// Render a clip at several times into one PNG.
    ///
    /// Frames run left to right; with several views, each view gets a row.
    pub fn render_animation(
        &self,
        clip: &Clip,
        times: &[f64],
        views: &[View],
        size: u32,
        focus: Option<Focus>,
        look: Look,
    ) -> ProjectResult<Vec<u8>> {
        render_sheet(&self.posed_frames(clip, times)?, views, size, focus, look)
            .map_err(|err| ProjectError::Render(err.to_string()))
    }

    /// Render one loop of a clip as an animated GIF.
    pub fn render_animation_gif(
        &self,
        clip: &Clip,
        view: View,
        size: u32,
        fps: f64,
        focus: Option<Focus>,
        look: Look,
    ) -> ProjectResult<Vec<u8>> {
        let fail = |message: String| ProjectError::Render(message);
        // GIF time is counted in hundredths of a second.
        if !(1.0..=50.0).contains(&fps) {
            return Err(fail(format!("fps must be 1 to 50, got {fps}")));
        }
        let count = (clip.duration * fps).round().max(1.0);
        if count > MAX_FRAMES {
            return Err(fail(format!(
                "{count} frames are too many for a GIF (max {MAX_FRAMES}); lower the fps"
            )));
        }
        // The end of a loop is its start, so the last frame stops one step short.
        let times: Vec<_> = (0..count as usize)
            .map(|i| clip.duration * i as f64 / count)
            .collect();
        let images = render_frames(&self.posed_frames(clip, &times)?, view, size, focus, look)
            .map_err(|err| fail(err.to_string()))?;
        let tick = |i: usize| (clip.duration * 100.0 * i as f64 / count).round() as u16;
        let frames: Vec<_> = images
            .into_iter()
            .enumerate()
            .map(|(i, image)| (image, (tick(i + 1) - tick(i)).max(2)))
            .collect();
        crate::gif::encode(&frames).map_err(|err| fail(err.to_string()))
    }

    fn posed_frames(&self, clip: &Clip, times: &[f64]) -> ProjectResult<Vec<Vec<Instance>>> {
        let base = self.preview_instances()?;
        let pose = |time: &f64| self.posed(&base, clip, *time);
        times.iter().map(pose).collect()
    }

    /// Instances as they stand at a time of a clip.
    pub(crate) fn posed(
        &self,
        base: &[(EntityId, Instance)],
        clip: &Clip,
        time: f64,
    ) -> ProjectResult<Vec<Instance>> {
        if !(0.0..=clip.duration).contains(&time) {
            return Err(ProjectError::Animation(format!(
                "time {time} is outside `{}`, which lasts {} s",
                clip.name, clip.duration
            )));
        }
        let scene = self.posed_scene(clip, time)?;
        let frame = base.iter().map(|(entity, instance)| Instance {
            mesh: Arc::clone(&instance.mesh),
            surface: Arc::clone(&instance.surface),
            transform: crate::model::world_matrix(&scene, *entity),
        });
        Ok(frame.collect())
    }

    /// Copy of the scene as it stands at a time of a clip.
    pub(crate) fn posed_scene(&self, clip: &Clip, time: f64) -> ProjectResult<SceneDoc> {
        let mut scene = self.scene().clone();
        for track in &clip.tracks {
            if let Some(joint) = moving_joint(self.scene(), track.target) {
                let mut joint = joint.clone();
                joint.position = track.sample(time, clip.duration);
                scene.set_transform(track.target, joint.motion_transform())?;
            }
        }
        for path in &clip.paths {
            if let Some(entity) = scene.get(path.entity) {
                let mut transform = entity.transform;
                path.apply(time, &mut transform);
                scene.set_transform(path.entity, transform)?;
            }
        }
        let mut poser = Poser::new(self.scene(), clip);
        for held in poser.held() {
            scene.set_transform(held, poser.transform(held, time))?;
        }
        Ok(scene)
    }

    fn clip_documents(&self) -> ProjectResult<Vec<ClipDocument>> {
        let dir = self.root().join("animations");
        if !dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut documents = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if !path.to_string_lossy().ends_with(SUFFIX) {
                continue;
            }
            let document: ClipDocument = serde_json::from_str(&fs::read_to_string(&path)?)
                .map_err(|err| ProjectError::Animation(format!("{}: {err}", path.display())))?;
            let clip = &document.clip;
            let sound = clip.duration > 0.0
                && clip.duration.is_finite()
                && clip.tracks.iter().all(|track| {
                    !track.keys.is_empty()
                        && track.keys.iter().flatten().all(|v| v.is_finite())
                        && track.keys.windows(2).all(|w| w[0][0] < w[1][0])
                })
                && clip.paths.iter().all(|path| {
                    !path.times.is_empty()
                        && path.times.len() == path.values.count()
                        && path.times.iter().all(|time| time.is_finite())
                        && path.values.is_finite()
                        && path.times.windows(2).all(|w| w[0] < w[1])
                });
            if !sound {
                return Err(ProjectError::Animation(format!(
                    "{}: keys must exist and increase in time",
                    path.display()
                )));
            }
            documents.push(document);
        }
        documents.sort_by(|a, b| a.clip.name.cmp(&b.clip.name));
        Ok(documents)
    }

    /// Save a clip that came with a file, under a name that is still free. Returns that.
    pub(crate) fn store_imported_clip(&self, mut clip: Clip) -> ProjectResult<String> {
        let plain = |c: char| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        };
        let name: String = clip.name.chars().take(64).map(plain).collect();
        let name = name.trim_start_matches('.');
        let name = if name.is_empty() { "animation" } else { name };
        let mut number = 1;
        clip.name = name.to_string();
        while self.clip_path(&clip.name).exists() {
            number += 1;
            clip.name = format!("{name}-{number}");
        }
        let name = clip.name.clone();
        self.write_clip(None, clip)?;
        Ok(name)
    }

    fn write_clip(&self, model: Option<String>, clip: Clip) -> ProjectResult<()> {
        let path = self.clip_path(&clip.name);
        let document = ClipDocument {
            version: 1,
            model,
            clip,
        };
        let json = serde_json::to_string(&document)
            .map_err(|err| ProjectError::Animation(err.to_string()))?;
        fs::create_dir_all(self.root().join("animations"))?;
        Ok(fs::write(path, json)?)
    }

    fn clip_path(&self, name: &str) -> PathBuf {
        self.root()
            .join("animations")
            .join(format!("{name}{SUFFIX}"))
    }
}

pub(crate) fn moving_joint(scene: &SceneDoc, entity: c3d_core::EntityId) -> Option<&RobotJoint> {
    scene
        .get(entity)?
        .robot_joint
        .as_ref()
        .filter(|joint| joint.joint_type != RobotJointType::Fixed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::math::{Quat, Vec3};
    use c3d_core::UlidGenerator;
    use c3d_solid::Recipe;
    use serde_json::{json, Value};

    fn arm(parts: Value, animations: Value) -> Recipe {
        Recipe::from_value(json!({
            "name": "arm", "resolution": 8, "parts": parts, "animations": animations
        }))
        .expect("recipe")
    }

    fn part(name: &str, x: f64, parent: Option<&str>, hinged: bool) -> Value {
        let mut part = json!({ "name": name,
            "shape": { "op": "box", "size": [1, 0.2, 0.2], "at": [x, 0, 0] } });
        if let Some(parent) = parent {
            part["parent"] = json!(parent);
        }
        if hinged {
            part["joint"] = json!({ "type": "revolute", "axis": "z", "at": [x - 0.5, 0, 0] });
        }
        part
    }

    fn wave() -> Value {
        json!([{ "name": "lift", "duration": 2, "tracks": [
            { "part": "upper", "keys": [[0, 0], [1, 90], [2, 0]], "ease": "linear" }] }])
    }

    /// World position of a point given in model coordinates at rest.
    fn place(scene: &SceneDoc, part: &str, local: Vec3) -> Vec3 {
        let entity = scene
            .entities()
            .find(|e| e.name.as_ref().is_some_and(|n| n.value == part))
            .expect("part");
        crate::model::world_matrix(scene, entity.id).transform_point3(local)
    }

    #[test]
    fn children_follow_turning_parents() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let parts = json!([
            part("hand", 2.5, Some("upper"), false),
            part("upper", 1.5, Some("base"), true),
            part("base", 0.5, None, false)
        ]);
        let built = project
            .build_model(&mut ids, &arm(parts, wave()))
            .expect("build");
        // Reports stay in model coordinates although meshes hang off their joints.
        assert_eq!(built.parts[0].report.mesh.max[0].round(), 3.0);
        let clip = project.animation("lift").expect("short name");
        assert_eq!(clip.name, "arm.lift");

        let frames = project.posed_frames(&clip, &[0.0, 1.0]).expect("frames");
        let far = |frame: &[c3d_render_cpu::Instance]| {
            frame
                .iter()
                .flat_map(|i| {
                    let matrix = i.transform;
                    i.mesh
                        .positions
                        .iter()
                        .map(move |p| matrix.transform_point3((*p).into()))
                })
                .fold(Vec3::NEG_INFINITY, Vec3::max)
        };
        assert!((far(&frames[0]) - Vec3::new(3.0, 0.1, 0.1)).length() < 1e-3);
        // Raised by 90 degrees about x = 1, the hand points up.
        assert!((far(&frames[1]) - Vec3::new(1.1, 2.0, 0.1)).length() < 1e-3);

        let glb = temp.path().join("arm.glb");
        project.export_gltf(&glb).expect("glb");
        let bytes = fs::read(&glb).expect("read");
        let length = u32::from_le_bytes(bytes[12..16].try_into().expect("length")) as usize;
        let gltf: Value = serde_json::from_slice(&bytes[20..20 + length]).expect("json");
        let channel = &gltf["animations"][0]["channels"][0];
        let node = channel["target"]["node"].as_u64().expect("node") as usize;
        assert_eq!(gltf["nodes"][node]["name"], "upper");
        assert_eq!(channel["target"]["path"], "rotation");

        let gif = project
            .render_animation_gif(
                &clip,
                View::parse("front").expect("view"),
                32,
                10.0,
                None,
                Look::Draft,
            )
            .expect("gif");
        assert!(gif.starts_with(b"GIF89a"));
    }

    #[test]
    fn rebuilding_can_rearrange_the_skeleton() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let first = project
            .build_model(
                &mut ids,
                &arm(
                    json!([
                        part("upper", 1.5, None, true),
                        part("hand", 2.5, Some("upper"), true)
                    ]),
                    wave(),
                ),
            )
            .expect("build");
        let upper = first.parts[0].entity_id;
        let hand = first.parts[1].entity_id;
        let mut joint = project
            .scene()
            .get(hand)
            .and_then(|e| e.robot_joint.clone())
            .expect("joint");
        assert_eq!(joint.origin.translation, Vec3::X);
        joint.position = 0.5;
        let pose = joint.motion_transform();
        project
            .scene_mut()
            .set_robot_joint(hand, joint)
            .expect("set");
        project.scene_mut().set_transform(hand, pose).expect("set");

        // The hand now hangs off a new part, and the upper arm goes away.
        let second = project
            .build_model(
                &mut ids,
                &arm(
                    json!([
                        part("hand", 2.5, Some("wrist"), true),
                        part("wrist", 0.0, None, false)
                    ]),
                    json!([]),
                ),
            )
            .expect("rebuild");
        assert_eq!(second.parts[0].entity_id, hand);
        assert!(!project.scene().contains(upper));
        let entity = project.scene().get(hand).expect("hand");
        assert_eq!(entity.parent, Some(second.parts[1].entity_id));
        assert_eq!(entity.transform.translation, Vec3::X * 2.0);
        assert!(
            entity
                .transform
                .rotation
                .angle_between(Quat::from_rotation_z(0.5))
                < 1e-3
        );
        assert!(project.animations().expect("clips").is_empty());

        // Without its joint, the part returns to where it was modeled.
        project
            .build_model(
                &mut ids,
                &arm(json!([part("hand", 2.5, None, false)]), json!([])),
            )
            .expect("rebuild");
        let entity = project.scene().get(hand).expect("hand");
        assert!(entity.robot_joint.is_none());
        let end = place(project.scene(), "hand", Vec3::ZERO);
        assert_eq!(end, Vec3::ZERO);
    }

    #[test]
    fn urdf_joints_can_be_animated() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        project
            .import_urdf_xml(c3d_urdf::preview_arm_urdf(), &mut ids)
            .expect("urdf");
        let joint = project
            .scene()
            .entities()
            .find(|e| e.robot_joint.is_some())
            .expect("joint");
        let clip = Clip {
            name: "turn".into(),
            duration: 1.0,
            tracks: vec![c3d_animation::Track {
                target: joint.id,
                interpolation: c3d_animation::Interpolation::Smooth,
                keys: vec![[0.0, 0.0], [1.0, 1.0]],
            }],
            holds: Vec::new(),
            paths: Vec::new(),
        };
        project.save_animation(clip.clone()).expect("save");
        assert_eq!(project.animation("turn").expect("clip"), clip);
        project.delete_animation("turn").expect("delete");
        assert!(project.animations().expect("clips").is_empty());
        let odd = Clip {
            name: "../x".into(),
            ..clip
        };
        assert!(project.save_animation(odd).is_err());
    }

    #[test]
    fn urdf_links_reach_points_from_any_pose() {
        let temp = tempfile::tempdir().expect("tempdir");
        let urdf = temp.path().join("robot.urdf");
        let link = |name: &str| {
            format!(
                r#"<link name="{name}"><visual><geometry><box size="0.1 0.1 0.1"/></geometry></visual></link>"#
            )
        };
        let joint = |name: &str, parent: &str, child: &str, kind: &str, origin: &str| {
            format!(
                r#"<joint name="{name}" type="{kind}"><parent link="{parent}"/><child link="{child}"/>
                <origin {origin}/><axis xyz="0 0 2"/>
                <limit lower="-2" upper="2" effort="1" velocity="1"/></joint>"#
            )
        };
        // Turned joint frames, a fixed link in between, and a slide.
        let robot = [
            r#"<robot name="r">"#.into(),
            link("base"),
            link("a"),
            link("b"),
            link("c"),
            link("tool"),
            joint(
                "j1",
                "base",
                "a",
                "revolute",
                r#"xyz="0 0 0.2" rpy="0.3 0 0.2""#,
            ),
            joint(
                "j2",
                "a",
                "b",
                "revolute",
                r#"xyz="0.1 0 0.3" rpy="1.5 0.2 0""#,
            ),
            joint(
                "j3",
                "b",
                "c",
                "prismatic",
                r#"xyz="0 0.4 0" rpy="0 1.2 0.4""#,
            ),
            joint(
                "tip",
                "c",
                "tool",
                "fixed",
                r#"xyz="0.2 0 0.1" rpy="0 0 1""#,
            ),
            "</robot>".into(),
        ]
        .concat();
        fs::write(&urdf, robot).expect("write");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        project.import_urdf(&urdf, &mut ids).expect("import");

        let local = Vec3::new(0.05, 0.0, 0.1);
        let turn = |scene: &SceneDoc, name: &str, by: f64| {
            let mut scene = scene.clone();
            let id = project.link_entity(name).expect("link");
            let mut joint = moving_joint(&scene, id).expect("joint").clone();
            joint.position = by;
            scene
                .set_transform(id, joint.motion_transform())
                .expect("pose");
            scene
        };
        // A point the robot is known to reach.
        let posed = turn(&turn(&turn(project.scene(), "a", 0.5), "b", -0.7), "c", 0.3);
        let target = place(&posed, "tool", local);
        let reach: Reach = serde_json::from_value(json!({
            "point": local.to_array(), "keys": [[0, target.to_array()]]
        }))
        .expect("reach");
        let tool = project.link_entity("tool").expect("tool");
        let tracks = project
            .reach(&[(tool, reach)], &[], &[], 1.0)
            .expect("reach");
        assert_eq!(tracks.len(), 3);
        let clip = Clip {
            name: "go".into(),
            duration: 1.0,
            tracks,
            holds: Vec::new(),
            paths: Vec::new(),
        };
        let scene = project.posed_scene(&clip, 0.5).expect("pose");
        let gap = place(&scene, "tool", local).distance(target);
        assert!(gap < 5e-4, "{gap}");
        assert!(project.link_entity("nobody").is_err());
    }
}
