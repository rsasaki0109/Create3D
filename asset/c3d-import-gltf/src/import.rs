use std::path::Path;

use c3d_animation::{Channel, Values};
use c3d_asset_material::MaterialAssetData;
use c3d_asset_mesh::{MeshArea, MeshAssetData};
use c3d_core::math::{Quat, Vec3, Vec4};
use c3d_scene_schema::Transform;
use gltf::animation::util::ReadOutputs;
use gltf::animation::Interpolation;
use gltf::image::Format;
use gltf::mesh::util::ReadIndices;
use image::{ExtendedColorType, ImageEncoder};

use crate::{ImportError, ImportResult};

/// Imported texture bytes prior to AssetDB insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedTexture {
    /// Debug name.
    pub name: String,
    /// Encoded image bytes.
    pub bytes: Vec<u8>,
    /// MIME type when known.
    pub mime_type: String,
}

/// Imported material prior to AssetDB insertion.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedMaterial {
    /// Debug name.
    pub name: String,
    /// Material payload.
    pub data: MaterialAssetData,
    /// Index into [`GltfImportResult::textures`].
    pub texture_index: Option<usize>,
}

/// Imported mesh prior to AssetDB insertion.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedMesh {
    /// Debug name.
    pub name: String,
    /// Mesh payload.
    pub data: MeshAssetData,
    /// Index into [`GltfImportResult::materials`].
    pub material_index: Option<usize>,
}

/// Scene node imported from glTF.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedNode {
    /// Number in the file. None for nodes added for meshes of several primitives.
    pub index: Option<usize>,
    /// Optional node name.
    pub name: Option<String>,
    /// Local transform.
    pub transform: Transform,
    /// Index into [`GltfImportResult::meshes`].
    pub mesh_index: Option<usize>,
    /// Child nodes in scene order.
    pub children: Vec<ImportedNode>,
}

/// Movement of nodes, imported from glTF.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedAnimation {
    /// Name, or a number if it has none.
    pub name: String,
    /// Length in seconds.
    pub duration: f64,
    /// Movements of nodes, by [`ImportedNode::index`].
    pub channels: Vec<Channel<usize>>,
}

/// Parsed glTF content ready for AssetDB and SceneDB insertion.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GltfImportResult {
    /// Imported textures.
    pub textures: Vec<ImportedTexture>,
    /// Imported materials.
    pub materials: Vec<ImportedMaterial>,
    /// Imported meshes.
    pub meshes: Vec<ImportedMesh>,
    /// Root scene nodes.
    pub root_nodes: Vec<ImportedNode>,
    /// Imported animations.
    pub animations: Vec<ImportedAnimation>,
    /// What was left out.
    pub warnings: Vec<String>,
}

/// Import a glTF/GLB file from disk.
pub fn import_gltf_path(path: impl AsRef<Path>) -> ImportResult<GltfImportResult> {
    let bytes = std::fs::read(path)?;
    import_gltf_bytes(&bytes)
}

