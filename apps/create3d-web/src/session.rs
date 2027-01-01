use std::path::{Path, PathBuf};

use c3d_core::UlidGenerator;
use c3d_project::{Film, Look, Piece, Plan, Project, Recipe, Stage, View, Viewer};
use serde::Deserialize;
use serde_json::{json, Value};

/// One request from the page.
#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// Find the parts of a recipe that are not known yet. Answers with their numbers.
    Plan { recipe: Recipe },
    /// Mesh one of those. Outputs it for `keep`.
    Mesh { recipe: Recipe, part: usize },
    /// Take a mesh for builds to come.
    Keep,
    /// Build a recipe into an empty project. Answers with measurements. If it fails, the
    /// last model stays.
    Build { recipe: Recipe },
    /// Load the project for looking at it.
    Open { animation: Option<String> },
    /// Draw a draft. Outputs RGBA pixels.
    Draft { shot: Shot },
    /// Find parts that joints push into each other. Without `animation`, moves each joint
    /// alone.
    CheckMotion { animation: Option<String> },
    /// Set up a studio picture.
    Stage { shot: Shot, floor: bool },
    /// Collect light for some samples of it. Outputs film values.
    Expose { from: u32, to: u32 },
    /// Add film values, exposed here or elsewhere, to the picture.
    Add,
    /// Outputs the picture so far as RGBA pixels. `quick` is for pictures on the way.
    Develop {
        #[serde(default)]
        quick: bool,
    },
    /// Outputs the project as a file.
    Export { format: Format },
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Glb,
    Usda,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shot {
    azimuth: f32,
    elevation: f32,
    time: f64,
    size: u32,
}

impl Shot {
    fn view(&self) -> View {
        View::Orbit {
            azimuth: self.azimuth,
            elevation: self.elevation,
        }
    }
}

/// A studio picture in the making.
struct Picture {
    stage: Stage,
    size: u32,
    film: Option<Film>,
}

/// What one web worker has loaded.
pub struct Session {
    folder: PathBuf,
    viewer: Option<Viewer>,
    picture: Option<Picture>,
    /// The last one that was asked for.
    plan: Option<Plan>,
    /// Meshes from other workers and earlier builds, those used last at the end.
    pieces: Vec<Piece>,
}

/// Bytes of meshes to keep for later.
const KEPT: usize = 64 << 20;

/// Collisions listed in full; the rest are only counted.
const LISTED: usize = 12;

