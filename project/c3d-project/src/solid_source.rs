//! Imported meshes that recipes can use as solids.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use c3d_asset_db::{AssetKind, AssetRecord};
use c3d_asset_mesh::{MeshAsset, MeshAssetData};
use c3d_core::math::Mat4;
use c3d_core::{AssetId, EntityId, UlidGenerator};
use c3d_import_gltf::{GltfImportResult, ImportedNode};
use c3d_scene_schema::Transform;
use c3d_solid::{MeshField, MeshReport};

use crate::error::{ProjectError, ProjectResult};
use crate::robot::load_urdf_mesh_file;
use crate::Project;

/// Asset name prefix that sets these meshes apart from scene geometry.
const PREFIX: &str = "source/";

impl Project {
    /// Load a `.glb`, `.gltf`, `.stl` or `.dae` file as a named solid for recipes.
    ///
    /// All meshes in the file are merged, with node transforms applied. The scene
    /// is not touched. An existing solid with the same name is replaced; models
    /// using it pick that up on their next build.
    pub fn import_solid(
        &mut self,
        ids: &mut UlidGenerator,
        name: &str,
        path: impl AsRef<Path>,
    ) -> ProjectResult<MeshReport> {
        let path = path.as_ref();
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mesh = match extension.as_str() {
            "glb" | "gltf" => {
                let import = c3d_import_gltf::import_gltf_path(path)
                    .map_err(|err| ProjectError::import_at_path("glTF/GLB", path, err))?;
                let mut merged = MeshAssetData::default();
                for node in &import.root_nodes {
                    append_node(&mut merged, &import, node, Mat4::IDENTITY);
                }
                merged
            }
            "stl" | "dae" => load_urdf_mesh_file(path)?,
            _ => {
                return Err(ProjectError::import_at_path(
                    "mesh",
                    path,
                    "expected a .glb, .gltf, .stl or .dae file",
                ))
            }
        };
        self.store_solid(ids, name, mesh)
    }

    /// Turn the meshes of an entity and everything below it into a named solid,
    /// in world coordinates.
    pub fn solid_from_entity(
        &mut self,
        ids: &mut UlidGenerator,
        name: &str,
        entity_id: EntityId,
    ) -> ProjectResult<MeshReport> {
        let mut merged = MeshAssetData::default();
        let mut pending = vec![entity_id];
        while let Some(id) = pending.pop() {
            let entity = self
                .scene()
                .get(id)
                .ok_or(c3d_scene_doc::SceneError::EntityNotFound(id))?;
            pending.extend(&entity.children);
            if let Some(mesh_ref) = &entity.mesh_ref {
                append(
                    &mut merged,
                    &self.mesh_asset(mesh_ref.asset_id)?,
                    crate::model::world_matrix(self.scene(), id),
                );
            }
        }
        self.store_solid(ids, name, merged)
    }

    /// Names usable in recipes as `{ "op": "mesh", "name": ... }`.
    pub fn solid_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .solid_records()
            .map(|(name, _)| name.to_string())
            .collect();
        names.sort();
        names
    }

    /// Load a PNG or JPEG file as a named texture for recipes, returning its size
    /// in pixels. Replaces an earlier image with the same name.
    pub fn import_image(
        &mut self,
        ids: &mut UlidGenerator,
        name: &str,
        path: impl AsRef<Path>,
    ) -> ProjectResult<(u32, u32)> {
        let path = path.as_ref();
        let fail = |err: String| ProjectError::import_at_path("image", path, err);
        if name.trim().is_empty() {
            return Err(fail("the image name must not be empty".into()));
        }
        let bytes = std::fs::read(path)?;
        let format = image::guess_format(&bytes).map_err(|err| fail(err.to_string()))?;
        if !matches!(format, image::ImageFormat::Png | image::ImageFormat::Jpeg) {
            return Err(fail("expected a PNG or JPEG file".into()));
        }
        let image = image::load_from_memory(&bytes).map_err(|err| fail(err.to_string()))?;
        self.put_texture(
            ids,
            &format!("{PREFIX}{name}"),
            &bytes,
            format.to_mime_type(),
        )?;
        self.save()?;
        Ok((image.width(), image.height()))
    }

    /// Names usable in recipes as `"texture": { "image": ... }`.
    pub fn image_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .assets()
            .records()
            .filter(|record| record.kind == AssetKind::Texture)
            .filter_map(|record| record.name.strip_prefix(PREFIX))
            .map(String::from)
            .collect();
        names.sort();
        names
    }

    pub(crate) fn source_image(&self, name: &str) -> ProjectResult<AssetId> {
        self.assets()
            .records()
            .find(|record| {
                record.kind == AssetKind::Texture && record.name.strip_prefix(PREFIX) == Some(name)
            })
            .map(|record| record.id)
            .ok_or_else(|| {
                ProjectError::Recipe(format!(
                    "no imported image named `{name}`; available: [{}]",
                    self.image_names().join(", ")
                ))
            })
    }

    /// Lookup for recipe builds; each mesh is prepared once per returned closure.
    pub(crate) fn solid_source(&self) -> impl Fn(&str) -> Result<Arc<MeshField>, String> + '_ {
        let cache: RefCell<HashMap<String, Arc<MeshField>>> = RefCell::default();
        move |name| {
            if let Some(field) = cache.borrow().get(name) {
                return Ok(field.clone());
            }
            let Some((_, record)) = self.solid_records().find(|(n, _)| *n == name) else {
                return Err(format!(
                    "no imported mesh named `{name}`; available: [{}]",
                    self.solid_names().join(", ")
                ));
            };
            let mesh = self.mesh_asset(record.id).map_err(|err| err.to_string())?;
            let field = Arc::new(MeshField::new(&mesh)?);
            cache.borrow_mut().insert(name.to_string(), field.clone());
            Ok(field)
        }
    }

    fn solid_records(&self) -> impl Iterator<Item = (&str, &AssetRecord)> {
        self.assets()
            .records()
            .filter(|record| record.kind == AssetKind::Mesh)
            .filter_map(|record| Some((record.name.strip_prefix(PREFIX)?, record)))
    }

    fn store_solid(
        &mut self,
        ids: &mut UlidGenerator,
        name: &str,
        mut mesh: MeshAssetData,
    ) -> ProjectResult<MeshReport> {
        if name.trim().is_empty() {
            return Err(ProjectError::Mesh("the mesh name must not be empty".into()));
        }
        // Only the shape matters here. Collapsed triangles are common in downloads
        // and carry none.
        mesh.normals.clear();
        mesh.uvs.clear();
        mesh.tangents.clear();
        mesh.indices = mesh
            .indices
            .chunks_exact(3)
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0])
            .flatten()
            .copied()
            .collect();
        let report = MeshField::new(&mesh)
            .map_err(ProjectError::Mesh)?
            .report()
            .clone();
        let bytes = MeshAsset::encode(&mesh).map_err(|err| ProjectError::Mesh(err.to_string()))?;
        let existing = self
            .solid_records()
            .find(|(n, _)| *n == name)
            .map(|(_, record)| record.id);
        match existing {
            Some(id) => self.assets_mut().replace_blob(id, &bytes)?,
            None => self.assets_mut().insert(
                ids.next_asset_id(),
                AssetKind::Mesh,
                format!("{PREFIX}{name}"),
                &bytes,
                Some("application/json".into()),
            )?,
        };
        self.save()?;
        Ok(report)
    }
}

