use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use c3d_animation::{Channel, Clip, Hold, Track};
use c3d_asset_db::{AssetKind, ContentHash};
use c3d_asset_material::{MaterialAsset, MaterialAssetData, MaterialGraphData};
use c3d_asset_mesh::{MeshAsset, MeshAssetData};
use c3d_core::math::{DVec3, Mat4, Vec3};
use c3d_core::{AssetId, EntityId, UlidGenerator};
use c3d_mesh_authoring::AuthoringMesh;
use c3d_render_cpu::{render_png, Focus, Instance, Look, Surface, TextureImage, View};
use c3d_scene_doc::{EntitySnapshot, SceneDoc};
use c3d_scene_ops::{apply_operations, SceneOperation};
use c3d_scene_schema::{
    MaterialBinding, MeshRef, Name, RobotJoint, RobotJointLimits, RobotJointType, Transform,
};
use c3d_solid::{
    rebuild_recipe, BuiltPart, BuiltSolid, Joint, JointKind, Part, PartReport, Recipe, Shape,
    TextureSource,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{ProjectError, ProjectResult};
use crate::pieces::Piece;
use crate::solid_source::matrix as local_matrix;
use crate::Project;

/// Two entities, and joints with factors whose values add up to 0.
pub(crate) type EntityGearing = ([EntityId; 2], Vec<(EntityId, f64)>);
/// Two pinned entities, the point, and the direction it may slide in.
pub(crate) type EntityPin = ([EntityId; 2], DVec3, Option<DVec3>);

/// Result of building a parametric model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelBuildReport {
    /// Model name.
    pub model: String,
    /// Entity that groups the parts; move this to move the model.
    pub root: EntityId,
    /// Per-part measurements, in model coordinates with every joint at 0.
    pub parts: Vec<ModelPartReport>,
    /// Names of the model's animations.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub animations: Vec<String>,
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
    /// Meshes by `Part::key`, so that building again can leave alone what did not change.
    #[serde(default, deserialize_with = "readable")]
    meshes: BTreeMap<String, StoredMesh>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pins: Vec<StoredPin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gearings: Vec<StoredGearing>,
    /// Where parts without a joint are that have a pivot of their own, against what carries them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    offsets: BTreeMap<String, [f32; 3]>,
}

/// Joints of a model that move in a fixed ratio.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredGearing {
    parts: [EntityId; 2],
    /// Joint values times these add up to 0.
    terms: Vec<(EntityId, f64)>,
}

/// A point where two parts of a model stay together while they move.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredPin {
    parts: [EntityId; 2],
    /// Relative to the model's root, with every joint at 0, as is the direction in which
    /// it may slide.
    at: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    slide: Option<[f64; 3]>,
}

/// A mesh as it was stored, relative to its pivot.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredMesh {
    /// Content hash of the asset.
    blob: String,
    report: PartReport,
}

/// Leave out meshes in the form of another version. They can be built again.
fn readable<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeMap<String, StoredMesh>, D::Error> {
    let meshes = BTreeMap::<String, serde_json::Value>::deserialize(from)?;
    let meshes = meshes.into_iter();
    Ok(meshes
        .filter_map(|(key, value)| Some((key, serde_json::from_value(value).ok()?)))
        .collect())
}

/// A mesh as it is stored, relative to the pivot of its part.
pub(crate) fn encode(mut mesh: MeshAssetData, pivot: Vec3) -> ProjectResult<Vec<u8>> {
    for position in &mut mesh.positions {
        *position = (Vec3::from(*position) - pivot).to_array();
    }
    AuthoringMesh::from_render_mesh(mesh.clone())
        .map_err(|err| ProjectError::Mesh(err.to_string()))?;
    MeshAsset::encode(&mesh).map_err(|err| ProjectError::Mesh(err.to_string()))
}

impl Project {
    /// Build a recipe into the scene and save its source under `models/`.
    ///
    /// A model with the same name is updated in place: entity ids and any
    /// transforms set since the last build survive, except that jointed parts go
    /// where their joints put them. Nothing changes on error.
    pub fn build_model(
        &mut self,
        ids: &mut UlidGenerator,
        recipe: &Recipe,
    ) -> ProjectResult<ModelBuildReport> {
        self.build_model_from(ids, recipe, &|_| None)
    }

