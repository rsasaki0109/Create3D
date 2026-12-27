use c3d_core::AssetId;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::graph::MaterialGraphData;

/// Material asset error type.
#[derive(Debug, Error)]
pub enum MaterialAssetError {
    /// JSON serialization failure.
    #[error("serialization error: {0}")]
    Serialization(String),
}

/// Result alias for material asset operations.
pub type MaterialAssetResult<T> = Result<T, MaterialAssetError>;

/// CPU-side material payload stored in AssetDB blobs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialAssetData {
    /// Material blob schema version.
    pub version: u32,
    /// Linear RGBA base color factor.
    pub base_color: [f32; 4],
    /// Optional base color texture asset id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_color_texture: Option<AssetId>,
    /// 0 for plastic, wood, paint; 1 for bare metal.
    #[serde(default)]
    pub metallic: f32,
    /// 0 for mirror-like, 1 for matte.
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    /// Linear RGB light given off by the surface.
    #[serde(default)]
    pub emissive: [f32; 3],
    /// Optional node graph used to derive material parameters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<MaterialGraphData>,
}

fn default_roughness() -> f32 {
    0.9
}

impl Default for MaterialAssetData {
    fn default() -> Self {
        Self {
            version: 1,
            base_color: [1.0, 1.0, 1.0, 1.0],
            base_color_texture: None,
            metallic: 0.0,
            roughness: default_roughness(),
            emissive: [0.0; 3],
            graph: None,
        }
    }
}

impl MaterialAssetData {
    /// Resolve effective material parameters, evaluating an embedded graph when present.
    pub fn resolved(&self) -> MaterialAssetResult<Self> {
        if let Some(graph) = &self.graph {
            let evaluated = graph
                .evaluate()
                .map_err(|err| MaterialAssetError::Serialization(err.to_string()))?;
            // The graph only drives the base color.
            Ok(Self {
                base_color: evaluated.base_color,
                ..self.clone()
            })
        } else {
            Ok(self.clone())
        }
    }

    /// Serialize to JSON bytes for blob storage.
    pub fn to_bytes(&self) -> MaterialAssetResult<Vec<u8>> {
        serde_json::to_vec(self).map_err(|err| MaterialAssetError::Serialization(err.to_string()))
    }

    /// Deserialize from JSON bytes.
    pub fn from_bytes(bytes: &[u8]) -> MaterialAssetResult<Self> {
        serde_json::from_slice(bytes)
            .map_err(|err| MaterialAssetError::Serialization(err.to_string()))
    }
}

/// Helper for reading and writing material assets.
#[derive(Debug, Clone, Default)]
pub struct MaterialAsset;

impl MaterialAsset {
    /// Decode material asset bytes.
    pub fn decode(bytes: &[u8]) -> MaterialAssetResult<MaterialAssetData> {
        MaterialAssetData::from_bytes(bytes)
    }

    /// Encode material asset bytes.
    pub fn encode(material: &MaterialAssetData) -> MaterialAssetResult<Vec<u8>> {
        material.to_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn material_round_trip() {
        let material = MaterialAssetData {
            version: 1,
            base_color: [0.8, 0.2, 0.1, 1.0],
            base_color_texture: Some(AssetId::new()),
            metallic: 0.5,
            roughness: 0.25,
            emissive: [0.0, 1.0, 2.0],
            graph: Some(MaterialGraphData::from_base_color([0.8, 0.2, 0.1, 1.0])),
        };
        let bytes = MaterialAsset::encode(&material).expect("encode material");
        let restored = MaterialAsset::decode(&bytes).expect("decode material");
        assert_eq!(material, restored);
        assert_eq!(restored.resolved().expect("resolved"), material);
    }

    #[test]
    fn older_materials_keep_their_look() {
        let old = br#"{"version":1,"base_color":[1.0,0.0,0.0,1.0]}"#;
        let material = MaterialAsset::decode(old).expect("decode");
        assert_eq!((material.metallic, material.roughness), (0.0, 0.9));
    }
}
