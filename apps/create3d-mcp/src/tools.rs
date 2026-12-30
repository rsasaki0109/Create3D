use std::path::{Path, PathBuf};

use base64::Engine;
use c3d_core::math::{DVec3, Quat, Vec3};
use c3d_core::{EntityId, UlidGenerator};
use c3d_project::{
    Clip, Focus, Held, Hold, Look, ModelBuildReport, Motion, Project, Reach, Recipe, Track, View,
};
use c3d_scene_ops::{apply_operations, SceneOperation};
use c3d_scene_schema::{RobotJoint, RobotJointType, Transform};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

const REFERENCE: &str = include_str!("recipe-reference.md");

/// The part of the reference that every recipe needs, and the topics: name, text.
fn reference() -> (&'static str, Vec<(&'static str, &'static str)>) {
    let mut pieces = REFERENCE.split("\n## Topic `");
    let basics = pieces.next().unwrap_or_default();
    let topics = pieces.filter_map(|piece| piece.split_once('`')).collect();
    (basics, topics)
}

#[derive(Deserialize)]
struct RecipeReference {
    #[serde(default)]
    topics: Vec<String>,
}

fn recipe_reference(args: RecipeReference) -> ToolResult {
    let (basics, topics) = reference();
    if args.topics.is_empty() {
        let mut answer = format!("{basics}\n## Topics: read those you need before using them\n\n");
        answer +=
            "Call `recipe_reference` with, for example, `\"topics\": [\"motion\", \"gears\"]`.\n\n";
        for (name, content) in &topics {
            // Title, then a paragraph on what it is about.
            let mut paragraphs = content.split("\n\n");
            let title = paragraphs
                .next()
                .unwrap_or_default()
                .trim_start_matches(':');
            let about = paragraphs.next().unwrap_or_default().replace('\n', " ");
            answer += &format!("- `{name}`:{title}. {about}\n");
        }
        return Ok(vec![text(answer)]);
    }
    let known = |name: &String| topics.iter().any(|(topic, _)| topic == name);
    if let Some(name) = args.topics.iter().find(|name| !known(name)) {
        let names: Vec<_> = topics.iter().map(|(name, _)| *name).collect();
        return Err(format!(
            "no topic `{name}`; there are: {}",
            names.join(", ")
        ));
    }
    let wanted = topics
        .iter()
        .filter(|(topic, _)| args.topics.iter().any(|name| name == topic))
        .map(|(name, content)| format!("## `{name}`{}\n", content.trim_end()));
    Ok(vec![text(wanted.collect::<Vec<_>>().join("\n"))])
}

pub const INSTRUCTIONS: &str = "\
Create3D models 3D objects from JSON recipes. Work in a loop: call `recipe_reference` once, and \
again with the topics a model needs, `model_build` a recipe, look at the returned image and measurements, then correct it with \
`model_set_parameters` or another `model_build` under the same name. `measure` finds gaps, wall thickness, and capacity. `render` shows other \
angles, or an animation at several times; `mesh_import` brings in existing meshes to modify; `export` writes GLB, USD, or an animated GIF. `project` is a directory path, created on first build.";

type Content = Vec<Value>;
type ToolResult = Result<Content, String>;

