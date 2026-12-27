use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use c3d_asset_db::AssetKind;
use c3d_asset_material::{MaterialAsset, MaterialAssetData, MaterialGraphData};
use c3d_asset_mesh::MeshAsset;
use c3d_core::math::Mat4;
use c3d_core::{AssetId, EntityId, UlidGenerator};
use c3d_render_cpu::{render_png, Focus, Instance, Surface, TextureImage, View};
use c3d_scene_ops::{apply_operations, SceneOperation};
use c3d_scene_schema::{MaterialBinding, MeshRef, Name, Transform};
use c3d_solid::{build_recipe, BuiltPart, PartReport, Recipe, TextureSource};
use serde::{Deserialize, Serialize};

use crate::error::{ProjectError, ProjectResult};
use crate::solid_source::matrix as local_matrix;
use crate::Project;

/// Result of building a parametric model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelBuildReport {
    /// Model name.
    pub model: String,
    /// Entity that groups the parts; move this to move the model.
    pub root: EntityId,
    /// Per-part measurements, in part-local coordinates.
    pub parts: Vec<ModelPartReport>,
}

/// Result of building one part.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelPartReport {
    /// Part name.
    pub name: String,
    /// Scene entity holding the part.
    pub entity_id: EntityId,
    /// Measurements and warnings.
    #[serde(flatten)]
    pub report: PartReport,
}

/// Saved source of a model: the recipe plus the entities it owns.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ModelDocument {
    version: u32,
    recipe: Recipe,
    root: EntityId,
    parts: BTreeMap<String, EntityId>,
}

impl Project {
    /// Build a recipe into the scene and save its source under `models/`.
    ///
    /// A model with the same name is updated in place: entity ids and any
    /// transforms set since the last build survive. Nothing changes on error.
    pub fn build_model(
        &mut self,
        ids: &mut UlidGenerator,
        recipe: &Recipe,
    ) -> ProjectResult<ModelBuildReport> {
        let path = self.model_path(&recipe.name)?;
        let previous = if path.is_file() {
            Some(self.model_document(&recipe.name)?)
        } else {
            None
        };
        let built = build_recipe(recipe, &self.solid_source())
            .map_err(|err| ProjectError::Recipe(err.to_string()))?;

        for part in &built {
            if let Some(TextureSource::Image(name)) =
                part.surface.texture.as_ref().map(|t| &t.source)
            {
                self.source_image(name)?;
            }
        }

        let mut operations = Vec::new();
        let root = previous
            .as_ref()
            .map(|doc| doc.root)
            .filter(|id| self.scene().contains(*id))
            .unwrap_or_else(|| {
                let id = ids.next_entity_id();
                operations.push(create(id, None, &recipe.name, None));
                id
            });
        let old_parts = previous.map(|doc| doc.parts).unwrap_or_default();
        let mut parts = BTreeMap::new();
        let mut reports = Vec::new();
        for part in &built {
            let existing = old_parts
                .get(&part.name)
                .copied()
                .filter(|id| self.scene().contains(*id));
            let assets = existing.and_then(|id| {
                let entity = self.scene().get(id)?;
                Some((
                    entity.mesh_ref.as_ref()?.asset_id,
                    entity.material_binding.as_ref()?.material_id,
                ))
            });
            let (mesh_id, material_id) = self.store_part(ids, &recipe.name, part, assets)?;
            let entity_id = match existing {
                Some(entity_id) => {
                    if assets.is_none() {
                        operations.push(SceneOperation::SetMeshRef {
                            entity_id,
                            mesh_ref: MeshRef::new(mesh_id),
                        });
                        operations.push(SceneOperation::SetMaterialBinding {
                            entity_id,
                            material_binding: MaterialBinding::new(material_id),
                        });
                    }
                    entity_id
                }
                None => {
                    let id = ids.next_entity_id();
                    let refs = Some((mesh_id, material_id));
                    operations.push(create(id, Some(root), &part.name, refs));
                    id
                }
            };
            parts.insert(part.name.clone(), entity_id);
            reports.push(ModelPartReport {
                name: part.name.clone(),
                entity_id,
                report: part.report.clone(),
            });
        }
        for (name, id) in &old_parts {
            if !parts.contains_key(name) {
                operations.extend(self.delete_operations(*id));
            }
        }
        apply_operations(self.scene_mut(), &operations)?;

        let document = ModelDocument {
            version: 1,
            recipe: recipe.clone(),
            root,
            parts,
        };
        let json = serde_json::to_string_pretty(&document)
            .map_err(|err| ProjectError::Recipe(err.to_string()))?;
        fs::create_dir_all(self.root().join("models"))?;
        fs::write(path, json)?;
        self.save()?;
        Ok(ModelBuildReport {
            model: recipe.name.clone(),
            root,
            parts: reports,
        })
    }