    /// Like [`Self::build_model`], with solids that were built elsewhere, which `ready` has by
    /// their keys.
    pub fn build_model_from<'a>(
        &mut self,
        ids: &mut UlidGenerator,
        recipe: &Recipe,
        ready: &dyn Fn(&str) -> Option<&'a Piece>,
    ) -> ProjectResult<ModelBuildReport> {
        let path = self.model_path(&recipe.name)?;
        let previous = if path.is_file() {
            Some(self.model_document(&recipe.name)?)
        } else {
            None
        };
        let stored = previous.as_ref().map(|doc| &doc.meshes);
        // The meshes that are used again, by key.
        let reused: RefCell<HashMap<String, Vec<u8>>> = RefCell::default();
        let known = |key: &str| {
            if let Some(piece) = ready(key) {
                reused.borrow_mut().insert(key.into(), piece.mesh.clone());
                return Some(piece.report.clone());
            }
            let stored = stored?.get(key)?;
            let bytes = self.stored_mesh(stored)?;
            reused.borrow_mut().insert(key.into(), bytes);
            Some(stored.report.clone())
        };
        let built = rebuild_recipe(recipe, &self.solid_source(), &known)
            .map_err(|err| ProjectError::Recipe(err.to_string()))?;
        let reused = reused.into_inner();

        let (built, animations) = (built.parts, built.animations);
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
        let (old_parts, old_offsets) = previous
            .map(|doc| (doc.parts, doc.offsets))
            .unwrap_or_default();
        let kept = |name: &str| {
            old_parts
                .get(name)
                .copied()
                .filter(|id| self.scene().contains(*id))
        };
        let ids_by_name: BTreeMap<String, EntityId> = built
            .iter()
            .map(|part| {
                let id = kept(&part.name).unwrap_or_else(|| ids.next_entity_id());
                (part.name.clone(), id)
            })
            .collect();
        let parent_id = |part: &BuiltPart| match &part.parent {
            Some(parent) => ids_by_name[parent],
            None => root,
        };
        let by_name: HashMap<&str, &BuiltPart> = built
            .iter()
            .map(|part| (part.name.as_str(), part))
            .collect();

        // The scene has no operation to move an entity to another parent, so a
        // changed skeleton is taken apart and put together again.
        let rearranged = built.iter().any(|part| {
            kept(&part.name)
                .and_then(|id| self.scene().get(id))
                .is_some_and(|entity| entity.parent != Some(parent_id(part)))
        });
        let mut loose = BTreeMap::new();
        if rearranged {
            let roots = self.scene().get(root).map(|e| e.children.clone());
            for child in roots.unwrap_or_default() {
                for operation in self.delete_operations(child) {
                    if let SceneOperation::DeleteEntity { snapshot } = &operation {
                        loose.insert(snapshot.id, snapshot.clone());
                    }
                    operations.push(operation);
                }
            }
        }

        let mut changes = Vec::new();
        let mut meshes = BTreeMap::new();
        let mut offsets = BTreeMap::new();
        for part in parents_first(&built, &by_name) {
            let entity_id = ids_by_name[&part.name];
            let entity = self.scene().get(entity_id);
            let assets = entity.and_then(|entity| {
                Some((
                    entity.mesh_ref.as_ref()?.asset_id,
                    entity.material_binding.as_ref()?.material_id,
                ))
            });
            let old_joint = entity.and_then(|entity| entity.robot_joint.clone());
            let is_new = entity.is_none();

            let pivot = part.pivot.as_vec3();
            let refs = part
                .solid
                .as_ref()
                .map(|solid| self.store_part(ids, &recipe.name, part, solid, &reused, assets))
                .transpose()?;
            if let (Some(solid), Some((mesh, _))) = (&part.solid, refs) {
                let record = self.assets().get(mesh);
                let blob = record.map(|record| record.content_hash.to_hex());
                let report = solid.report.clone();
                let stored = blob.map(|blob| (solid.key.clone(), StoredMesh { blob, report }));
                meshes.extend(stored);
            }
            if is_new {
                let parent = parent_id(part);
                operations.push(create(entity_id, Some(parent), &part.name, refs));
            } else {
                if let Some(mut snapshot) = loose.remove(&entity_id) {
                    snapshot.parent = Some(parent_id(part));
                    operations.push(restore(snapshot));
                }
                if assets != refs {
                    changes.push(SceneOperation::RestoreMeshRef {
                        entity_id,
                        mesh_ref: refs.map(|(mesh, _)| MeshRef::new(mesh)),
                    });
                    changes.push(SceneOperation::RestoreMaterialBinding {
                        entity_id,
                        material_binding: refs.map(|(_, material)| MaterialBinding::new(material)),
                    });
                }
            }

            let carrier = part.parent.as_deref().map(|name| by_name[name]);
            let origin = pivot - carrier.map_or(Vec3::ZERO, |p| p.pivot.as_vec3());
            if let Some(joint) = &part.joint {
                let robot_joint =
                    robot_joint(&recipe.name, part, joint, origin, old_joint.as_ref());
                changes.push(SceneOperation::SetTransform {
                    entity_id,
                    transform: robot_joint.motion_transform(),
                });
                changes.push(SceneOperation::SetRobotJoint {
                    entity_id,
                    robot_joint,
                });
            } else {
                let offset = (origin != Vec3::ZERO).then(|| origin.to_array());
                // Otherwise it stays where the user may have put it.
                let moved = offset.as_ref() != old_offsets.get(&part.name);
                if old_joint.is_some() {
                    changes.push(SceneOperation::RestoreRobotJoint {
                        entity_id,
                        robot_joint: None,
                    });
                }
                if old_joint.is_some() || moved || (is_new && offset.is_some()) {
                    changes.push(SceneOperation::SetTransform {
                        entity_id,
                        transform: Transform {
                            translation: origin,
                            ..Transform::IDENTITY
                        },
                    });
                }
                offsets.extend(offset.map(|offset| (part.name.clone(), offset)));
            }
        }
        if rearranged {
            // Things the user attached stay with what they were attached to.
            for (name, id) in &old_parts {
                if !ids_by_name.contains_key(name) {
                    loose.remove(id);
                }
            }
            let mut present: std::collections::HashSet<EntityId> =
                ids_by_name.values().copied().chain([root]).collect();
            loop {
                let next = loose
                    .values()
                    .find(|s| s.parent.is_some_and(|id| present.contains(&id)))
                    .map(|s| s.id);
                let Some(snapshot) = next.and_then(|id| loose.remove(&id)) else {
                    break;
                };
                present.insert(snapshot.id);
                operations.push(restore(snapshot));
            }
        } else {
            // A part that goes takes along the parts that it carries.
            let mut gone = std::collections::HashSet::new();
            for (name, id) in &old_parts {
                if !ids_by_name.contains_key(name) {
                    let deleted = self.delete_operations(*id).into_iter();
                    operations.extend(deleted.filter(|operation| match operation {
                        SceneOperation::DeleteEntity { snapshot } => gone.insert(snapshot.id),
                        _ => true,
                    }));
                }
            }
        }
        operations.extend(changes);
        apply_operations(self.scene_mut(), &operations)?;

        let clips: Vec<Clip> = animations
            .into_iter()
            .map(|clip| Clip {
                name: format!("{}.{}", recipe.name, clip.name),
                duration: clip.duration,
                tracks: clip
                    .tracks
                    .into_iter()
                    .map(|track| Track {
                        target: ids_by_name[&track.target],
                        interpolation: track.interpolation,
                        keys: track.keys,
                    })
                    .collect(),
                holds: clip
                    .holds
                    .into_iter()
                    .map(|hold| Hold {
                        target: ids_by_name[&hold.target],
                        by: ids_by_name[&hold.by],
                        from: hold.from,
                        to: hold.to,
                    })
                    .collect(),
                paths: clip
                    .paths
                    .into_iter()
                    .map(|path| Channel {
                        entity: ids_by_name[&path.entity],
                        times: path.times,
                        values: path.values,
                        step: path.step,
                    })
                    .collect(),
            })
            .collect();
        let clip_names = clips.iter().map(|clip| clip.name.clone()).collect();
        self.store_model_clips(&recipe.name, clips)?;
        let reports = built
            .iter()
            .filter_map(|part| {
                Some(ModelPartReport {
                    name: part.name.clone(),
                    entity_id: ids_by_name[&part.name],
                    report: part.solid.as_ref()?.report.clone(),
                })
            })
            .collect();
        let pins = built
            .iter()
            .flat_map(|part| part.pins.iter().map(move |pin| (part, pin)))
            .map(|(part, pin)| StoredPin {
                parts: [ids_by_name[&part.name], ids_by_name[&pin.to]],
                at: pin.at.to_array(),
                slide: pin.slide.map(|slide| slide.to_array()),
            })
            .collect();
        let gearings = built
            .iter()
            .flat_map(|part| part.gearings.iter().map(move |gearing| (part, gearing)))
            .map(|(part, gearing)| StoredGearing {
                parts: [ids_by_name[&part.name], ids_by_name[&gearing.to]],
                terms: gearing
                    .terms
                    .iter()
                    .map(|(name, factor)| (ids_by_name[name], *factor))
                    .collect(),
            })
            .collect();
        let parts = ids_by_name;

        let document = ModelDocument {
            version: 1,
            recipe: recipe.clone(),
            root,
            parts,
            meshes,
            pins,
            gearings,
            offsets,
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
            animations: clip_names,
        })
    }

    /// Where parts of models are pinned to each other, as pairs of entities, with the point
    /// and the direction it may slide in, in the world with every joint at 0.
    pub(crate) fn pins(&self, rest: &SceneDoc) -> ProjectResult<Vec<EntityPin>> {
        let mut pins = Vec::new();
        for name in self.model_names()? {
            let document = self.model_document(&name)?;
            let place = world_matrix(rest, document.root).as_dmat4();
            pins.extend(
                document
                    .pins
                    .into_iter()
                    .filter(|pin| pin.parts.iter().all(|part| rest.contains(*part)))
                    .map(|pin| {
                        let slide = pin
                            .slide
                            .map(|slide| place.transform_vector3(slide.into()).normalize_or_zero());
                        (pin.parts, place.transform_point3(pin.at.into()), slide)
                    }),
            );
        }
        Ok(pins)
    }

    /// Joints of models that move in a fixed ratio, as pairs of parts and what adds up to 0.
    pub(crate) fn gearings(&self, rest: &SceneDoc) -> ProjectResult<Vec<EntityGearing>> {
        let mut gearings = Vec::new();
        for name in self.model_names()? {
            let stored = self.model_document(&name)?.gearings.into_iter();
            let there = |id: &EntityId| rest.contains(*id);
            gearings.extend(
                stored
                    .filter(|gearing| gearing.parts.iter().all(there))
                    .filter(|gearing| gearing.terms.iter().all(|(id, _)| there(id)))
                    .map(|gearing| (gearing.parts, gearing.terms)),
            );
        }
        Ok(gearings)
    }

    /// The solids of a model as they were stored.
    pub fn pieces(&self, model: &str) -> ProjectResult<Vec<Piece>> {
        let meshes = self.model_document(model)?.meshes.into_iter();
        let pieces = meshes.filter_map(|(key, stored)| {
            let mesh = self.stored_mesh(&stored)?;
            let report = stored.report;
            Some(Piece { key, report, mesh })
        });
        Ok(pieces.collect())
    }

    /// Check a recipe that is about to start a new project, before creating it.
    pub fn check_first_recipe(recipe: &Recipe) -> ProjectResult<()> {
        Self::first_parts(recipe).map(drop)
    }

    /// Parts of a recipe that starts a new project.
    pub(crate) fn first_parts(recipe: &Recipe) -> ProjectResult<Vec<Part>> {
        let parts = recipe
            .parts(&|name| {
                Err(format!(
                    "no imported mesh named `{name}`; the project does not exist yet, \
                     so import the mesh first"
                ))
            })
            .map_err(|err| ProjectError::Recipe(err.to_string()))?;
        recipe
            .animations(&parts)
            .map_err(|err| ProjectError::Recipe(err.to_string()))?;
        parts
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
            })?;
        Ok(parts)
    }

    /// Load the recipe a model was built from.
    pub fn model_recipe(&self, name: &str) -> ProjectResult<Recipe> {
        Ok(self.model_document(name)?.recipe)
    }

    /// The exact shape of a part that a recipe describes, and the point that is the origin of its
    /// entity. None for others.
    pub(crate) fn model_shape(&self, entity: EntityId) -> ProjectResult<Option<(Shape, DVec3)>> {
        for model in self.model_names()? {
            let document = self.model_document(&model)?;
            let Some((name, _)) = document.parts.iter().find(|(_, id)| **id == entity) else {
                continue;
            };
            let parts = (document.recipe)
                .parts(&self.solid_source())
                .map_err(|err| ProjectError::Recipe(err.to_string()))?;
            let part = parts.into_iter().find(|part| part.name == *name);
            return Ok(part.and_then(|part| Some((part.shape?, part.pivot))));
        }
        Ok(None)
    }

    /// The entity that groups the parts of a model.
    pub(crate) fn model_root(&self, name: &str) -> ProjectResult<EntityId> {
        Ok(self.model_document(name)?.root)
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
        look: Look,
    ) -> ProjectResult<Vec<u8>> {
        let instances: Vec<_> = self
            .preview_instances()?
            .into_iter()
            .map(|(_, instance)| instance)
            .collect();
        render_png(&instances, views, size, focus, look)
            .map_err(|err| ProjectError::Render(err.to_string()))
    }

    /// Mesh entities ready to render.
    pub(crate) fn preview_instances(&self) -> ProjectResult<Vec<(EntityId, Instance)>> {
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
            let instance = Instance {
                mesh: Arc::new(self.mesh_asset(mesh_ref.asset_id)?),
                transform: world_matrix(self.scene(), entity.id),
                surface,
            };
            instances.push((entity.id, instance));
        }
        Ok(instances)
    }

    pub(crate) fn preview_surface(&self, material_id: AssetId) -> ProjectResult<Surface> {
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
        let [r, g, b, opacity] = material.base_color;
        Ok(Surface {
            color: [r, g, b],
            metallic: material.metallic,
            roughness: material.roughness,
            emissive: material.emissive,
            opacity,
            texture,
        })
    }

    fn store_part(
        &mut self,
        ids: &mut UlidGenerator,
        model: &str,
        part: &BuiltPart,
        solid: &BuiltSolid,
        reused: &HashMap<String, Vec<u8>>,
        existing: Option<(AssetId, AssetId)>,
    ) -> ProjectResult<(AssetId, AssetId)> {
        let surface = &part.surface;
        let bytes = match &solid.mesh {
            None => reused[&solid.key].clone(),
            Some(mesh) => encode(mesh.clone(), part.pivot.as_vec3())?,
        };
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
            self.assets_mut().replace_blob(mesh_id, &bytes)?;
            let bytes = MaterialAsset::encode(&material)
                .map_err(|err| ProjectError::Material(err.to_string()))?;
            self.assets_mut().replace_blob(material_id, &bytes)?;
            return Ok((mesh_id, material_id));
        }
        let label = format!("{model}/{}", part.name);
        let mesh_id = self.store_mesh_bytes(ids, format!("{label}-mesh"), &bytes)?;
        let material_id = self.store_material(ids, format!("{label}-material"), material)?;
        Ok((mesh_id, material_id))
    }

    /// Bytes of a mesh from an earlier build, if they are still there and whole.
    fn stored_mesh(&self, stored: &StoredMesh) -> Option<Vec<u8>> {
        let hash = ContentHash::from_hex(&stored.blob)?;
        let bytes = self.assets().read_content(hash).ok()?;
        (ContentHash::of_bytes(&bytes) == hash).then_some(bytes)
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

pub(crate) fn world_matrix(scene: &SceneDoc, entity_id: EntityId) -> Mat4 {
    let mut matrix = Mat4::IDENTITY;
    let mut next = Some(entity_id);
    while let Some(entity) = next.and_then(|id| scene.get(id)) {
        matrix = local_matrix(entity.transform) * matrix;
        next = entity.parent;
    }
    matrix
}

/// Point that is the part's own origin: its joint, or that of whatever carries it.
///
/// Turning about the origin needs no matching translation, which animation
/// players could only interpolate along a chord.
fn parents_first<'a>(
    parts: &'a [BuiltPart],
    by_name: &HashMap<&str, &'a BuiltPart>,
) -> Vec<&'a BuiltPart> {
    let depth = |part: &BuiltPart| {
        let mut depth = 0;
        let mut next = part.parent.as_deref();
        while let Some(name) = next {
            depth += 1;
            next = by_name[name].parent.as_deref();
        }
        depth
    };
    let mut ordered: Vec<_> = parts.iter().collect();
    ordered.sort_by_key(|part| depth(part));
    ordered
}