/// Tool list in the shape `tools/list` returns.
pub fn definitions() -> Value {
    let project = json!({ "type": "string", "description": "Project directory" });
    let views = json!({
        "type": "array", "minItems": 1, "maxItems": 9,
        "items": { "type": "string" },
        "description": format!(
            "Any of {}, or orbit:<azimuth>:<elevation> in degrees (0 looks from +Z, 90 from +X). \
             Tiled left to right, top to bottom. Default: iso, front, right, top",
            View::NAMES.join(", ")
        )
    });
    let size = json!({
        "type": "integer", "minimum": 64, "maximum": 2048,
        "description": "Pixels per view, default 384"
    });
    let views_too = json!({
        "type": "array", "items": { "type": "string" }, "description": "As in render"
    });
    let vec3 = |text: &str| {
        json!({
            "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3,
            "description": text
        })
    };
    let tool =
        |name: &str, description: &str, read_only: bool, properties: Value, required: &[&str]| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": {
                    "type": "object", "properties": properties, "required": required,
                    "additionalProperties": false
                },
                "annotations": { "readOnlyHint": read_only, "openWorldHint": false }
            })
        };
    json!([
        tool(
            "recipe_reference",
            "Recipe format. Read before modeling: without `topics` the basics and what topics \
             there are, with `topics` only those.",
            true,
            json!({ "topics": { "type": "array", "items": { "type": "string", "enum":
                reference().1.iter().map(|(name, _)| *name).collect::<Vec<_>>() } } }),
            &[]
        ),
        tool(
            "model_build",
            "Build a parametric model from a recipe into a project (created if missing). \
             Returns measurements, warnings, and a rendered image. Reusing a recipe name \
             updates that model in place.",
            false,
            json!({
                "project": project,
                "recipe": { "type": "object", "description": "See recipe_reference" },
                "views": views_too, "size": size
            }),
            &["project", "recipe"]
        ),
        tool(
            "model_set_parameters",
            "Change named parameters of an existing model and rebuild it.",
            false,
            json!({
                "project": project,
                "model": { "type": "string" },
                "parameters": {
                    "type": "object",
                    "description": "Parameter names to new numbers or \"=expressions\""
                },
                "views": views_too, "size": size
            }),
            &["project", "model", "parameters"]
        ),
        tool(
            "model_get",
            "Get the recipe a model was built from.",
            true,
            json!({ "project": project, "model": { "type": "string" } }),
            &["project", "model"]
        ),
        tool(
            "scene_list",
            "List models, imported meshes and images, and all entities with ids, parents, and transforms.",
            true,
            json!({ "project": project }),
            &["project"]
        ),
        tool(
            "entity_transform",
            "Place an entity relative to its parent. Omitted fields keep their value.",
            false,
            json!({
                "project": project,
                "entity": { "type": "string", "description": "Entity id" },
                "translation": vec3("Meters"),
                "rotation": vec3("Degrees about X, then Y, then Z"),
                "scale": vec3("Factors, non-zero")
            }),
            &["project", "entity"]
        ),
        tool(
            "entity_delete",
            "Delete an entity and everything below it. Model recipes are kept.",
            false,
            json!({ "project": project, "entity": { "type": "string", "description": "Entity id" } }),
            &["project", "entity"]
        ),
        tool(
            "render",
            "Render the scene's meshes from one or more angles. With `animation`, shows it at \
             several times so you can check the motion.",
            true,
            json!({ "project": project, "views": views, "size": size, "focus": {
                "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4,
                "description": "Zoom in on [x, y, z, radius] in meters. Default: the whole scene"
            },
            "animation": { "type": "string", "description": "Animation name; default view is then iso" },
            "times": {
                "type": "array", "items": { "type": "number" }, "minItems": 1, "maxItems": 16,
                "description": "Seconds. Default: 8 even steps, or 4 with several views. At most 16 images in all"
            },
            "look": { "type": "string", "enum": ["draft", "studio"], "description":
                "draft (default): instant, outlined, back faces in magenta; best for checking shapes. \
                 studio: soft shadows, reflections, and bounced light, some seconds per image; for \
                 judging materials and for final pictures" },
            "samples": { "type": "integer", "description": "Light paths per pixel in studio, at most. The default, 32, is denoised and enough for most pictures; time grows with it" },
            "floor": { "type": "boolean", "description":
                "Stand the scene on a floor that takes its shadow in studio. Default true" } }),
            &["project"]
        ),
        tool(
            "animation_set",
            "Animate joints that did not come from a recipe, such as those of a URDF robot; \
             scene_list shows them. Replaces an animation of the same name; no tracks deletes it. \
             Models built from recipes are animated in the recipe instead.",
            false,
            json!({
                "project": project,
                "name": { "type": "string" },
                "duration": { "type": "number", "description": "Seconds" },
                "tracks": { "type": "array", "items": { "type": "object" }, "description":
                    "[{\"joint\": name or entity id, \"keys\": [[seconds, degrees or meters], ...], \
                     \"ease\": \"smooth\"|\"linear\"|\"step\"}], or \"wave\" instead of \"keys\", see \
                     recipe_reference. Or move a point and have the joints solved: \
                     [{\"link\": entity name or id, \"reach\": {\"point\": [x,y,z] in the link's own \
                     coordinates, \"keys\": [[seconds, [x,y,z] in the world], ...], \"aim\": {\"axis\": \
                     direction in the link, \"toward\": direction in the world}}}]. Or carry something: \
                     [{\"link\": entity, \"held\": [{\"by\": entity, \"from\": seconds, \"to\": seconds}]}]" }
            }),
            &["project", "name", "duration", "tracks"]
        ),
        tool(
            "check_motion",
            "Find parts that run into each other when joints move, with depth, place, time, and \
             joint values, plus a close-up of the worst case. With `animation`, checks all of it; \
             without, moves each joint alone, with what is pinned or geared to it, and returns \
             how far it can go. `overlaps_at_rest`: parts that move against each other but \
             overlap with every joint at 0, right only for a pin drawn into its hole.",
            true,
            json!({
                "project": project,
                "animation": { "type": "string" },
                "tolerance": { "type": "number", "exclusiveMinimum": 0,
                    "description": "Ignore contacts up to this many meters deep. Default: 0.5% of the scene's diagonal" },
                "size": size
            }),
            &["project"]
        ),
        tool(
            "measure",
            "Measure what is there, instead of computing it: gaps between parts, also over a whole \
             `animation`, boxes, the thinnest wall, the material along a line, and what a vessel \
             holds. World coordinates with every joint at 0. Ask for several things at once.",
            true,
            json!({
                "project": project,
                "gaps": { "type": "array", "items": {
                    "type": "array", "items": { "type": "string" }, "minItems": 2, "maxItems": 2 },
                    "description": "Pairs of part names, each with everything attached to it that does not move against it; `pieces` names the closest ones. Name such a piece to measure it alone. Returns `gap`, or 0 and the depth as `overlap`, and the closest points" },
                "animation": { "type": "string",
                    "description": "For `gaps`: the smallest at any time, and when, and `largest_gap`. For `boxes`: with `time`" },
                "boxes": { "type": "array", "items": {
                    "type": "object", "additionalProperties": false,
                    "properties": {
                        "parts": { "type": "array", "items": { "type": "string" },
                            "description": "Default: the whole scene" },
                        "time": { "type": "number", "description": "Seconds in `animation`. Default: every joint at 0" } } },
                    "description": "Outer size, with everything attached to the parts" },
                "thickness": { "type": "array", "items": {
                    "type": "object", "required": ["part"], "additionalProperties": false,
                    "properties": { "part": { "type": "string" },
                        "within": { "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4,
                            "description": "[x, y, z, radius]: only look at surface in this ball" } } },
                    "description": "Thinnest wall, measured straight through from one side to the other. Corners do not count" },
                "lines": { "type": "array", "items": {
                    "type": "object", "required": ["from", "to"], "additionalProperties": false,
                    "properties": { "from": vec3("Start"), "to": vec3("End") } },
                    "description": "Lists each part met, with the distances from the start where it is entered and left" },
                "capacity": { "type": "array", "items": {
                    "type": "object", "required": ["parts"], "additionalProperties": false,
                    "properties": { "parts": { "type": "array", "items": { "type": "string" }, "minItems": 1,
                            "description": "Parts that hold the water, such as a pot without its lid" },
                        "level": { "type": "number", "description": "Fill only up to this height" } } },
                    "description": "Fills with water from above, spouts included" }
            }),
            &["project"]
        ),
        tool(
            "mesh_import",
            "Make an existing mesh usable in recipes as {\"op\": \"mesh\", \"name\": ...}, so it can \
             be cut, joined, and hollowed. Give either `path` (.glb, .gltf, .stl, .dae) or \
             `entity` (with everything below it, in world coordinates). Returns its size; \
             the scene is unchanged. Creates the project if missing.",
            false,
            json!({
                "project": project,
                "name": { "type": "string", "description": "Name for recipes; replaces an earlier import" },
                "path": { "type": "string" },
                "entity": { "type": "string", "description": "Entity id" }
            }),
            &["project", "name"]
        ),
        tool(
            "image_import",
            "Make a PNG or JPEG usable in recipes as {\"texture\": {\"image\": name}}. Creates the \
             project if missing.",
            false,
            json!({
                "project": project,
                "name": { "type": "string", "description": "Name for recipes; replaces an earlier import" },
                "path": { "type": "string" }
            }),
            &["project", "name", "path"]
        ),
        tool(
            "import_gltf",
            "Place a .glb or .gltf file in the scene as is, with materials and animations, also to \
             check an export: render, measure, and check_motion work on it. To modify the \
             geometry use mesh_import. Creates the project if missing.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        ),
        tool(
            "import_urdf",
            "Place a URDF robot in the scene with its joints. Creates the project if missing.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        ),
        tool(
            "export",
            "Write the scene to a file by extension, replacing it if it exists: .glb with all \
             animations, .usda with one, or .gif showing one loop of an animation.",
            false,
            json!({
                "project": project, "path": { "type": "string" },
                "animation": { "type": "string", "description": "For .usda and .gif; default: the first" },
                "view": { "type": "string", "description": "For .gif: a view as in render, default iso" },
                "separate": { "type": "boolean", "description": "For .glb and .usda. The node of a part contains the parts it carries; with true, those with a joint are beside it, all on an empty node that moves" }
            }),
            &["project", "path"]
        )
    ])
}

/// Run a tool. `None` means there is no tool with that name.
pub fn call(name: &str, arguments: Value) -> Option<ToolResult> {
    Some(match name {
        "recipe_reference" => parse(arguments).and_then(recipe_reference),
        "model_build" => parse(arguments).and_then(model_build),
        "model_set_parameters" => parse(arguments).and_then(model_set_parameters),
        "model_get" => parse(arguments).and_then(model_get),
        "scene_list" => parse(arguments).and_then(scene_list),
        "entity_transform" => parse(arguments).and_then(entity_transform),
        "entity_delete" => parse(arguments).and_then(entity_delete),
        "render" => parse(arguments).and_then(render),
        "mesh_import" => parse(arguments).and_then(mesh_import),
        "image_import" => parse(arguments).and_then(image_import),
        "check_motion" => parse(arguments).and_then(check_motion),
        "measure" => parse(arguments).and_then(measure),
        "animation_set" => parse(arguments).and_then(animation_set),
        "import_urdf" => parse(arguments).and_then(import_urdf),
        "import_gltf" => parse(arguments).and_then(import_gltf),
        "export" => parse(arguments).and_then(export),
        _ => return None,
    })
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|err| format!("invalid arguments: {err}"))
}