type Answer = (Value, Vec<u8>);

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl Session {
    /// Start without a model. The project will be kept in `folder`.
    pub fn new(folder: impl AsRef<Path>) -> Self {
        Self {
            folder: folder.as_ref().to_path_buf(),
            viewer: None,
            picture: None,
            plan: None,
            pieces: Vec::new(),
        }
    }

    /// Handle a JSON request with optional binary data.
    pub fn handle(&mut self, request: &[u8], input: &[u8]) -> Result<Answer, String> {
        match serde_json::from_slice(request).map_err(text)? {
            Request::Plan { recipe } => {
                self.plan(&recipe)?;
                let pieces = &self.pieces;
                let plan = self.plan.as_ref().expect("it was just made");
                let missing = plan.missing(|key| pieces.iter().any(|piece| piece.key == key));
                Ok((json!({ "missing": missing }), Vec::new()))
            }
            Request::Mesh { recipe, part } => {
                let piece = self.plan(&recipe)?.build(part).map_err(text)?;
                Ok((Value::Null, piece.to_bytes()))
            }
            Request::Keep => {
                let piece = Piece::from_bytes(input).ok_or("this is no mesh")?;
                self.keep(vec![piece]);
                Ok((Value::Null, Vec::new()))
            }
            Request::Build { recipe } => self.build(&recipe),
            Request::Open { animation } => {
                let project = Project::open(&self.folder).map_err(text)?;
                self.picture = None;
                self.viewer = Some(Viewer::new(project, animation.as_deref()).map_err(text)?);
                Ok((Value::Null, Vec::new()))
            }
            Request::Draft { shot } => {
                let image = self
                    .viewer()?
                    .image(shot.view(), shot.time, shot.size, Look::Draft);
                Ok((Value::Null, rgba(image.map_err(text)?.as_raw())))
            }
            Request::CheckMotion { animation } => {
                let project = Project::open(&self.folder).map_err(text)?;
                let clip = animation.map(|name| project.animation(&name)).transpose();
                let clip = clip.map_err(text)?;
                let mut report = project
                    .check_interference(clip.as_ref(), None)
                    .map_err(text)?;
                let total = report.collisions.len();
                report.collisions.truncate(LISTED);
                let answer = json!({ "colliding_pairs": total, "report": report });
                Ok((answer, Vec::new()))
            }
            Request::Stage { shot, floor } => {
                let stage = self
                    .viewer()?
                    .stage(shot.view(), shot.time, shot.size, floor);
                self.picture = Some(Picture {
                    stage: stage.map_err(text)?,
                    size: shot.size,
                    film: None,
                });
                Ok((Value::Null, Vec::new()))
            }
            Request::Expose { from, to } => {
                let film = self.picture()?.stage.expose(from..to);
                let bytes = film.values().iter().flat_map(|v| v.to_le_bytes());
                Ok((Value::Null, bytes.collect()))
            }
            Request::Add => {
                let picture = self.picture()?;
                let values = input.chunks_exact(4);
                let values = values.map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]));
                let film = Film::from_values(picture.size, values.collect())
                    .ok_or("the film does not fit the picture")?;
                match &mut picture.film {
                    Some(sum) => sum.add(&film),
                    None => picture.film = Some(film),
                }
                Ok((Value::Null, Vec::new()))
            }
            Request::Develop { quick } => {
                let picture = self.picture()?;
                let film = picture.film.as_ref().ok_or("nothing exposed yet")?;
                let image = if quick {
                    picture.stage.preview(film)
                } else {
                    picture.stage.develop(film)
                };
                Ok((Value::Null, rgba(image.as_raw())))
            }
            Request::Export { format } => self.export(&format),
        }
    }

    fn viewer(&self) -> Result<&Viewer, String> {
        self.viewer.as_ref().ok_or("no model is open".into())
    }

    fn picture(&mut self) -> Result<&mut Picture, String> {
        self.picture.as_mut().ok_or("no picture is set up".into())
    }

    fn plan(&mut self, recipe: &Recipe) -> Result<&Plan, String> {
        if self
            .plan
            .as_ref()
            .is_none_or(|plan| plan.recipe() != recipe)
        {
            self.plan = Some(Plan::new(recipe).map_err(text)?);
        }
        Ok(self.plan.as_ref().expect("it is there now"))
    }

    fn keep(&mut self, pieces: Vec<Piece>) {
        let is_new = |known: &Piece| pieces.iter().all(|piece| piece.key != known.key);
        self.pieces.retain(is_new);
        self.pieces.extend(pieces);
        let mut room = KEPT;
        let newest = self.pieces.iter().rev();
        let fits = newest.take_while(|piece| {
            let left = room.checked_sub(piece.mesh.len());
            room = left.unwrap_or(0);
            left.is_some()
        });
        let first = self.pieces.len() - fits.count();
        self.pieces.drain(..first);
    }

    fn build(&mut self, recipe: &Recipe) -> Result<Answer, String> {
        self.plan(recipe)?;
        let next = self.folder.with_extension("next");
        remove(&next)?;
        let mut project = Project::create(&next, &recipe.name).map_err(text)?;
        let report = project
            .build_model_from(&mut UlidGenerator::new(), recipe, &|key| {
                self.pieces.iter().find(|piece| piece.key == key)
            })
            .map_err(text)?;
        let pieces = project.pieces(&recipe.name).map_err(text)?;
        let clips = project.animations().map_err(text)?;
        let clips: Vec<_> = clips
            .iter()
            .map(|clip| json!({ "name": clip.name, "duration": clip.duration }))
            .collect();
        drop(project);
        self.keep(pieces);
        (self.viewer, self.picture) = (None, None);
        remove(&self.folder)?;
        std::fs::rename(&next, &self.folder).map_err(text)?;
        Ok((
            json!({ "parts": report.parts, "animations": clips }),
            Vec::new(),
        ))
    }

    fn export(&self, format: &Format) -> Result<Answer, String> {
        let project = Project::open(&self.folder).map_err(text)?;
        let path = self.folder.join("export");
        match format {
            Format::Glb => project.export_gltf(&path).map(drop),
            Format::Usda => project.export_usd(&path).map(drop),
        }
        .map_err(text)?;
        let bytes = std::fs::read(&path).map_err(text)?;
        std::fs::remove_file(&path).map_err(text)?;
        Ok((Value::Null, bytes))
    }
}