/// Joint component for a part, keeping its current position where still allowed.
fn robot_joint(
    model: &str,
    part: &BuiltPart,
    joint: &Joint,
    origin: Vec3,
    old: Option<&RobotJoint>,
) -> RobotJoint {
    let limits = joint.limits.map(|[lower, upper]| RobotJointLimits {
        lower,
        upper,
        effort: 0.0,
        velocity: 0.0,
    });
    let joint_type = match (joint.kind, limits) {
        (JointKind::Prismatic, _) => RobotJointType::Prismatic,
        (JointKind::Revolute, Some(_)) => RobotJointType::Revolute,
        (JointKind::Revolute, None) => RobotJointType::Continuous,
    };
    let mut result = RobotJoint::fixed(
        format!("{model}/{}", part.name),
        part.parent.clone().unwrap_or_else(|| model.into()),
        part.name.clone(),
        Transform {
            translation: origin,
            ..Transform::IDENTITY
        },
    );
    result.joint_type = joint_type;
    result.axis = joint.axis.to_array();
    result.limits = limits;
    let slides = |kind: RobotJointType| kind == RobotJointType::Prismatic;
    if let Some(old) = old.filter(|old| slides(old.joint_type) == slides(joint_type)) {
        result.position = old.position;
        result.ros_topic.clone_from(&old.ros_topic);
        if result.validate_position().is_err() {
            result.position = 0.0;
        }
    }
    result
}