fn text(value: impl Into<String>) -> Value {
    json!({ "type": "text", "text": value.into() })
}

fn open(path: &Path) -> Result<Project, String> {
    Project::open(path).map_err(|err| err.to_string())
}

/// Open a project, or create one where nothing would be mixed up with it.
fn open_or_create(path: &Path) -> Result<Project, String> {
    if path.join("manifest.c3d.toml").is_file() {
        return open(path);
    }
    let occupied = path
        .read_dir()
        .is_ok_and(|mut entries| entries.next().is_some());
    if occupied || path.is_file() {
        return Err(format!(
            "`{}` exists and is not a Create3D project; choose a new directory",
            path.display()
        ));
    }
    let name = path
        .file_name()
        .map_or("project".into(), |n| n.to_string_lossy().into_owned());
    Project::create(path, name).map_err(|err| err.to_string())
}

struct Camera {
    views: Vec<String>,
    size: u32,
    focus: Option<Focus>,
    look: Look,
}

impl Camera {
    fn new(views: Option<Vec<String>>, size: Option<u32>) -> Self {
        Self {
            views: views
                .unwrap_or_else(|| ["iso", "front", "right", "top"].map(String::from).into()),
            size: size.unwrap_or(384),
            focus: None,
            look: Look::Draft,
        }
    }