/// Import a glTF/GLB file from memory.
pub fn import_gltf_bytes(bytes: &[u8]) -> ImportResult<GltfImportResult> {
    let (document, buffer_data, image_data) =
        gltf::import_slice(bytes).map_err(|err| ImportError::Gltf(err.to_string()))?;

    let mut textures = Vec::new();
    for (index, texture) in document.textures().enumerate() {
        let image = texture.source();
        let image = &image_data[image.index()];
        let (bytes, mime_type) = encode_gltf_image(image)?;
        textures.push(ImportedTexture {
            name: texture
                .name()
                .map(str::to_string)
                .unwrap_or_else(|| format!("texture-{index}")),
            bytes,
            mime_type,
        });
    }

    let mut materials = Vec::new();
    for (index, material) in document.materials().enumerate() {
        let pbr = material.pbr_metallic_roughness();
        let mut base_color = pbr.base_color_factor();
        if material.alpha_mode() != gltf::material::AlphaMode::Blend {
            // The opacity counts for nothing, or only decides about holes in a texture.
            base_color[3] = 1.0;
        }
        let texture_index = pbr.base_color_texture().map(|info| info.texture().index());
        // Only the average of a metallic-roughness map is kept.
        let (rough, metal) = pbr.metallic_roughness_texture().map_or((1.0, 1.0), |info| {
            average_green_blue(&image_data[info.texture().source().index()])
        });
        materials.push(ImportedMaterial {
            name: material
                .name()
                .map(str::to_string)
                .unwrap_or_else(|| format!("material-{index}")),
            data: MaterialAssetData {
                base_color,
                metallic: pbr.metallic_factor() * metal,
                roughness: pbr.roughness_factor() * rough,
                emissive: if material.emissive_texture().is_some() {
                    // Glowing everywhere would be worse than not glowing.
                    [0.0; 3]
                } else {
                    material.emissive_factor()
                },
                ..MaterialAssetData::default()
            },
            texture_index,
        });
    }

    let mut meshes = Vec::new();
    // glTF meshes hold several primitives. Together they are one mesh with areas of different
    // looks. Only where several have a texture, each becomes a mesh of its own.
    let mut primitives_of = Vec::new();
    for (mesh_index, mesh) in document.meshes().enumerate() {
        let first = meshes.len();
        let mut shared = Vec::new();
        for (primitive_index, primitive) in mesh.primitives().enumerate() {
            let reader = primitive.reader(|buffer| Some(&buffer_data[buffer.index()].0));
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| ImportError::Invalid("mesh primitive missing positions".into()))?
                .map(|value| [value[0], value[1], value[2]])
                .collect();
            let normals = reader
                .read_normals()
                .map(|iter| iter.map(|value| [value[0], value[1], value[2]]).collect())
                .unwrap_or_default();
            let uvs = reader
                .read_tex_coords(0)
                .map(|iter| iter.into_f32().map(|value| [value[0], value[1]]).collect())
                .unwrap_or_default();
            let indices = read_indices(reader.read_indices())?;

            let name = mesh
                .name()
                .map(str::to_string)
                .unwrap_or_else(|| format!("mesh-{mesh_index}"));
            let primitive_name = if mesh.primitives().len() > 1 {
                format!("{name}-primitive-{primitive_index}")
            } else {
                name
            };

            meshes.push(ImportedMesh {
                name: primitive_name,
                data: MeshAssetData {
                    version: 1,
                    positions,
                    normals,
                    uvs,
                    tangents: Vec::new(),
                    indices,
                    areas: Vec::new(),
                },
                material_index: primitive.material().index(),
            });
            let mut attributes: Vec<_> = primitive
                .attributes()
                .map(|(semantic, accessor)| (semantic.to_string(), accessor.index()))
                .collect();
            attributes.sort();
            shared.push(attributes);
        }
        let own = meshes.split_off(first);
        let same = shared.windows(2).all(|w| w[0] == w[1]);
        match join(&own, &materials, same) {
            Some(mut whole) => {
                if let Some(name) = mesh.name() {
                    whole.name = name.into();
                }
                meshes.push(whole);
            }
            None => meshes.extend(own),
        }
        primitives_of.push(first..meshes.len());
    }

    let default_scene = document
        .default_scene()
        .or_else(|| document.scenes().next())
        .ok_or_else(|| ImportError::Invalid("glTF file has no scenes".into()))?;

    let mut root_nodes = Vec::new();
    for node in default_scene.nodes() {
        root_nodes.push(read_node(node, &primitives_of)?);
    }

    let mut animations = Vec::new();
    let mut warnings = Vec::new();
    for (index, animation) in document.animations().enumerate() {
        let name = animation
            .name()
            .map_or_else(|| format!("animation-{}", index + 1), str::to_string);
        let mut channels = Vec::new();
        for channel in animation.channels() {
            let node = channel.target().node().index();
            match read_channel(&channel, node, &buffer_data) {
                Ok(channel) => channels.push(channel),
                Err(why) => warnings.push(format!(
                    "animation `{name}`: a movement of `{}` is left out, since {why}",
                    channel.target().node().name().unwrap_or("a node")
                )),
            }
        }
        let ends = channels.iter().filter_map(|c| c.times.last());
        let duration = f64::from(ends.copied().fold(0.0, f32::max));
        if duration > 0.0 {
            animations.push(ImportedAnimation {
                name,
                duration,
                channels,
            });
        }
    }
    warnings.dedup();

    Ok(GltfImportResult {
        animations,
        warnings,
        textures,
        materials,
        meshes,
        root_nodes,
    })
}

