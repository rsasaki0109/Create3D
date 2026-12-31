//! Where things are that clips hold and put down.

use std::collections::HashMap;

use c3d_animation::{Channel, Clip, Hold, Values};
use c3d_core::math::{DMat4, DQuat, DVec3};
use c3d_core::EntityId;
use c3d_scene_doc::SceneDoc;
use c3d_scene_schema::Transform;

use crate::animation::moving_joint;

const SAMPLES_PER_SECOND: f64 = 30.0;
/// Accepted error between samples, as a share of the distance carried.
const TOLERANCE: f64 = 5e-5;
/// The same for turns, in radians.
const TURN_TOLERANCE: f64 = 2e-4;
const MIN_GAP: f64 = 1e-3;

/// Evaluates a clip including what it holds.
///
/// Where a held thing is depends on where it was when it was taken, and so on back
/// to the start, so any moment can be computed without playing the clip.
pub(crate) struct Poser<'a> {
    scene: &'a SceneDoc,
    clip: &'a Clip,
    /// World matrices by entity and time.
    known: HashMap<(EntityId, u64), DMat4>,
}

impl<'a> Poser<'a> {
    pub(crate) fn new(scene: &'a SceneDoc, clip: &'a Clip) -> Self {
        Self {
            scene,
            clip,
            known: HashMap::new(),
        }
    }

    /// Everything the clip holds at some time.
    pub(crate) fn held(&self) -> Vec<EntityId> {
        let mut held: Vec<EntityId> = Vec::new();
        for hold in &self.clip.holds {
            if !held.contains(&hold.target) {
                held.push(hold.target);
            }
        }
        held
    }

    fn world(&mut self, id: EntityId, time: f64) -> DMat4 {
        let key = (id, time.to_bits());
        if let Some(world) = self.known.get(&key) {
            return *world;
        }
        // Clips are checked for circles when saved, but the scene may have been
        // rearranged since. This entry ends the search instead of going around.
        let still = crate::model::world_matrix(self.scene, id).as_dmat4();
        self.known.insert(key, still);
        let parent = self.scene.get(id).and_then(|entity| entity.parent);
        let parent = parent.map_or(DMat4::IDENTITY, |parent| self.world(parent, time));
        let world = parent * self.local(id, time);
        self.known.insert(key, world);
        world
    }

    fn local(&mut self, id: EntityId, time: f64) -> DMat4 {
        let clip = self.clip;
        let mut holds: Vec<&Hold> = clip.holds.iter().filter(|h| h.target == id).collect();
        holds.sort_by(|a, b| a.from.total_cmp(&b.from));
        let started = holds.partition_point(|hold| hold.from <= time);
        if started > 0 {
            return self.left(id, &holds[..started], time);
        }
        let track = clip.tracks.iter().find(|track| track.target == id);
        if let (Some(track), Some(joint)) = (track, moving_joint(self.scene, id)) {
            let mut joint = joint.clone();
            joint.position = track.sample(time, clip.duration);
            return matrix(joint.motion_transform());
        }
        let entity = self.scene.get(id);
        entity.map_or(DMat4::IDENTITY, |entity| {
            let mut transform = entity.transform;
            for path in clip.paths.iter().filter(|path| path.entity == id) {
                path.apply(time, &mut transform);
            }
            matrix(transform)
        })
    }

    /// Local transform given by the last of `holds`, all of which have started.
    fn left(&mut self, id: EntityId, holds: &[&Hold], time: f64) -> DMat4 {
        let Some((hold, earlier)) = holds.split_last() else {
            let entity = self.scene.get(id);
            return entity.map_or(DMat4::IDENTITY, |entity| matrix(entity.transform));
        };
        let parent = self.scene.get(id).and_then(|entity| entity.parent);
        let end = time.min(hold.to);
        let before = self.left(id, earlier, hold.from);
        let mut carrier = |time| parent.map_or(DMat4::IDENTITY, |id| self.world(id, time));
        let (parent_then, parent_now) = (carrier(hold.from), carrier(end));
        let taken = parent_then * before;
        let carried = self.world(hold.by, end) * self.world(hold.by, hold.from).inverse();
        parent_now.inverse() * carried * taken
    }

    /// Local transform of an entity.
    pub(crate) fn transform(&mut self, id: EntityId, time: f64) -> Transform {
        let (scale, rotation, translation) = self.local(id, time).to_scale_rotation_translation();
        Transform {
            translation: translation.as_vec3(),
            rotation: rotation.normalize().as_quat(),
            scale: scale.as_vec3(),
        }
    }

    /// Movement of a held entity for file formats.
    pub(crate) fn channels(&mut self, id: EntityId) -> [Channel; 2] {
        let duration = self.clip.duration;
        let holds: Vec<Hold> = (self.clip.holds.iter())
            .filter(|hold| hold.target == id)
            .cloned()
            .collect();
        let mut times = vec![0.0, duration];
        for hold in &holds {
            let count = ((hold.to - hold.from) * SAMPLES_PER_SECOND).ceil().max(1.0);
            let step = (hold.to - hold.from) / count;
            times.extend((0..count as usize).map(|i| hold.from + step * i as f64));
            times.push(hold.to);
        }
        times.sort_by(f64::total_cmp);
        times.dedup_by(|b, a| *b as f32 <= *a as f32);

        let mut place = |time: f64| {
            let (_, rotation, translation) = self.local(id, time).to_scale_rotation_translation();
            (time, translation, rotation.normalize())
        };
        let mut frames: Vec<(f64, DVec3, DQuat)> = times.into_iter().map(&mut place).collect();
        let travel = (frames.iter())
            .map(|frame| frame.1.distance(frames[0].1))
            .fold(0.0, f64::max);
        let tolerance = (travel * TOLERANCE).max(1e-6);
        // Players move in straight lines between samples, so follow bends closely.
        let mut index = 0;
        while index + 1 < frames.len() {
            let (a, b) = (frames[index], frames[index + 1]);
            if b.0 - a.0 > MIN_GAP {
                let middle = place((a.0 + b.0) / 2.0);
                let bent = middle.1.distance(a.1.lerp(b.1, 0.5)) > tolerance
                    || middle.2.angle_between(a.2.slerp(b.2, 0.5)) > TURN_TOLERANCE;
                if bent {
                    frames.insert(index + 1, middle);
                    continue;
                }
            }
            index += 1;
        }
        frames.dedup_by(|b, a| b.0 as f32 <= a.0 as f32);
        for i in 1..frames.len() {
            if frames[i].2.dot(frames[i - 1].2) < 0.0 {
                frames[i].2 = -frames[i].2;
            }
        }
        let channel = |values| Channel {
            entity: id,
            times: frames.iter().map(|frame| frame.0 as f32).collect(),
            values,
            step: false,
        };
        [
            channel(Values::Translation(
                frames.iter().map(|frame| frame.1.as_vec3()).collect(),
            )),
            channel(Values::Rotation(
                frames.iter().map(|frame| frame.2.as_quat()).collect(),
            )),
        ]
    }
}

fn matrix(t: Transform) -> DMat4 {
    DMat4::from_scale_rotation_translation(
        t.scale.as_dvec3(),
        t.rotation.as_dquat().normalize(),
        t.translation.as_dvec3(),
    )
}
