use std::path::{Path, PathBuf};

use base64::Engine;
use c3d_core::math::{Quat, Vec3};
use c3d_core::{EntityId, UlidGenerator};
use c3d_project::{Focus, ModelBuildReport, Project, Recipe, View};
use c3d_scene_ops::{apply_operations, SceneOperation};
use c3d_scene_schema::Transform;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

const REFERENCE: &str = include_str!("recipe-reference.md");

pub const INSTRUCTIONS: &str = "\
Create3D models 3D objects from JSON recipes. Work in a loop: call `recipe_reference` once, \
`model_build` a recipe, look at the returned image and measurements, then correct it with \
`model_set_parameters` or another `model_build` under the same name. `render` shows other \
angles; `mesh_import` brings in existing meshes to modify; `export` writes GLB or USD. `project` is a directory path, created on first build.";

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
            "Recipe format: primitives, booleans, arrays, expressions. Read before modeling.",
            true,
            json!({}),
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
                "views": views, "size": size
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
                "views": views, "size": size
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
            "Render the scene's meshes from one or more angles.",
            true,
            json!({ "project": project, "views": views, "size": size, "focus": {
                "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4,
                "description": "Zoom in on [x, y, z, radius] in meters. Default: the whole scene"
            } }),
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
            "Place a .glb or .gltf file in the scene as is, with its materials. To modify the \
             geometry use mesh_import. Creates the project if missing.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        ),
        tool(
            "export",
            "Write the scene to a .glb or .usda file, replacing the file if it exists.",
            false,
            json!({ "project": project, "path": { "type": "string" } }),
            &["project", "path"]
        )
    ])
}

/// Run a tool. `None` means there is no tool with that name.
pub fn call(name: &str, arguments: Value) -> Option<ToolResult> {
    Some(match name {
        "recipe_reference" => Ok(vec![text(REFERENCE)]),
        "model_build" => parse(arguments).and_then(model_build),
        "model_set_parameters" => parse(arguments).and_then(model_set_parameters),
        "model_get" => parse(arguments).and_then(model_get),
        "scene_list" => parse(arguments).and_then(scene_list),
        "entity_transform" => parse(arguments).and_then(entity_transform),
        "entity_delete" => parse(arguments).and_then(entity_delete),
        "render" => parse(arguments).and_then(render),
        "mesh_import" => parse(arguments).and_then(mesh_import),
        "image_import" => parse(arguments).and_then(image_import),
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
}

impl Camera {
    fn new(views: Option<Vec<String>>, size: Option<u32>) -> Self {
        Self {
            views: views
                .unwrap_or_else(|| ["iso", "front", "right", "top"].map(String::from).into()),
            size: size.unwrap_or(384),
            focus: None,
        }
    }

    fn views(&self) -> Result<Vec<View>, String> {
        self.views
            .iter()
            .map(|name| {
                View::parse(name).ok_or_else(|| {
                    format!(
                        "unknown view `{name}`; use {}, or orbit:<azimuth>:<elevation>",
                        View::NAMES.join(", ")
                    )
                })
            })
            .collect()
    }

    fn shoot(&self, project: &Project) -> ToolResult {
        let png = project
            .render_preview(&self.views()?, self.size, self.focus)
            .map_err(|err| err.to_string())?;
        Ok(vec![
            text(format!("Views: {}", self.views.join(", "))),
            json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(png),
                "mimeType": "image/png"
            }),
        ])
    }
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
    match camera.shoot(project) {
        Ok(images) => content.extend(images),
        Err(message) => content.push(text(format!("Built, but not rendered: {message}"))),
    }
    Ok(content)
}

fn summary(report: &ModelBuildReport) -> Result<String, String> {
    let mut value = serde_json::to_value(report).map_err(|err| err.to_string())?;
    round(&mut value);
    serde_json::to_string_pretty(&value).map_err(|err| err.to_string())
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
                "translation": t.translation.to_array(),
                "rotation": degrees(t.rotation),
                "scale": t.scale.to_array(),
            })
        })
        .collect();
    let models = project.model_names().map_err(|err| err.to_string())?;
    let mut value = json!({ "models": models, "meshes": project.solid_names(), "images": project.image_names(), "entities": entities });
    round(&mut value);
    Ok(vec![text(value.to_string())])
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
}

fn render(args: RenderArgs) -> ToolResult {
    let mut camera = Camera::new(args.views, args.size);
    camera.focus = args.focus.map(|[x, y, z, radius]| Focus {
        center: Vec3::new(x, y, z),
        radius,
    });
    camera.shoot(&open(&args.project)?)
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
    Ok(vec![text(format!(
        "imported {} entities, {} meshes",
        report.entity_count,
        report.mesh_assets.len()
    ))])
}

fn export(args: FileArgs) -> ToolResult {
    let project = open(&args.project)?;
    let extension = args.path.extension().and_then(|e| e.to_str());
    match extension {
        Some("glb") => project.export_gltf(&args.path).map(|_| ()),
        Some("usda") => project.export_usd(&args.path).map(|_| ()),
        _ => return Err("path must end in .glb or .usda".into()),
    }
    .map_err(|err| err.to_string())?;
    Ok(vec![text(format!("wrote {}", args.path.display()))])
}