/// One mesh from several primitives, the first of which gives the material. `same` tells that
/// they use the same vertices.
fn join(
    primitives: &[ImportedMesh],
    materials: &[ImportedMaterial],
    same: bool,
) -> Option<ImportedMesh> {
    let (first, others) = primitives.split_first()?;
    let mut whole = first.clone();
    let vertices = |mesh: &MeshAssetData| mesh.positions.len();
    let flags = |mesh: &MeshAssetData| mesh.normals.len() == vertices(mesh);
    for other in others {
        let default = MaterialAssetData::default();
        let look = match other.material_index.and_then(|index| materials.get(index)) {
            Some(material) if material.texture_index.is_some() => return None,
            Some(material) => &material.data,
            None => &default,
        };
        let data = &other.data;
        if flags(data) != flags(&first.data) {
            return None;
        }
        let mut offset = 0;
        if !same {
            offset = u32::try_from(vertices(&whole.data)).ok()?;
            whole.data.positions.extend(&data.positions);
            whole.data.normals.extend(&data.normals);
            if !whole.data.uvs.is_empty() {
                let mut uvs = data.uvs.clone();
                uvs.resize(vertices(data), [0.0; 2]);
                whole.data.uvs.extend(uvs);
            }
        }
        whole
            .data
            .indices
            .extend(data.indices.iter().map(|i| i + offset));
        whole.data.areas.push(MeshArea {
            triangles: (data.indices.len() / 3) as u32,
            color: look.base_color,
            metallic: look.metallic,
            roughness: look.roughness,
            emissive: look.emissive,
        });
    }
    Some(whole)
}

/// Samples per second between the keys of splines.
const RATE: f32 = 60.0;

/// Fails with the reason if it cannot be used. The rest of the file can be.
fn read_channel(
    channel: &gltf::animation::Channel<'_>,
    node: usize,
    buffers: &[gltf::buffer::Data],
) -> Result<Channel<usize>, &'static str> {
    let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(|data| &data.0[..]));
    let times: Vec<f32> = reader.read_inputs().ok_or("it has no times")?.collect();
    let values: Vec<Vec4> = match reader.read_outputs() {
        Some(ReadOutputs::Translations(values)) => {
            values.map(|v| Vec3::from(v).extend(0.0)).collect()
        }
        Some(ReadOutputs::Rotations(values)) => values.into_f32().map(Vec4::from).collect(),
        Some(_) => return Err("changes of size or shape are not supported"),
        None => return Err("it has no values"),
    };
    let interpolation = channel.sampler().interpolation();
    let spline = interpolation == Interpolation::CubicSpline;
    if times.is_empty() || values.len() != times.len() * if spline { 3 } else { 1 } {
        return Err("it has a different number of times and values");
    }
    if !times.iter().all(|t| t.is_finite() && *t >= 0.0) || !times.windows(2).all(|w| w[0] < w[1]) {
        return Err("its times do not increase");
    }
    let (times, values) = if spline {
        follow_spline(&times, &values)
    } else {
        (times, values)
    };
    let turns = matches!(
        channel.target().property(),
        gltf::animation::Property::Rotation
    );
    let usable = |v: &Vec4| v.is_finite() && (!turns || v.length_squared() > 1e-12);
    if !values.iter().all(usable) {
        return Err("not all of its values are proper numbers");
    }
    Ok(Channel {
        entity: node,
        times,
        values: if turns {
            let turn = |v: &Vec4| Quat::from_vec4(v.normalize());
            Values::Rotation(values.iter().map(turn).collect())
        } else {
            Values::Translation(values.iter().map(|v| v.truncate()).collect())
        },
        step: interpolation == Interpolation::Step,
    })
}