    /// Check a recipe that is about to start a new project, before creating it.
    pub fn check_first_recipe(recipe: &Recipe) -> ProjectResult<()> {
        recipe
            .parts(&|name| {
                Err(format!(
                    "no imported mesh named `{name}`; the project does not exist yet, \
                     so import the mesh first"
                ))
            })
            .map_err(|err| ProjectError::Recipe(err.to_string()))?
            .iter()
            .filter_map(|part| part.surface.texture.as_ref())
            .find_map(|texture| match &texture.source {
                TextureSource::Image(name) => Some(name),
                TextureSource::Pattern(..) => None,
            })
            .map_or(Ok(()), |name| {
                Err(ProjectError::Recipe(format!(
                    "no imported image named `{name}`; the project does not exist yet, \
                     so import the image first"
                )))
            })
    }

    /// Load the recipe a model was built from.
    pub fn model_recipe(&self, name: &str) -> ProjectResult<Recipe> {
        Ok(self.model_document(name)?.recipe)
    }

    /// Names of the models stored in the project.
    pub fn model_names(&self) -> ProjectResult<Vec<String>> {
        let dir = self.root().join("models");
        let mut names = Vec::new();
        if dir.is_dir() {
            for entry in fs::read_dir(dir)? {
                let file = entry?.file_name().to_string_lossy().into_owned();
                if let Some(name) = file.strip_suffix(".c3dmodel.json") {
                    names.push(name.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }

    /// Delete an entity together with everything below it.
    pub fn delete_entity_tree(&mut self, entity_id: EntityId) -> ProjectResult<usize> {
        let operations = self.delete_operations(entity_id);
        if operations.is_empty() {
            return Err(c3d_scene_doc::SceneError::EntityNotFound(entity_id).into());
        }
        apply_operations(self.scene_mut(), &operations)?;
        Ok(operations.len())
    }

    /// Render the mesh entities of the scene to a PNG without a GPU.
    ///
    /// Without a `focus`, the whole scene is framed.
    pub fn render_preview(
        &self,
        views: &[View],
        size: u32,
        focus: Option<Focus>,
    ) -> ProjectResult<Vec<u8>> {
        let mut surfaces: HashMap<AssetId, Arc<Surface>> = HashMap::new();
        let plain = Arc::new(Surface::default());
        let mut instances = Vec::new();
        for entity in self.scene().entities() {
            let Some(mesh_ref) = &entity.mesh_ref else {
                continue;
            };
            let surface = match &entity.material_binding {
                None => plain.clone(),
                Some(binding) => match surfaces.get(&binding.material_id) {
                    Some(surface) => surface.clone(),
                    None => {
                        let surface = Arc::new(self.preview_surface(binding.material_id)?);
                        surfaces.insert(binding.material_id, surface.clone());
                        surface
                    }
                },
            };
            instances.push(Instance {
                mesh: self.mesh_asset(mesh_ref.asset_id)?,
                transform: self.world_matrix(entity.id),
                surface,
            });
        }
        render_png(&instances, views, size, focus)
            .map_err(|err| ProjectError::Render(err.to_string()))
    }

    fn preview_surface(&self, material_id: AssetId) -> ProjectResult<Surface> {
        let material = self
            .material_asset(material_id)?
            .resolved()
            .map_err(|err| ProjectError::Material(err.to_string()))?;
        let texture = match material.base_color_texture {
            None => None,
            Some(id) => {
                let image = image::load_from_memory(&self.texture_bytes(id)?)
                    .map_err(|err| ProjectError::Render(err.to_string()))?;
                Some(Arc::new(TextureImage::new(&image.to_rgb8())))
            }
        };
        let [r, g, b, _] = material.base_color;
        Ok(Surface {
            color: [r, g, b],
            metallic: material.metallic,
            roughness: material.roughness,
            emissive: material.emissive,
            texture,
        })
    }

    pub(crate) fn world_matrix(&self, entity_id: EntityId) -> Mat4 {
        let mut matrix = Mat4::IDENTITY;
        let mut next = Some(entity_id);
        while let Some(entity) = next.and_then(|id| self.scene().get(id)) {
            matrix = local_matrix(entity.transform) * matrix;
            next = entity.parent;
        }
        matrix
    }

    fn store_part(
        &mut self,
        ids: &mut UlidGenerator,
        model: &str,
        part: &BuiltPart,
        existing: Option<(AssetId, AssetId)>,
    ) -> ProjectResult<(AssetId, AssetId)> {
        let surface = &part.surface;
        let material = MaterialAssetData {
            version: 1,
            base_color: surface.color,
            base_color_texture: self.part_texture(ids, model, part)?,
            metallic: surface.metallic,
            roughness: surface.roughness,
            emissive: surface.emissive,
            graph: Some(MaterialGraphData::from_base_color(surface.color)),
        };
        if let Some((mesh_id, material_id)) = existing {
            let bytes =
                MeshAsset::encode(&part.mesh).map_err(|err| ProjectError::Mesh(err.to_string()))?;
            self.assets_mut().replace_blob(mesh_id, &bytes)?;
            let bytes = MaterialAsset::encode(&material)
                .map_err(|err| ProjectError::Material(err.to_string()))?;
            self.assets_mut().replace_blob(material_id, &bytes)?;
            return Ok((mesh_id, material_id));
        }
        let label = format!("{model}/{}", part.name);
        let mesh_id = self.store_mesh(ids, format!("{label}-mesh"), part.mesh.clone())?;
        let material_id = self.store_material(ids, format!("{label}-material"), material)?;
        Ok((mesh_id, material_id))
    }

    /// Texture asset for a part: an imported image, or its baked pattern.
    fn part_texture(
        &mut self,
        ids: &mut UlidGenerator,
        model: &str,
        part: &BuiltPart,
    ) -> ProjectResult<Option<AssetId>> {
        let Some(texture) = &part.surface.texture else {
            return Ok(None);
        };
        let (pattern, colors) = match &texture.source {
            TextureSource::Image(name) => return self.source_image(name).map(Some),
            TextureSource::Pattern(pattern, colors) => (pattern, *colors),
        };
        let mut png = std::io::Cursor::new(Vec::new());
        pattern
            .bake(colors)
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|err| ProjectError::Material(err.to_string()))?;
        let label = format!("{model}/{}-texture", part.name);
        self.put_texture(ids, &label, png.get_ref(), "image/png")
            .map(Some)
    }

    /// Store texture bytes under a name, replacing what the name held before.
    pub(crate) fn put_texture(
        &mut self,
        ids: &mut UlidGenerator,
        label: &str,
        bytes: &[u8],
        mime_type: &str,
    ) -> ProjectResult<AssetId> {
        let id = self
            .assets()
            .records()
            .find(|r| r.kind == AssetKind::Texture && r.name == label)
            .map_or_else(|| ids.next_asset_id(), |record| record.id);
        self.assets_mut()
            .insert(id, AssetKind::Texture, label, bytes, Some(mime_type.into()))?;
        Ok(id)
    }

    /// Children first, as the scene refuses to orphan entities.
    fn delete_operations(&self, entity_id: EntityId) -> Vec<SceneOperation> {
        let Some(entity) = self.scene().get(entity_id) else {
            return Vec::new();
        };
        let mut operations: Vec<_> = entity
            .children
            .iter()
            .flat_map(|child| self.delete_operations(*child))
            .collect();
        operations.push(SceneOperation::DeleteEntity {
            snapshot: entity.snapshot(),
        });
        operations
    }

    fn model_document(&self, name: &str) -> ProjectResult<ModelDocument> {
        let path = self.model_path(name)?;
        if !path.is_file() {
            return Err(ProjectError::Recipe(format!(
                "no model named `{name}`; models in this project: [{}]",
                self.model_names()?.join(", ")
            )));
        }
        serde_json::from_str(&fs::read_to_string(&path)?)
            .map_err(|err| ProjectError::Recipe(format!("{}: {err}", path.display())))
    }

    /// Model names become file names, so only portable ones are accepted.
    fn model_path(&self, name: &str) -> ProjectResult<PathBuf> {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(ProjectError::Recipe(format!(
                "model name `{name}` must be 1-64 letters, digits, `-` or `_`"
            )));
        }
        Ok(self
            .root()
            .join("models")
            .join(format!("{name}.c3dmodel.json")))
    }
}

fn create(
    entity_id: EntityId,
    parent: Option<EntityId>,
    name: &str,
    assets: Option<(AssetId, AssetId)>,
) -> SceneOperation {
    SceneOperation::CreateEntity {
        entity_id,
        parent,
        name: Some(Name::new(name)),
        transform: Transform::IDENTITY,
        mesh_ref: assets.map(|(mesh, _)| MeshRef::new(mesh)),
        material_binding: assets.map(|(_, material)| MaterialBinding::new(material)),
        point_cloud_ref: None,
        gaussian_splat_ref: None,
        robot_root: None,
        robot_link: None,
        robot_joint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::math::Vec3;
    use serde_json::json;

    fn recipe(width: f64, parts: &[&str]) -> Recipe {
        let parts: Vec<_> = parts
            .iter()
            .map(|name| {
                json!({ "name": name, "resolution": 16,
                    "shape": { "op": "box", "size": ["=width", 0.1, 0.1] } })
            })
            .collect();
        Recipe::from_value(json!({
            "name": "beam", "parameters": { "width": width }, "parts": parts
        }))
        .expect("recipe")
    }

    #[test]
    fn rebuilding_updates_in_place_and_keeps_edits() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let first = project
            .build_model(&mut ids, &recipe(1.0, &["a", "b"]))
            .expect("build");
        let (a, b) = (first.parts[0].entity_id, first.parts[1].entity_id);
        let moved = Transform {
            translation: Vec3::new(0.0, 3.0, 0.0),
            ..Transform::IDENTITY
        };
        project.scene_mut().set_transform(a, moved).expect("move");
        project.save().expect("save");

        let mut project = Project::open(temp.path()).expect("reopen");
        let second = project
            .build_model(&mut ids, &recipe(2.0, &["a", "c"]))
            .expect("rebuild");
        assert_eq!(second.root, first.root);
        assert_eq!(second.parts[0].entity_id, a);
        let entity = project.scene().get(a).expect("kept");
        assert_eq!(entity.transform, moved);
        assert!(!project.scene().contains(b), "dropped part is removed");
        assert_eq!(project.scene().entity_count(), 3);
        let mesh = project
            .mesh_asset(entity.mesh_ref.as_ref().expect("mesh").asset_id)
            .expect("mesh");
        let (min, max) = mesh.local_bounds().expect("bounds");
        assert!((max[0] - min[0] - 2.0).abs() < 1e-5);
        assert_eq!(project.model_names().expect("names"), ["beam"]);
    }

    #[test]
    fn failed_builds_change_nothing() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        project
            .build_model(&mut ids, &recipe(1.0, &["a"]))
            .expect("build");
        let before = project.scene().clone();
        project
            .build_model(&mut ids, &recipe(-1.0, &["a", "b"]))
            .expect_err("negative size");
        assert_eq!(*project.scene(), before);
        let saved = project.model_recipe("beam").expect("recipe");
        assert_eq!(saved, recipe(1.0, &["a"]));
    }

    #[test]
    fn model_names_cannot_escape_the_project() {
        let temp = tempfile::tempdir().expect("tempdir");
        let project = Project::create(temp.path(), "t").expect("project");
        assert!(project.model_recipe("../manifest").is_err());
    }

    #[test]
    fn deleting_a_model_root_removes_its_parts() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let built = project
            .build_model(&mut ids, &recipe(1.0, &["a", "b"]))
            .expect("build");
        assert_eq!(project.delete_entity_tree(built.root).expect("delete"), 3);
        assert_eq!(project.scene().entity_count(), 0);
        // The recipe is still there, so the model can come back.
        project
            .build_model(&mut ids, &recipe(1.0, &["a", "b"]))
            .expect("rebuild");
        assert_eq!(project.scene().entity_count(), 3);
    }

