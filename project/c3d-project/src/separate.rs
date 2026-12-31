//! Scenes for files in which no moving part is inside the node of another one.

use std::collections::{HashMap, HashSet};

use c3d_core::{EntityId, UlidGenerator};
use c3d_scene_doc::{Entity, SceneDoc};
use c3d_scene_schema::{Name, Transform};

use crate::error::ProjectResult;

/// A rearranged scene, in which everything is where it was.
pub(crate) struct Separated {
    pub(crate) scene: SceneDoc,
    /// Entities that move something else instead: their frame.
    pub(crate) frames: HashMap<EntityId, EntityId>,
}

struct Work<'a> {
    from: &'a SceneDoc,
    moves: &'a dyn Fn(EntityId) -> bool,
    names: HashSet<String>,
    ids: UlidGenerator,
    out: Separated,
}

/// Put parts that move on their own beside the part that carries them.
///
/// Both then sit on an empty frame, which moves as the carrier did.
pub(crate) fn separate(
    scene: &SceneDoc,
    moves: &dyn Fn(EntityId) -> bool,
) -> ProjectResult<Separated> {
    let names = scene.entities().filter_map(|entity| entity.name.as_ref());
    let mut work = Work {
        from: scene,
        moves,
        names: names.map(|name| name.value.clone()).collect(),
        ids: UlidGenerator::new(),
        out: Separated {
            scene: SceneDoc::new(),
            frames: HashMap::new(),
        },
    };
    for entity in scene.entities().filter(|entity| entity.parent.is_none()) {
        work.place(entity, None, None)?;
    }
    Ok(work.out)
}

/// Whether an entity shows something itself, or moves something that does and has no joint
/// of its own.
pub(crate) fn has_shape(
    scene: &SceneDoc,
    entity: &Entity,
    moves: &dyn Fn(EntityId) -> bool,
) -> bool {
    fn shows(scene: &SceneDoc, entity: &Entity, moves: &dyn Fn(EntityId) -> bool) -> bool {
        let mut children = entity.children.iter().filter(|id| !moves(**id));
        entity.mesh_ref.is_some()
            || entity.point_cloud_ref.is_some()
            || entity.gaussian_splat_ref.is_some()
            || children.any(|id| {
                scene
                    .get(*id)
                    .is_some_and(|child| shows(scene, child, moves))
            })
    }
    let itself = entity.mesh_ref.is_some()
        || entity.point_cloud_ref.is_some()
        || entity.gaussian_splat_ref.is_some();
    itself || moves(entity.id) && shows(scene, entity, moves)
}

