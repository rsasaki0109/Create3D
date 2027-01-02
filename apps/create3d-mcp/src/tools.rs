use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use c3d_core::math::{DVec2, DVec3, Quat, Vec3};
use c3d_core::{EntityId, UlidGenerator};
use c3d_project::{
    Clip, Except, Focus, Held, Hold, Look, Measure, ModelBuildReport, Motion, Of, Project, Reach,
    Recipe, Smoothness, Track, View,
};
use c3d_scene_ops::{apply_operations, SceneOperation};
use c3d_scene_schema::{RobotJoint, RobotJointType, Transform};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::brief;

const REFERENCE: &str = include_str!("recipe-reference.md");

/// The part of the reference that every recipe needs, and the topics: name, text.
fn reference() -> (&'static str, Vec<(&'static str, &'static str)>) {
    let mut pieces = REFERENCE.split("\n## Topic `");
    let basics = pieces.next().unwrap_or_default();
    let topics = pieces.filter_map(|piece| piece.split_once('`')).collect();
    (basics, topics)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecipeReference {
    #[serde(default)]
    topics: Vec<String>,
    basics: Option<bool>,
}

fn recipe_reference(args: RecipeReference) -> ToolResult {
    let (basics, topics) = reference();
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
    let basics = args.basics.unwrap_or(true).then(|| basics.to_string());
    let pieces: Vec<String> = basics.into_iter().chain(wanted).collect();
    if pieces.is_empty() {
        return Err("without `basics`, give `topics`".into());
    }
    Ok(vec![text(pieces.join("\n"))])
}

/// For lengths in something of any size: a tenth of a micrometer.
const ANY: f64 = 1e-7;

pub const INSTRUCTIONS: &str = "\
Create3D models 3D objects from JSON recipes. Read `recipe_reference` once, with \
all topics the model needs, `model_build` a recipe, look at the returned image and \
measurements, then correct it with `model_set_parameters` or by building it again under the same \
name. Ask `measure` and `render` several things in one call. `project` is a directory path; the \
project is created when needed.";

type Content = Vec<Value>;
type ToolResult = Result<Content, String>;

/// Tool list in the shape `tools/list` returns.
pub fn definitions() -> Value {
    let project = json!({ "type": "string" });
    let views = json!({
        "type": "array", "items": { "type": "string" },
        "description": format!(
            "Up to 9 of {}, or orbit:<azimuth>:<elevation> in degrees (0 looks from +Z, 90 from \
             +X), tiled in that order. Default: iso, front, right, top",
            View::NAMES.join(", ")
        )
    });
    let size = json!({
        "type": "integer", "description": "Pixels per view, 64 to 2048, default 384"
    });
    let views_too = json!({
        "type": "array", "items": { "type": "string" }, "description": "As in render"
    });
    let size_too = json!({ "type": "integer" });
    let vec3 = |text: &str| {
        json!({
            "type": "array", "items": { "type": "number" }, "description": text
        })
    };
    let objects =
        |text: &str| json!({ "type": "array", "items": { "type": "object" }, "description": text });
    let tool =
        |name: &str, description: &str, read_only: bool, properties: Value, required: &[&str]| {
            json!({
                "name": name,
                "description": description,
                "inputSchema": { "type": "object", "properties": properties, "required": required },
                "annotations": { "readOnlyHint": read_only, "openWorldHint": false }
            })
        };
    let topics = reference().1;
    let topics = topics
        .iter()
        .map(|(name, content)| format!("`{name}`{}", content.lines().next().unwrap_or_default()));
    let topics = topics.collect::<Vec<_>>().join("\n");
    json!([
        tool(
            "recipe_reference",
            &format!("The recipe format: the basics, and the `topics` you name. Topics:\n{topics}"),
            true,
            json!({
                "topics": { "type": "array", "items": { "type": "string" } },
                "basics": { "type": "boolean", "description": "False if you have them already" }
            }),
            &[]
        ),
        tool(
            "model_build",
            "Build a parametric model from a recipe. Returns measurements, warnings, and an image. \
             A recipe name used before updates that model.",
            false,
            json!({
                "project": project,
                "recipe": { "type": "object", "description": "See recipe_reference" },
                "views": views_too, "size": size_too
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
                "views": views_too, "size": size_too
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
            "List models, animations, imported meshes and images, and all entities, with transforms \
             relative to their parents.",
            true,
            json!({ "project": project }),
            &["project"]
        ),
        tool(
            "entity_transform",
            "Place an entity, such as a whole model, relative to its parent. Omitted fields keep \
             their value.",
            false,
            json!({
                "project": project,
                "entity": { "type": "string", "description": "Name or id" },
                "translation": vec3("[x, y, z]"),
                "rotation": vec3("As in recipes"),
                "scale": vec3("[x, y, z]")
            }),
            &["project", "entity"]
        ),
        tool(
            "entity_delete",
            "Delete an entity and everything below it. Model recipes are kept.",
            false,
            json!({ "project": project, "entity": { "type": "string", "description": "Name or id" } }),
            &["project", "entity"]
        ),
        tool(
            "render",
            "Render the scene from one or more angles. With `animation`, shows it at several times.",
            true,
            json!({ "project": project, "views": views, "size": size, "focus": {
                "type": "array", "items": { "type": "number" },
                "description": "Zoom in on [x, y, z, radius]"
            },
            "animation": { "type": "string", "description": "Default view is then iso" },
            "times": {
                "type": "array", "items": { "type": "number" },
                "description": "Seconds. Default: 8 even steps, or 4 with several views. At most 16 images in all"
            },
            "look": { "type": "string", "enum": ["draft", "studio"], "description":
                "draft (default): instant, for checking shapes, back faces in magenta. studio: real \
                 light, some seconds per image, for materials and final pictures" },
            "samples": { "type": "integer", "description": "Light paths per pixel in studio. The default, 32, is denoised and mostly enough" },
            "floor": { "type": "boolean", "description": "In studio, default true" } }),
            &["project"]
        ),
        tool(
            "animation_set",
            "Animate joints that are not from a recipe, such as those of a URDF robot; scene_list \
             shows them. Topic `robots` of recipe_reference tells the `tracks`.",
            false,
            json!({
                "project": project,
                "name": { "type": "string" },
                "duration": { "type": "number", "description": "Seconds" },
                "tracks": { "type": "array", "items": { "type": "object" } }
            }),
            &["project", "name", "duration", "tracks"]
        ),
        tool(
            "check_motion",
            "Find parts that run into each other, with depth, place, time, joint values, and a \
             close-up of the worst case: during `animation`, or else moving each joint alone to \
             tell how far it can go and what it first touches. `overlaps_at_rest` are right only \
             for a pin drawn into its hole.",
            true,
            json!({
                "project": project,
                "animation": { "type": "string" },
                "tolerance": { "type": "number", "exclusiveMinimum": 0,
                    "description": "Ignore overlaps up to this. Default: 0.5% of the scene's diagonal" },
                "size": size_too
            }),
            &["project"]
        ),
        tool(
            "measure",
            "Measure what is there instead of computing it, several things at once. World \
             coordinates with every joint at 0. Fields after a ? may be left out. Say what you \
             want where you can: what is as wanted is only listed in `..._as_expected`, in the \
             order you asked.",
            true,
            json!({
                "project": project,
                "boxes": objects("{? \"parts\": [names], \"time\": seconds, \"expect\": [width, height, depth], \
                    \"within\": 0.0001}: box around the parts with everything attached to them, or around the whole scene"),
                "gaps": { "type": "array", "items": { "type": "array" },
                    "description": "[part, part, ? lowest, highest], each part with all that moves with it: smallest `gap`, \
                        or how deep they `overlap`, which is below 0 for lowest and highest, where, and between which `pieces`; \
                        name such a piece to measure it alone" },
                "thickness": objects("{\"part\": name, ? \"within\": [x, y, z, radius], \"at_least\": meters}: thinnest \
                    wall, straight through from side to side, not at corners"),
                "lines": objects("{\"from\": [x, y, z], \"to\": [x, y, z], ? \"name\": any, \"shape\": one of \
                    the recipe's `shapes`, uncut, instead of all parts, \"expect\": [distances from the start of the \
                    first surfaces that it should go through], \"within\": 0.0001}: each part met as [part, entered, left, \
                    length], the middle two as distances from the start, and the `colors` there unless both \
                    are that of the part. Series, as in threads, come as `repeat`, `step`, and the `first`"),
                "outlines": objects("How far an outline is from points, and where it is hollow: topic `lofts`"),
                "smoothness": objects("How much a surface turns, and where it has edges: topic `lofts`"),
                "relief": objects("Depth and width of grooves, pits, and marks: topic `surfaces`"),
                "facing": objects("How loose a fit is: topic `threads`"),
                "paths": objects("Where a point goes during `animation`: topic `routes`"),
                "capacity": objects("How much a vessel holds: topic `vessels`"),
                "animation": { "type": "string",
                    "description": "For `gaps` (smallest at any time, when, and `largest_gap`), `paths`, and `time`" },
                "try": { "type": "object", "description": "{parameter of the recipe: [values], ...}: \
                    answers what is asked about `shape`s for all combinations, at most 24, in one table. \
                    The model stays as it is. Use this instead of building variants" }
            }),
            &["project"]
        ),
        tool(
            "mesh_import",
            "Make a mesh usable in recipes as {\"op\": \"mesh\", \"name\": ...}. Give either `path` (.glb, .gltf, .stl, .dae) or `entity` (with everything \
             below it, in world coordinates). The scene is unchanged.",
            false,
            json!({
                "project": project,
                "name": { "type": "string" },
                "path": { "type": "string" },
                "entity": { "type": "string", "description": "Name or id" }
            }),
            &["project", "name"]
        ),
        tool(
            "image_import",
            "Make a PNG or JPEG usable in recipes as {\"texture\": {\"image\": name}}.",
            false,
            json!({
                "project": project,
                "name": { "type": "string" },
                "path": { "type": "string" }
            }),
            &["project", "name", "path"]
        ),
        tool(
            "import_gltf",
            "Add a .glb or .gltf file to the scene as is, with materials and animations. Exported \
             files have the same surfaces as the project, so one look at the final one is enough to check \
             it, in a new project. To modify the geometry use mesh_import.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        ),
        tool(
            "import_urdf",
            "Add a URDF robot to the scene with its joints.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        ),
        tool(
            "export",
            "Write the scene to `path`, replacing it: .glb with all animations, .usda with one, or \
             .gif showing one loop.",
            false,
            json!({
                "project": project, "path": { "type": "string" },
                "animation": { "type": "string", "description": "For .usda and .gif, default: the first" },
                "view": { "type": "string", "description": "For .gif, as in render" },
                "separate": { "type": "boolean", "description": "For .glb and .usda, default true: parts with a joint are beside the part that carries them, on empty nodes that move. With false, they are inside its node" }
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
    let mut content = vec![text(summary(&report, project.root())?)];
    // The build is saved at this point, so a bad camera must not read as a failed build.
    if let Some(name) = report.animations.first() {
        content.push(text(format!(
            "The image shows the rest pose. Look at the motion with render and animation `{name}`, \
             and find collisions with check_motion."
        )));
    }
    content.extend(nested(recipe).map(text));
    match camera.shoot(project) {
        Ok(images) if seen(project, &images) => content.push(text(
            "The image would be the same as of the last build, so it is left out.",
        )),
        Ok(images) => content.extend(images),
        Err(message) => content.push(text(format!("Built, but not rendered: {message}"))),
    }
    Ok(content)
}

/// Whether this is what the reader got with the last build. If not, it is now.
fn seen(project: &Project, images: &[Value]) -> bool {
    /// Project, views, and image.
    static LAST: Mutex<Option<(PathBuf, Vec<Value>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let png = |image: &Value| {
        let data = image["data"].as_str()?;
        base64::engine::general_purpose::STANDARD.decode(data).ok()
    };
    let same = last.as_ref().is_some_and(|(path, before)| {
        path == project.root()
            && before[0] == images[0]
            && png(&before[1])
                .zip(png(&images[1]))
                .is_some_and(|(a, b)| c3d_project::look_alike(&a, &b))
    });
    if !same {
        *last = Some((project.root().to_path_buf(), images.to_vec()));
    }
    same
}

/// Longest side of the largest part.
fn extent(report: &ModelBuildReport) -> f64 {
    let sizes = report.parts.iter().flat_map(|part| part.report.mesh.size);
    sizes.fold(0.0, f64::max)
}

/// What to know about parts that will be inside others in exported files.
fn nested(recipe: &Recipe) -> Option<String> {
    let inside = recipe.parts.iter().filter(|part| {
        part.get("parent").is_some() && part.get("joint").is_none() && part.get("shape").is_some()
    });
    let names: Vec<_> = inside.filter_map(|part| part["name"].as_str()).collect();
    (!names.is_empty()).then(|| {
        format!(
            "In exported files, the node of the `parent` will contain `{}`, as no `joint` is \
             between them. To have them side by side, leave out `parent`.",
            names.join("`, `")
        )
    })
}

/// Reports on the parts of models by project and model, as last told.
type Told = HashMap<(PathBuf, String), HashMap<String, Value>>;

/// Leave out parts that the reader knows from the last build, except for those with a warning,
/// and tell parts of the same size together.
fn shorten(parts: &mut Value, told: Option<&HashMap<String, Value>>) -> Vec<Value> {
    let Some(list) = parts.as_array_mut() else {
        return Vec::new();
    };
    let name = |part: &Value| part["name"].as_str().unwrap_or_default().to_string();
    let mut unchanged = Vec::new();
    list.retain(|part| {
        let same = part.get("warnings").is_none()
            && told.is_some_and(|told| told.get(&name(part)) == Some(part));
        if same {
            unchanged.push(part["name"].clone());
        }
        !same
    });
    brief::group(list);
    unchanged
}

fn summary(report: &ModelBuildReport, root: &Path) -> Result<String, String> {
    static LAST: Mutex<Option<Told>> = Mutex::new(None);
    let mut value = serde_json::to_value(report).map_err(|err| err.to_string())?;
    // Entities go by their names, and what is as it should be needs no words.
    value.as_object_mut().map(|report| report.remove("root"));
    for part in value["parts"].as_array_mut().into_iter().flatten() {
        let Some(part) = part.as_object_mut() else {
            continue;
        };
        part.remove("entity_id");
        let number = |name: &str| part.get(name).and_then(Value::as_f64).unwrap_or(0.0);
        let fine = number("max_deviation") < number("cell_size") * 0.25;
        part.retain(|name, value| match name.as_str() {
            "bad_edges" => value != 0,
            "watertight" => value != true,
            "shells" => value != 1,
            // The box tells the size, and the whole model how many triangles it has.
            "area" | "triangles" => false,
            "max_deviation" | "max_deviation_at" | "cell_size" => !fine,
            _ => true,
        });
    }
    brief::round(&mut value, brief::finest(extent(report)));
    let now = value["parts"].as_array().into_iter().flatten();
    let now = now.filter_map(|part| Some((part["name"].as_str()?.to_string(), part.clone())));
    let now: HashMap<String, Value> = now.collect();
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    let last = last.get_or_insert_default();
    let key = (root.to_path_buf(), report.model.clone());
    let unchanged = shorten(&mut value["parts"], last.get(&key));
    for part in value["parts"].as_array_mut().into_iter().flatten() {
        if let Some(part) = part.as_object_mut().filter(|part| part.contains_key("max")) {
            part.remove("size");
        }
    }
    let triangles = report.parts.iter().map(|part| part.report.mesh.triangles);
    value["triangles"] = triangles.sum::<usize>().into();
    last.insert(key, now);
    if !unchanged.is_empty() {
        value["unchanged"] = unchanged.into();
    }
    Ok(value.to_string())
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
    let mut names: HashMap<&str, usize> = HashMap::new();
    for name in project.scene().entities().filter_map(|e| e.name.as_ref()) {
        *names.entry(&name.value).or_default() += 1;
    }
    // Only a name that nothing else has tells an entity.
    let name_of = |id: EntityId| {
        let name = &project.scene().get(id)?.name.as_ref()?.value;
        (names.get(name.as_str()) == Some(&1)).then(|| name.clone())
    };
    let entities: Vec<_> = project
        .scene()
        .entities()
        .map(|entity| {
            let t = entity.transform;
            let mut about = Map::new();
            if let Some(name) = &entity.name {
                about.insert("name".into(), json!(name.value));
            }
            if name_of(entity.id) != entity.name.as_ref().map(|n| n.value.clone()) {
                about.insert("id".into(), json!(entity.id.to_string()));
            }
            if let Some(parent) = entity.parent {
                let name = name_of(parent).unwrap_or_else(|| parent.to_string());
                about.insert("parent".into(), json!(name));
            }
            if entity.mesh_ref.is_none() {
                about.insert("has_mesh".into(), json!(false));
            }
            if let Some(joint) = &entity.robot_joint {
                about.insert("joint".into(), describe_joint(joint));
            }
            if t.translation != Vec3::ZERO {
                about.insert("translation".into(), json!(t.translation.to_array()));
            }
            if !t.rotation.is_near_identity() {
                about.insert("rotation".into(), json!(degrees(t.rotation)));
            }
            if t.scale != Vec3::ONE {
                about.insert("scale".into(), json!(t.scale.to_array()));
            }
            Value::Object(about)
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
    brief::round(&mut value, ANY);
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

fn entity(project: &Project, name: &str) -> Result<EntityId, String> {
    let found = project.link_entity(name);
    found.map_err(|err| format!("{err}; scene_list shows them"))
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
    brief::round(&mut value, ANY);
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
    gaps: Vec<GapArgs>,
    #[serde(default)]
    facing: Vec<FacingArgs>,
    #[serde(default)]
    boxes: Vec<BoxArgs>,
    #[serde(default)]
    thickness: Vec<ThicknessArgs>,
    #[serde(default)]
    smoothness: Vec<SmoothnessArgs>,
    #[serde(default)]
    lines: Vec<LineArgs>,
    #[serde(default)]
    outlines: Vec<OutlineArgs>,
    #[serde(default)]
    relief: Vec<ReliefArgs>,
    #[serde(default)]
    paths: Vec<PathArgs>,
    #[serde(default)]
    capacity: Vec<CapacityArgs>,
    /// Values of parameters to compare.
    #[serde(default, rename = "try")]
    tried: Map<String, Value>,
}

/// Two parts, and the smallest and largest gap wanted.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected [part, part] or [part, part, lowest, highest]"
)]
enum GapArgs {
    Any([String; 2]),
    Wanted(String, String, f64, f64),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FacingArgs {
    part: String,
    to: String,
    #[serde(rename = "box")]
    within: Option<[[f64; 3]; 2]>,
    time: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoxArgs {
    #[serde(default)]
    parts: Vec<String>,
    time: Option<f64>,
    expect: Option<[f64; 3]>,
    within: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThicknessArgs {
    part: String,
    within: Option<[f64; 4]>,
    at_least: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SmoothnessArgs {
    part: Option<String>,
    shape: Option<String>,
    apart: Option<f64>,
    #[serde(rename = "box")]
    within: Option<[[f64; 3]; 2]>,
    #[serde(default)]
    except: Vec<ExceptArgs>,
    margin: Option<f64>,
    at_most: Option<f64>,
}

impl SmoothnessArgs {
    fn asked(&self) -> Smoothness {
        let except = self.except.iter().map(|one| match one {
            ExceptArgs::Shape(name) if name == "cuts" => Except::Cuts,
            ExceptArgs::Shape(name) => Except::Shape(name.clone()),
            ExceptArgs::Box(corners) => Except::Box(corners.map(DVec3::from)),
        });
        Smoothness {
            apart: self.apart,
            within: self.within.map(|corners| corners.map(DVec3::from)),
            except: except.collect(),
            margin: self.margin,
        }
    }
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected \"cuts\", the name of one of the recipe's `shapes`, or a box [[x, y, z], [x, y, z]]"
)]
enum ExceptArgs {
    Shape(String),
    Box([[f64; 3]; 2]),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutlineArgs {
    part: Option<String>,
    shape: Option<String>,
    #[serde(default)]
    along: Along,
    #[serde(default)]
    points: Vec<[f64; 2]>,
    within: Option<f64>,
}

impl OutlineArgs {
    fn points(&self) -> Vec<DVec2> {
        self.points.iter().copied().map(DVec2::from).collect()
    }

    fn within(&self) -> f64 {
        self.within.unwrap_or(WITHIN)
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Along {
    X,
    Y,
    #[default]
    Z,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReliefArgs {
    shape: String,
    from: [f64; 3],
    to: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineArgs {
    /// A text or a number.
    name: Option<Value>,
    shape: Option<String>,
    from: [f64; 3],
    to: [f64; 3],
    /// Distances from the start at which it should go through surfaces.
    expect: Option<Vec<f64>>,
    within: Option<f64>,
}

/// How far surfaces may be from where they are expected, if that is not told.
const WITHIN: f64 = 1e-4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    part: String,
    point: [f64; 3],
    times: Option<Vec<f64>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapacityArgs {
    parts: Vec<String>,
    level: Option<f64>,
}

fn measure(args: MeasureArgs) -> ToolResult {
    let asked = args.gaps.len()
        + args.facing.len()
        + args.boxes.len()
        + args.thickness.len()
        + args.smoothness.len()
        + args.lines.len()
        + args.outlines.len()
        + args.relief.len()
        + args.paths.len()
        + args.capacity.len();
    if asked == 0 {
        return Err(
            "give `gaps`, `facing`, `boxes`, `thickness`, `smoothness`, `outlines`, `relief`, \
             `lines`, `paths`, or `capacity`"
                .into(),
        );
    }
    let timed = args.boxes.iter().any(|around| around.time.is_some())
        || args.facing.iter().any(|facing| facing.time.is_some());
    if args.animation.is_some() && args.gaps.is_empty() && args.paths.is_empty() && !timed {
        return Err(
            "`animation` is only for `gaps`, `paths`, and `facing` and `boxes` with a `time`"
                .into(),
        );
    }
    if !args.paths.is_empty() && args.animation.is_none() {
        return Err("`paths` needs `animation`".into());
    }
    if timed && args.animation.is_none() {
        return Err("a `time` needs `animation`".into());
    }
    let project = open(&args.project)?;
    let clip = args
        .animation
        .as_ref()
        .map(|name| project.animation(name))
        .transpose()
        .map_err(|err| err.to_string())?;
    let mut measure = project.measure().map_err(|err| err.to_string())?;
    let finest = brief::finest(measure.size());
    if !args.tried.is_empty() {
        return compare(&args, &mut measure, finest);
    }
    let mut value = Map::new();
    // What is as wanted is told after the rest, by one number each.
    let mut fine = Map::new();
    for (name, answers) in answers(&args, &measure, clip.as_ref(), finest) {
        let mut told = Vec::new();
        let mut numbers = Vec::new();
        for answer in answers {
            match answer {
                Answer::Told(answer) => told.push(answer),
                Answer::Fine(number) => numbers.push(json!(number)),
            }
        }
        if !told.is_empty() {
            value.insert(name.into(), told.into());
        }
        if numbers.is_empty() {
            continue;
        }
        let numbers = if name == "lines" {
            let most = numbers.iter().filter_map(Value::as_f64).fold(0.0, f64::max);
            json!({ "count": numbers.len(), "most_off": most })
        } else {
            numbers.into()
        };
        fine.insert(format!("{name}_as_expected"), numbers);
    }
    value.extend(fine);
    let mut value = Value::Object(value);
    brief::round(&mut value, finest);
    Ok(vec![text(value.to_string())])
}

/// The answer to one question.
enum Answer {
    Told(Value),
    /// It is as wanted, and this is its main number.
    Fine(f64),
}

impl Answer {
    fn error(message: impl std::fmt::Display) -> Self {
        Self::Told(json!({ "error": message.to_string() }))
    }
}

/// Ask for everything. One question that has no answer does not cost the others.
fn answers(
    args: &MeasureArgs,
    measure: &Measure<'_>,
    clip: Option<&Clip>,
    finest: f64,
) -> Vec<(&'static str, Vec<Answer>)> {
    fn told<T: serde::Serialize>(result: c3d_project::ProjectResult<T>) -> Answer {
        result.map_or_else(Answer::error, |report| Answer::Told(json!(report)))
    }
    let gaps = args.gaps.iter().map(|gap| {
        let (pair, wanted) = match gap {
            GapArgs::Any([a, b]) => ([a, b], None),
            GapArgs::Wanted(a, b, low, high) => ([a, b], Some((low, high))),
        };
        let report = match measure.gap(pair.map(String::as_str), clip) {
            Ok(report) => report,
            Err(err) => return Answer::error(err),
        };
        let gap = report.gap - report.overlap.unwrap_or(0.0);
        // Faces that touch are off by rounding.
        if wanted.is_some_and(|(low, high)| gap >= low - finest && gap <= high + finest) {
            return Answer::Fine(gap);
        }
        let mut value = json!(report);
        value["at"] = json!(report.at[0]);
        Answer::Told(value)
    });
    let facing = args.facing.iter().map(|facing| {
        let within = facing.within.map(|corners| corners.map(DVec3::from));
        let pose = clip.zip(facing.time);
        told(measure.facing([&facing.part, &facing.to], within, pose))
    });
    let boxes = args.boxes.iter().map(|around| {
        let parts: Vec<&str> = around.parts.iter().map(String::as_str).collect();
        let report = match measure.around(&parts, clip.zip(around.time)) {
            Ok(report) => report,
            Err(err) => return Answer::error(err),
        };
        if let Some(expected) = around.expect {
            let off = (0..3).map(|k| (report.size[k] - expected[k]).abs());
            let off = off.fold(0.0, f64::max);
            if off <= around.within.unwrap_or(WITHIN) {
                return Answer::Fine(off);
            }
        }
        Answer::Told(json!(report))
    });
    let thickness = args.thickness.iter().map(|wall| {
        let within = wall
            .within
            .map(|[x, y, z, radius]| (DVec3::new(x, y, z), radius));
        match measure.thickness(&wall.part, within) {
            Ok(report) if wall.at_least.is_some_and(|least| report.thinnest >= least) => {
                Answer::Fine(report.thinnest)
            }
            Ok(report) => {
                let mut value = json!(report);
                value["at"] = json!(report.at[0]);
                Answer::Told(value)
            }
            Err(err) => Answer::error(err),
        }
    });
    let smoothness = args.smoothness.iter().map(|surface| {
        let asked = surface.asked();
        let report = match (&surface.part, &surface.shape) {
            (Some(part), None) => measure.smoothness(part, &asked),
            (None, Some(shape)) => measure.shape_smoothness(shape, &asked),
            _ => return Answer::error("give either `part` or `shape`"),
        };
        let report = match report {
            Ok(report) => report,
            Err(err) => return Answer::error(err),
        };
        if report.edges.is_none() && surface.at_most.is_some_and(|most| report.turn <= most) {
            return Answer::Fine(report.turn);
        }
        let mut value = json!(report);
        let spots = report.spots.iter().take(SPOTS);
        let spots = spots.map(|spot| json!([spot.at[0], spot.at[1], spot.at[2], spot.turn]));
        value["spots"] = spots.collect();
        if let Some(value) = value.as_object_mut().filter(|_| asked.apart.is_some()) {
            value.remove("apart");
        }
        Answer::Told(value)
    });
    let outlines = args.outlines.iter().map(|outline| {
        let of = match (&outline.part, &outline.shape) {
            (Some(part), None) => Of::Part(part),
            (None, Some(shape)) => Of::Shape(shape),
            _ => return Answer::error("give either `part` or `shape`"),
        };
        told(measure.outline(
            of,
            outline.along as usize,
            &outline.points(),
            outline.within(),
        ))
    });
    let relief = args
        .relief
        .iter()
        .map(|relief| told(measure.relief(&relief.shape, relief.from.into(), relief.to.into())));
    let lines = args.lines.iter().map(|line| {
        let [from, to] = [line.from, line.to].map(DVec3::from);
        let found = match &line.shape {
            Some(shape) => measure.shape_line(shape, from, to),
            None => measure.line(from, to),
        };
        let found = match found {
            Ok(found) => found.solid,
            Err(err) => return Answer::error(err),
        };
        if let Some(expected) = &line.expect {
            let off = brief::most_off(&found, expected, from.distance(to));
            if let Some(off) = off.filter(|off| *off <= line.within.unwrap_or(WITHIN)) {
                return Answer::Fine(off);
            }
        }
        let pieces = brief::line(&found, finest * 2.0);
        let mut answer = match &line.name {
            Some(name) => json!({ "name": name, "solid": pieces }),
            None if line.expect.is_none() => pieces,
            None => json!({ "solid": pieces }),
        };
        if let Some(expected) = &line.expect {
            answer["expected"] = json!(expected);
        }
        Answer::Told(answer)
    });
    let paths = args.paths.iter().filter_map(|path| {
        let clip = clip?;
        let times = path.times.clone().unwrap_or_else(|| {
            let step = clip.duration / 8.0;
            (0..=8).map(|i| step * f64::from(i)).collect()
        });
        Some(told(measure.path(
            &path.part,
            path.point.into(),
            clip,
            &times,
        )))
    });
    let capacity = args.capacity.iter().map(|vessel| {
        let parts: Vec<&str> = vessel.parts.iter().map(String::as_str).collect();
        told(measure.capacity(&parts, vessel.level))
    });
    vec![
        ("boxes", boxes.collect()),
        ("gaps", gaps.collect()),
        ("facing", facing.collect()),
        ("thickness", thickness.collect()),
        ("smoothness", smoothness.collect()),
        ("outlines", outlines.collect()),
        ("relief", relief.collect()),
        ("lines", lines.collect()),
        ("paths", paths.collect()),
        ("capacity", capacity.collect()),
    ]
}

/// Worst places of a surface that are told.
const SPOTS: usize = 3;

/// The main numbers of what is asked about shapes.
fn key_numbers(
    args: &MeasureArgs,
    measure: &Measure<'_>,
) -> c3d_project::ProjectResult<Vec<Value>> {
    let mut row = Vec::new();
    for surface in &args.smoothness {
        let shape = surface.shape.as_deref().unwrap_or_default();
        let report = measure.shape_smoothness(shape, &surface.asked())?;
        row.push(json!(report.turn));
        row.push(json!(report.edges.map(|edges| edges.sharpest)));
    }
    for outline in &args.outlines {
        let of = Of::Shape(outline.shape.as_deref().unwrap_or_default());
        let report = measure.outline(
            of,
            outline.along as usize,
            &outline.points(),
            outline.within(),
        )?;
        row.push(json!(report.most_off));
        row.push(json!(report.hollows.first().map(|hollow| hollow.depth)));
    }
    for relief in &args.relief {
        let report = measure.relief(&relief.shape, relief.from.into(), relief.to.into())?;
        row.extend([json!(report.height), json!(report.width)]);
    }
    for line in &args.lines {
        let [from, to] = [line.from, line.to].map(DVec3::from);
        let shape = line.shape.as_deref().unwrap_or_default();
        let solid = measure.shape_line(shape, from, to)?.solid;
        row.push(match &line.expect {
            Some(expected) => brief::most_off(&solid, expected, from.distance(to))
                .map_or(json!("missed"), |off| json!(off)),
            None => json!(solid.first().map(|piece| piece.from_to[0])),
        });
    }
    Ok(row)
}

/// Most combinations of parameters that are compared at once.
const TRIED: usize = 24;

/// Answer questions about shapes for all combinations of some parameters, in a table with the
/// main numbers.
fn compare(args: &MeasureArgs, measure: &mut Measure<'_>, finest: f64) -> ToolResult {
    let only_shapes = args.gaps.is_empty()
        && args.facing.is_empty()
        && args.boxes.is_empty()
        && args.thickness.is_empty()
        && args.paths.is_empty()
        && args.capacity.is_empty()
        && args.lines.iter().all(|line| line.shape.is_some())
        && args.outlines.iter().all(|outline| outline.part.is_none())
        && args.smoothness.iter().all(|surface| surface.part.is_none());
    if !only_shapes {
        return Err(
            "`try` builds no parts: ask only for `lines`, `outlines`, `smoothness`, and `relief` \
             of a `shape`, which is one of the recipe's `shapes`"
                .into(),
        );
    }
    let mut sets = vec![Map::new()];
    for (name, values) in &args.tried {
        let values = match values.as_array() {
            Some(values) if !values.is_empty() => values,
            _ => return Err(format!("`try.{name}` must be a list of values")),
        };
        if sets.len() * values.len() > TRIED {
            return Err(format!("`try` has more than {TRIED} combinations"));
        }
        let with = |set: &Map<String, Value>, value: &Value| {
            let mut set = set.clone();
            set.insert(name.clone(), value.clone());
            set
        };
        sets = sets
            .iter()
            .flat_map(|set| values.iter().map(|value| with(set, value)))
            .collect();
    }
    let mut columns: Vec<String> = args.tried.keys().cloned().collect();
    let several = |count: usize, i: usize| (count > 1).then(|| format!("[{i}]"));
    let mut add = |what: &str, count: usize, numbers: &[&str]| {
        for i in 0..count {
            let what = format!("{what}{}", several(count, i).unwrap_or_default());
            columns.extend(numbers.iter().map(|number| format!("{what}.{number}")));
        }
    };
    add("smoothness", args.smoothness.len(), &["turn", "edge"]);
    add("outlines", args.outlines.len(), &["most_off", "hollow"]);
    add("relief", args.relief.len(), &["height", "width"]);
    for (i, line) in args.lines.iter().enumerate() {
        let name = match &line.name {
            Some(Value::String(name)) => name.clone(),
            Some(name) => name.to_string(),
            None => format!("lines[{i}]"),
        };
        let what = if line.expect.is_some() {
            "off"
        } else {
            "entered"
        };
        columns.push(format!("{name}.{what}"));
    }
    let mut rows = Vec::new();
    for set in &sets {
        measure.try_parameters(set).map_err(|err| err.to_string())?;
        let mut row: Vec<Value> = set.values().cloned().collect();
        row.extend(key_numbers(args, measure).unwrap_or_else(|err| vec![json!(err.to_string())]));
        rows.push(row);
    }
    // What is nowhere needs no column, such as edges.
    let empty = |k: usize| {
        rows.iter()
            .all(|row| row.get(k).is_some_and(Value::is_null))
    };
    let empty: Vec<usize> = (0..columns.len()).filter(|k| empty(*k)).collect();
    for k in empty.into_iter().rev() {
        columns.remove(k);
        for row in &mut rows {
            row.remove(k);
        }
    }
    let mut value = json!({ "columns": columns, "rows": rows });
    brief::round(&mut value["rows"], finest);
    // A row each, to read it as a table.
    let rows = value["rows"].as_array().into_iter().flatten();
    let rows: Vec<String> = rows.map(Value::to_string).collect();
    Ok(vec![text(format!(
        "{}\n{}",
        value["columns"],
        rows.join("\n")
    ))])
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
    brief::round(&mut value, ANY);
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
    separate: Option<bool>,
}

fn export(args: ExportArgs) -> ToolResult {
    let separate = args.separate.unwrap_or(true);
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
            .export_gltf_with(&args.path, separate)
            .map(|report| format!(", animations: {}", report.animation_count)),
        Some("usda") => project
            .export_usd_with(&args.path, clip.as_ref(), separate)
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
    let mut content = vec![text(format!("wrote {}{detail}", args.path.display()))];
    if matches!(extension, Some("glb" | "usda")) {
        let boxes = project
            .node_boxes(separate)
            .map_err(|err| err.to_string())?;
        if !boxes.is_empty() {
            let size = |size: [f64; 3]| {
                let mut size = json!(size);
                brief::round(&mut size, ANY);
                size
            };
            let lines = boxes.iter().take(LISTED).map(|node| {
                let name = node.name.as_deref().unwrap_or("a node without a name");
                format!("`{name}` {}, alone {}", size(node.whole), size(node.own))
            });
            let lines = lines.collect::<Vec<_>>().join("\n");
            let more = match boxes.len().saturating_sub(LISTED) {
                0 => String::new(),
                count => format!("\nand {count} more"),
            };
            content.push(text(format!(
                "Size of nodes with the nodes in them, where that makes them larger, in meters \
                 at the start:\n{lines}{more}"
            )));
        }
    }
    Ok(content)
}