    fn views(&self) -> Result<Vec<View>, String> {
        self.views.iter().map(|name| parse_view(name)).collect()
    }

    fn shoot(&self, project: &Project) -> ToolResult {
        let png = project
            .render_preview(&self.views()?, self.size, self.focus, self.look)
            .map_err(|err| err.to_string())?;
        Ok(vec![
            text(format!("Views: {}", self.views.join(", "))),
            image(&png),
        ])
    }

    fn film(&self, project: &Project, name: &str, times: Option<Vec<f64>>) -> ToolResult {
        let clip = project.animation(name).map_err(|err| err.to_string())?;
        let count = if self.views.len() > 1 { 4 } else { 8 };
        let times = times.unwrap_or_else(|| {
            let step = |i| clip.duration * f64::from(i) / f64::from(count);
            (0..count).map(step).collect()
        });
        let png = project
            .render_animation(
                &clip,
                &times,
                &self.views()?,
                self.size,
                self.focus,
                self.look,
            )
            .map_err(|err| err.to_string())?;
        let times: Vec<_> = times.iter().map(|t| format!("{t:.3}")).collect();
        let layout = if self.views.len() > 1 {
            "one row per view"
        } else {
            "left to right, top to bottom"
        };
        Ok(vec![
            text(format!(
                "`{}`, {} s long, at {} s; {layout}. Views: {}",
                clip.name,
                clip.duration,
                times.join(", "),
                self.views.join(", ")
            )),
            image(&png),
        ])
    }
}

fn image(png: &[u8]) -> Value {
    json!({
        "type": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(png),
        "mimeType": "image/png"
    })
}