fn remove(folder: &Path) -> Result<(), String> {
    if folder.exists() {
        std::fs::remove_dir_all(folder).map_err(text)?;
    }
    Ok(())
}

fn rgba(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks_exact(3)
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(session: &mut Session, request: Value) -> Result<Answer, String> {
        session.handle(request.to_string().as_bytes(), &[])
    }

    #[test]
    fn a_page_can_build_look_and_export() {
        let folder = tempfile::tempdir().expect("tempdir");
        let mut builder = Session::new(folder.path().join("p"));
        let shot = json!({ "azimuth": 35, "elevation": 28, "time": 0.3, "size": 32 });
        assert!(call(&mut builder, json!({ "do": "draft", "shot": shot })).is_err());

        let recipe = json!({
            "name": "fan",
            "parts": [
                { "name": "post", "shape": { "op": "box", "size": [0.1, 0.4, 0.1] } },
                { "name": "blade", "parent": "post",
                  "shape": { "op": "box", "size": [0.5, 0.05, 0.02], "at": [0, 0.2, 0.08] },
                  "joint": { "type": "revolute", "axis": "z", "at": [0, 0.2, 0.08] } }
            ],
            "animations": [{ "name": "spin", "duration": 1,
                "tracks": [{ "part": "blade", "keys": [[0, 0], [1, 360]] }] }]
        });
        for _ in 0..2 {
            let (answer, _) =
                call(&mut builder, json!({ "do": "build", "recipe": recipe })).expect("build");
            assert_eq!(answer["parts"].as_array().map(Vec::len), Some(2));
            assert_eq!(answer["animations"][0]["name"], "fan.spin");
        }

        let (motion, _) = call(
            &mut builder,
            json!({ "do": "check_motion", "animation": "fan.spin" }),
        )
        .expect("check");
        assert_eq!(motion["colliding_pairs"], 0);

        // Another worker, given the same files, shares the work.
        let mut helper = Session::new(folder.path().join("p"));
        for session in [&mut builder, &mut helper] {
            call(session, json!({ "do": "open", "animation": "fan.spin" })).expect("open");
            call(
                session,
                json!({ "do": "stage", "shot": shot, "floor": true }),
            )
            .expect("stage");
        }
        let (_, draft) = call(&mut builder, json!({ "do": "draft", "shot": shot })).expect("draft");
        assert_eq!(draft.len(), 32 * 32 * 4);
        assert!(call(&mut builder, json!({ "do": "develop" })).is_err());
        for (session, from) in [(&mut builder, 0), (&mut helper, 4)] {
            let (_, film) = call(
                session,
                json!({ "do": "expose", "from": from, "to": from + 4 }),
            )
            .expect("film");
            session.handle(br#"{"do":"add"}"#, &film).expect("add");
        }
        let (_, picture) = call(&mut builder, json!({ "do": "develop" })).expect("develop");
        assert_eq!(picture.len(), draft.len());
        assert_ne!(picture, draft);
        assert!(builder.handle(br#"{"do":"add"}"#, &[0; 8]).is_err());

        let (_, glb) = call(&mut builder, json!({ "do": "export", "format": "glb" })).expect("glb");
        assert!(glb.starts_with(b"glTF"));
        let (_, usda) =
            call(&mut builder, json!({ "do": "export", "format": "usda" })).expect("usda");
        assert!(usda.starts_with(b"#usda"));
    }

    #[test]
    fn workers_mesh_parts_for_each_other() {
        let folder = tempfile::tempdir().expect("tempdir");
        let new = |name: &str| Session::new(folder.path().join(name));
        let (mut alone, mut lead, mut helper) = (new("a"), new("b"), new("c"));
        let recipe = |size: f64| {
            json!({ "name": "x", "parts": [
                { "name": "axle", "shape": { "op": "sphere", "radius": 0.1 },
                  "joint": [{ "name": "turn", "type": "revolute", "axis": "x", "at": [1, 2, 3] },
                            { "name": "slide", "type": "prismatic", "axis": "y" }] },
                { "name": "foot", "repeat": 2, "shape": { "op": "box", "size": [size, 1, 1] } }] })
        };
        let plan = |lead: &mut Session, size: f64| {
            let request = json!({ "do": "plan", "recipe": recipe(size) });
            let (answer, _) = call(lead, request).expect("plan");
            serde_json::from_value::<Vec<usize>>(answer["missing"].clone()).expect("numbers")
        };
        let missing = plan(&mut lead, 1.0);
        assert_eq!(missing.len(), 2, "both feet are the same");
        for part in missing {
            let request = json!({ "do": "mesh", "recipe": recipe(1.0), "part": part });
            let (_, piece) = call(&mut helper, request).expect("mesh");
            lead.handle(br#"{"do":"keep"}"#, &piece).expect("keep");
        }
        assert!(plan(&mut lead, 1.0).is_empty());
        let build = json!({ "do": "build", "recipe": recipe(1.0) });
        let sizes = |(answer, _): Answer| {
            let parts = answer["parts"].as_array().expect("parts").clone();
            let number = |part: &Value, key: &str| part[key].as_f64().expect("number") as f32;
            let size = |part| (number(part, "triangles"), number(part, "volume"));
            parts.iter().map(size).collect::<Vec<_>>()
        };
        let expected = sizes(call(&mut alone, build.clone()).expect("build"));
        assert_eq!(sizes(call(&mut lead, build).expect("build")), expected);
        let glb = |session: &mut Session| {
            call(session, json!({ "do": "export", "format": "glb" }))
                .expect("glb")
                .1
        };
        assert_eq!(glb(&mut alone).len(), glb(&mut lead).len());
        // Only what has changed is missing from then on.
        assert_eq!(plan(&mut alone, 2.0).len(), 1);
        assert!(lead.handle(br#"{"do":"keep"}"#, b"nothing").is_err());
    }

    #[test]
    fn mistakes_in_recipes_are_explained() {
        let folder = tempfile::tempdir().expect("tempdir");
        let mut session = Session::new(folder.path().join("p"));
        let recipe = json!({ "name": "x", "parts": [{ "name": "a", "shape": { "op": "bax" } }] });
        let message = call(&mut session, json!({ "do": "build", "recipe": recipe }));
        assert!(message.expect_err("mistake").contains("bax"));
    }

    #[test]
    fn the_last_model_survives_a_failed_build() {
        let folder = tempfile::tempdir().expect("tempdir");
        let mut session = Session::new(folder.path().join("p"));
        let recipe = |size: f64| {
            json!({ "do": "build", "recipe": { "name": "x", "parts": [
                { "name": "a", "shape": { "op": "difference", "children": [
                    { "op": "box", "size": [1, 1, 1] },
                    { "op": "box", "size": [size, size, size] }
                ] } }
            ] } })
        };
        let shot = json!({ "azimuth": 0, "elevation": 0, "time": 0, "size": 16 });
        call(&mut session, recipe(0.5)).expect("build");
        call(&mut session, json!({ "do": "open" })).expect("open");
        call(&mut session, recipe(2.0)).expect_err("nothing is left");
        call(&mut session, json!({ "do": "draft", "shot": shot })).expect("draft");
        call(&mut session, json!({ "do": "export", "format": "glb" })).expect("glb");
        call(&mut session, recipe(0.4)).expect("build again");
    }
}