pub(crate) fn matrix(t: Transform) -> Mat4 {
    Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation)
}

fn append_node(
    out: &mut MeshAssetData,
    import: &GltfImportResult,
    node: &ImportedNode,
    parent: Mat4,
) {
    let world = parent * matrix(node.transform);
    if let Some(index) = node.mesh_index {
        append(out, &import.meshes[index].data, world);
    }
    for child in &node.children {
        append_node(out, import, child, world);
    }
}

pub(crate) fn append(out: &mut MeshAssetData, mesh: &MeshAssetData, transform: Mat4) {
    let offset = out.positions.len() as u32;
    out.positions.extend(
        mesh.positions
            .iter()
            .map(|p| transform.transform_point3((*p).into()).to_array()),
    );
    // Mirroring transforms turn triangles inside out; swap them back.
    let mirrored = transform.determinant() < 0.0;
    for t in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [t[0] + offset, t[1] + offset, t[2] + offset];
        out.indices
            .extend(if mirrored { [a, c, b] } else { [a, b, c] });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use c3d_core::math::{Quat, Vec3};
    use c3d_solid::Recipe;
    use serde_json::{json, Value};

    fn recipe(name: &str, shape: Value) -> Recipe {
        Recipe::from_value(json!({
            "name": name, "resolution": 32, "parts": [{ "name": "a", "shape": shape }]
        }))
        .expect("recipe")
    }

    #[test]
    fn exported_scene_can_be_imported_and_cut() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path().join("p"), "t").expect("project");
        let block = recipe("block", json!({ "op": "box", "size": [1, 1, 1] }));
        let built = project.build_model(&mut ids, &block).expect("build");
        // A mirrored, stretched node checks that transforms are baked in.
        let transform = Transform {
            translation: Vec3::new(5.0, 0.0, 0.0),
            rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            scale: Vec3::new(-2.0, 1.0, 1.0),
        };
        project
            .scene_mut()
            .set_transform(built.root, transform)
            .expect("move");
        let glb = temp.path().join("block.glb");
        project.export_gltf(&glb).expect("export");

        let from_file = project
            .import_solid(&mut ids, "file", &glb)
            .expect("import");
        let from_scene = project
            .solid_from_entity(&mut ids, "scene", built.root)
            .expect("bake");
        for report in [&from_file, &from_scene] {
            assert!(report.watertight);
            assert!((report.volume - 2.0).abs() < 1e-5, "{report:?}");
            assert!((report.size[2] - 2.0).abs() < 1e-5, "{report:?}");
            assert!((report.min[0] - 4.5).abs() < 1e-5, "{report:?}");
        }
        assert_eq!(project.solid_names(), ["file", "scene"]);

        // Survives reopening, and leaves the scene alone.
        let mut project = Project::open(temp.path().join("p")).expect("reopen");
        assert_eq!(project.scene().entity_count(), 2);
        let cut = recipe(
            "cut",
            json!({ "op": "difference", "children": [
                { "op": "mesh", "name": "file" },
                { "op": "box", "size": [2, 2, 2], "at": [5, 0, 1] }
            ]}),
        );
        let report = project.build_model(&mut ids, &cut).expect("cut");
        assert!((report.parts[0].report.mesh.volume - 1.0).abs() < 1e-5);
    }

    #[test]
    fn unknown_meshes_and_formats_are_explained() {
        let temp = tempfile::tempdir().expect("tempdir");
        let mut ids = UlidGenerator::new();
        let mut project = Project::create(temp.path(), "t").expect("project");
        let message = project
            .build_model(
                &mut ids,
                &recipe("m", json!({ "op": "mesh", "name": "nope" })),
            )
            .expect_err("unknown")
            .to_string();
        assert!(
            message.contains("no imported mesh named `nope`"),
            "{message}"
        );
        let message = project
            .import_solid(&mut ids, "x", "thing.blend")
            .expect_err("format")
            .to_string();
        assert!(message.contains(".stl"), "{message}");
    }
}
