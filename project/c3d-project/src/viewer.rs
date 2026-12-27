use c3d_animation::Clip;
use c3d_core::EntityId;
use c3d_render_cpu::{render_image, Framing, Instance, Look, Stage, View};
use image::RgbImage;

use crate::error::{ProjectError, ProjectResult};
use crate::Project;

/// Times of an animation that must fit into the picture.
const FRAMED: usize = 24;

/// A scene loaded for looking at it repeatedly, from any side and at any time.
pub struct Viewer {
    project: Project,
    clip: Option<Clip>,
    base: Vec<(EntityId, Instance)>,
    framing: Framing,
}

impl Viewer {
    /// Load a scene, framed so that all of an animation fits.
    pub fn new(project: Project, animation: Option<&str>) -> ProjectResult<Self> {
        let clip = animation.map(|name| project.animation(name)).transpose()?;
        let base = project.preview_instances()?;
        let states = match &clip {
            None => vec![base.iter().map(|(_, i)| i.clone()).collect()],
            Some(clip) => (0..FRAMED)
                .map(|i| project.posed(&base, clip, clip.duration * i as f64 / FRAMED as f64))
                .collect::<ProjectResult<Vec<_>>>()?,
        };
        let framing = Framing::new(&states, None).map_err(failed)?;
        Ok(Self {
            project,
            clip,
            base,
            framing,
        })
    }

    /// Render one image. `time` counts only if there is an animation, and repeats.
    pub fn image(&self, view: View, time: f64, size: u32, look: Look) -> ProjectResult<RgbImage> {
        render_image(&self.at(time)?, view, &self.framing, size, look).map_err(failed)
    }

    /// Set up a photographic picture that is exposed in rounds.
    pub fn stage(&self, view: View, time: f64, size: u32, floor: bool) -> ProjectResult<Stage> {
        Stage::new(&self.at(time)?, view, &self.framing, size, floor).map_err(failed)
    }

    fn at(&self, time: f64) -> ProjectResult<Vec<Instance>> {
        match &self.clip {
            None => Ok(self.base.iter().map(|(_, i)| i.clone()).collect()),
            Some(clip) => {
                let time = time.rem_euclid(clip.duration);
                self.project.posed(&self.base, clip, time)
            }
        }
    }
}

fn failed(err: c3d_render_cpu::RenderError) -> ProjectError {
    ProjectError::Render(err.to_string())
}