fn restore(snapshot: EntitySnapshot) -> SceneOperation {
    SceneOperation::CreateEntity {
        entity_id: snapshot.id,
        parent: snapshot.parent,
        name: snapshot.name,
        transform: snapshot.transform,
        mesh_ref: snapshot.mesh_ref,
        material_binding: snapshot.material_binding,
        point_cloud_ref: snapshot.point_cloud_ref,
        gaussian_splat_ref: snapshot.gaussian_splat_ref,
        robot_root: snapshot.robot_root,
        robot_link: snapshot.robot_link,
        robot_joint: snapshot.robot_joint,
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
    fn unchanged_parts_are_used_again() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = |color: f64, lid: f64| {
            Recipe::from_value(json!({ "name": "jar", "resolution": 16, "parts": [
                { "name": "body", "color": [color, 0, 0],
                  "joint": { "type": "revolute", "axis": "y", "at": [0.1, 0.2, 0.3] },
                  "shape": { "op": "cylinder", "radius": 1, "height": 1 } },
                { "name": "lid", "shape": { "op": "sphere", "radius": lid } }] }))
            .expect("recipe")
        };
        let first = project
            .build_model(&mut ids, &recipe(0.5, 1.0))
            .expect("build");
        let file = project.model_path("jar").expect("path");
        let doc = || project_document(&file);
        let entity = first.parts[0].entity_id;
        let blob = |project: &Project| {
            let mesh = project.scene().get(entity).and_then(|e| e.mesh_ref.clone());
            let id = mesh.expect("mesh").asset_id;
            project.assets().get(id).expect("record").content_hash
        };
        let before = blob(&project);

        // Mark the stored measurements to see where a report comes from.
        let mark = |document: &mut ModelDocument| {
            for stored in document.meshes.values_mut() {
                stored.report.mesh.volume = 42.0;
            }
            fs::write(&file, serde_json::to_string(document).expect("json")).expect("write");
        };
        mark(&mut doc());
        let again = project
            .build_model(&mut ids, &recipe(0.9, 1.5))
            .expect("rebuild");
        assert_eq!(again.parts[0].report.mesh.volume, 42.0);
        assert!(again.parts[1].report.mesh.volume < 20.0, "it has changed");
        assert_eq!(blob(&project), before);
        assert_eq!(doc().meshes.len(), 2, "only current meshes are listed");

        // A damaged mesh is built again.
        let hex = before.to_hex();
        let path = temp.path().join("assets/blobs").join(&hex[..2]).join(&hex);
        let bytes = fs::read(&path).expect("read");
        fs::write(&path, &bytes[..bytes.len() / 2]).expect("damage");
        let healed = project
            .build_model(&mut ids, &recipe(0.9, 1.5))
            .expect("rebuild");
        assert_eq!(healed.parts[0].report, first.parts[0].report);
        assert_eq!(fs::read(&path).expect("read"), bytes);

        // Files of other versions have no meshes, or some with other measurements.
        for meshes in [
            None,
            Some(json!({ "x": 1, "y": { "blob": "", "report": {} } })),
        ] {
            let mut document: serde_json::Value =
                serde_json::from_str(&fs::read_to_string(&file).expect("read")).expect("json");
            let fields = document.as_object_mut().expect("object");
            fields.remove("meshes");
            fields.extend(meshes.map(|meshes| ("meshes".to_string(), meshes)));
            fs::write(&file, document.to_string()).expect("write");
            let report = project
                .build_model(&mut ids, &recipe(0.9, 1.0))
                .expect("rebuild");
            assert_eq!(report.parts, first.parts);
        }
    }

    fn project_document(file: &std::path::Path) -> ModelDocument {
        serde_json::from_str(&fs::read_to_string(file).expect("read")).expect("document")
    }

    #[test]
    fn led_parts_turn_about_the_point_that_is_led() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = |animated: bool| {
            let clips = json!([{ "name": "roll", "duration": 1, "tracks": [
                { "part": "ball", "move": { "point": [3, 1, 0],
                    "to": ["=3 + sin(360 * t)", 1, 0], "rotate": [0, 0, "=-7200 * t * t"] } }] }]);
            Recipe::from_value(json!({ "name": "toy", "resolution": 16,
                "animations": if animated { clips } else { json!([]) },
                "parts": [
                    { "name": "ball", "shape": { "op": "sphere", "radius": 1, "at": [3, 1, 0] } },
                    { "name": "cap", "parent": "ball",
                      "shape": { "op": "sphere", "radius": 0.2, "at": [3, 2, 0] } }] }))
            .expect("recipe")
        };
        let built = project.build_model(&mut ids, &recipe(true)).expect("build");
        let [ball, cap] = [0, 1].map(|i| built.parts[i].entity_id);
        let place = |project: &Project, id| project.scene().get(id).expect("part").transform;
        assert_eq!(place(&project, ball).translation, Vec3::new(3.0, 1.0, 0.0));
        assert_eq!(place(&project, cap), Transform::IDENTITY);
        let center = |project: &Project| {
            let around = project.measure().expect("measure");
            let around = around.around(&["cap"], None).expect("box");
            (around.min[0] + around.max[0]) * 0.5
        };
        assert!((center(&project) - 3.0).abs() < 1e-3);
        // However fast it turns, the point stays on its way between the samples.
        let clip = project.animation("toy.roll").expect("clip");
        for i in 0..=997 {
            let time = f64::from(i) / 997.0;
            let scene = project.posed_scene(&clip, time).expect("pose");
            let at = scene.get(ball).expect("ball").transform.translation;
            let expected = 3.0 + (time * std::f64::consts::TAU).sin();
            assert!((f64::from(at.x) - expected).abs() < 1e-4, "{at} at {time}");
        }
        // Without the animation, it goes back to turning about the origin.
        project
            .build_model(&mut ids, &recipe(false))
            .expect("rebuild");
        assert_eq!(place(&project, ball), Transform::IDENTITY);
        assert!((center(&project) - 3.0).abs() < 1e-3);
    }

    #[test]
    fn a_part_can_turn_while_it_rises() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let lid = |joint: serde_json::Value| {
            Recipe::from_value(json!({ "name": "jar", "resolution": 16, "parts": [
                { "name": "lid", "joint": joint,
                  "shape": { "op": "box", "size": [1, 1, 1], "at": [2, 0, 0] } }] }))
            .expect("recipe")
        };
        let turn = json!({ "name": "turn", "type": "revolute", "axis": "y", "at": [1, 0, 0] });
        let first = project
            .build_model(&mut ids, &lid(turn.clone()))
            .expect("build");
        let part = first.parts[0].entity_id;
        // The second joint puts an invisible part between the lid and the model.
        let rise = json!({ "name": "rise", "type": "prismatic", "axis": "y" });
        let mut recipe = lid(json!([rise, turn]));
        recipe.animations = vec![json!({ "name": "open", "duration": 1, "tracks": [
            { "part": "lid", "joint": "rise", "keys": [[0, 0], [1, 0.5]] },
            { "part": "lid", "joint": "turn", "keys": [[0, 0], [1, 90]] }] })];
        let report = project.build_model(&mut ids, &recipe).expect("rebuild");
        assert_eq!(
            report.parts.len(),
            1,
            "only parts with a shape are measured"
        );
        assert_eq!(report.parts[0].entity_id, part);
        let clip = project.animation("jar.open").expect("clip");
        let scene = project.posed_scene(&clip, 1.0).expect("pose");
        let center = world_matrix(&scene, part).transform_point3(Vec3::X);
        assert!(
            center.distance(Vec3::new(1.0, 0.5, -1.0)) < 1e-5,
            "{center}"
        );
        // Back to one joint, and the invisible part is gone.
        project
            .build_model(&mut ids, &lid(json!({ "type": "revolute", "axis": "y" })))
            .expect("build");
        assert_eq!(project.scene().entity_count(), 2);
        assert!(project.scene().contains(part));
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
    fn parts_with_several_joints_can_go_again() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let recipe = |lids: u32| {
            let mut parts = vec![json!({ "name": "jar",
                "shape": { "op": "box", "size": [1, 1, 1] } })];
            parts.extend((0..lids).map(|i| {
                json!({ "name": format!("lid{i}"),
                    "joint": { "type": "screw", "axis": "y", "pitch": 0.1 },
                    "shape": { "op": "box", "size": [1, 1, 1], "at": [0, 2 * i + 2, 0] } })
            }));
            Recipe::from_value(json!({ "name": "m", "resolution": 8, "parts": parts }))
                .expect("recipe")
        };
        for (lids, entities) in [(2, 6), (1, 4), (0, 2), (1, 4)] {
            project.build_model(&mut ids, &recipe(lids)).expect("build");
            assert_eq!(project.scene().entity_count(), entities);
        }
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

    #[test]
    fn colored_areas_survive_exports_and_rebuilds() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let recipe = |roughness: f32, texture: Option<&str>| {
            let mut part = json!({ "name": "die", "roughness": roughness, "color": [1, 1, 0.5],
                "shape": { "op": "difference", "children": [
                    { "op": "box", "size": [1, 1, 1] },
                    { "op": "sphere", "radius": 0.2, "at": [0, 0, 0.5], "color": [1, 0, 0] }] },
                "paint": [{ "op": "box", "size": [0.3, 0.3, 0.1], "at": [0, 0.5, 0],
                            "color": [0, 0, 1, 0.5], "metallic": 1 }] });
            if let Some(pattern) = texture {
                part["texture"] = json!({ "pattern": pattern });
            }
            Recipe::from_value(json!({ "name": "m", "resolution": 16, "parts": [part] }))
                .expect("recipe")
        };
        let mesh = |project: &Project| {
            let mut parts = project
                .scene()
                .entities()
                .filter_map(|e| e.mesh_ref.clone());
            let mesh = parts.next().expect("mesh");
            assert!(parts.next().is_none(), "one mesh");
            project.mesh_asset(mesh.asset_id).expect("mesh")
        };
        for texture in [None, Some("wood")] {
            project
                .build_model(&mut ids, &recipe(0.3, texture))
                .expect("build");
            let glb = temp.path().join("m.glb");
            project.export_gltf(&glb).expect("export");
            let root = temp.path().join(format!("copy-{texture:?}"));
            let mut copy = Project::create(root, "c").expect("project");
            copy.import_gltf(&glb, &mut ids).expect("import");
            assert_eq!(mesh(&copy), mesh(&project));
        }
        assert_eq!(mesh(&project).areas[1].metallic, 1.0);

        let usd = temp.path().join("m.usda");
        project.export_usd(&usd).expect("export");
        let text = fs::read_to_string(&usd).expect("read");
        assert_eq!(text.matches("def GeomSubset").count(), 2);
        assert_eq!(text.matches("def Material").count(), 3);

        // Areas share what they do not say themselves, so that has to arrive there.
        project
            .build_model(&mut ids, &recipe(0.9, None))
            .expect("rebuild");
        assert!(mesh(&project)
            .areas
            .iter()
            .all(|area| area.roughness == 0.9));
    }
}