impl Work<'_> {
    /// Copy an entity with everything on it. `parent` is what it goes on. `outside` stands at
    /// the same place, but is not in a node with a shape.
    fn place(
        &mut self,
        entity: &Entity,
        parent: Option<EntityId>,
        outside: Option<EntityId>,
    ) -> ProjectResult<()> {
        let shown = has_shape(self.from, entity, self.moves);
        let within = parent != outside;
        let (mut parent, mut outer) = (parent, Some(entity.id));
        let mut copy = Entity {
            children: Vec::new(),
            ..entity.clone()
        };
        if (shown || within) && self.carries_moving(entity) {
            let moves = (self.moves)(entity.id);
            if entity.transform == Transform::IDENTITY && !moves {
                outer = outside;
            } else {
                let frame = self.frame(entity, outside)?;
                outer = Some(frame);
                // What is within something else does not move, so it can stay there.
                if !within {
                    parent = outer;
                    copy.transform = Transform::IDENTITY;
                    self.out.frames.insert(entity.id, frame);
                }
            }
        }
        self.out.scene.insert_entity(copy, parent)?;
        for child in entity.children.iter().filter_map(|id| self.from.get(*id)) {
            let inner = if (self.moves)(child.id) {
                outer
            } else {
                Some(entity.id)
            };
            self.place(child, inner, outer)?;
        }
        Ok(())
    }

    fn carries_moving(&self, entity: &Entity) -> bool {
        let mut children = entity.children.iter().filter_map(|id| self.from.get(*id));
        children.any(|child| (self.moves)(child.id) || self.carries_moving(child))
    }

    fn frame(&mut self, entity: &Entity, parent: Option<EntityId>) -> ProjectResult<EntityId> {
        let mut frame = Entity::new(self.ids.next_entity_id());
        let name = entity.name.as_ref().map_or("part", |name| &name.value);
        let mut name = format!("{name}_frame");
        while !self.names.insert(name.clone()) {
            name.push('_');
        }
        frame.name = Some(Name::new(name));
        frame.transform = entity.transform;
        let id = frame.id;
        self.out.scene.insert_entity(frame, parent)?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use c3d_core::math::Vec3;
    use c3d_solid::Recipe;
    use serde_json::json;

    use super::*;
    use crate::Project;

    fn engine() -> Recipe {
        let part = |name: &str, y: f64, parent: Option<&str>| {
            let mut part = json!({ "name": name, "shape":
                { "op": "box", "size": [0.4, 0.2, 0.2], "at": [0, y, 0] } });
            if let Some(parent) = parent {
                part["parent"] = json!(parent);
            }
            part
        };
        let mut crank = part("crank", 0.5, None);
        crank["joint"] = json!({ "type": "revolute", "axis": "z" });
        // Moves with the crank without a joint, and carries the rod.
        let bolt = part("bolt", 1.0, Some("crank"));
        let mut rod = part("rod", 2.0, Some("bolt"));
        rod["joint"] = json!({ "type": "revolute", "axis": "z", "at": [0, 1, 0] });
        rod["pin"] = json!({ "to": "piston", "at": [0, 4, 0] });
        let mut piston = part("piston", 4.0, None);
        piston["joint"] = json!({ "type": "prismatic", "axis": "y" });
        Recipe::from_value(json!({ "name": "engine", "resolution": 8,
            "parts": [crank, bolt, rod, piston],
            "animations": [{ "name": "run", "duration": 2, "tracks": [
                { "part": "crank", "keys": [[0, 0], [2, 720]], "ease": "linear" }] }] }))
        .expect("recipe")
    }

    #[test]
    fn exports_move_the_same_after_importing_them() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "p").expect("project");
        project.build_model(&mut ids, &engine()).expect("build");
        let clip = project.animation("run").expect("clip");
        let place = |project: &Project, clip: &c3d_animation::Clip, time: f64, name: &str| {
            let scene = project.posed_scene(clip, time).expect("pose");
            let entity = project.link_entity(name).expect("part");
            let mesh = scene.get(entity).and_then(|e| e.mesh_ref.as_ref());
            let mesh = project
                .mesh_asset(mesh.expect("mesh").asset_id)
                .expect("mesh");
            let world = crate::model::world_matrix(&scene, entity);
            world.transform_point3(Vec3::from(mesh.positions[0]))
        };
        for separate in [false, true] {
            let file = temp.path().join(format!("{separate}.glb"));
            project.export_gltf_with(&file, separate).expect("export");
            let root = temp.path().join(format!("copy-{separate}"));
            let mut copy = Project::create(root, "c").expect("project");
            let report = copy.import_gltf(&file, &mut ids).expect("import");
            assert_eq!(report.animations, ["engine.run"]);
            assert_eq!(report.warnings, [""; 0]);
            let moved = copy.animation("run").expect("clip");
            assert_eq!(moved.duration, 2.0);
            for name in ["crank", "bolt", "rod", "piston"] {
                for i in 0..=20 {
                    let time = f64::from(i) * 0.1;
                    let (a, b) = (
                        place(&project, &clip, time, name),
                        place(&copy, &moved, time, name),
                    );
                    // Rods are followed in straight lines between keys.
                    assert!(a.distance(b) < 5e-3, "{separate} {name} {time}: {a} {b}");
                }
            }
            let inside = |name: &str, other: &str| {
                let other = copy.link_entity(other).expect("part");
                let mut next = Some(copy.link_entity(name).expect("part"));
                while let Some(id) = next {
                    if id == other {
                        return true;
                    }
                    next = copy.scene().get(id).and_then(|entity| entity.parent);
                }
                false
            };
            assert!(inside("bolt", "crank"));
            assert_eq!(inside("rod", "crank"), !separate);
            // Measuring and checking know the movements.
            let gap = |project: &Project, clip| {
                let gap = project
                    .measure()
                    .expect("measure")
                    .gap(["crank", "piston"], Some(clip));
                gap.expect("gap").gap
            };
            assert!((gap(&project, &clip) - gap(&copy, &moved)).abs() < 5e-3);
            let hits = |project: &Project, clip| {
                let report = project.check_interference(Some(clip), Some(0.01));
                report.expect("check").collisions.len()
            };
            assert_eq!(hits(&project, &clip), hits(&copy, &moved));
            // A second time, the name is taken. Nothing is overwritten.
            let again = copy.import_gltf(&file, &mut ids).expect("import");
            assert_eq!(again.animations, ["engine.run-2"]);
        }
    }

    #[test]
    fn carriers_need_no_shape_of_their_own() {
        let bar = |name: &str, x: f64| {
            json!({ "name": name, "parent": "arm", "shape":
                { "op": "box", "size": [0.1, 1, 0.1], "at": [x, 0.5, 0] } })
        };
        let joint = |at: [f64; 3]| json!({ "type": "revolute", "axis": "x", "at": at });
        let recipe = json!({ "name": "lift", "resolution": 8, "parts": [
            { "name": "arm", "joint": joint([0.0; 3]) }, bar("left", -0.5), bar("right", 0.5),
            { "name": "tray", "parent": "arm", "joint": joint([0.0, 1.0, 0.0]), "shape":
                { "op": "box", "size": [0.8, 0.1, 0.3], "at": [0, 1, 0] } }] });
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "p").expect("project");
        let recipe = Recipe::from_value(recipe).expect("recipe");
        project.build_model(&mut ids, &recipe).expect("build");
        assert_eq!(project.nested(), [["tray".to_string(), "arm".to_string()]]);

        let moves = |id| crate::animation::moving_joint(project.scene(), id).is_some();
        let scene = separate(project.scene(), &moves).expect("separate").scene;
        let named = |name: &str| {
            let is = |e: &&Entity| e.name.as_ref().is_some_and(|n| n.value == name);
            scene.entities().find(is).expect("part")
        };
        let (arm, tray) = (named("arm"), named("tray"));
        assert_eq!(arm.parent, tray.parent);
        assert_eq!(arm.parent, Some(named("arm_frame").id));
        assert_eq!(named("left").parent, Some(arm.id));
        assert_eq!(named("right").parent, Some(arm.id));
    }
}