/// Points on a curve that is given by a slope, a value, and another slope per key.
fn follow_spline(times: &[f32], values: &[Vec4]) -> (Vec<f32>, Vec<Vec4>) {
    let mut out = (vec![times[0]], vec![values[1]]);
    for (i, pair) in times.windows(2).enumerate() {
        let length = pair[1] - pair[0];
        let (from, leave) = (values[i * 3 + 1], values[i * 3 + 2] * length);
        let (to, arrive) = (values[i * 3 + 4], values[i * 3 + 3] * length);
        let count = (length * RATE).ceil().clamp(1.0, 1000.0) as usize;
        for step in 1..=count {
            let s = step as f32 / count as f32;
            let (s2, s3) = (s * s, s * s * s);
            let time = pair[0] + length * s;
            if out.0.last().is_some_and(|last| time > *last) {
                out.0.push(time);
                out.1.push(
                    from * (2.0 * s3 - 3.0 * s2 + 1.0)
                        + leave * (s3 - 2.0 * s2 + s)
                        + to * (3.0 * s2 - 2.0 * s3)
                        + arrive * (s3 - s2),
                );
            }
        }
    }
    out
}

fn read_node(
    node: gltf::Node<'_>,
    primitives_of: &[std::ops::Range<usize>],
) -> ImportResult<ImportedNode> {
    let (translation, rotation, scale) = node.transform().decomposed();
    let transform = Transform {
        translation: Vec3::new(translation[0], translation[1], translation[2]),
        rotation: Quat::from_xyzw(rotation[0], rotation[1], rotation[2], rotation[3]),
        scale: Vec3::new(scale[0], scale[1], scale[2]),
    };

    let mut primitives = node
        .mesh()
        .map_or(0..0, |mesh| primitives_of[mesh.index()].clone());
    let mesh_index = primitives.next();
    let mut children: Vec<ImportedNode> = primitives
        .map(|index| ImportedNode {
            index: None,
            name: node.name().map(str::to_string),
            transform: Transform::IDENTITY,
            mesh_index: Some(index),
            children: Vec::new(),
        })
        .collect();
    for child in node.children() {
        children.push(read_node(child, primitives_of)?);
    }

    Ok(ImportedNode {
        index: Some(node.index()),
        name: node.name().map(str::to_string),
        transform,
        mesh_index,
        children,
    })
}

fn read_indices(indices: Option<ReadIndices<'_>>) -> ImportResult<Vec<u32>> {
    let Some(indices) = indices else {
        return Err(ImportError::Invalid(
            "mesh primitive missing indices".into(),
        ));
    };

    Ok(match indices {
        ReadIndices::U8(iter) => iter.map(u32::from).collect(),
        ReadIndices::U16(iter) => iter.map(u32::from).collect(),
        ReadIndices::U32(iter) => iter.collect(),
    })
}

/// Mean of the green and blue channels in 0..1, or 1 for unusual formats.
fn average_green_blue(image: &gltf::image::Data) -> (f32, f32) {
    let stride = match image.format {
        Format::R8G8B8 => 3,
        Format::R8G8B8A8 => 4,
        _ => return (1.0, 1.0),
    };
    let count = (image.pixels.len() / stride).max(1) as f32 * 255.0;
    let mean = |channel: usize| {
        let sum: u64 = image
            .pixels
            .chunks_exact(stride)
            .map(|p| u64::from(p[channel]))
            .sum();
        sum as f32 / count
    };
    (mean(1), mean(2))
}