    #[test]
    fn surfaces_survive_glb_round_trip_and_rebuilds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let label = temp.path().join("label.png");
        image::RgbImage::from_pixel(4, 2, image::Rgb([255, 0, 0]))
            .save(&label)
            .expect("image");
        assert_eq!(
            project
                .import_image(&mut ids, "label", &label)
                .expect("import"),
            (4, 2)
        );
        let recipe = |texture: serde_json::Value| {
            Recipe::from_value(json!({ "name": "m", "resolution": 16, "parts": [
                { "name": "wood", "metallic": 0.25, "roughness": 0.5, "texture": texture,
                  "shape": { "op": "box", "size": [1, 1, 1] } },
                { "name": "lamp", "emissive": [1, 0.5, 0],
                  "shape": { "op": "sphere", "radius": 0.2, "at": [0, 1, 0] } }
            ]}))
            .expect("recipe")
        };
        let built = project
            .build_model(&mut ids, &recipe(json!({ "pattern": "wood", "size": 0.5 })))
            .expect("build");
        let glb = temp.path().join("m.glb");
        project.export_gltf(&glb).expect("export");
        let mut copy = Project::create(temp.path().join("copy"), "c").expect("project");
        let import = copy.import_gltf(&glb, &mut ids).expect("import");
        assert_eq!(import.texture_assets.len(), 1);
        let materials: Vec<_> = import
            .material_assets
            .iter()
            .map(|id| copy.material_asset(*id).expect("material"))
            .collect();
        assert!(materials
            .iter()
            .any(|m| m.metallic == 0.25 && m.roughness == 0.5 && m.base_color_texture.is_some()));
        assert!(materials.iter().any(|m| m.emissive == [1.0, 0.5, 0.0]));

        // Switching to an image must not overwrite either texture asset.
        project
            .build_model(&mut ids, &recipe(json!({ "image": "label" })))
            .expect("rebuild");
        let entity = project.scene().get(built.parts[0].entity_id).expect("part");
        let material_id = entity.material_binding.as_ref().expect("bound").material_id;
        let texture = project
            .material_asset(material_id)
            .expect("material")
            .base_color_texture
            .expect("texture");
        assert_eq!(
            project.texture_bytes(texture).expect("bytes"),
            fs::read(&label).expect("file")
        );
        let error = project
            .build_model(&mut ids, &recipe(json!({ "image": "nope" })))
            .expect_err("unknown image");
        assert!(error.to_string().contains("available: [label]"), "{error}");
    }
}
