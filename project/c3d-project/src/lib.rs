//! Create3D project format and persistence.

#![warn(missing_docs)]

mod animation;
mod authoring;
mod carry;
mod cloud;
mod error;
mod export;
mod gif;
mod gsplat;
mod import;
mod interference;
mod manifest;
mod measure;
mod model;
mod picture;
mod pieces;
mod pointcloud;
mod project;
mod recovery;
mod relief;
mod robot;
mod separate;
mod smoothness;
mod solid_source;
mod template;
mod viewer;

pub use authoring::PrimitiveCreateReport;
pub use c3d_animation::{Clip, Held, Hold, Motion, Reach, Track};
pub use c3d_export_gltf::GltfExportReport;
pub use c3d_export_gsplat::GsplatExportReport;
pub use c3d_export_ply::{PlyExportFormat, PlyExportOptions, PlyExportReport};
pub use c3d_export_usd::UsdExportReport;
pub use c3d_render_cpu::{Film, Focus, Look, Stage, View};
pub use c3d_solid::{MeshReport, Recipe, DEFAULT_RESOLUTION, MAX_RESOLUTION, MIN_RESOLUTION};
pub use error::{ProjectError, ProjectResult};
pub use export::NodeBox;
pub use gsplat::GaussianSplatImportReport;
pub use import::ImportReport;
pub use interference::{
    Collision, GripReport, InterferenceReport, JointValue, Overlap, RangeReport, Touch,
};
pub use manifest::ProjectManifest;
pub use measure::{
    BoxReport, CapacityReport, Except, FacingReport, GapReport, LineReport, LineSolid, Measure, Of,
    PathReport, Pool, Smoothness, ThicknessReport,
};
pub use model::{ModelBuildReport, ModelPartReport};
pub use picture::look_alike;
pub use pieces::{Piece, Plan};
pub use pointcloud::PointCloudImportReport;
pub use project::Project;
pub use recovery::RecoverySnapshot;
pub use relief::{OutlineReport, ReliefReport};
pub use robot::UrdfImportReport;
pub use smoothness::{EdgeReport, SmoothnessReport, Spot};
pub use template::ProjectTemplate;
pub use viewer::Viewer;