fn encode_gltf_image(image: &gltf::image::Data) -> ImportResult<(Vec<u8>, String)> {
    let rgba = match image.format {
        Format::R8G8B8A8 => image.pixels.clone(),
        Format::R8G8B8 => image
            .pixels
            .chunks_exact(3)
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        Format::R8 => image
            .pixels
            .iter()
            .flat_map(|value| [*value, *value, *value, 255])
            .collect(),
        other => {
            return Err(ImportError::Image(format!(
                "unsupported glTF image format: {other:?}"
            )))
        }
    };

    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&rgba, image.width, image.height, ExtendedColorType::Rgba8)
        .map_err(|err| ImportError::Image(err.to_string()))?;
    Ok((bytes, "image/png".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glb(json: String, bin: &[u8]) -> Vec<u8> {
        let mut json = json.into_bytes();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut glb = b"glTF".to_vec();
        glb.extend(2u32.to_le_bytes());
        glb.extend((28 + json.len() as u32 + bin.len() as u32).to_le_bytes());
        glb.extend((json.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(&json);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(bin);
        glb
    }

    #[test]
    fn malformed_glb_is_rejected() {
        let err = import_gltf_bytes(b"not-a-glb").expect_err("invalid glb");
        assert!(matches!(err, ImportError::Gltf(_)));
    }

    /// Two nodes with a mesh each. The first has two primitives, the second of which has
    /// normals too if asked for.
    fn two_primitives(normals: bool) -> GltfImportResult {
        let primitive = |material: u32, normals: &str| {
            format!(
                r#"{{"attributes":{{"POSITION":0{normals}}},"indices":1,"material":{material}}}"#
            )
        };
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0,1]}}],
            "nodes":[{{"mesh":0,"translation":[1,0,0]}},{{"mesh":1}}],
            "meshes":[{{"primitives":[{},{}]}},{{"primitives":[{}]}}],
            "materials":[{{"pbrMetallicRoughness":{{"metallicFactor":0.5,"roughnessFactor":0.25}}}},
            {{"pbrMetallicRoughness":{{"baseColorFactor":[1,0,1,0.25]}}}},
            {{"pbrMetallicRoughness":{{"baseColorFactor":[1,1,1,0.25]}},"alphaMode":"BLEND"}}],
            "buffers":[{{"byteLength":48}}],
            "bufferViews":[{{"buffer":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":12}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]}},
            {{"bufferView":1,"componentType":5125,"count":3,"type":"SCALAR"}}]}}"#,
            primitive(0, ""),
            primitive(1, if normals { r#","NORMAL":0"# } else { "" }),
            primitive(2, "")
        );
        let mut bin = Vec::new();
        for value in [0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            bin.extend(value.to_le_bytes());
        }
        for index in [0u32, 1, 2] {
            bin.extend(index.to_le_bytes());
        }
        import_gltf_bytes(&glb(json, &bin)).expect("import")
    }

    #[test]
    fn primitives_become_areas_of_one_mesh() {
        let import = two_primitives(false);
        assert_eq!(import.meshes.len(), 2);
        assert_eq!(import.root_nodes[0].mesh_index, Some(0));
        assert!(import.root_nodes[0].children.is_empty());
        assert_eq!(import.root_nodes[1].mesh_index, Some(1));
        assert_eq!(import.meshes[1].material_index, Some(2));
        let mesh = &import.meshes[0];
        assert_eq!(mesh.material_index, Some(0));
        // They use the same vertices, which stay shared.
        assert_eq!(mesh.data.positions.len(), 3);
        assert_eq!(mesh.data.indices, [0, 1, 2, 0, 1, 2]);
        assert_eq!(mesh.data.areas.len(), 1);
        assert_eq!(mesh.data.areas[0].triangles, 1);
        assert_eq!(mesh.data.areas[0].color, [1.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn primitives_that_do_not_go_together_have_their_own_node() {
        // Mesh 0 has two primitives, so mesh 1 is the third imported mesh.
        let import = two_primitives(true);
        assert_eq!(import.meshes.len(), 3);
        assert_eq!(import.root_nodes[0].mesh_index, Some(0));
        assert_eq!(import.root_nodes[0].children[0].mesh_index, Some(1));
        assert_eq!(import.root_nodes[1].mesh_index, Some(2));
        assert_eq!(import.meshes[2].material_index, Some(2));
        assert_eq!(import.materials[0].data.metallic, 0.5);
        assert_eq!(import.materials[0].data.roughness, 0.25);
        // Opacity only counts if the material says so.
        assert_eq!(import.materials[1].data.base_color[3], 1.0);
        assert_eq!(import.materials[2].data.base_color[3], 0.25);
    }

    #[test]
    fn animations_are_read_with_all_interpolations() {
        let floats: Vec<f32> = [
            // Times.
            vec![0.0, 2.0],
            // A spline from 0 to 1 that starts with a slope of 1, and stops.
            vec![9.0, 9.0, 9.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 9.0, 9.0, 9.0],
            // No turn, then half of one about X.
            vec![0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 0.0],
        ]
        .concat();
        let bytes: Vec<u8> = floats.iter().flat_map(|v| v.to_le_bytes()).collect();
        let json = format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[1]}}],
            "nodes":[{{"name":"b"}},{{"children":[0]}}],
            "animations":[{{"channels":[
            {{"sampler":0,"target":{{"node":0,"path":"translation"}}}},
            {{"sampler":1,"target":{{"node":1,"path":"rotation"}}}},
            {{"sampler":2,"target":{{"node":0,"path":"scale"}}}},
            {{"sampler":3,"target":{{"node":1,"path":"translation"}}}}],
            "samplers":[{{"input":0,"output":1,"interpolation":"CUBICSPLINE"}},
            {{"input":0,"output":2,"interpolation":"STEP"}},{{"input":0,"output":3}},
            {{"input":4,"output":3}}]}}],
            "buffers":[{{"byteLength":{}}}],
            "bufferViews":[{{"buffer":0,"byteLength":{}}}],
            "accessors":[
            {{"bufferView":0,"componentType":5126,"count":2,"type":"SCALAR","min":[0],"max":[2]}},
            {{"bufferView":0,"byteOffset":8,"componentType":5126,"count":6,"type":"VEC3"}},
            {{"bufferView":0,"byteOffset":80,"componentType":5126,"count":2,"type":"VEC4"}},
            {{"bufferView":0,"byteOffset":8,"componentType":5126,"count":2,"type":"VEC3"}},
            {{"bufferView":0,"byteOffset":12,"componentType":5126,"count":2,"type":"SCALAR","min":[9],"max":[9]}}]}}"#,
            bytes.len(),
            bytes.len()
        );
        let import = import_gltf_bytes(&glb(json, &bytes)).expect("import");
        // What cannot be used does not keep the rest from being read.
        assert_eq!(import.warnings.len(), 2);
        let warned = |i: usize, text: &str| import.warnings[i].contains(text);
        assert!(
            warned(0, "`b`") && warned(0, "size"),
            "{:?}",
            import.warnings
        );
        assert!(warned(1, "do not increase"), "{:?}", import.warnings);
        assert_eq!(import.root_nodes[0].index, Some(1));
        let [animation] = &import.animations[..] else {
            panic!("one animation");
        };
        assert_eq!(
            (animation.name.as_str(), animation.duration),
            ("animation-1", 2.0)
        );
        let at = |index: usize, time: f64| {
            let mut transform = Transform::IDENTITY;
            animation.channels[index].apply(time, &mut transform);
            transform
        };
        let x = |time: f64| at(0, time).translation.x;
        // Halfway, half the way and a quarter of the slope over half the length.
        assert!((x(1.0) - 0.75).abs() < 1e-3, "{}", x(1.0));
        assert_eq!((x(0.0), x(2.0), x(5.0)), (0.0, 1.0, 1.0));
        assert_eq!(at(1, 1.9).rotation, Quat::IDENTITY);
        assert_eq!(at(1, 2.0).rotation, Quat::from_xyzw(1.0, 0.0, 0.0, 0.0));
    }
}
