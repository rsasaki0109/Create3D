use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use c3d_animation::{Clip, NodeAnimation};
use c3d_core::math::DVec3;
use c3d_core::EntityId;
use c3d_export_gltf::{export_scene_glb, GltfExportReport};
use c3d_export_gsplat::{export_scene_gsplat_ply, GsplatExportReport};
use c3d_export_ply::{export_scene_ply, PlyExportOptions, PlyExportReport};
use c3d_export_usd::{export_scene_usda, UsdExportReport};
use c3d_scene_doc::SceneDoc;

use crate::animation::moving_joint;
use crate::error::{ProjectError, ProjectResult};
use crate::model::world_matrix;
use crate::Project;

/// Size of a node in a file.
#[derive(Debug, Clone)]
pub struct NodeBox {
    /// Its name, if it has one.
    pub name: Option<String>,
    /// Width, height, and depth of its own mesh in the world, in meters.
    pub own: [f64; 3],
    /// The same with all nodes in it.
    pub whole: [f64; 3],
}

impl Project {
    /// Export mesh and point cloud entities and all animations to a binary GLB file.
    pub fn export_gltf(&self, path: impl AsRef<Path>) -> ProjectResult<GltfExportReport> {
        self.export_gltf_with(path, false)
    }

    /// Like [`Project::export_gltf`]. With `separate`, the nodes of parts that move on their
    /// own are beside the part that carries them instead of inside.
    pub fn export_gltf_with(
        &self,
        path: impl AsRef<Path>,
        separate: bool,
    ) -> ProjectResult<GltfExportReport> {
        use c3d_asset_pointcloud::PointCloudChunkPayload;

        let mut animations = self.baked_animations()?;
        let scene = self.arranged(&mut animations, separate)?;
        export_scene_glb(
            &scene,
            &animations,
            |asset_id| {
                self.mesh_asset(asset_id)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                self.material_asset(asset_id)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                let data = self
                    .texture_export_data(asset_id)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))?;
                Ok(c3d_export_gltf::TextureExportData {
                    bytes: data.bytes,
                    mime_type: data.mime_type,
                })
            },
            |asset_id| {
                self.point_cloud_asset(asset_id)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                let bytes = self
                    .assets()
                    .read_blob(asset_id)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))?;
                PointCloudChunkPayload::from_bytes(&bytes)
                    .map_err(|err| c3d_export_gltf::ExportError::Asset(err.to_string()))
            },
            path,
        )
        .map_err(|err| ProjectError::Export(err.to_string()))
    }

    /// Export mesh entities from the project scene to an ASCII USD file, with the
    /// first animation. USD has a single timeline.
    pub fn export_usd(&self, path: impl AsRef<Path>) -> ProjectResult<UsdExportReport> {
        self.export_usd_with(path, self.animations()?.first(), false)
    }

    /// Export mesh entities and a chosen animation to an ASCII USD file. For `separate`, see
    /// [`Project::export_gltf_with`].
    pub fn export_usd_with(
        &self,
        path: impl AsRef<Path>,
        animation: Option<&Clip>,
        separate: bool,
    ) -> ProjectResult<UsdExportReport> {
        let animation = animation.map(|clip| self.bake_clip(clip));
        let mut animations: Vec<_> = animation.into_iter().collect();
        let scene = self.arranged(&mut animations, separate)?;
        export_scene_usda(
            &scene,
            animations.first(),
            |asset_id| {
                self.mesh_asset(asset_id)
                    .map_err(|err| c3d_export_usd::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                self.material_asset(asset_id)
                    .map_err(|err| c3d_export_usd::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                let data = self
                    .texture_export_data(asset_id)
                    .map_err(|err| c3d_export_usd::ExportError::Asset(err.to_string()))?;
                Ok(c3d_export_usd::TextureExportData {
                    bytes: data.bytes,
                    mime_type: data.mime_type,
                })
            },
            path,
        )
        .map_err(|err| ProjectError::Export(err.to_string()))
    }

    /// Boxes around the nodes in a file that are larger than their own mesh, because of the
    /// nodes in them, with every node where it starts. For `separate`, see
    /// [`Project::export_gltf_with`].
    pub fn node_boxes(&self, separate: bool) -> ProjectResult<Vec<NodeBox>> {
        let scene = self.arranged(&mut self.baked_animations()?, separate)?;
        let mut own: HashMap<EntityId, [DVec3; 2]> = HashMap::new();
        for entity in scene.entities() {
            let Some(mesh) = &entity.mesh_ref else {
                continue;
            };
            let world = world_matrix(&scene, entity.id);
            let start = [DVec3::INFINITY, DVec3::NEG_INFINITY];
            let positions = self.mesh_asset(mesh.asset_id)?.positions;
            let points = positions
                .iter()
                .map(|p| world.transform_point3((*p).into()));
            let around = points.fold(start, |[low, high], p| {
                [low.min(p.as_dvec3()), high.max(p.as_dvec3())]
            });
            own.insert(entity.id, around);
        }
        let mut whole = own.clone();
        for (id, [low, high]) in &own {
            let mut next = scene.get(*id).and_then(|entity| entity.parent);
            while let Some(id) = next {
                // Nodes without a mesh only hold others.
                if let Some(around) = whole.get_mut(&id) {
                    *around = [around[0].min(*low), around[1].max(*high)];
                }
                next = scene.get(id).and_then(|entity| entity.parent);
            }
        }
        let boxes = scene.entities().filter_map(|entity| {
            let (own, whole) = (own.get(&entity.id)?, whole.get(&entity.id)?);
            let [own, whole] = [own, whole].map(|[low, high]| *high - *low);
            let more = (whole - own).max_element() > own.max_element() * 1e-4;
            more.then(|| NodeBox {
                name: entity.name.as_ref().map(|name| name.value.clone()),
                own: own.to_array(),
                whole: whole.to_array(),
            })
        });
        Ok(boxes.collect())
    }

    /// Names of parts with a joint of their own that go into the node of another part in
    /// files, each with that part.
    pub fn nested(&self) -> Vec<[String; 2]> {
        let scene = self.scene();
        let name = |id: EntityId| {
            let name = scene.get(id).and_then(|entity| entity.name.as_ref());
            name.map_or_else(|| id.to_string(), |name| name.value.clone())
        };
        let moves = |id| moving_joint(scene, id).is_some();
        let inside = |id: EntityId| {
            let mut next = scene.get(id)?.parent;
            while let Some(entity) = next.and_then(|id| scene.get(id)) {
                if crate::separate::has_shape(scene, entity, &moves) {
                    return Some([name(id), name(entity.id)]);
                }
                next = entity.parent;
            }
            None
        };
        let moving = scene.entities().map(|entity| entity.id);
        moving.filter(|id| moves(*id)).filter_map(inside).collect()
    }

    /// The scene as it goes into a file, with `animations` changed to match.
    fn arranged(
        &self,
        animations: &mut [NodeAnimation],
        separate: bool,
    ) -> ProjectResult<Cow<'_, SceneDoc>> {
        if !separate {
            return Ok(Cow::Borrowed(self.scene()));
        }
        let channels = animations.iter().flat_map(|animation| &animation.channels);
        let animated: HashSet<EntityId> = channels.map(|channel| channel.entity).collect();
        let moves = |id| animated.contains(&id) || moving_joint(self.scene(), id).is_some();
        let separated = crate::separate::separate(self.scene(), &moves)?;
        for animation in animations {
            for channel in &mut animation.channels {
                if let Some(frame) = separated.frames.get(&channel.entity) {
                    channel.entity = *frame;
                }
            }
        }
        Ok(Cow::Owned(separated.scene))
    }

    /// Export point cloud entities from the project scene to a PLY snapshot (binary by default).
    pub fn export_ply(&self, path: impl AsRef<Path>) -> ProjectResult<PlyExportReport> {
        self.export_ply_with_options(path, PlyExportOptions::default())
    }

    /// Export point cloud entities from the project scene with explicit PLY options.
    pub fn export_ply_with_options(
        &self,
        path: impl AsRef<Path>,
        options: PlyExportOptions,
    ) -> ProjectResult<PlyExportReport> {
        use c3d_asset_pointcloud::PointCloudChunkPayload;

        export_scene_ply(
            self.scene(),
            |asset_id| {
                self.point_cloud_asset(asset_id)
                    .map_err(|err| c3d_export_ply::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                let bytes = self
                    .assets()
                    .read_blob(asset_id)
                    .map_err(|err| c3d_export_ply::ExportError::Asset(err.to_string()))?;
                PointCloudChunkPayload::from_bytes(&bytes)
                    .map_err(|err| c3d_export_ply::ExportError::Asset(err.to_string()))
            },
            path,
            options,
        )
        .map_err(|err| ProjectError::Export(err.to_string()))
    }

    /// Export Gaussian splat entities from the project scene to an ASCII 3DGS PLY snapshot.
    pub fn export_gsplat_ply(&self, path: impl AsRef<Path>) -> ProjectResult<GsplatExportReport> {
        use c3d_asset_gsplat::GaussianSplatChunkPayload;

        export_scene_gsplat_ply(
            self.scene(),
            |asset_id| {
                self.gaussian_splat_asset(asset_id)
                    .map_err(|err| c3d_export_gsplat::ExportError::Asset(err.to_string()))
            },
            |asset_id| {
                let bytes = self
                    .assets()
                    .read_blob(asset_id)
                    .map_err(|err| c3d_export_gsplat::ExportError::Asset(err.to_string()))?;
                GaussianSplatChunkPayload::from_bytes(&bytes)
                    .map_err(|err| c3d_export_gsplat::ExportError::Asset(err.to_string()))
            },
            path,
        )
        .map_err(|err| ProjectError::Export(err.to_string()))
    }
}