fn parse_view(name: &str) -> Result<View, String> {
    View::parse(name).ok_or_else(|| {
        format!(
            "unknown view `{name}`; use {}, or orbit:<azimuth>:<elevation>",
            View::NAMES.join(", ")
        )
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BuildArgs {
    project: PathBuf,
    recipe: Value,
    views: Option<Vec<String>>,
    size: Option<u32>,
}

fn model_build(args: BuildArgs) -> ToolResult {
    let recipe = Recipe::from_value(args.recipe).map_err(|err| err.to_string())?;
    if !args.project.join("manifest.c3d.toml").is_file() {
        Project::check_first_recipe(&recipe).map_err(|err| err.to_string())?;
    }
    let camera = Camera::new(args.views, args.size);
    camera.views()?;
    build(&mut open_or_create(&args.project)?, &recipe, &camera)
}

fn build(project: &mut Project, recipe: &Recipe, camera: &Camera) -> ToolResult {
    let report = project
        .build_model(&mut UlidGenerator::new(), recipe)
        .map_err(|err| err.to_string())?;
    let mut content = vec![text(summary(&report)?)];
    // The build is saved at this point, so a bad camera must not read as a failed build.
    if let Some(name) = report.animations.first() {
        content.push(text(format!(
            "The image shows the rest pose. Look at the motion with render and animation `{name}`, \
             and find collisions with check_motion."
        )));
    }
    match camera.shoot(project) {
        Ok(images) => content.extend(images),
        Err(message) => content.push(text(format!("Built, but not rendered: {message}"))),
    }
    Ok(content)
}

fn summary(report: &ModelBuildReport) -> Result<String, String> {
    let mut value = serde_json::to_value(report).map_err(|err| err.to_string())?;
    round(&mut value);
    Ok(value.to_string())
}

/// Six significant digits are plenty for a reader and save tokens.
fn round(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            if let Some(short) = number
                .as_f64()
                .and_then(|n| format!("{n:.5e}").parse::<f64>().ok())
            {
                *value = json!(short);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(round),
        Value::Object(map) => map.values_mut().for_each(round),
        _ => {}
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ParameterArgs {
    project: PathBuf,
    model: String,
    parameters: Map<String, Value>,
    views: Option<Vec<String>>,
    size: Option<u32>,
}

fn model_set_parameters(args: ParameterArgs) -> ToolResult {
    let mut project = open(&args.project)?;
    let mut recipe = project
        .model_recipe(&args.model)
        .map_err(|err| err.to_string())?;
    for (name, value) in args.parameters {
        if !recipe.parameters.contains_key(&name) {
            let known: Vec<_> = recipe.parameters.keys().map(String::as_str).collect();
            return Err(format!(
                "`{}` has no parameter `{name}`; it has: [{}]",
                args.model,
                known.join(", ")
            ));
        }
        recipe.parameters.insert(name, value);
    }
    let camera = Camera::new(args.views, args.size);
    camera.views()?;
    build(&mut project, &recipe, &camera)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelArgs {
    project: PathBuf,
    model: String,
}

fn model_get(args: ModelArgs) -> ToolResult {
    let recipe = open(&args.project)?
        .model_recipe(&args.model)
        .map_err(|err| err.to_string())?;
    let json = serde_json::to_string_pretty(&recipe).map_err(|err| err.to_string())?;
    Ok(vec![text(json)])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectArgs {
    project: PathBuf,
}

fn scene_list(args: ProjectArgs) -> ToolResult {
    let project = open(&args.project)?;
    let entities: Vec<_> = project
        .scene()
        .entities()
        .map(|entity| {
            let t = entity.transform;
            json!({
                "id": entity.id.to_string(),
                "name": entity.name.as_ref().map(|n| n.value.clone()),
                "parent": entity.parent.map(|id| id.to_string()),
                "has_mesh": entity.mesh_ref.is_some(),
                "joint": entity.robot_joint.as_ref().map(describe_joint),
                "translation": t.translation.to_array(),
                "rotation": degrees(t.rotation),
                "scale": t.scale.to_array(),
            })
        })
        .collect();
    let models = project.model_names().map_err(|err| err.to_string())?;
    let animations: Vec<_> = project
        .animations()
        .map_err(|err| err.to_string())?
        .iter()
        .map(|clip| json!({ "name": clip.name, "duration": clip.duration }))
        .collect();
    let mut value = json!({ "models": models, "animations": animations, "meshes": project.solid_names(), "images": project.image_names(), "entities": entities });
    round(&mut value);
    Ok(vec![text(value.to_string())])
}

/// Factor from the units agents use to radians or meters; `None` if fixed.
fn joint_unit(joint: &RobotJoint) -> Option<f64> {
    match joint.joint_type {
        RobotJointType::Fixed => None,
        RobotJointType::Revolute | RobotJointType::Continuous => Some(1f64.to_radians()),
        RobotJointType::Prismatic => Some(1.0),
    }
}

fn describe_joint(joint: &RobotJoint) -> Value {
    let unit = joint_unit(joint);
    json!({
        "name": joint.joint_name,
        "type": format!("{:?}", joint.joint_type).to_lowercase(),
        "axis": joint.axis,
        "position": unit.map(|unit| joint.position / unit),
        "limits": unit.zip(joint.limits).map(|(unit, l)| [l.lower / unit, l.upper / unit]),
    })
}

/// Fixed-axis X, Y, Z angles, the same convention `rotation` input uses.
fn degrees(rotation: Quat) -> [f32; 3] {
    let (z, y, x) = rotation.to_euler(c3d_core::math::EulerRot::ZYX);
    [x.to_degrees(), y.to_degrees(), z.to_degrees()]
}

fn entity(project: &Project, id: &str) -> Result<EntityId, String> {
    let id = EntityId::parse(id).map_err(|err| err.to_string())?;
    if project.scene().contains(id) {
        Ok(id)
    } else {
        Err(format!("no entity {id}; call scene_list for current ids"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransformArgs {
    project: PathBuf,
    entity: String,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 3]>,
    scale: Option<[f32; 3]>,
}

fn entity_transform(args: TransformArgs) -> ToolResult {
    let mut project = open(&args.project)?;
    let entity_id = entity(&project, &args.entity)?;
    let joint = project
        .scene()
        .get(entity_id)
        .and_then(|e| e.robot_joint.as_ref());
    if let Some(joint) = joint.filter(|joint| joint_unit(joint).is_some()) {
        return Err(format!(
            "joint `{}` places this entity; move the root of the model or robot instead",
            joint.joint_name
        ));
    }
    let current = project
        .scene()
        .get(entity_id)
        .map(|e| e.transform)
        .unwrap_or_default();
    let transform = Transform {
        translation: args.translation.map_or(current.translation, Vec3::from),
        rotation: args.rotation.map_or(current.rotation, |r| {
            let [x, y, z] = r.map(f32::to_radians);
            Quat::from_rotation_z(z) * Quat::from_rotation_y(y) * Quat::from_rotation_x(x)
        }),
        scale: args.scale.map_or(current.scale, Vec3::from),
    };
    if !transform.translation.is_finite() || !transform.scale.is_finite() {
        return Err("values are too large".into());
    }
    if transform.scale.cmpeq(Vec3::ZERO).any() {
        return Err("scale factors must not be zero".into());
    }
    let operation = SceneOperation::SetTransform {
        entity_id,
        transform,
    };
    apply_operations(project.scene_mut(), &[operation]).map_err(|err| err.to_string())?;
    project.save().map_err(|err| err.to_string())?;
    Ok(vec![text("ok")])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntityArgs {
    project: PathBuf,
    entity: String,
}

fn entity_delete(args: EntityArgs) -> ToolResult {
    let mut project = open(&args.project)?;
    let id = entity(&project, &args.entity)?;
    let count = project
        .delete_entity_tree(id)
        .map_err(|err| err.to_string())?;
    project.save().map_err(|err| err.to_string())?;
    Ok(vec![text(format!("deleted {count} entities"))])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenderArgs {
    project: PathBuf,
    views: Option<Vec<String>>,
    size: Option<u32>,
    focus: Option<[f32; 4]>,
    animation: Option<String>,
    times: Option<Vec<f64>>,
    look: Option<LookName>,
    samples: Option<u32>,
    floor: Option<bool>,
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum LookName {
    Draft,
    Studio,
}

fn render(args: RenderArgs) -> ToolResult {
    let views = match &args.animation {
        Some(_) => args.views.or_else(|| Some(vec!["iso".into()])),
        None if args.times.is_some() => return Err("`times` needs `animation`".into()),
        None => args.views,
    };
    let mut camera = Camera::new(views, args.size);
    if args.look == Some(LookName::Studio) {
        camera.look = Look::Studio {
            samples: args.samples.unwrap_or(32),
            floor: args.floor.unwrap_or(true),
        };
    } else if args.samples.is_some() || args.floor.is_some() {
        return Err("`samples` and `floor` need `look`: \"studio\"".into());
    }
    camera.focus = args.focus.map(|[x, y, z, radius]| Focus {
        center: Vec3::new(x, y, z),
        radius,
    });
    let project = open(&args.project)?;
    match args.animation {
        Some(name) => camera.film(&project, &name, args.times),
        None => camera.shoot(&project),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckArgs {
    project: PathBuf,
    animation: Option<String>,
    tolerance: Option<f64>,
    size: Option<u32>,
}

/// Collisions listed in full; the rest are only counted.
const LISTED: usize = 20;

fn check_motion(args: CheckArgs) -> ToolResult {
    let project = open(&args.project)?;
    let clip = args
        .animation
        .map(|name| project.animation(&name))
        .transpose()
        .map_err(|err| err.to_string())?;
    let mut report = project
        .check_interference(clip.as_ref(), args.tolerance)
        .map_err(|err| err.to_string())?;
    let total = report.collisions.len();
    report.collisions.truncate(LISTED);
    let mut value = serde_json::to_value(&report).map_err(|err| err.to_string())?;
    round(&mut value);
    let deep = format!("{:.2} mm", report.tolerance * 1000.0);
    let mut content = vec![text(match total {
        0 if !report.overlaps_at_rest.is_empty() => {
            format!("Motion adds no collisions deeper than {deep}, but see the overlaps at rest.")
        }
        0 => format!("No collisions deeper than {deep}. Set `tolerance` for finer fits."),
        _ if total > LISTED => format!("{total} colliding pairs; the {LISTED} deepest are listed."),
        _ => format!("{total} colliding pairs, deepest first."),
    })];
    content.push(text(value.to_string()));
    if let Some(deepest) = report.overlaps_at_rest.first() {
        content.push(text(format!(
            "{} pairs of parts that can move against each other overlap already with every joint \
             at 0, the deepest `{}` and `{}` by {:.2} mm. That is not counted as a collision. Fine \
             for a pin drawn into its hole; where parts should turn or slide freely, give them room.",
            report.overlaps_at_rest.len(),
            deepest.parts[0],
            deepest.parts[1],
            deepest.depth * 1000.0
        )));
    }
    for grip in &report.grips {
        let loose = |gap: Option<f64>| gap.filter(|gap| *gap > report.tolerance);
        if let Some(gap) = loose(grip.gap_when_taken) {
            content.push(text(format!(
                "`{}` is taken by `{}` at {} s from {gap:.4} m away; bring the holder closer first.",
                grip.part, grip.by, grip.from_to[0]
            )));
        }
        if let Some(gap) = loose(grip.gap_when_left) {
            content.push(text(format!(
                "`{}` is let go at {} s, {gap:.4} m from the closest part; it will float there.",
                grip.part, grip.from_to[1]
            )));
        }
    }
    if let (Some((clip, time)), Some(worst)) = (&report.worst, report.collisions.first()) {
        let views = ["iso", "iso_back", "front", "right"];
        let parsed: Vec<_> = views.iter().filter_map(|name| View::parse(name)).collect();
        // Close enough to see the spot, wide enough to recognize the parts.
        let radius = (report.diagonal * 0.2).max(worst.depth * 4.0) as f32;
        let focus = Focus {
            center: Vec3::from(worst.at.map(|v| v as f32)),
            radius,
        };
        let size = args.size.unwrap_or(384);
        match project.render_animation(clip, &[*time], &parsed, size, Some(focus), Look::Draft) {
            Ok(png) => {
                content.push(text(format!(
                    "Close-up of `{}` and `{}` at the deepest moment, centered on the spot. Views: {}",
                    worst.parts[0],
                    worst.parts[1],
                    views.join(", ")
                )));
                content.push(image(&png));
            }
            Err(err) => content.push(text(format!("Not rendered: {err}"))),
        }
    }
    Ok(content)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeasureArgs {
    project: PathBuf,
    animation: Option<String>,
    #[serde(default)]
    gaps: Vec<[String; 2]>,
    #[serde(default)]
    boxes: Vec<BoxArgs>,
    #[serde(default)]
    thickness: Vec<ThicknessArgs>,
    #[serde(default)]
    lines: Vec<LineArgs>,
    #[serde(default)]
    capacity: Vec<CapacityArgs>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoxArgs {
    #[serde(default)]
    parts: Vec<String>,
    time: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThicknessArgs {
    part: String,
    within: Option<[f64; 4]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineArgs {
    from: [f64; 3],
    to: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapacityArgs {
    parts: Vec<String>,
    level: Option<f64>,
}

fn measure(args: MeasureArgs) -> ToolResult {
    let asked = args.gaps.len()
        + args.boxes.len()
        + args.thickness.len()
        + args.lines.len()
        + args.capacity.len();
    if asked == 0 {
        return Err("give `gaps`, `boxes`, `thickness`, `lines`, or `capacity`".into());
    }
    let timed = args.boxes.iter().any(|around| around.time.is_some());
    if args.animation.is_some() && args.gaps.is_empty() && !timed {
        return Err("`animation` is only for `gaps`, and for `boxes` with a `time`".into());
    }
    if timed && args.animation.is_none() {
        return Err("a `time` needs `animation`".into());
    }
    let project = open(&args.project)?;
    let clip = args
        .animation
        .map(|name| project.animation(&name))
        .transpose()
        .map_err(|err| err.to_string())?;
    let measure = project.measure().map_err(|err| err.to_string())?;
    // One question that has no answer should not cost the others.
    fn answer<T: serde::Serialize>(result: c3d_project::ProjectResult<T>) -> Value {
        match result {
            Ok(report) => json!(report),
            Err(err) => json!({ "error": err.to_string() }),
        }
    }
    let mut value = Map::new();
    let mut add = |name: &str, answers: Vec<Value>| {
        if !answers.is_empty() {
            value.insert(name.into(), answers.into());
        }
    };
    let gaps = args.gaps.iter();
    add(
        "gaps",
        gaps.map(|[a, b]| answer(measure.gap([a, b], clip.as_ref())))
            .collect(),
    );
    let boxes = args.boxes.iter().map(|around| {
        let parts: Vec<&str> = around.parts.iter().map(String::as_str).collect();
        let pose = clip.as_ref().zip(around.time);
        answer(measure.around(&parts, pose))
    });
    add("boxes", boxes.collect());
    let thickness = args.thickness.iter().map(|wall| {
        let within = wall
            .within
            .map(|[x, y, z, radius]| (DVec3::new(x, y, z), radius));
        answer(measure.thickness(&wall.part, within))
    });
    add("thickness", thickness.collect());
    let lines = args.lines.iter();
    add(
        "lines",
        lines
            .map(|line| answer(measure.line(line.from.into(), line.to.into())))
            .collect(),
    );
    let capacity = args.capacity.iter().map(|vessel| {
        let parts: Vec<&str> = vessel.parts.iter().map(String::as_str).collect();
        answer(measure.capacity(&parts, vessel.level))
    });
    add("capacity", capacity.collect());
    let mut value = Value::Object(value);
    round(&mut value);
    Ok(vec![text(value.to_string())])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnimationArgs {
    project: PathBuf,
    name: String,
    duration: f64,
    tracks: Vec<Map<String, Value>>,
}

fn animation_set(args: AnimationArgs) -> ToolResult {
    let project = open(&args.project)?;
    if args.tracks.is_empty() {
        project
            .delete_animation(&args.name)
            .map_err(|err| err.to_string())?;
        return Ok(vec![text("deleted")]);
    }
    let mut tracks: Vec<Track> = Vec::new();
    let mut reaches = Vec::new();
    let mut holds: Vec<Hold> = Vec::new();
    for (index, mut track) in args.tracks.into_iter().enumerate() {
        let fail = |message: String| format!("tracks[{index}]: {message}");
        if let Some(held) = track.remove("held") {
            let Some(Value::String(name)) = track.remove("link") else {
                return Err(fail("`held` needs `link`, an entity name or id".into()));
            };
            if let Some(key) = track.keys().next() {
                return Err(fail(format!("`{key}` does not go with `held`")));
            }
            let find = |name: &str| {
                project
                    .link_entity(name)
                    .map_err(|err| fail(err.to_string()))
            };
            let target = find(&name)?;
            let held: Vec<Held> =
                serde_json::from_value(held).map_err(|err| fail(format!("held: {err}")))?;
            for held in held {
                holds.push(Hold {
                    target,
                    by: find(&held.by)?,
                    from: held.from,
                    to: held.to.unwrap_or(args.duration),
                });
            }
            continue;
        }
        if let Some(reach) = track.remove("reach") {
            let Some(Value::String(name)) = track.remove("link") else {
                return Err(fail("`reach` needs `link`, an entity name or id".into()));
            };
            if let Some(key) = track.keys().next() {
                return Err(fail(format!("`{key}` belongs inside `reach`")));
            }
            let entity = project
                .link_entity(&name)
                .map_err(|err| fail(err.to_string()))?;
            let reach: Reach =
                serde_json::from_value(reach).map_err(|err| fail(format!("reach: {err}")))?;
            reaches.push((entity, reach));
            continue;
        }
        let Some(Value::String(name)) = track.remove("joint") else {
            return Err(fail(
                "needs `joint`, a joint name or entity id, or `link` with `reach` or `held`".into(),
            ));
        };
        let found: Vec<_> = project
            .scene()
            .entities()
            .filter_map(|entity| Some((entity.id, entity.robot_joint.as_ref()?)))
            .filter(|(id, joint)| joint.joint_name == name || id.to_string() == name)
            .collect();
        let &[(target, joint)] = found.as_slice() else {
            return Err(fail(if found.is_empty() {
                format!("no joint `{name}`; scene_list shows them")
            } else {
                format!("several joints are named `{name}`; use the entity id")
            }));
        };
        let unit = joint_unit(joint).ok_or_else(|| fail(format!("joint `{name}` is fixed")))?;
        if tracks.iter().any(|t| t.target == target) {
            return Err(fail(format!("joint `{name}` already has a track")));
        }
        let motion: Motion =
            serde_json::from_value(Value::Object(track)).map_err(|err| fail(err.to_string()))?;
        let limits = joint.limits.map(|l| [l.lower, l.upper]);
        let (interpolation, keys) = motion.keys(args.duration, unit, limits).map_err(fail)?;
        tracks.push(Track {
            target,
            interpolation,
            keys,
        });
    }
    if !reaches.is_empty() {
        let solved = project
            .reach(&reaches, &tracks, &holds, args.duration)
            .map_err(|err| err.to_string())?;
        tracks.extend(solved);
    }
    let clip = Clip {
        name: args.name,
        duration: args.duration,
        tracks,
        holds,
        paths: Vec::new(),
    };
    project
        .save_animation(clip)
        .map_err(|err| err.to_string())?;
    Ok(vec![text("saved; check it with render")])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileArgs {
    project: PathBuf,
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MeshImportArgs {
    project: PathBuf,
    name: String,
    path: Option<PathBuf>,
    entity: Option<String>,
}

fn mesh_import(args: MeshImportArgs) -> ToolResult {
    let mut ids = UlidGenerator::new();
    let report = match (&args.path, &args.entity) {
        (Some(path), None) => {
            if !path.is_file() {
                return Err(format!("no file at `{}`", path.display()));
            }
            open_or_create(&args.project)?.import_solid(&mut ids, &args.name, path)
        }
        (None, Some(id)) => {
            let mut project = open(&args.project)?;
            let id = entity(&project, id)?;
            project.solid_from_entity(&mut ids, &args.name, id)
        }
        _ => return Err("give either `path` or `entity`".into()),
    }
    .map_err(|err| err.to_string())?;
    let mut value = serde_json::to_value(&report).map_err(|err| err.to_string())?;
    round(&mut value);
    let mut content = vec![text(value.to_string())];
    if !report.watertight {
        content.push(text(
            "The mesh is not watertight. Holes will be capped and open sheets without \
             thickness will vanish; check the first build carefully.",
        ));
    }
    if report.size.iter().any(|s| *s > 50.0) {
        content.push(text(
            "The mesh is over 50 m across. If the file is in millimeters, use \
             \"scale\": 0.001 on the mesh shape.",
        ));
    }
    Ok(content)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ImageArgs {
    project: PathBuf,
    name: String,
    path: PathBuf,
}

fn image_import(args: ImageArgs) -> ToolResult {
    if !args.path.is_file() {
        return Err(format!("no file at `{}`", args.path.display()));
    }
    let (width, height) = open_or_create(&args.project)?
        .import_image(&mut UlidGenerator::new(), &args.name, &args.path)
        .map_err(|err| err.to_string())?;
    Ok(vec![text(format!("imported {width}x{height} pixels"))])
}

fn import_gltf(args: FileArgs) -> ToolResult {
    if !args.path.is_file() {
        return Err(format!("no file at `{}`", args.path.display()));
    }
    let mut project = open_or_create(&args.project)?;
    let report = project
        .import_gltf(&args.path, &mut UlidGenerator::new())
        .map_err(|err| err.to_string())?;
    project.save().map_err(|err| err.to_string())?;
    let mut message = format!(
        "imported {} entities, {} meshes",
        report.entity_count,
        report.mesh_assets.len()
    );
    if !report.animations.is_empty() {
        message += &format!(", animations: {}", report.animations.join(", "));
    }
    for warning in &report.warnings {
        message += &format!("\nwarning: {warning}");
    }
    Ok(vec![text(message)])
}

fn import_urdf(args: FileArgs) -> ToolResult {
    if !args.path.is_file() {
        return Err(format!("no file at `{}`", args.path.display()));
    }
    let mut project = open_or_create(&args.project)?;
    let report = project
        .import_urdf(&args.path, &mut UlidGenerator::new())
        .map_err(|err| err.to_string())?;
    project.save().map_err(|err| err.to_string())?;
    Ok(vec![text(
        json!({
            "robot": report.robot_name, "root": report.root_entity_id.to_string(),
            "joints": report.joint_names
        })
        .to_string(),
    )])
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    project: PathBuf,
    path: PathBuf,
    animation: Option<String>,
    view: Option<String>,
    #[serde(default)]
    separate: bool,
}

fn export(args: ExportArgs) -> ToolResult {
    let project = open(&args.project)?;
    let clips = project.animations().map_err(|err| err.to_string())?;
    let clip = match &args.animation {
        Some(name) => Some(project.animation(name).map_err(|err| err.to_string())?),
        None => clips.first().cloned(),
    };
    let named = clip
        .as_ref()
        .map(|c| format!(" with animation `{}`", c.name));
    let extension = args.path.extension().and_then(|e| e.to_str());
    let detail = match extension {
        Some("glb") => project
            .export_gltf_with(&args.path, args.separate)
            .map(|report| format!(", animations: {}", report.animation_count)),
        Some("usda") => project
            .export_usd_with(&args.path, clip.as_ref(), args.separate)
            .map(|_| named.unwrap_or_default()),
        Some("gif") => {
            let clip = clip.ok_or("the project has no animation to show")?;
            let view = parse_view(args.view.as_deref().unwrap_or("iso"))?;
            let gif = project
                .render_animation_gif(&clip, view, 480, 20.0, None, Look::Draft)
                .map_err(|err| err.to_string())?;
            std::fs::write(&args.path, gif).map_err(|err| err.to_string())?;
            Ok(named.unwrap_or_default())
        }
        _ => return Err("path must end in .glb, .usda, or .gif".into()),
    }
    .map_err(|err| err.to_string())?;
    Ok(vec![text(format!("wrote {}{detail}", args.path.display()))])
}
