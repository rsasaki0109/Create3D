use c3d_core::math::DQuat;
use serde_json::{json, Value};

use super::*;

fn no_meshes(name: &str) -> Result<std::sync::Arc<MeshField>, String> {
    Err(format!("no mesh `{name}`"))
}

#[derive(Debug, PartialEq)]
struct Built {
    mesh: MeshAssetData,
    report: PartReport,
}

impl From<BuiltPart> for Built {
    fn from(part: BuiltPart) -> Self {
        let solid = part.solid.expect("solid");
        Self {
            mesh: solid.mesh.expect("mesh"),
            report: solid.report,
        }
    }
}

fn build(shape: Value) -> Built {
    build_at(shape, 48)
}

fn build_at(shape: Value, resolution: u32) -> Built {
    let recipe = Recipe::from_value(json!({
        "name": "test", "resolution": resolution,
        "parts": [{ "name": "part", "shape": shape }]
    }))
    .expect("recipe");
    let part: Built = build_recipe(&recipe, &no_meshes)
        .expect("build")
        .parts
        .remove(0)
        .into();
    assert!(part.report.mesh.watertight, "{:?}", part.report);
    part.mesh.validate().expect("valid asset");
    // The stored f32 render mesh must stay closed too, unless flagged.
    assert_eq!(
        analyze_mesh(&part.mesh).watertight,
        !part
            .report
            .warnings
            .iter()
            .any(|w| w.contains("touches itself")),
    );
    part
}

fn error(recipe: Value) -> String {
    Recipe::from_value(recipe)
        .and_then(|r| build_recipe(&r, &no_meshes))
        .expect_err("must fail")
        .to_string()
}

fn solid_of(recipe: &Recipe) -> Built {
    let mut model = build_recipe(recipe, &no_meshes).expect("build");
    model.parts.remove(0).into()
}

fn close(actual: f64, expected: f64, relative: f64) {
    assert!(
        (actual - expected).abs() <= expected.abs() * relative,
        "{actual} is not within {relative} of {expected}"
    );
}

#[test]
fn box_is_exact_and_minimal() {
    let part = build(json!({ "op": "box", "size": [2, 1, 0.5] }));
    close(part.report.mesh.volume, 1.0, 1e-6);
    close(part.report.mesh.area, 7.0, 1e-6);
    assert_eq!(part.report.mesh.triangles, 12);
    // Creases split each corner three ways.
    assert_eq!(part.mesh.positions.len(), 24);
}

#[test]
fn rotated_box_keeps_sharp_corners() {
    let part = build(json!({ "op": "box", "size": [1, 1, 1], "rotate": [20, 35, 10] }));
    close(part.report.mesh.volume, 1.0, 2e-3);
}

#[test]
fn curved_primitives_match_closed_forms() {
    use std::f64::consts::PI;
    let volume = |shape| build_at(shape, 96).report.mesh.volume;
    close(volume(json!({"op":"sphere","radius":0.5})), PI / 6.0, 5e-3);
    close(
        volume(json!({"op":"cylinder","radius":0.5,"height":1})),
        PI / 4.0,
        5e-3,
    );
    close(
        volume(json!({"op":"cone","radius_bottom":0.5,"height":1})),
        PI / 12.0,
        5e-3,
    );
    close(
        volume(json!({"op":"torus","radius":1,"tube":0.25})),
        2.0 * PI * PI * 0.0625,
        5e-3,
    );
    close(
        volume(json!({"op":"capsule","from":[0,0,0],"to":[1,1,0],"radius":0.2})),
        PI * 0.04 * 2f64.sqrt() + PI * 0.032 / 3.0,
        1e-2,
    );
}

#[test]
fn coplanar_booleans_are_clean() {
    // Shared faces and flush cutters are the classic mesh-boolean failure.
    let joined = build(json!({ "op": "union", "children": [
        { "op": "box", "size": [1, 1, 1] },
        { "op": "box", "size": [1, 1, 1], "at": [1, 0, 0] }
    ]}));
    close(joined.report.mesh.volume, 2.0, 1e-6);
    assert_eq!(joined.report.mesh.shells, 1);
    let cut = build(json!({ "op": "difference", "children": [
        { "op": "box", "size": [1, 1, 1] },
        { "op": "box", "size": [0.5, 1, 1], "at": [0.25, 0, 0] }
    ]}));
    close(cut.report.mesh.volume, 0.5, 1e-6);
}

#[test]
fn pieces_touching_along_an_edge_stay_manifold() {
    // Forces ambiguous cells, where plain dual contouring makes 4-face edges.
    // Whether the contact is flagged depends on rounding at each resolution.
    let mut flagged = false;
    for angle in [0, 7, 45] {
        for resolution in [16, 23, 48] {
            let part = build_at(
                json!({ "op": "union", "rotate": [angle, 0, angle], "children": [
                    { "op": "box", "size": [1, 1, 1] },
                    { "op": "box", "size": [1, 1, 1], "at": [1, 1, 0] },
                    { "op": "box", "size": [1, 1, 1], "at": [0, 1, 1] }
                ]}),
                resolution,
            );
            flagged |= !part.report.warnings.is_empty();
        }
    }
    assert!(flagged);
}

#[test]
fn every_cell_configuration_yields_a_closed_mesh() {
    // A lattice of blobs near the grid scale produces every corner pattern.
    let gyroid_like: Vec<Value> = (0..60)
        .map(|i| {
            let f = |k: i32| f64::from((i * k) % 17) / 4.0;
            json!({ "op": "sphere", "radius": 0.35, "at": [f(3), f(7), f(11)] })
        })
        .collect();
    for resolution in [8, 11, 14, 17, 20] {
        build_at(
            json!({ "op": "union", "children": gyroid_like }),
            resolution,
        );
    }
}

#[test]
fn drilled_plate_has_expected_volume() {
    let part = build_at(
        json!({ "op": "difference", "children": [
            { "op": "box", "size": [0.1, 0.01, 0.06] },
            { "op": "polar_array", "count": 4, "child":
                { "op": "cylinder", "radius": 0.005, "height": 0.02, "at": [0.02, 0, 0] } }
        ]}),
        128,
    );
    let hole = std::f64::consts::PI * 0.005f64.powi(2) * 0.01;
    close(part.report.mesh.volume, 6e-5 - 4.0 * hole, 2e-3);
    assert!(part.report.max_deviation < part.report.cell_size * 0.5);
}

#[test]
fn mirror_reflects_rotated_children() {
    let arm =
        json!({ "op": "box", "size": [1, 0.2, 0.3], "at": [1, 0.4, 0], "rotate": [10, 20, 30] });
    let shape = Shape::parse(
        json!({ "op": "mirror", "axis": "x", "child": arm }),
        "s",
        &no_meshes,
    )
    .expect("ok");
    for p in [[0.9, 0.5, 0.1], [1.4, 0.7, -0.2], [0.3, 0.1, 0.2]] {
        let p = Vec3::from(p);
        let q = Vec3::new(-p.x, p.y, p.z);
        assert!((shape.distance(p) - shape.distance(q)).abs() < 1e-12);
    }
}

#[test]
fn shell_leaves_a_reported_cavity() {
    let part = build(json!({ "op": "shell", "thickness": 0.1, "child":
        { "op": "box", "size": [1, 1, 1] } }));
    close(part.report.mesh.volume, 1.0 - 0.512, 1e-6);
    assert_eq!(part.report.mesh.shells, 2);
    let warning = &part.report.warnings[0];
    assert!(warning.contains("a closed cavity, "), "{warning}");
}

#[test]
fn profiles_revolve_and_extrude() {
    let l = json!([[0, 0], [2, 0], [2, 1], [1, 1], [1, 2], [0, 2]]);
    let extruded = build(json!({ "op": "extrude", "points": l, "height": 0.5 }));
    close(extruded.report.mesh.volume, 1.5, 1e-6);
    let tube = build_at(
        json!({ "op": "revolve", "points": [[0.5, 0], [1, 0], [1, 1], [0.5, 1]] }),
        96,
    );
    close(tube.report.mesh.volume, std::f64::consts::PI * 0.75, 5e-3);
}

#[test]
fn parameters_drive_geometry() {
    let recipe = Recipe::from_value(json!({
        "name": "p",
        "parameters": { "half": "=width / 2", "width": 0.4, "n": 3 },
        "parts": [{ "name": "a", "resolution": 32, "shape":
            { "op": "linear_array", "count": "=n", "step": ["=width * 2", 0, 0],
              "child": { "op": "box", "size": ["=width", "=half", "=max(half, 0.1) + 2 * 0.1"] } } }]
    }))
    .expect("recipe");
    let report = solid_of(&recipe).report;
    assert_eq!(report.mesh.shells, 3);
    close(report.mesh.volume, 3.0 * 0.4 * 0.2 * 0.4, 1e-5);
}

#[test]
fn builds_are_deterministic() {
    let shape = json!({ "op": "union", "smooth": 0.1, "children": [
        { "op": "sphere", "radius": 0.5 },
        { "op": "box", "size": [1, 0.2, 0.4], "at": [0.4, 0, 0] }
    ]});
    assert_eq!(build(shape.clone()), build(shape));
}

#[test]
fn undersampled_details_are_reported() {
    let recipe = Recipe::from_value(json!({ "name": "t", "resolution": 32, "parts": [
        { "name": "a", "shape": { "op": "union", "children": [
            { "op": "box", "size": [1, 1, 1] },
            { "op": "cylinder", "radius": 0.005, "height": 2 }
        ]}}
    ]}))
    .expect("recipe");
    let part = build_recipe(&recipe, &no_meshes)
        .expect("build")
        .parts
        .remove(0)
        .solid
        .expect("solid");
    assert!(part.report.warnings[0].contains("smallest feature"));
}

#[test]
fn errors_point_at_the_fault() {
    let part = |shape: Value| json!({ "name": "t", "parts": [{ "name": "a", "shape": shape }] });
    let message = error(part(json!({ "op": "union", "children": [
        { "op": "sphere", "radius": 1 }, { "op": "sphere", "raduis": 1 }
    ]})));
    assert!(
        message.starts_with("parts[0].shape.children[1]"),
        "{message}"
    );
    assert!(message.contains("raduis"), "{message}");

    let message = error(part(json!({ "op": "sphere", "radius": "=r * 2" })));
    assert!(message.contains("unknown parameter `r`"), "{message}");

    let message = error(part(json!({ "op": "intersect", "children": [
        { "op": "sphere", "radius": 1 }, { "op": "sphere", "radius": 1, "at": [5, 0, 0] }
    ]})));
    assert!(message.contains("empty"), "{message}");

    let message = error(json!({ "name": "t", "parameters": { "a": "=b", "b": "=a" },
        "parts": [{ "name": "a", "shape": { "op": "sphere", "radius": 1 } }] }));
    assert!(message.contains("circular"), "{message}");

    let message = error(part(
        json!({ "op": "linear_array", "count": 1000, "step": [1, 0, 0],
        "child": { "op": "linear_array", "count": 1000, "step": [0, 1, 0],
            "child": { "op": "sphere", "radius": 0.1 } } }),
    ));
    assert!(message.contains("split it"), "{message}");
}

#[test]
fn normals_follow_the_exact_surface() {
    // Sloped so that neither the side nor the caps align with the grid.
    let part = build(json!({ "op": "cylinder", "radius": 0.5, "height": 1, "rotate": [0, 0, 30] }));
    let axis = Vec3::new(-0.5, 0.75f64.sqrt(), 0.0);
    let mut off = 0;
    for (p, n) in part.mesh.positions.iter().zip(&part.mesh.normals) {
        let p = Vec3::new(p[0].into(), p[1].into(), p[2].into());
        let n = Vec3::new(n[0].into(), n[1].into(), n[2].into());
        let radial = (p - axis * p.dot(axis)).normalize_or_zero();
        let best = n.dot(axis).abs().max(n.dot(radial));
        off += usize::from(best < 0.995);
    }
    // A few slivers on the rim are tolerated.
    let count = part.mesh.positions.len();
    assert!(off * 50 <= count, "{off} of {count} normals are off");
}

#[test]
fn sample_recipe_builds() {
    let text = include_str!("../../../samples/recipes/quadcopter.json");
    let recipe = Recipe::from_value(serde_json::from_str(text).expect("json")).expect("recipe");
    for part in build_recipe(&recipe, &no_meshes).expect("build").parts {
        let report = part.solid.expect("solid").report;
        assert!(report.mesh.watertight, "{}", part.name);
        assert!(report.mesh.triangles < 17_000, "{}", part.name);
        assert!(report.max_deviation < report.cell_size * 0.5);
    }
}

/// Build a shape that refers to `source` as the mesh "src".
fn build_with(source: &MeshAssetData, shape: Value, resolution: u32) -> Built {
    let field = std::sync::Arc::new(MeshField::new(source).expect("field"));
    let recipe = Recipe::from_value(json!({ "name": "t", "resolution": resolution,
        "parts": [{ "name": "a", "shape": shape }] }))
    .expect("recipe");
    let part: Built = build_recipe(&recipe, &|_| Ok(field.clone()))
        .expect("build")
        .parts
        .remove(0)
        .into();
    assert!(part.report.mesh.watertight, "{:?}", part.report);
    part
}

fn l_block() -> MeshAssetData {
    let l = json!([[0, 0], [2, 0], [2, 1], [1, 1], [1, 2], [0, 2]]);
    build(json!({ "op": "extrude", "points": l, "height": 1 })).mesh
}

#[test]
fn imported_meshes_take_part_in_booleans() {
    let source = l_block();
    let same = build_with(&source, json!({ "op": "mesh", "name": "src" }), 64);
    close(same.report.mesh.volume, 3.0, 1e-5);
    assert!(same.report.max_detail_loss.expect("measured") < 1e-5);
    // Remove the short leg with a flush cutter, leaving a plain box.
    let cut = build_with(
        &source,
        json!({ "op": "difference", "children": [
            { "op": "mesh", "name": "src", "rotate": [0, 90, 0], "scale": 0.5 },
            { "op": "box", "size": [1, 1, 1], "at": [0, 1, 0] }
        ]}),
        64,
    );
    close(cut.report.mesh.volume, 0.25, 1e-5);
}

#[test]
fn mirrored_meshes_reflect() {
    let field = std::sync::Arc::new(MeshField::new(&l_block()).expect("field"));
    let raw = json!({ "op": "mirror", "axis": "x", "child":
        { "op": "mesh", "name": "s", "at": [3, 0, 0], "rotate": [0, 40, 15] } });
    let shape = Shape::parse(raw, "s", &|_| Ok(field.clone())).expect("ok");
    for p in [[3.5, 0.6, 0.1], [4.4, 1.0, -0.8], [2.5, 0.1, 0.2]] {
        let p = Vec3::from(p);
        let q = Vec3::new(-p.x, p.y, p.z);
        assert!((shape.distance(p) - shape.distance(q)).abs() < 1e-9);
    }
}

#[test]
fn messy_meshes_still_have_an_inside() {
    let cube = build(json!({ "op": "box", "size": [1, 1, 1] })).mesh;
    let mut inverted = cube.clone();
    inverted
        .indices
        .chunks_exact_mut(3)
        .for_each(|t| t.swap(0, 1));
    let solid = json!({ "op": "mesh", "name": "src" });
    close(
        build_with(&inverted, solid.clone(), 32).report.mesh.volume,
        1.0,
        1e-5,
    );

    // Two overlapping cubes in one mesh become a single solid.
    let mut doubled = cube.clone();
    let offset = cube.positions.len() as u32;
    doubled
        .positions
        .extend(cube.positions.iter().map(|p| [p[0] + 0.5, p[1], p[2]]));
    doubled
        .indices
        .extend(cube.indices.iter().map(|i| i + offset));
    doubled.normals.clear();
    let merged = build_with(&doubled, solid.clone(), 48);
    close(merged.report.mesh.volume, 1.5, 1e-5);
    assert_eq!(merged.report.mesh.shells, 1);

    // A missing side is capped with a bulge or dent instead of failing.
    let mut open = cube;
    let drop = |t: &[u32]| t.iter().all(|i| open.positions[*i as usize][1] > 0.49);
    open.indices = open
        .indices
        .chunks_exact(3)
        .filter(|t| !drop(t))
        .flatten()
        .copied()
        .collect();
    assert!(!analyze_mesh(&open).watertight);
    let capped = build_with(&open, solid, 48).report.mesh;
    assert!((0.6..1.3).contains(&capped.volume), "{capped:?}");
    assert_eq!(capped.shells, 1);
}

#[test]
fn winding_and_distance_match_brute_force() {
    let shape = json!({ "op": "union", "children": [
        { "op": "torus", "radius": 1, "tube": 0.3 }, { "op": "box", "size": [0.5, 2, 0.5] } ]});
    let part = build(shape.clone());
    let field = MeshField::new(&part.mesh).expect("field");
    let exact = Shape::parse(shape, "s", &no_meshes).expect("shape");
    let mut leaky = part.mesh.clone();
    leaky.indices.truncate(leaky.indices.len() - 3);
    let leaky = MeshField::new(&leaky).expect("field");
    assert!(field.report().watertight && !leaky.report().watertight);
    for i in 0..4000 {
        let f = |k: f64| (f64::from(i) * k).fract() * 3.0 - 1.5;
        let p = Vec3::new(f(0.618), f(0.414), f(0.732));
        let (a, b) = (field.distance(p), exact.distance(p));
        // Ray crossings and solid angles must agree away from the missing triangle.
        if b.abs() > 0.05 {
            assert_eq!(a < 0.0, leaky.distance(p) < 0.0, "{p}");
        }
        // Outside, both are true distances; inside, the union only gives a bound.
        if b > 0.02 {
            assert!((a - b).abs() < 0.02, "{p}: {a} {b}");
        } else if b < -0.02 {
            assert!(a < b + 0.02, "{p}: {a} {b}");
        }
    }
}

#[test]
fn lost_import_detail_is_reported() {
    let source = build_at(
        json!({ "op": "union", "children": [
            { "op": "box", "size": [1, 1, 1] },
            { "op": "box", "size": [0.0015, 0.4, 0.0015], "at": [0, 0.6, 0] }
        ]}),
        200,
    );
    let coarse = build_with(&source.mesh, json!({ "op": "mesh", "name": "src" }), 12);
    assert!(
        coarse.report.warnings.iter().any(|w| w.contains("detail")),
        "{:?}",
        coarse.report
    );
}

fn textured(texture: Value) -> Built {
    let recipe = Recipe::from_value(json!({ "name": "t", "parts": [{ "name": "a",
        "resolution": 24, "texture": texture, "shape": { "op": "box", "size": [2, 1, 1] } }] }))
    .expect("recipe");
    build_recipe(&recipe, &no_meshes)
        .expect("build")
        .parts
        .remove(0)
        .into()
}

/// UV of the corner of a side, found by its position and normal.
fn uv_at(part: &Built, position: [f32; 3], normal: [f32; 3]) -> [f32; 2] {
    let near = |a: &[f32; 3], b: &[f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
    let mesh = &part.mesh;
    let index = (0..mesh.positions.len())
        .find(|i| near(&mesh.positions[*i], &position) && near(&mesh.normals[*i], &normal))
        .expect("corner");
    mesh.uvs[index].map(|v| (v * 1000.0).round() / 1000.0)
}

#[test]
fn textures_read_upright_on_every_side() {
    let part = textured(json!({ "image": "label" }));
    part.mesh.validate().expect("valid");
    // Top left of the image, as seen when facing each side.
    assert_eq!(uv_at(&part, [-1.0, 0.5, 0.5], [0.0, 0.0, 1.0]), [0.0, 0.0]);
    assert_eq!(uv_at(&part, [1.0, 0.5, -0.5], [0.0, 0.0, -1.0]), [0.0, 0.0]);
    assert_eq!(uv_at(&part, [1.0, 0.5, 0.5], [1.0, 0.0, 0.0]), [0.0, 0.0]);
    assert_eq!(
        uv_at(&part, [-1.0, 0.5, -0.5], [-1.0, 0.0, 0.0]),
        [0.0, 0.0]
    );
    assert_eq!(uv_at(&part, [-1.0, 0.5, -0.5], [0.0, 1.0, 0.0]), [0.0, 0.0]);
    assert_eq!(
        uv_at(&part, [-1.0, -0.5, 0.5], [0.0, -1.0, 0.0]),
        [0.0, 0.0]
    );
    assert_eq!(uv_at(&part, [1.0, -0.5, 0.5], [0.0, 0.0, 1.0]), [1.0, 1.0]);
}

#[test]
fn tiles_have_real_world_size() {
    let part = textured(json!({ "pattern": "checker", "size": 0.5 }));
    assert_eq!(uv_at(&part, [1.0, -0.5, 0.5], [0.0, 0.0, 1.0]), [4.0, 2.0]);
    assert!(build(json!({ "op": "sphere", "radius": 1 }))
        .mesh
        .uvs
        .is_empty());
}

#[test]
fn bad_surfaces_are_explained() {
    let with = |key: &str, value: Value| {
        let mut part = json!({ "name": "a", "shape": { "op": "sphere", "radius": 1 } });
        part[key] = value;
        error(json!({ "name": "t", "parts": [part] }))
    };
    assert!(with("roughness", json!(2)).contains("parts[0].roughness"));
    assert!(with("texture", json!({ "pattern": "plaid" })).contains("checker"));
    assert!(with("texture", json!({})).contains("either"));
    assert!(with("texture", json!({ "pattern": "wood", "size": 0 })).contains("size"));
}

fn jointed(parts: Value, animations: Value) -> Result<BuiltModel, SolidError> {
    let recipe = Recipe::from_value(json!({ "name": "t", "resolution": 8,
        "parameters": { "speed": 90 }, "parts": parts, "animations": animations }))?;
    build_recipe(&recipe, &no_meshes)
}

fn ball(name: &str, extra: Value) -> Value {
    let mut part = json!({ "name": name, "shape": { "op": "sphere", "radius": 0.1 } });
    let extra = extra.as_object().expect("object").clone();
    part.as_object_mut().expect("object").extend(extra);
    part
}

#[test]
fn repeated_parts_pair_up_and_move_apart() {
    let hinge = json!({ "type": "revolute", "axis": "x", "at": ["=i", 0, 0], "limits": [-90, 90] });
    let model = jointed(
        json!([
            ball("body", json!({})),
            ball(
                "hip",
                json!({ "repeat": 3, "parent": "body", "joint": hinge })
            ),
            ball(
                "knee",
                json!({ "repeat": 3, "parent": "hip", "joint": hinge })
            ),
        ]),
        json!([{ "name": "walk", "duration": 1, "tracks": [
            { "part": "hip", "keys": [[0, 0], [1, "=speed * i / 2"]], "ease": "linear" },
            { "part": "knee_1", "wave": { "swing": 10 } }
        ] }]),
    )
    .expect("model");
    let names: Vec<_> = model.parts.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["body", "hip_0", "hip_1", "hip_2", "knee_0", "knee_1", "knee_2"]
    );
    assert_eq!(model.parts[2].parent.as_deref(), Some("body"));
    assert_eq!(model.parts[5].parent.as_deref(), Some("hip_1"));
    assert_eq!(model.parts[5].joint.as_ref().expect("joint").at, Vec3::X);
    let tracks = &model.animations[0].tracks;
    assert_eq!(tracks.len(), 4);
    close(tracks[2].keys[1][1], std::f64::consts::FRAC_PI_2, 1e-9);
}

#[test]
fn copies_reach_their_own_targets() {
    // Two sliders per leg make a machine whose answer is plain to see.
    let slider = |name: &str, axis: &str, parent: Option<&str>| {
        let mut part = json!({ "joint": { "type": "prismatic", "axis": axis, "limits": [-1, 1] }, "repeat": 2 });
        if let Some(parent) = parent {
            part["parent"] = json!(parent);
        }
        ball(name, part)
    };
    let parts = json!([
        slider("side", "x", None),
        slider("up", "y", Some("side")),
        ball("foot", json!({ "parent": "up", "repeat": 2 }))
    ]);
    let reach = |reach: Value| json!([{ "name": "go", "duration": 1, "tracks": [{ "part": "foot", "reach": reach }] }]);
    let go = json!({ "point": [0, 0, 0], "keys": [[0, ["=0.5 * i", 0.25, 0]]] });
    let model = jointed(parts.clone(), reach(go)).expect("build");
    let value = |name: &str| {
        let tracks = &model.animations[0].tracks;
        tracks
            .iter()
            .find(|t| t.target == name)
            .expect("track")
            .keys[0][1]
    };
    for (name, expected) in [
        ("side_0", 0.0),
        ("side_1", 0.5),
        ("up_0", 0.25),
        ("up_1", 0.25),
    ] {
        assert!(
            (value(name) - expected).abs() < 1e-3,
            "{name}: {}",
            value(name)
        );
    }

    let error = |value: Value| {
        jointed(parts.clone(), reach(value))
            .expect_err("fail")
            .to_string()
    };
    let message = error(json!({ "point": [0, 0, 0], "keys": [[0, [3, 0, 0]]] }));
    assert!(
        message.contains("`foot_0` cannot reach") && message.contains("`side_0` (1.0"),
        "{message}"
    );
    assert!(error(json!({ "keys": [[0, [0, 0, 0]]] })).contains("`point`"));
    let message = error(json!({ "point": [0, 0, 0], "from": "sid", "keys": [[0, [0, 0, 0]]] }));
    assert!(message.contains("no part `sid`"), "{message}");
}

#[test]
fn pins_make_copies_follow() {
    // Two cylinders on one crank, half a turn apart.
    let hinge = |y: &str| json!({ "type": "revolute", "axis": "z", "at": [0, y, 0] });
    let parts = |to: &str, joint: Value| {
        json!([
            ball("crank", json!({ "joint": hinge("=0") })),
            ball(
                "rod",
                json!({ "repeat": 2, "parent": "crank", "joint": hinge("=1 - 2 * i"),
                        "pin": { "to": to, "at": [0, "=4 - 2 * i", 0] } })
            ),
            ball("piston", json!({ "repeat": 2, "joint": joint })),
        ])
    };
    let slider = json!({ "type": "prismatic", "axis": "y" });
    let run = json!([{ "name": "run", "duration": 1, "tracks": [
        { "part": "crank", "keys": [[0, 0], [1, 180]], "ease": "linear" }] }]);
    let model = jointed(parts("piston", slider.clone()), run.clone()).expect("build");
    let tracks = &model.animations[0].tracks;
    assert_eq!(tracks.len(), 5);
    for (name, end) in [("piston_0", -2.0), ("piston_1", 2.0)] {
        let track = tracks.iter().find(|t| t.target == name).expect("track");
        close(track.keys.last().expect("key")[1], end, 1e-3);
    }

    let error = |parts: Value| jointed(parts, run.clone()).expect_err("fail").to_string();
    let message = error(parts("pistn", slider));
    assert!(
        message.contains("parts[1](i=0).pin") && message.contains("no part `pistn`"),
        "{message}"
    );
    let message = error(parts(
        "piston",
        json!({ "type": "prismatic", "axis": "y", "limits": [-0.5, 2] }),
    ));
    assert!(
        message.contains("cannot stay pinned to `piston_0`")
            && message.contains("limits: `piston_0`"),
        "{message}"
    );
    let message = error(
        parts("crank", json!({ "type": "prismatic", "axis": "y" }))
            .as_array()
            .map(|parts| {
                let mut parts = parts.clone();
                parts[1].as_object_mut().expect("part").remove("joint");
                Value::Array(parts)
            })
            .expect("parts"),
    );
    assert!(message.contains("nothing to pin"), "{message}");
}

#[test]
fn copies_are_held_one_after_another() {
    let parts = json!([
        ball(
            "hand",
            json!({ "joint": { "type": "prismatic", "axis": "x" } })
        ),
        ball("cup", json!({ "repeat": 2 })),
        ball("tip", json!({ "parent": "hand" }))
    ]);
    let clip = |tracks: Value| json!([{ "name": "c", "duration": 4, "tracks": tracks }]);
    let held =
        json!([{ "part": "cup", "held": [{ "by": "tip", "from": "=2 * i", "to": "=2 * i + 1" }] }]);
    let model = jointed(parts.clone(), clip(held)).expect("build");
    let holds: Vec<_> = model.animations[0]
        .holds
        .iter()
        .map(|h| (h.target.as_str(), h.by.as_str(), h.from, h.to))
        .collect();
    assert_eq!(
        holds,
        [("cup_0", "tip", 0.0, 1.0), ("cup_1", "tip", 2.0, 3.0)]
    );

    let error = |tracks: Value| {
        jointed(parts.clone(), clip(tracks))
            .expect_err("must fail")
            .to_string()
    };
    let hold = |part: &str, by: &str| json!({ "part": part, "held": [{ "by": by, "from": 0 }] });
    assert!(error(json!([hold("hand", "cup_0")])).contains("without a `joint`"));
    assert!(error(json!([hold("cup_0", "hnd")])).contains("no part `hnd`"));
    let message = error(json!([
        hold("cup_0", "hand"),
        { "part": "cup_0", "reach": { "point": [0, 0, 0], "keys": [[0, [0, 0, 0]]] } }
    ]));
    assert!(
        message.contains("use `reach` on what holds it"),
        "{message}"
    );
}

#[test]
fn broken_mechanisms_are_explained() {
    let error = |parts: Value, animations: Value| {
        jointed(parts, animations)
            .expect_err("must fail")
            .to_string()
    };
    let hinge = |extra: Value| {
        let mut joint = json!({ "type": "revolute", "axis": "y" });
        let extra = extra.as_object().expect("object").clone();
        joint.as_object_mut().expect("object").extend(extra);
        ball("a", json!({ "joint": joint }))
    };
    let clip = |track: Value| json!([{ "name": "c", "duration": 1, "tracks": [track] }]);
    let none = json!([]);
    let message = error(json!([ball("a", json!({ "parent": "b" }))]), none.clone());
    assert!(message.contains("parts[0].parent") && message.contains("no part `b`"));
    let ring = json!([
        ball("a", json!({ "parent": "b" })),
        ball("b", json!({ "parent": "a" }))
    ]);
    assert!(error(ring, none.clone()).contains("itself"));
    let message = error(json!([hinge(json!({ "axis": [0, 0, 0] }))]), none.clone());
    assert!(message.contains("axis"));
    let message = error(json!([hinge(json!({ "limits": [10, 20] }))]), none.clone());
    assert!(message.contains("around 0"));
    assert!(error(json!([ball("a", json!({ "repeat": 0 }))]), none).contains("repeat"));

    let still = json!([ball("a", json!({}))]);
    let track = json!({ "part": "a", "keys": [[0, 0]] });
    assert!(error(still, clip(track)).contains("no `joint`"));
    let limited = json!([hinge(json!({ "limits": [-45, 45] }))]);
    let track = json!({ "part": "a", "keys": [[0, 0], [1, 60]] });
    let message = error(limited, clip(track));
    assert!(
        message.contains("animations[0].tracks[0]") && message.contains("-45.0000 to 45.0000"),
        "{message}"
    );
}

#[test]
fn flat_faces_stay_flat_beside_a_small_chamfer() {
    let shaft = json!({ "op": "revolve", "rotate": [90, 0, 0], "points":
        [[0, -0.012], [0.004, -0.012], [0.004, 0.0074], [0.0034, 0.008], [0, 0.008]] });
    let mesh = build_at(shaft, 160).mesh;
    let ends = mesh.indices.iter().map(|i| *i as usize).collect::<Vec<_>>();
    let mut area = 0.0;
    for t in ends.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(mesh.positions[i].map(f64::from)));
        let size = (b - a).cross(c - a);
        let facing = size.normalize_or_zero();
        let bent = |i: &usize| Vec3::from(mesh.normals[*i].map(f64::from)).dot(facing) < 0.999;
        if facing.z.abs() > 0.99999 && t.iter().any(bent) {
            area += size.length() * 0.5;
        }
    }
    // Of 87 square millimeters.
    assert!(area < 1e-7, "{area}");
}

#[test]
fn tubes_follow_their_points() {
    use std::f64::consts::PI;
    let tube = |more: Value| {
        let mut tube = json!({ "op": "tube", "points": [[0, 0, 0], [0, 1, 0]], "radius": 0.2 });
        for (key, value) in more.as_object().expect("fields") {
            tube[key] = value.clone();
        }
        tube
    };
    let volume = |shape: Value| build_at(shape, 96).report.mesh.volume;
    close(volume(tube(json!({}))), PI * 0.04, 0.01);
    let round = PI * 0.04 + 4.0 / 3.0 * PI * 0.008;
    close(volume(tube(json!({ "ends": "round" }))), round, 0.01);
    let pipe = PI * (0.04 - 0.0256);
    close(volume(tube(json!({ "wall": 0.04 }))), pipe, 0.01);
    let cone = PI / 3.0 * (0.04 + 0.02 + 0.01);
    close(volume(tube(json!({ "radius": [0.2, 0.1] }))), cone, 0.01);
    // Seven points on a half circle: length close to that of the arc, and no kinks.
    let arc: Vec<[f64; 3]> = (0..7)
        .map(|i| (f64::from(i) * PI / 6.0).sin_cos())
        .map(|(sin, cos)| [cos, sin, 0.0])
        .collect();
    let bent = json!({ "op": "tube", "points": arc, "radius": 0.1 });
    let bent_volume = volume(bent.clone());
    close(bent_volume, PI * PI * 0.01, 0.015);
    let turned = json!({ "op": "difference", "children": [
        { "op": "mirror", "axis": "x", "child": { "op": "union", "at": [2, 0, 0], "rotate": [0, 40, 0], "children": [bent] } },
        { "op": "box", "size": [4, 9, 9], "at": [-2, 0, 0] }] });
    close(volume(turned), bent_volume, 0.02);

    let explain = |more: Value| {
        error(json!({ "name": "t", "parts": [{ "name": "t", "shape": tube(more) }] }))
    };
    for (more, expected) in [
        (json!({ "points": [[0, 0, 0]] }), "at least 2"),
        (json!({ "points": [[0, 0, 0], [0, 0, 0]] }), "equal"),
        (json!({ "radius": [1] }), "one for each of the 2 points"),
        (json!({ "radius": [1, 0] }), "radius"),
        (json!({ "wall": 0.3 }), "smallest radius"),
        (json!({ "wall": 0.1, "ends": "round" }), "flat ends"),
    ] {
        let message = explain(more);
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn slanted_edges_are_not_cut_short() {
    // Depending on the resolution, edges end in cells whose nodes are all outside.
    for angle in [40, 45] {
        for resolution in [64, 96, 128, 160, 200] {
            let bar = json!({ "op": "box", "size": [2, 0.2, 0.2], "rotate": [angle, 0, 0] });
            let part = build_at(bar, resolution);
            assert!(part.report.max_deviation < 1e-6, "{:?}", part.report);
            close(part.report.mesh.volume, 0.08, 1e-6);
        }
    }
    // The mouth of a pot, a sharp ring.
    for resolution in [64, 96, 150] {
        let part = build_at(
            json!({ "op": "difference", "children": [
                { "op": "sphere", "radius": 0.055 }, { "op": "sphere", "radius": 0.051 },
                { "op": "cylinder", "radius": 0.03, "height": 0.05, "at": [0, 0.06, 0] }] }),
            resolution,
        );
        let deviation = part.report.max_deviation / part.report.cell_size;
        assert!(deviation < 0.15, "{deviation}");
    }
}

#[test]
fn blends_stay_where_shapes_cross() {
    let meshes = |_: &str| Err(String::new());
    let shape = |value| Shape::parse(value, "shape", &meshes).expect("valid shape");
    // A pipe that enters a block near its top. The blend is as wide as the pipe is far from
    // the top, and used to raise it all around.
    let join = |op: &str, smooth: f64| {
        shape(json!({ "op": op, "smooth": smooth, "children": [
            { "op": "box", "size": [2, 1, 1] },
            { "op": "cylinder", "radius": 0.1, "height": 1.2, "rotate": [0, 0, 90],
              "at": [1.2, 0.2, 0] } ] }))
    };
    let (sharp, blended) = (join("union", 0.0), join("union", 0.21));
    let corner = Vec3::new(1.0 + 0.05, 0.2, 0.1 + 0.05);
    assert!(sharp.distance(corner) > 0.04);
    assert!(blended.distance(corner) < sharp.distance(corner) - 0.03);
    // The buried end of the pipe, close below the top, does not show.
    for x in [0.0, 0.3, 0.6, 0.7] {
        let p = Vec3::new(x, 0.5, 0.0);
        assert!(
            blended.distance(p).abs() < 1e-12,
            "{x}: {}",
            blended.distance(p)
        );
    }
    // Rounding the rim of a hole leaves a thin floor alone.
    let cup = shape(json!({ "op": "difference", "smooth": 0.1, "children": [
        { "op": "box", "size": [2, 1, 2] },
        { "op": "box", "size": [1, 1, 1], "at": [0, 0.05, 0] } ] }));
    assert!(cup.distance(Vec3::new(0.0, -0.45, 0.0)).abs() < 1e-12);
    assert!(cup.distance(Vec3::new(0.0, -0.5, 0.0)).abs() < 1e-12);
    assert!(cup.distance(Vec3::new(0.51, 0.49, 0.0)) > 0.003);
    // Shapes that come close without crossing are bridged as before.
    let bridge = shape(json!({ "op": "union", "smooth": 0.4, "children": [
        { "op": "sphere", "radius": 0.5, "at": [-0.52, 0, 0] },
        { "op": "sphere", "radius": 0.5, "at": [0.52, 0, 0] } ] }));
    assert!(bridge.distance(Vec3::ZERO) < 0.0);
}

#[test]
fn ranges_of_blended_fields_are_bounds() {
    let meshes = |_: &str| Err(String::new());
    let value = json!({ "op": "difference", "smooth": 0.1, "children": [
        { "op": "union", "smooth": 0.3, "children": [
            { "op": "sphere", "radius": 1 },
            { "op": "cylinder", "radius": 0.3, "height": 1.5, "rotate": [0, 0, 60],
              "at": [1, 0.2, 0] },
            { "op": "box", "size": [1, 0.3, 0.3], "at": [-1, 0, 0] } ] },
        { "op": "sphere", "radius": 0.8 } ] });
    let shape = Shape::parse(value, "shape", &meshes).expect("valid shape");
    for i in 0..60_000 {
        let f = |n: i32, m: i32| f64::from(n % m) / f64::from(m) * 2.0 - 1.0;
        let p = Vec3::new(f(i, 211) * 1.8, f(i, 199) * 1.3, f(i, 13) * 0.6);
        let step = Vec3::new(f(i, 7), f(i, 11), f(i, 5)) * 0.2;
        let ((low, high), distance) = (shape.range(p), shape.distance(p));
        assert!(low <= distance + 1e-12 && distance <= high + 1e-12, "{p}");
        // Neither changes faster than a distance.
        let there = shape.range(p + step);
        let change = (there.0 - low).abs().max((there.1 - high).abs());
        assert!(
            change <= step.length() * (1.0 + 1e-9),
            "{p} {step} {change}"
        );
    }
}

#[test]
fn lists_of_joints_become_a_chain() {
    let wheel = json!({ "repeat": 2, "parent": "car", "joint": [
        { "name": "steer", "type": "revolute", "axis": "y", "at": ["=i", 0, 0], "limits": [-30, 30] },
        { "name": "roll", "type": "revolute", "axis": "z", "at": ["=i", 0, 0] } ] });
    let parts = json!([ball("wheel", wheel), ball("car", json!({}))]);
    let clip = |tracks: Value| json!([{ "name": "go", "duration": 1, "tracks": tracks }]);
    let model = jointed(
        parts.clone(),
        clip(json!([
            { "part": "wheel", "joint": "steer", "wave": { "swing": 20 } },
            { "part": "wheel", "joint": "roll", "keys": [[0, 0], [1, 360]] }
        ])),
    )
    .expect("model");
    let shown: Vec<_> = model
        .parts
        .iter()
        .map(|part| {
            (
                part.name.as_str(),
                part.parent.as_deref(),
                part.solid.is_some(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("wheel_steer_0", Some("car"), false),
            ("wheel_0", Some("wheel_steer_0"), true),
            ("wheel_steer_1", Some("car"), false),
            ("wheel_1", Some("wheel_steer_1"), true),
            ("car", None, true),
        ]
    );
    let steer = model.parts[2].joint.as_ref().expect("joint");
    assert_eq!((steer.axis, steer.at), (Vec3::Y, Vec3::X));
    let targets: Vec<_> = model.animations[0]
        .tracks
        .iter()
        .map(|t| t.target.as_str())
        .collect();
    assert_eq!(
        targets,
        ["wheel_steer_0", "wheel_steer_1", "wheel_0", "wheel_1"]
    );

    let fault = |track: Value| {
        jointed(parts.clone(), clip(json!([track])))
            .expect_err("must fail")
            .to_string()
    };
    assert!(fault(json!({ "part": "wheel", "wave": { "swing": 1 } })).contains("steer, roll"));
    let track = json!({ "part": "wheel", "joint": "lift", "wave": { "swing": 1 } });
    assert!(fault(track).contains("steer, roll"));
    let track = json!({ "part": "wheel", "joint": "steer", "wave": { "swing": 40 } });
    assert!(fault(track).contains("limits"));

    let unnamed = json!([{ "type": "revolute", "axis": "y" }]);
    let error = jointed(json!([ball("a", json!({ "joint": unnamed }))]), json!([]));
    assert!(error
        .expect_err("must fail")
        .to_string()
        .contains("parts[0].joint[0]"));
}

#[test]
fn parts_without_a_shape_carry_others() {
    let joint = json!({ "type": "prismatic", "axis": "y" });
    let lift = json!({ "name": "lift", "joint": joint });
    let clip = json!([{ "name": "go", "duration": 1, "tracks": [
        { "part": "lift", "keys": [[0, 0], [1, 1]] }] }]);
    let parts = json!([lift, ball("lid", json!({ "parent": "lift" }))]);
    let model = jointed(parts, clip).expect("model");
    assert!(model.parts[0].solid.is_none() && model.parts[1].solid.is_some());
    let error = jointed(json!([lift]), json!([])).expect_err("must fail");
    assert!(error.to_string().contains("shape"));
}

#[test]
fn keys_follow_the_mesh() {
    let part = |change: Value| {
        let mut part = json!({ "name": "a", "resolution": 24, "shape": { "op": "mesh", "name": "m" },
            "joint": { "type": "revolute", "axis": "y", "at": [1, 0, 0] } });
        for (key, value) in change.as_object().expect("object") {
            part[key] = value.clone();
        }
        Recipe::from_value(json!({ "name": "t", "parts": [part] })).expect("recipe")
    };
    let field = |size: f64| {
        let mesh = build(json!({ "op": "box", "size": [size, 1, 1] })).mesh;
        std::sync::Arc::new(MeshField::new(&mesh).expect("field"))
    };
    let (one, two) = (field(1.0), field(2.0));
    let key = |change: Value| {
        let parts = part(change).parts(&|_| Ok(one.clone())).expect("parts");
        parts[0].key()
    };
    let same = key(json!({}));
    for change in [
        json!({ "name": "b", "color": [1, 0, 0], "roughness": 0.1, "metallic": 1 }),
        json!({ "joint": { "type": "prismatic", "axis": "x", "at": [1, 0, 0], "limits": [0, 1] } }),
    ] {
        assert_eq!(key(change.clone()), same, "{change}");
    }
    let mut keys = vec![same];
    for change in [
        json!({ "resolution": 25 }),
        json!({ "shape": { "op": "mesh", "name": "m", "at": [0, 0, 1e-9] } }),
        json!({ "joint": null }),
        json!({ "texture": { "pattern": "wood" } }),
        json!({ "texture": { "pattern": "wood", "size": 0.5 } }),
    ] {
        keys.push(key(change));
    }
    let other = part(json!({})).parts(&|_| Ok(two.clone())).expect("parts");
    keys.push(other[0].key());
    let count = keys.len();
    keys.sort();
    keys.dedup();
    assert_eq!(keys.len(), count);
}

#[test]
fn known_parts_are_not_meshed() {
    let recipe = Recipe::from_value(json!({ "name": "t", "resolution": 24, "parts": [
        ball("a", json!({})), ball("b", json!({ "shape": { "op": "sphere", "radius": 2 } }))
    ] }))
    .expect("recipe");
    let fresh = build_recipe(&recipe, &no_meshes).expect("build");
    let first = fresh.parts[0].solid.clone().expect("solid");
    let known = |key: &str| (key == first.key).then(|| first.report.clone());
    let again = rebuild_recipe(&recipe, &no_meshes, &known).expect("rebuild");
    let solid = again.parts[0].solid.as_ref().expect("solid");
    assert!(solid.mesh.is_none() && solid.report == first.report);
    assert_eq!(again.parts[1], fresh.parts[1]);
}

#[test]
fn all_empty_parts_are_reported_together() {
    let gone = json!({ "op": "difference", "children": [
        { "op": "sphere", "radius": 1 }, { "op": "box", "size": [3, 3, 3] } ] });
    let apart = json!({ "op": "intersect", "children": [
        { "op": "sphere", "radius": 1 }, { "op": "sphere", "radius": 1, "at": [5, 0, 0] } ] });
    let message = error(json!({ "name": "t", "resolution": 24, "parts": [
        { "name": "a", "shape": gone },
        { "name": "b", "shape": { "op": "sphere", "radius": 1 } },
        { "name": "c", "shape": apart }
    ] }));
    assert!(message.starts_with("parts[0]: "), "{message}");
    assert!(message.contains("\nparts[2]: "), "{message}");
    assert!(!message.contains("parts[1]"), "{message}");
}

#[test]
fn a_shape_reduced_to_a_place_is_the_same_there() {
    let bent = json!({ "op": "tube", "radius": 0.2, "points": [[-1, 0, 0], [0, 1, 0], [1, 0, 1]] });
    let blended = |op: &str, smooth: f64| {
        json!({ "op": op, "smooth": smooth, "rotate": [10, 20, 30], "scale": 1.3, "children": [
            { "op": "box", "size": [2, 1, 2], "round": 0.1 },
            { "op": "sphere", "radius": 0.7, "at": [0.8, 0.3, 0] },
            bent.clone(),
            { "op": "cylinder", "radius": 0.4, "height": 3, "at": [-0.5, 0, 0.4] },
        ] })
    };
    let mut shapes = Vec::new();
    for op in ["union", "difference", "intersect"] {
        for smooth in [0.0, 0.3] {
            let inner = blended(op, smooth);
            shapes.push(json!({ "op": "shell", "thickness": 0.1, "child": inner }));
            for outer in ["union", "difference", "intersect"] {
                shapes.push(json!({ "op": outer, "smooth": smooth, "children": [
                    { "op": "offset", "distance": 0.05, "child": inner }, blended("union", 0.2),
                    { "op": "box", "size": [1, 4, 1], "at": [1, 0, 0] } ] }));
            }
        }
    }
    let mut state = 1u32;
    let mut random = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        f64::from(state >> 8) / f64::from(1 << 24) * 2.0 - 1.0
    };
    for value in shapes {
        let shape = Shape::parse(value.clone(), "s", &no_meshes).expect("shape");
        let whole = local::Local::whole(&shape);
        for _ in 0..300 {
            let mut direction = || Vec3::new(random(), random(), random());
            let center = direction() * 2.5;
            let radius = direction().x.abs().powi(3);
            let (near, (low, high)) = whole.within(center, radius);
            let (all_low, all_high) = shape.range(center);
            // Leaving something out never makes the bounds wrong.
            assert!(low - 1e-9 <= all_high && high + 1e-9 >= all_low, "{value}");
            for _ in 0..10 {
                let p = center + direction() * radius / 3f64.sqrt();
                let (nearer, _) = near.within(p, radius * 0.1);
                assert_eq!(near.distance(p), shape.distance(p), "{value} at {p}");
                assert_eq!(nearer.distance(p), shape.distance(p), "{value} at {p}");
            }
        }
    }
}

/// Sun, planets on a carrier, and a ring that stands still.
fn planetary(planets: u32) -> Value {
    json!([
        { "name": "ring", "shape": { "op": "gear", "teeth": 48, "module": 1, "height": 4, "ring": 28 } },
        { "name": "sun", "joint": { "type": "revolute", "axis": "y" },
          "shape": { "op": "gear", "teeth": 12, "module": 1, "height": 4 } },
        { "name": "carrier", "joint": { "type": "revolute", "axis": "y" },
          "shape": { "op": "cylinder", "radius": 15, "height": 1, "at": [0, -4, 0] } },
        { "name": "planet", "repeat": planets, "parent": "carrier",
          "geared": [{ "to": "sun" }, { "to": "ring" }],
          "joint": { "type": "revolute", "axis": "y",
                     "at": [format!("=15 * cos(360 / {planets} * i)"), 0, format!("=15 * sin(360 / {planets} * i)")] },
          "shape": { "op": "gear", "teeth": 18, "module": 1, "height": 4,
                     "at": [format!("=15 * cos(360 / {planets} * i)"), 0, format!("=15 * sin(360 / {planets} * i)")] } }
    ])
}

fn gears(parts: Value, animations: Value) -> Result<Vec<Clip<String>>, SolidError> {
    let recipe = Recipe::from_value(json!({
        "name": "g", "resolution": 32, "parts": parts, "animations": animations
    }))
    .expect("recipe");
    recipe.animations(&recipe.parts(&no_meshes)?)
}

fn end(clip: &Clip<String>, part: &str) -> f64 {
    let track = clip.tracks.iter().find(|t| t.target == part);
    track.map_or(0.0, |t| t.sample(clip.duration, clip.duration).to_degrees())
}

#[test]
fn gears_find_their_ratio_and_place() {
    let run = json!([{ "name": "run", "duration": 1, "tracks": [
        { "part": "sun", "keys": [[0, 0], [1, 600]], "ease": "linear" }] }]);
    let clips = gears(planetary(3), run.clone()).expect("build");
    // One turn of the carrier takes 1 + ring / sun = 5 turns of the sun.
    assert!((end(&clips[0], "carrier") - 120.0).abs() < 1e-6);
    // Against the carrier, planets roll in the ring.
    assert!((end(&clips[0], "planet_1") - -120.0 * 48.0 / 18.0).abs() < 1e-6);
    let error = gears(planetary(7), run).expect_err("teeth collide");
    assert!(
        error.message.contains("divisible by the number"),
        "{}",
        error.message
    );
}

#[test]
fn teeth_never_overlap_while_gears_turn() {
    let recipe = Recipe::from_value(json!({ "name": "g", "parts": planetary(3) })).expect("recipe");
    let parts = recipe.parts(&no_meshes).expect("parts");
    let shape = |name: &str| {
        let part = parts.iter().find(|p| p.name == name).expect("part");
        part.shape.clone().expect("shape")
    };
    let (sun, planet, ring) = (shape("sun"), shape("planet_1"), shape("ring"));
    let spin = |p: Vec3, center: Vec3, degrees: f64| {
        c3d_core::math::DQuat::from_rotation_y(degrees.to_radians()) * (p - center) + center
    };
    let center = Vec3::new(-7.5, 0.0, 15.0 * 60f64.to_radians().sin());
    for step in 0..12 {
        // Seen from the carrier, one tooth in all.
        let turn = 30.0 / 12.0 * f64::from(step);
        let mut most = f64::NEG_INFINITY;
        for i in 0..200 * 200 {
            let spot = Vec3::new(f64::from(i % 200) - 99.5, 0.0, f64::from(i / 200) - 99.5);
            let p = center + spot * 0.1;
            let a = planet.distance(spin(p, center, turn * 12.0 / 18.0));
            let b = sun.distance(spin(p, Vec3::ZERO, -turn));
            let c = ring.distance(spin(p, Vec3::ZERO, turn * 12.0 / 48.0));
            most = most.max((-a).min((-b).max(-c)));
        }
        assert!(most < 0.045, "step {step}: {most}");
    }
}

#[test]
fn trains_racks_belts_and_screws_go_along() {
    let hinge = |x: f64, z: f64| json!({ "type": "revolute", "axis": "y", "at": [x, 0, z] });
    let gear = |teeth: u32, at: [f64; 3]| json!({ "op": "gear", "teeth": teeth, "module": 2, "height": 4, "at": at });
    let parts = json!([
        { "name": "motor", "joint": hinge(0.0, 0.0), "shape": gear(10, [0.0, 0.0, 0.0]) },
        // Two gears on one part. Those that fit are found, also in mirrored shapes.
        { "name": "middle", "joint": hinge(50.0, 0.0), "geared": { "to": "motor" },
          "shape": { "op": "union", "children": [
            { "op": "intersect", "at": [50, 0, 0], "children": [
              { "op": "mirror", "axis": "x", "child": gear(40, [0.0, 0.0, 0.0]) },
              { "op": "box", "size": [200, 200, 200] }] },
            gear(12, [50.0, 4.0, 0.0])] } },
        { "name": "rack", "joint": { "type": "prismatic", "axis": "x" }, "geared": { "to": "middle" },
          "shape": { "op": "rack", "teeth": 9, "module": 2, "height": 4, "at": [50, 4, 12] } },
        { "name": "belt", "joint": hinge(0.0, 90.0), "geared": { "to": "motor", "ratio": 0.5 },
          "shape": { "op": "sphere", "radius": 1 } },
        { "name": "screw", "geared": { "to": "screw", "joint": "rise", "to_joint": "turn", "ratio": 0.01 },
          "joint": [{ "name": "rise", "type": "prismatic", "axis": "y" },
                    { "name": "turn", "type": "revolute", "axis": "y" }],
          "shape": { "op": "sphere", "radius": 1 } }
    ]);
    let run = |part: &str, joint: Option<&str>| {
        json!([{ "name": "run", "duration": 1, "tracks": [
            { "part": part, "keys": [[0, 0], [0.4, 100], [1, 360]] }] }])
        .as_array_mut()
        .map(|clips| {
            if let Some(joint) = joint {
                clips[0]["tracks"][0]["joint"] = json!(joint);
            }
            json!(clips)
        })
        .expect("list")
    };
    let clips = gears(parts.clone(), run("motor", None)).expect("build");
    let clip = &clips[0];
    assert!((end(clip, "middle") - -90.0).abs() < 1e-9);
    assert!((end(clip, "belt") - 180.0).abs() < 1e-9);
    // A quarter turn of a wheel with radius 12, along -X where it touches the rack.
    let rack = end(clip, "rack").to_radians();
    assert!(
        (rack - -12.0 * std::f64::consts::FRAC_PI_2).abs() < 1e-9,
        "{rack}"
    );
    // Keys are kept as they are written.
    assert!(clip.tracks.iter().all(|t| t.keys.len() == 3));

    let clips = gears(parts.clone(), run("screw", Some("turn"))).expect("build");
    let rise = clips[0].tracks.iter().find(|t| t.target == "screw_rise");
    assert!((rise.expect("track").keys[2][1] - 3.6).abs() < 1e-9);

    // Joints may be named without `ratio` too, if they are the ones that turn the gears.
    // Here `lift` carries both gears.
    let named = |joint: &str| {
        let mut parts = parts.clone();
        parts[0]["joint"] = json!([
            { "name": "lift", "type": "prismatic", "axis": "y" },
            { "name": "turn", "type": "revolute", "axis": "y" }]);
        parts[1]["parent"] = json!("motor_lift");
        parts[2]["parent"] = json!("motor_lift");
        parts[1]["geared"]["to_joint"] = json!(joint);
        parts[3]["geared"]["to_joint"] = json!("turn");
        gears(parts, run("motor", Some("turn")))
    };
    let wrong = named("lift").expect_err("does not turn").to_string();
    assert!(wrong.contains("`motor_lift` does not turn"), "{wrong}");
    let unknown = named("spin").expect_err("no such joint").to_string();
    assert!(unknown.contains("lift, turn"), "{unknown}");
    let named = named("turn");
    assert!((end(&named.expect("build")[0], "middle") - -90.0).abs() < 1e-9);
}

#[test]
fn booleans_take_a_single_child() {
    let ball = json!({ "op": "sphere", "radius": 1 });
    for op in ["union", "difference", "intersect"] {
        let shape = json!({ "op": op, "smooth": 0.1, "children": [ball] });
        let shape = Shape::parse(shape, "shape", &no_meshes).expect("one is enough");
        assert_eq!(shape.distance(Vec3::new(3.0, 0.0, 0.0)), 2.0);
        assert_eq!(shape.distance(Vec3::ZERO), -1.0);
        let none = json!({ "op": op, "children": [] });
        let error = Shape::parse(none, "shape", &no_meshes).expect_err("nothing there");
        assert!(error.to_string().contains("`children` is empty"));
    }
}

#[test]
fn gears_that_do_not_fit_are_explained() {
    let error = |second: Value| {
        let mut second = second;
        let object = second.as_object_mut().expect("part");
        object.insert("name".into(), json!("b"));
        object
            .entry("geared")
            .or_insert_with(|| json!({ "to": "a" }));
        object
            .entry("joint")
            .or_insert_with(|| json!({ "type": "revolute", "axis": "y", "at": [25, 0, 0] }));
        let parts = json!([
            { "name": "a", "joint": { "type": "revolute", "axis": "y" },
              "shape": { "op": "gear", "teeth": 20, "module": 1, "height": 4 } },
            second
        ]);
        gears(parts, json!([])).expect_err("must fail").to_string()
    };
    let gear = |extra: Value| {
        let mut gear =
            json!({ "op": "gear", "teeth": 30, "module": 1, "height": 4, "at": [25, 0, 0] });
        let object = gear.as_object_mut().expect("shape");
        object.extend(extra.as_object().expect("object").clone());
        gear
    };
    let shape = |extra: Value| error(json!({ "shape": gear(extra) }));
    assert!(shape(json!({ "at": [27, 0, 0] })).contains("should be 25.000000 apart"));
    assert!(shape(json!({ "at": [25, 9, 0] })).contains("same height"));
    assert!(shape(json!({ "module": 1.1 })).contains("same `module`"));
    assert!(shape(json!({ "helix": 10 })).contains("opposite `helix`"));
    assert!(shape(json!({ "rotate": [90, 0, 0] })).contains("not parallel"));
    assert!(shape(json!({ "pressure_angle": 25 })).contains("pressure_angle"));
    assert!(shape(json!({ "teeth": 3 })).contains("`teeth`"));
    assert!(shape(json!({ "ring": 10 })).contains("`ring`"));
    let ball = json!({ "op": "sphere", "radius": 1 });
    assert!(error(json!({ "shape": ball })).contains("no `gear`"));
    let off = json!({ "type": "revolute", "axis": "y" });
    assert!(error(json!({ "shape": gear(json!({})), "joint": off })).contains("center"));
    let itself = json!({ "to": "b", "ratio": 2 });
    assert!(error(json!({ "shape": ball, "geared": itself })).contains("itself"));
}

#[test]
fn gears_mesh_into_closed_solids() {
    for extra in [json!({}), json!({ "helix": 25 }), json!({ "ring": 14 })] {
        let mut shape = json!({ "op": "gear", "teeth": 20, "module": 1, "height": 4 });
        let object = shape.as_object_mut().expect("shape");
        object.extend(extra.as_object().expect("object").clone());
        let built = build_at(shape, 96);
        assert_eq!(built.report.mesh.shells, 1);
        let volume = built.report.mesh.volume;
        // Teeth and gaps are about even around the pitch circle.
        let disc = std::f64::consts::PI * 100.0 * 4.0;
        let expected = if extra.get("ring").is_some() {
            std::f64::consts::PI * 14.0 * 14.0 * 4.0 - disc
        } else {
            disc
        };
        assert!((volume / expected - 1.0).abs() < 0.06, "{extra}: {volume}");
    }
    let rack = json!({ "op": "rack", "teeth": 5, "module": 1, "height": 4 });
    let built = build_at(rack, 96);
    assert_eq!(built.report.mesh.shells, 1);
}

/// A bolt, and a nut somewhere along it.
fn bolt_and_nut(hole: Value, nut: Value) -> Value {
    let mut thread = json!({ "op": "thread", "size": "M8", "length": 0.006, "hole": true,
        "at": [0, 0.0083, 0] });
    let object = thread.as_object_mut().expect("shape");
    object.extend(hole.as_object().expect("object").clone());
    let mut part = json!({ "name": "nut", "shape": { "op": "difference", "children": [
        { "op": "cylinder", "radius": 0.007, "height": 0.006, "at": [0, 0.0083, 0] }, thread] } });
    let object = part.as_object_mut().expect("part");
    object.extend(nut.as_object().expect("object").clone());
    json!([
        { "name": "bolt", "joint": { "type": "revolute", "axis": "y" },
          "shape": { "op": "thread", "size": "M8", "length": 0.02 } },
        part
    ])
}

#[test]
fn threads_fit_and_lead_what_turns_on_them() {
    let run = |part: &str| {
        json!([{ "name": "run", "duration": 1, "tracks": [
            { "part": part, "keys": [[0, 0], [1, 720]], "ease": "linear" }] }])
    };
    let way = |clip: &Clip<String>, part: &str| end(clip, part).to_radians();
    let screw = json!({ "joint": { "type": "screw", "axis": "y" } });
    let parts = bolt_and_nut(json!({}), screw.clone());
    let clips = gears(parts.clone(), run("nut")).expect("nut");
    assert!((way(&clips[0], "nut_advance") - 0.0025).abs() < 1e-9);
    assert!((end(&clips[0], "nut") - 720.0).abs() < 1e-6);
    // A nut that only slides goes the other way when the bolt turns.
    let slides =
        json!({ "joint": { "type": "prismatic", "axis": "y" }, "geared": { "to": "bolt" } });
    let clips = gears(bolt_and_nut(json!({}), slides.clone()), run("bolt")).expect("lead screw");
    assert!((way(&clips[0], "nut") + 0.0025).abs() < 1e-9);
    // Lids without a thread say how steep it is.
    let lid = json!([{ "name": "lid", "shape": { "op": "sphere", "radius": 1 },
        "joint": { "type": "screw", "axis": "y", "pitch": -0.004 } }]);
    let clips = gears(lid, run("lid")).expect("lid");
    assert!((way(&clips[0], "lid_advance") + 0.008).abs() < 1e-9);

    // No material of one is in the other.
    let recipe = Recipe::from_value(json!({ "name": "t", "parts": parts })).expect("recipe");
    let parts = recipe.parts(&no_meshes).expect("parts");
    let [bolt, .., nut] = parts.as_slice() else {
        panic!("{parts:?}")
    };
    assert!(bolt.resolution > 100, "{}", bolt.resolution);
    let (bolt, nut) = (bolt.shape.as_ref(), nut.shape.as_ref());
    let (bolt, nut) = (bolt.expect("bolt"), nut.expect("nut"));
    let mut close = 0;
    for i in 0..200_000 {
        let f = |m: i32| f64::from(i % m) / f64::from(m) - 0.5;
        let p = Vec3::new(f(83) * 0.01, 0.0083 + f(61) * 0.006, f(47) * 0.01);
        let (a, b) = (bolt.distance(p), nut.distance(p));
        assert!(a > -1e-9 || b > -1e-9, "{p}");
        close += i32::from(a.max(b) < 0.0001);
    }
    assert!(close > 1000, "{close}");

    let error = |hole: Value, nut: &Value| {
        let parts = bolt_and_nut(hole, nut.clone());
        gears(parts, json!([])).expect_err("must fail").to_string()
    };
    assert!(error(json!({ "size": "M8x1" }), &screw).contains("pitches"));
    assert!(error(json!({ "left": true }), &screw).contains("left-handed"));
    assert!(error(json!({ "starts": 2 }), &screw).contains("`starts`"));
    assert!(error(json!({ "size": "M9" }), &screw).contains("not known"));
    assert!(error(json!({ "at": [0.01, 0.0083, 0] }), &screw).contains("give `pitch`"));
    assert!(error(json!({ "size": "M6" }), &slides).contains("no thread"));
    let fixed = json!({ "geared": { "to": "bolt" } });
    assert!(error(json!({}), &fixed).contains("need two joints"));
}

#[test]
fn threads_and_coils_mesh_into_closed_solids() {
    let hole = json!({ "op": "difference", "children": [
        { "op": "cylinder", "radius": 0.007, "height": 0.006 },
        { "op": "thread", "size": "M8", "length": 0.006, "hole": true }] });
    for shape in [
        json!({ "op": "thread", "size": "M8", "length": 0.012 }),
        json!({ "op": "thread", "diameter": 0.03, "pitch": 0.004, "depth": 0.001, "length": 0.012 }),
        json!({ "op": "thread", "diameter": 0.01, "pitch": 0.002, "form": "trapezoid",
            "starts": 2, "left": true, "length": 0.012 }),
        hole,
    ] {
        let built = build_at(shape.clone(), 32);
        assert_eq!(built.report.mesh.shells, 1, "{shape}");
        assert!(built.report.mesh.watertight, "{shape}");
        assert!(
            built.report.warnings.is_empty(),
            "{:?}",
            built.report.warnings
        );
    }
    let spring = json!({ "op": "coil", "radius": 1, "height": 3, "turns": 4, "wire_radius": 0.15 });
    let built = build_at(spring, 96);
    let length = (std::f64::consts::TAU * 4.0).hypot(3.0);
    let expected = length * std::f64::consts::PI * 0.15 * 0.15;
    assert_eq!(built.report.mesh.shells, 1);
    assert!((built.report.mesh.volume / expected - 1.0).abs() < 0.01);
    let error = |shape: Value| {
        let recipe = json!({ "name": "t", "parts": [{ "name": "a", "shape": shape }] });
        let recipe = Recipe::from_value(recipe).expect("recipe");
        recipe.parts(&no_meshes).expect_err("must fail").to_string()
    };
    let coil = |extra: Value| {
        let mut coil = json!({ "op": "coil", "radius": 1, "height": 3, "turns": 4 });
        let object = coil.as_object_mut().expect("shape");
        object.extend(extra.as_object().expect("object").clone());
        error(coil)
    };
    assert!(coil(json!({})).contains("either `wire_radius`"));
    assert!(coil(json!({ "wire_radius": 0.5 })).contains("apart"));
    assert!(coil(json!({ "points": [[-2, 0], [0, 0], [0, 1]] })).contains("over the axis"));
}

#[test]
fn blends_fill_corners_and_leave_common_faces_flat() {
    let plate = |at: [f64; 3], size: [f64; 3], round: f64| json!({"op": "box", "at": at, "size": size, "round": round});
    // An L of two plates as thick as each other. The rims of one may be rounded.
    for round in [0.0, 0.1] {
        let shape = json!({"op": "union", "smooth": 1.0, "children": [
            plate([0.0, 0.0, 2.0], [8.0, 1.0, 4.0], 0.0),
            plate([-2.0, 0.0, 0.0], [4.0, 1.0, 8.0], round),
        ]});
        let shape = Shape::parse(shape, "shape", &no_meshes).unwrap();
        for i in 0..41 {
            for j in 0..41 {
                let (x, z) = (f64::from(i) * 0.2 - 4.0, f64::from(j) * 0.2 - 4.0);
                for y in [0.52, -0.52] {
                    let d = shape.distance(Vec3::new(x, y, z));
                    assert!(d > 0.0, "{round}: {d} at {x} {y} {z}");
                }
            }
        }
        // The inner corner is at x = 0, z = 0.
        assert!(shape.distance(Vec3::new(0.15, 0.0, -0.15)) < 0.0);
        assert!(shape.distance(Vec3::new(0.6, 0.0, -0.6)) > 0.2);
    }
}

#[test]
fn blends_do_not_jump() {
    // Fields of plates jump in direction halfway between their faces, near which corners are
    // rounded here.
    let plate = json!({ "op": "cylinder", "radius": 43, "height": 5 });
    let block = json!({ "op": "box", "size": [60, 20, 100], "at": [0, 0, 0] });
    for op in ["union", "intersect", "difference"] {
        let shape = json!({ "op": op, "smooth": 4, "children": [plate, block] });
        let shape = Shape::parse(shape, "shape", &no_meshes).expect("valid");
        // Around where the side of the block meets the rim of the plate.
        for i in 0..40_000 {
            let place = |k: f64| (f64::from(i) * k).fract() * 2.0 - 1.0;
            let away = Vec3::new(place(0.754_877), place(0.569_84), place(0.430_159));
            let p = Vec3::new(30.0, 0.0, 30.8) + away * Vec3::new(8.0, 5.0, 8.0);
            // Right below the surface of a union, small jumps do not show.
            let d = shape.distance(p);
            if op == "union" && d < 0.0 && d > -1.0 {
                continue;
            }
            let step = 0.01;
            let jump = (shape.distance(p + Vec3::splat(step)) - shape.distance(p)).abs();
            assert!(jump < 0.12, "{op}: {jump} at {p}");
        }
    }
}

#[test]
fn expressions_know_inverse_trigonometry() {
    for (text, expected) in [
        ("asin(0.5)", 30.0),
        ("acos(0.5)", 60.0),
        ("atan(1)", 45.0),
        ("atan2(1, -1)", 135.0),
    ] {
        let raw = json!({ "a": format!("={text}") });
        let raw = raw.as_object().expect("object");
        let found = crate::expr::resolve_parameters(raw).expect("valid")["a"];
        assert!((found - expected).abs() < 1e-9, "{text}: {found}");
    }
    let raw = json!({ "a": "=asin(2)" });
    assert!(crate::expr::resolve_parameters(raw.as_object().expect("object")).is_err());
}

#[test]
fn rounded_rims_leave_common_faces_flat() {
    // A crank web: two disks and a bar, equally thick, with all rims rounded.
    let disk = |x: f64, radius: f64| {
        json!({ "op": "cylinder", "radius": radius, "height": 7, "round": 0.8,
                "rotate": [90, 0, 0], "at": [x, 0, 0] })
    };
    let bar = json!({ "op": "box", "size": [20, 25, 7], "round": 0.8, "at": [10, 0, 0] });
    let shape = json!({ "op": "union", "smooth": 4,
                        "children": [disk(0.0, 14.0), disk(20.0, 12.5), bar] });
    let web = Shape::parse(shape.clone(), "shape", &no_meshes).expect("valid");
    let step = Vec3::splat(0.02);
    for i in 0..=80 {
        for j in 0..=60 {
            let p = Vec3::new(f64::from(i) * 0.6 - 15.0, f64::from(j) * 0.5 - 15.0, 3.5);
            assert!(web.distance(p) > -1e-9, "{} at {p}", web.distance(p));
            // Right below, blends begin and end without a jump.
            let below = p - Vec3::Z * 0.1;
            let jump = (web.distance(below + step) - web.distance(below)).abs();
            assert!(jump < 0.08, "{jump} at {below}");
        }
    }
    // The shallow corner between the disk and the side of the bar is filled still.
    let corner = Vec3::new((14.0f64.powi(2) - 12.5f64.powi(2)).sqrt(), 12.5, 0.0);
    assert!(web.distance(corner) < -0.03, "{}", web.distance(corner));
}

#[test]
fn tubes_end_without_a_gap() {
    // Places exactly on the flat ends, up to rounding, are on no segment or beyond the end.
    let (a, b) = (
        Vec3::new(0.024, 0.034, 0.009),
        Vec3::new(0.037, 0.0045, 0.015),
    );
    let tube = json!({ "op": "tube", "points": [a.to_array(), b.to_array()], "curved": false,
                       "radius": [0.0062, 0.0032] });
    let shape = Shape::parse(tube.clone(), "shape", &no_meshes).expect("valid");
    let axis = (b - a).normalize();
    let u = axis.any_orthonormal_vector();
    for i in 0..2000 {
        let turn = c3d_core::math::DQuat::from_axis_angle(axis, f64::from(i) * 0.7);
        let away = turn * u * (0.003 * f64::from(i) / 2000.0);
        for end in [a, b] {
            let d = shape.distance(end + away);
            assert!(d.abs() < 1e-9, "{d} at {i}");
        }
    }
    // Blended with something else, that broke the modeler.
    let ball = json!({ "op": "sphere", "radius": 0.0055, "at": b.to_array() });
    let leg = json!({ "op": "difference", "children": [
        { "op": "mirror", "axis": "x", "child": { "op": "mirror", "axis": "z", "child":
            { "op": "union", "smooth": 0.002, "children": [tube, ball] } } },
        { "op": "box", "size": [0.2, 0.02, 0.2], "at": [0, -0.01, 0] }] });
    assert!(build_at(leg, 200).report.mesh.watertight);
}

#[test]
fn reports_say_where() {
    // A thin wire and a small ball away from a block, everything turned and moved.
    let shape = json!({ "op": "union", "at": [1, 0, 0], "rotate": [0, 0, 90], "children": [
        { "op": "box", "size": [1, 1, 1] },
        { "op": "sphere", "radius": 0.2, "at": [2, 0, 0] },
        { "op": "cylinder", "radius": 0.02, "height": 1, "at": [0, 0.8, 0] },
    ]});
    let report = build_at(shape, 48).report;
    let has = |text: &str| report.warnings.iter().any(|w| w.contains(text));
    // Along X becomes along Y, and along Y against X.
    assert!(
        has("of the cylinder around [0.2000, 0.0000, 0.0000]"),
        "{:?}",
        report.warnings
    );
    assert!(has("a piece on its own, 0.40"), "{:?}", report.warnings);
    assert!(has("around [1.00"), "{:?}", report.warnings);
    if report.max_deviation > report.cell_size * 0.1 {
        assert!(report.max_deviation_at.is_some());
    }
}

#[test]
fn blends_do_not_rise_above_faces() {
    // The rod is a little narrower than the box, and ends inside.
    let rod = json!({ "op": "cylinder", "radius": 6.5, "height": 34, "at": [0, -13, 0] });
    let block = json!({ "op": "box", "size": [14, 16, 16], "at": [0, 9, 0] });
    let thick = json!({ "op": "cylinder", "radius": 7, "height": 20, "at": [0, 11, 0] });
    let blend = |other: &serde_json::Value| {
        let shape = json!({ "op": "union", "smooth": 3, "children": [rod, other] });
        Shape::parse(shape, "shape", &no_meshes).expect("valid")
    };
    let (flat, round) = (blend(&block), blend(&thick));
    for i in 0..=60 {
        for j in 0..=40 {
            let y = f64::from(i) * 0.2 - 4.0;
            let side = Vec3::new(7.001, y, f64::from(j) * 0.35 - 7.0);
            assert!(
                flat.distance(side) > 0.0,
                "{} at {side}",
                flat.distance(side)
            );
            let (sin, cos) = (f64::from(j) * 9.0).to_radians().sin_cos();
            let side = Vec3::new(7.001 * cos, y, 7.001 * sin);
            assert!(
                round.distance(side) > 0.0,
                "{} at {side}",
                round.distance(side)
            );
        }
    }
    // Corners below are filled still: the wide one and the narrow one.
    assert!(flat.distance(Vec3::new(0.0, 0.7, 6.8)) < 0.0);
    assert!(round.distance(Vec3::new(6.6, 0.9, 0.0)) < 0.0);
}

#[test]
fn flat_faces_with_rounded_rims_are_shaded_flat() {
    let disk = json!({ "op": "cylinder", "radius": 10, "height": 10, "round": 0.7,
                       "rotate": [90, 0, 0] });
    let part = build_at(disk, 40);
    let mesh = &part.mesh;
    let mut found = 0;
    for corners in mesh.indices.chunks(3) {
        let [a, b, c] =
            [0, 1, 2].map(|i| Vec3::from(mesh.positions[corners[i] as usize].map(f64::from)));
        let across = (b - a).cross(c - a);
        let longest = a.distance(b).max(b.distance(c)).max(c.distance(a));
        // Those that reach far across the front.
        if across.z > across.length() * 0.99 && longest > 5.0 {
            found += 1;
            for i in corners {
                let normal = mesh.normals[*i as usize];
                assert!(normal[2] > 0.999_99, "{normal:?} on a side of {longest}");
            }
        }
    }
    assert!(found > 5, "{found}");
}

/// Size of the surface with the part's own look, and of each area.
fn painted(part: &Built) -> Vec<f64> {
    let mesh = &part.mesh;
    let corner = |i: u32| Vec3::from(mesh.positions[i as usize].map(f64::from));
    let size = |t: &[u32]| {
        let [a, b, c] = [t[0], t[1], t[2]].map(corner);
        (b - a).cross(c - a).length() * 0.5
    };
    let sizes = mesh.looks().into_iter().map(|(_, range)| {
        let indices = &mesh.indices[range.start * 3..range.end * 3];
        indices.chunks(3).map(size).sum()
    });
    sizes.collect()
}

fn assert_sizes(shape: Value, paint: Value, expected: &[f64]) -> Built {
    let part = build_painted(shape, paint);
    let sizes = painted(&part);
    assert_eq!(sizes.len(), expected.len(), "{sizes:?}");
    for (size, expected) in sizes.iter().zip(expected) {
        assert!((size - expected).abs() < 2e-3, "{sizes:?} {expected:?}");
    }
    part
}

fn build_painted(shape: Value, paint: Value) -> Built {
    let recipe = Recipe::from_value(json!({ "name": "test", "resolution": 32,
        "parts": [{ "name": "part", "metallic": 0.5, "shape": shape, "paint": paint }] }))
    .expect("recipe");
    let part: Built = build_recipe(&recipe, &no_meshes)
        .expect("build")
        .parts
        .remove(0)
        .into();
    part.mesh.validate().expect("valid asset");
    assert!(analyze_mesh(&part.mesh).watertight, "{:?}", part.report);
    part
}

#[test]
fn shapes_color_the_surface_in_or_on_them() {
    let red = json!([1, 0, 0]);
    let cube = json!({ "op": "box", "size": [1, 1, 1] });
    // A small mark that is no multiple of the grid, turned, and one around an edge.
    let part = assert_sizes(
        cube.clone(),
        json!([
            { "op": "box", "size": [0.21, 0.034, 0.1], "at": [0.1, 0.13, 0.5],
              "rotate": [0, 0, 33], "color": red },
            { "op": "box", "size": [0.2, 0.2, 0.2], "at": [0.5, 0, -0.5], "color": [0, 0, 1, 0.5],
              "metallic": 0.1, "emissive": [0, 0, 0.2] }
        ]),
        &[6.0 - 0.21 * 0.034 - 0.04, 0.21 * 0.034, 0.04],
    );
    let areas = &part.mesh.areas;
    assert_eq!((areas[0].metallic, areas[1].metallic), (0.5, 0.1));
    assert_eq!(areas[1].color, [0.0, 0.0, 1.0, 0.5]);
    assert_eq!(areas[1].emissive, [0.0, 0.0, 0.2]);
    // Later ones cover earlier ones, and the same look is one area.
    assert_sizes(
        cube.clone(),
        json!([
            { "op": "box", "size": [0.4, 0.4, 0.1], "at": [0, 0, 0.5], "color": red },
            { "op": "box", "size": [0.2, 0.2, 0.1], "at": [0, 0, 0.5], "color": [0, 1, 0] },
            { "op": "box", "size": [0.1, 0.1, 0.1], "at": [0.4, 0.4, 0.5], "color": red }
        ]),
        &[6.0 - 0.17, 0.13, 0.04],
    );
    // What cuts colors the faces that it cuts, but not the inside of a hole that it crosses.
    let hole = json!({ "op": "box", "size": [0.5, 0.5, 2] });
    let cut = json!({ "op": "box", "size": [2, 2, 1], "at": [0, 0, 0.75], "color": red });
    assert_sizes(
        json!({ "op": "difference", "children": [cube.clone(), hole.clone(), cut] }),
        json!([]),
        &[0.75 + 3.0 + 1.5, 0.75],
    );
    let keep = json!({ "op": "box", "size": [2, 2, 1], "at": [0, 0, -0.25], "color": red });
    let drilled = json!({ "op": "difference", "children": [cube.clone(), hole] });
    assert_sizes(
        json!({ "op": "intersect", "children": [drilled, keep] }),
        json!([]),
        &[0.75 + 3.0 + 1.5, 0.75],
    );
    // A joined shape keeps its color, also where its faces are flush with others.
    let slab = json!({ "op": "box", "size": [1, 0.5, 1], "at": [1, -0.25, 0], "color": red });
    assert_sizes(
        json!({ "op": "union", "children": [cube, slab] }),
        json!([]),
        &[5.5, 2.0 + 2.0 * 0.5 + 0.5],
    );
}

#[test]
fn borders_that_nearly_coincide_leave_a_sound_mesh() {
    // One after the other cuts off a bit of what the one before has left.
    let marks = (0..8).map(|i| {
        let size = 0.5 + 1e-5 * f64::from(i % 5);
        json!({ "op": "cylinder", "radius": size * 0.6, "height": 3, "at": [0.1, 0, 0],
                "rotate": [30, 0, 40.0 + 1e-4 * f64::from(i)],
                "color": [f64::from(i) * 0.1, 0, 0] })
    });
    let part = build_painted(json!({ "op": "box", "size": [1, 1, 1] }), marks.collect());
    assert_eq!(part.report.mesh.shells, 1);
    let mesh = &part.mesh;
    let corner = |i: &u32| mesh.positions[*i as usize];
    for t in mesh.indices.chunks(3) {
        let [a, b, c] = [&t[0], &t[1], &t[2]].map(corner);
        assert!(a != b && b != c && c != a);
    }
}

#[test]
fn colors_that_cannot_be_seen_or_read_are_reported() {
    let cube = json!({ "op": "box", "size": [1, 1, 1] });
    let inside = json!([{ "op": "sphere", "radius": 0.2, "color": [1, 0, 0] }]);
    let part = build_painted(cube.clone(), inside);
    assert!(part.report.warnings[0].contains("`parts[0].paint[0]` is not seen"));
    assert!(part.mesh.areas.is_empty());
    let fault = |shape: Value, paint: Value| {
        error(json!({ "name": "t", "parts": [{ "name": "p", "shape": shape, "paint": paint }] }))
    };
    assert!(fault(cube.clone(), json!([cube.clone()])).contains("paint[0]: needs a `color`"));
    let shiny = json!({ "op": "box", "size": [1, 1, 1], "metallic": 1 });
    assert!(fault(shiny, json!([])).contains("needs a `color` too"));
    let bright = json!({ "op": "box", "size": [1, 1, 1], "color": [255, 0, 0] });
    assert!(fault(bright, json!([])).contains("not 0..255"));
}

#[test]
fn tubes_that_fold_are_reported() {
    let tube = |radius: f64| {
        json!({ "op": "tube", "radius": radius,
                "points": [[0, 0, 0], [0.5, 1, 0], [1, 0, 0]] })
    };
    let folds = |shape: Value| {
        let warnings = build(shape).report.warnings;
        warnings.iter().filter(|w| w.contains("folds")).count()
    };
    assert_eq!(folds(tube(0.2)), 1);
    assert_eq!(folds(tube(0.03)), 0);
    // Reported once for all copies, in the coordinates of the points.
    let pair = json!({ "op": "mirror", "axis": "z", "child":
        { "op": "union", "children": [tube(0.2)], "at": [0, 0, 1], "scale": 2 } });
    assert_eq!(folds(pair), 1);
    // Out of sight.
    let hidden = json!({ "op": "union", "children": [tube(0.2),
        { "op": "box", "size": [0.4, 0.9, 0.5], "at": [0.5, 0.5, 0] }] });
    assert_eq!(folds(hidden), 0);
}

#[test]
fn needles_and_foils_are_whole() {
    for turn in [0, 13, 31, 45, 60, 77, 90] {
        let needle = build_at(
            json!({ "op": "extrude", "points": [[-0.01, 0], [0.01, 0], [0, 0.2]],
                    "height": 0.004, "rotate": [0, 0, turn] }),
            100,
        );
        let (sin, cos) = f64::from(turn).to_radians().sin_cos();
        let along = |p: &[f32; 3]| f64::from(p[1]) * cos - f64::from(p[0]) * sin;
        let tip = needle.mesh.positions.iter().map(along).fold(0.0, f64::max);
        close(tip, 0.2, 1e-5);
        assert_eq!(needle.report.mesh.shells, 1, "{turn}");
        close(needle.report.mesh.volume, 8e-6, 1e-3);
    }
    // Less than half as thick as a cell.
    for tilt in [0, 1, 7, 30, 45] {
        let foil = build_at(
            json!({ "op": "box", "size": [0.1, 0.0004, 0.1], "rotate": [tilt, 0, tilt] }),
            100,
        );
        assert_eq!(foil.report.mesh.shells, 1, "{tilt}");
        close(foil.report.mesh.volume, 4e-6, 0.015);
    }
}

#[test]
fn what_is_too_thin_is_named() {
    let hair = |width: f64| {
        build_at(
            json!({ "op": "union", "children": [
                { "op": "box", "size": [0.1, 0.1, 0.1] },
                { "op": "box", "size": [width, 0.1, width], "at": [0.02, 0.09, 0] }] }),
            100,
        )
    };
    let warned =
        |built: &Built| (built.report.warnings.iter()).any(|w| w.contains("missing around"));
    let (fine, lost) = (hair(0.0003), hair(0.00001));
    assert!(
        !warned(&fine) && warned(&lost),
        "{:?}",
        lost.report.warnings
    );
    close(fine.report.mesh.max[1], 0.14, 0.01);
}

#[test]
fn colors_end_at_edges_and_are_measured() {
    let built = build_at(
        json!({ "op": "difference", "children": [
            { "op": "cylinder", "radius": 0.02, "height": 0.05, "round": 0.002 },
            { "op": "cylinder", "radius": 0.015, "height": 0.05, "at": [0, 0.01, 0] },
            { "op": "box", "size": [0.1, 0.1, 0.1], "at": [0, 0, 0.05], "color": [1, 0, 0] }] }),
        90,
    );
    let [cut] = &built.report.colors[..] else {
        panic!("{:?}", built.report.colors);
    };
    assert_eq!((cut.shape.as_str(), cut.pieces), ("shape.children[2]", 1));
    assert!(cut.min[2] > -0.015 * built.report.cell_size, "{cut:?}");
    assert!(cut.max[2] < 1e-7, "{cut:?}");
    close(cut.area, 0.04 * 0.05 - 0.03 * 0.04, 0.005);
}

#[test]
fn colors_of_the_same_size_are_reported_together() {
    let mark = |i: usize| {
        let long = if i == 2 { 0.02 } else { 0.01 };
        json!({ "op": "box", "size": [0.002, 0.01, long], "color": [0, 0, 0],
            "at": [i as f64 * 0.01 - 0.02, 0.005, 0] })
    };
    let recipe = Recipe::from_value(json!({ "name": "test", "resolution": 60, "parts": [{
        "name": "part", "shape": { "op": "box", "size": [0.1, 0.01, 0.05] },
        "paint": (0..5).map(mark).collect::<Vec<_>>()
    }] }))
    .expect("recipe");
    let part = build_recipe(&recipe, &no_meshes)
        .expect("build")
        .parts
        .remove(0);
    let colors = part.solid.expect("solid").report.colors;
    let [short, long] = &colors[..] else {
        panic!("{colors:?}");
    };
    assert_eq!(short.shape, "paint[0-1], paint[3-4]");
    assert_eq!((long.shape.as_str(), long.each), ("paint[2]", None));
    let each = short.each.expect("size");
    close(each[2], 0.01, 0.01);
    let row = short.pattern.as_ref().expect("a row");
    assert!((row.first[0][0] + 0.02).abs() < 5e-5, "{row:?}");
    assert!(
        (row.step.expect("a step")[0] - 0.01).abs() < 5e-5,
        "{row:?}"
    );
    assert_eq!((row.count, &row.without[..]), (5, &[2][..]));
    assert_eq!((short.flat, short.centers.len()), (None, 0));
    close(short.max[0] - short.min[0], 0.042, 0.01);
    close(short.area, 4.0 * 0.002 * 0.01, 0.02);
}

#[test]
fn turned_marks_are_reported_with_their_ends() {
    // The dial of a clock.
    let ring = |count: usize, wide: f64, long: f64, skip: bool| {
        (0..count).filter(move |i| !skip || i % 5 != 0).map(move |i| {
            json!({ "op": "box", "size": [wide, long, 0.004], "at": [0, 0.042 - long * 0.5, 0.005],
                "color": [0, 0, 0], "about": i })
        })
    };
    let turned = |(mut mark, count): (Value, usize)| {
        let about = mark["about"].take().as_f64().expect("number") * 360.0 / count as f64;
        mark.as_object_mut().expect("object").remove("about");
        json!({ "op": "union", "rotate": [0, 0, about], "color": [0, 0, 0], "children": [mark] })
    };
    let hours = ring(12, 0.003, 0.008, false).map(|mark| turned((mark, 12)));
    let minutes = ring(60, 0.001, 0.003, true).map(|mark| turned((mark, 60)));
    // Also when one shape draws all of them.
    let single =
        |marks: Vec<Value>| json!([{ "op": "union", "color": [0, 0, 0], "children": marks }]);
    let (hours, minutes): (Vec<_>, Vec<_>) = (hours.collect(), minutes.collect());
    let both = [hours.clone(), minutes.clone()].concat();
    for paint in [json!(both), single(hours), single(minutes)] {
        let recipe = Recipe::from_value(json!({ "name": "test", "resolution": 60, "parts": [{
            "name": "part",
            "shape": { "op": "cylinder", "radius": 0.045, "height": 0.01, "rotate": [90, 0, 0] },
            "paint": paint
        }] }))
        .expect("recipe");
        let built = build_recipe(&recipe, &no_meshes).expect("build");
        let solid = built.parts[0].solid.as_ref().expect("solid");
        let off = solid.report.cell_size * 0.1;
        assert!(solid.report.colors.len() <= 2, "{:?}", solid.report.colors);
        for marks in &solid.report.colors {
            let ring = marks.pattern.as_ref().expect("a ring");
            let hours = ring.count == 12;
            let (long, wide) = if hours {
                (0.008, 0.003)
            } else {
                (0.003, 0.001)
            };
            let flat = marks.flat.expect("flat");
            assert!(
                (flat[0] - long).abs() < off && (flat[1] - wide).abs() < off,
                "{flat:?}"
            );
            assert!(marks.each.is_none() && marks.ends.is_empty(), "{marks:?}");
            let left = if hours { (12, 0) } else { (60, 12) };
            assert_eq!((ring.count, ring.without.len()), left);
            let turn = ring.turn.as_ref().expect("a turn");
            assert!((turn.degrees - 360.0 / ring.count as f64).abs() < 1e-6);
            assert!(turn.center[0].hypot(turn.center[1]) < off, "{turn:?}");
            let mut away: Vec<_> = ring.first.iter().map(|p| p[0].hypot(p[1])).collect();
            away.sort_by(f64::total_cmp);
            assert!((away[0] - (0.042 - long)).abs() < off, "{away:?}");
            assert!((away[1] - 0.042).abs() < off, "{away:?}");
        }
    }
}

#[test]
fn marks_without_a_rule_are_listed() {
    let mark = |x: f64| {
        json!({ "op": "box", "size": [0.002, 0.01, 0.01], "color": [0, 0, 0],
            "at": [x, 0.005, 0] })
    };
    let places = [-0.04, -0.03, -0.013, 0.01, 0.035];
    let recipe = Recipe::from_value(json!({ "name": "test", "resolution": 60, "parts": [{
        "name": "part", "shape": { "op": "box", "size": [0.1, 0.01, 0.05] },
        "paint": places.map(mark)
    }] }))
    .expect("recipe");
    let built = build_recipe(&recipe, &no_meshes).expect("build");
    let colors = &built.parts[0].solid.as_ref().expect("solid").report.colors;
    assert_eq!((colors.len(), &colors[0].pattern), (1, &None));
    for (center, wanted) in colors[0].centers.iter().zip(places) {
        assert!((center[0] - wanted).abs() < 5e-5, "{center:?}");
    }
    assert_eq!(colors[0].centers.len(), 5);
}

#[test]
fn blunt_tips_hold_on_to_the_rest() {
    let hand = json!([
        [-0.0014, 0],
        [0.0014, 0],
        [0.0006, 0.0362],
        [0, 0.038],
        [-0.0006, 0.0362]
    ]);
    for resolution in (150..330).step_by(10) {
        let shape =
            json!({ "op": "extrude", "points": hand, "height": 0.001, "rotate": [0, 0, -60] });
        let built = build_at(shape, resolution);
        assert_eq!(built.report.mesh.shells, 1, "{resolution}");
    }
}

#[test]
fn edges_next_to_grid_nodes_are_sharp() {
    // A grid line passes the lower edge of the cut at different distances.
    for off in [0.0, 1e-8, 6e-8, 2e-7, 1e-6, 1e-5, 1e-4, 1e-3] {
        let cell = 0.1 / 40.0;
        // As in `Grid::new`, a node lies this far from the middle of the shape.
        let cells = (0.05 / cell + 2.618_f64).ceil() * 0.5;
        let low = (5.173 - cells + off) * cell;
        let shape = json!({ "op": "difference", "children": [
            { "op": "box", "size": [0.1, 0.05, 0.05] },
            { "op": "box", "size": [0.2, 0.05, 0.05], "at": [0, low + 0.025, 0.025] }
        ] });
        let built = build_at(shape, 40);
        let deviation = built.report.max_deviation / built.report.cell_size;
        assert!(deviation < 1e-3, "{off}: {deviation}");
    }
}

#[test]
fn neighbors_do_not_share_a_place() {
    let turn = [28.43586, 2.27956, 85.50974];
    let shape = json!({ "op": "union", "children": [
        { "op": "box", "size": [0.08, 0.00057, 0.05], "rotate": turn },
        { "op": "box", "size": [0.00057, 0.05, 0.05], "rotate": turn },
        { "op": "cylinder", "radius": 0.00057, "height": 0.08 }
    ] });
    let mesh = build_at(shape, 97).mesh;
    for t in mesh.indices.chunks(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| mesh.positions[i as usize]);
        assert!(a != b && b != c && c != a, "{a:?} {b:?} {c:?}");
    }
}

#[test]
fn small_roundings_on_large_parts_are_smooth() {
    // The rounding is as wide as a cell.
    let half = 0.02;
    let part = build_at(
        json!({ "op": "cylinder", "radius": 0.15, "height": half * 2.0, "round": 0.001,
            "rotate": [90, 0, 0] }),
        320,
    );
    assert!(part.report.max_deviation < part.report.cell_size * 0.2);
    assert!(part.report.mesh.triangles < 20_000);
    // Triangles that go down the side may start within the rounding, but must not be tinted
    // by the normal there.
    let along = |v: [f32; 3]| f64::from(v[2]);
    let (mut tinted, mut all) = (0.0, 0.0);
    for t in part.mesh.indices.chunks(3) {
        let corners = [t[0], t[1], t[2]].map(|i| i as usize);
        let heights = corners.map(|i| along(part.mesh.positions[i]));
        let tall = heights.iter().any(|h| (h - heights[0]).abs() > half);
        if tall {
            let tilts = corners.map(|i| along(part.mesh.normals[i]).abs());
            all += 1.0;
            tinted += f64::from(u8::from(tilts.iter().any(|tilt| *tilt > 0.05)));
        }
    }
    assert!(all > 100.0 && tinted < all * 0.02, "{tinted} of {all}");
}

#[test]
fn curved_edges_are_where_the_surfaces_meet() {
    // A pipe cut open along its axis. The grid is wide compared to how much it is curved.
    for resolution in [30, 41, 52, 63, 74, 85] {
        let part = build_at(
            json!({ "op": "difference", "children": [
                { "op": "box", "size": [1, 0.3, 0.3], "color": [0, 0, 1] },
                { "op": "cylinder", "radius": 0.08, "height": 2, "rotate": [0, 0, 90], "color": [0, 1, 0] },
                { "op": "box", "size": [2, 1, 1], "at": [0, 0, 0.5], "color": [1, 0, 0] } ] }),
            resolution,
        );
        let cell = part.report.cell_size;
        let mesh = &part.mesh.positions;
        // Nothing is just beside the edge.
        for p in mesh.iter().map(|p| p.map(f64::from)) {
            let (up, along) = (p[1].abs() - 0.08, p[2].abs());
            let beside = (up * up + along * along).sqrt() / cell;
            assert!(
                p[0].abs() > 0.499 || !(2e-3..0.09).contains(&beside),
                "{resolution}: {p:?} is {beside} cells off"
            );
        }
    }
}

/// Share of the surface where the normal that a renderer gets is off by more than an angle.
fn share_off(shape: &Value, resolution: u32, degrees: f64) -> f64 {
    let built = build_at(shape.clone(), resolution);
    let recipe = Recipe::from_value(json!({
        "name": "test", "parts": [{ "name": "part", "shape": shape }]
    }));
    let parts = recipe.expect("recipe").parts(&no_meshes).expect("parts");
    let exact = crate::local::Local::whole(parts[0].shape.as_ref().expect("shape"));
    let (mut off, mut all) = (0.0, 0.0);
    for t in built.mesh.indices.chunks(3) {
        let of =
            |from: &[[f32; 3]]| [0, 1, 2].map(|i| Vec3::from(from[t[i] as usize].map(f64::from)));
        let (p, n) = (of(&built.mesh.positions), of(&built.mesh.normals));
        let area = (p[1] - p[0]).cross(p[2] - p[0]).length();
        for (i, j) in (0..36).map(|k| (k / 6, k % 6)).filter(|(i, j)| i + j < 6) {
            let (u, v) = ((f64::from(i) + 0.33) / 6.0, (f64::from(j) + 0.33) / 6.0);
            let mix = |a: [Vec3; 3]| a[0] * (1.0 - u - v) + a[1] * u + a[2] * v;
            let normal = exact.normal(mix(p), built.report.cell_size * 1e-3);
            all += area;
            if mix(n).normalize_or_zero().dot(normal) < degrees.to_radians().cos() {
                off += area;
            }
        }
    }
    off / all
}

#[test]
fn small_roundings_look_round_and_leave_the_faces_flat() {
    // Radii of one, one and a half, and three grid cells.
    for round in [0.01, 0.015, 0.03] {
        let shape = json!({ "op": "box", "size": [1, 0.6, 0.3], "round": round });
        let off = share_off(&shape, 100, 6.0);
        assert!(off < 0.002, "{round}: {off}");
    }
    let ring = json!({ "op": "revolve", "points": [
        [0.045, 0.018], [0.045, 0.02], [0.0468, 0.0255, 0.0008], [0.05, 0.0255, 0.002],
        [0.0525, 0.021, 0.002], [0.0525, 0.015, 0.0006], [0.05, 0.015]
    ] });
    let off = share_off(&ring, 150, 6.0);
    assert!(off < 0.004, "{off}");
}

#[test]
fn shallow_edges_stay_sharp() {
    // The top bends by 20 degrees in the middle.
    let shape = json!({ "op": "extrude", "height": 0.5, "points": [
        [-0.5, 0], [0.5, 0], [0.5, 0.2], [0, "=0.2 + 0.5 * tan(10)"], [-0.5, 0.2]
    ] });
    let off = share_off(&shape, 60, 2.0);
    assert!(off < 0.002, "{off}");
}

#[test]
fn work_in_blocks_leaves_no_trace() {
    // Large enough for many blocks. The counts are those of thinning everything at once.
    let part = build_at(json!({ "op": "box", "size": [1, 0.6, 0.3] }), 200);
    assert_eq!(part.report.mesh.triangles, 12);
    let shape = json!({ "op": "cylinder", "radius": 0.5, "height": 0.4, "round": 0.02,
        "rotate": [20, 0, 30] });
    let part = build_at(shape.clone(), 200);
    assert!(part.report.mesh.triangles < 16_000, "{:?}", part.report);
    assert!(share_off(&shape, 200, 4.0) < 0.002);
}

#[test]
fn lofts_combine_with_other_shapes() {
    let square = |z: f64, a: f64| {
        json!({ "z": z, "points":
        [[a, a, 0.05], [-a, a, 0.05], [-a, -a, 0.05], [a, -a, 0.05]] })
    };
    let tip = json!({ "z": 2.0, "points": [[0, 0, "curve"]] });
    let body = json!({ "op": "loft", "sections": [square(0.0, 0.5), square(1.0, 0.4), tip] });
    let whole = build(body.clone());
    // Below the box around the lower half and the dome on it, above their inside.
    assert!(
        (1.1..1.4).contains(&whole.report.mesh.volume),
        "{:?}",
        whole.report
    );
    close(whole.report.mesh.size[2], 2.0, 2e-3);

    let hollow = build(json!({ "op": "difference", "children": [
        { "op": "shell", "thickness": 0.05, "child": body },
        { "op": "box", "size": [2, 2, 0.4], "at": [0, 0, 0] },
    ] }));
    let area = whole.report.mesh.area;
    let volume = hollow.report.mesh.volume;
    assert!(
        volume < area * 0.05 && volume > area * 0.03,
        "{volume} {area}"
    );

    // On both sides of the end at z = 0, which is flat.
    let pair = build(json!({ "op": "mirror", "axis": "z", "child": body }));
    close(
        pair.report.mesh.volume,
        whole.report.mesh.volume * 2.0,
        2e-3,
    );
    assert_eq!(pair.report.mesh.shells, 1);

    let wrong = error(json!({ "name": "t", "parts": [{ "name": "hull", "shape":
        { "op": "loft", "sections": [square(0.0, 0.5)] } }] }));
    assert!(
        wrong.contains("hull") && wrong.contains("at least 2"),
        "{wrong}"
    );
}

/// Ends of the edges between faces that turn by more than 90 degrees. Faces smaller than
/// `least` do not count.
fn acute_edges(mesh: &MeshAssetData, least: f64) -> Vec<[Vec3; 2]> {
    let key = |p: Vec3| p.to_array().map(f64::to_bits);
    let point = |i: u32| Vec3::from(mesh.positions[i as usize].map(f64::from));
    let mut faces = std::collections::HashMap::new();
    for t in mesh.indices.chunks(3) {
        let t = [t[0], t[1], t[2]].map(point);
        let across = (t[1] - t[0]).cross(t[2] - t[0]);
        if across.length() * 0.5 < least {
            continue;
        }
        let normal = across.normalize();
        for side in [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]] {
            faces.insert(side.map(key), (normal, side));
        }
    }
    let is_acute = |(a, b): ([u64; 3], [u64; 3]), normal: Vec3| {
        let other = faces.get(&[b, a]);
        a < b && other.is_some_and(|(other, _)| other.dot(normal) < 0.0)
    };
    let edges = faces.iter();
    let acute = edges.filter(|(key, (normal, _))| is_acute((key[0], key[1]), *normal));
    acute.map(|(_, (_, side))| *side).collect()
}

#[test]
fn thin_edges_have_no_notches() {
    // A slice of a ball, thinner and thinner towards its rim, at several angles to the grid.
    for (degrees, turn) in [
        (20.0, [19, 7, 33]),
        (28.0, [0, 0, 0]),
        (28.0, [19, 7, 33]),
        (36.0, [19, 7, 33]),
        (36.0, [50, 10, 70]),
        (45.0, [19, 7, 33]),
    ] {
        let (sin, cos) = f64::to_radians(degrees).sin_cos();
        let slice = build_at(
            json!({ "op": "intersect", "rotate": turn, "children": [
                { "op": "sphere", "radius": 1 },
                { "op": "box", "size": [4, 4, 4], "at": [0, 2.0 + cos, 0] },
            ]}),
            70,
        );
        let cell = slice.report.cell_size;
        let edges = acute_edges(&slice.mesh, cell * cell * 0.05);
        let [x, y, z] = turn.map(|v| f64::from(v).to_radians());
        let axis = DQuat::from_rotation_z(z)
            * DQuat::from_rotation_y(y)
            * DQuat::from_rotation_x(x)
            * Vec3::Y;
        let length: f64 = edges.iter().map(|[a, b]| a.distance(*b)).sum();
        let around = std::f64::consts::TAU * sin;
        assert!(
            (0.95..1.01).contains(&(length / around)),
            "{degrees} {turn:?}: {length} instead of {around}"
        );
        for [a, b] in edges {
            let off = (sin - ((a + b) * 0.5).distance(axis * cos)) / cell;
            assert!(off.abs() < 0.4, "{degrees} {turn:?}: {off} at {a}");
        }
    }
}

#[test]
fn shapes_with_names_are_like_written_out() {
    let ball = json!({ "op": "sphere", "radius": "=r * (1 + 0.1 * i)", "at": [0, 0.1, 0] });
    let pad = json!({ "op": "offset", "child": "ball", "distance": 0.05 });
    let recipe = |shapes: Value, shape: Value| {
        let recipe = Recipe::from_value(json!({
            "name": "t", "resolution": 32, "parameters": { "r": 0.5 }, "shapes": shapes,
            "parts": [{ "name": "a", "repeat": 2, "shape": shape }]
        }));
        recipe.expect("recipe")
    };
    let parts = |recipe: &Recipe| {
        let built = build_recipe(recipe, &no_meshes).expect("build");
        let parts = built.parts.into_iter();
        parts.map(|p| p.solid.expect("solid")).collect::<Vec<_>>()
    };
    let named = recipe(
        json!({ "ball": ball, "pad": pad, "unused": { "op": "box", "size": [1, 1, 1] } }),
        json!({ "op": "difference", "children": [
            "pad", { "op": "shape", "name": "ball", "at": [0.3, 0, 0], "color": [1, 0, 0] }] }),
    );
    let moved = json!({ "op": "sphere", "radius": "=r * (1 + 0.1 * i)", "at": [0.3, 0.1, 0],
        "color": [1, 0, 0] });
    let whole = recipe(
        json!({}),
        json!({ "op": "difference", "children": [
            { "op": "offset", "child": ball, "distance": 0.05 }, moved] }),
    );
    let (named_parts, whole_parts) = (parts(&named), parts(&whole));
    for (a, b) in named_parts.iter().zip(&whole_parts) {
        let (a, b) = (&a.report, &b.report);
        assert!((a.mesh.volume - b.mesh.volume).abs() < 1e-6, "{a:?} {b:?}");
        assert_eq!(a.colors.len(), 1, "{a:?}");
    }
    let volume = |solid: &BuiltSolid| solid.report.mesh.volume;
    assert!(volume(&named_parts[1]) > volume(&named_parts[0]) * 1.05);

    // Another shape of the same name makes another mesh, one that is not used does not.
    let keys = |recipe: &Recipe| {
        let parts = recipe.parts(&no_meshes).expect("parts");
        parts.iter().map(Part::key).collect::<Vec<_>>()
    };
    let before = keys(&named);
    let mut other = named.clone();
    other.shapes["unused"]["size"] = json!([2, 1, 1]);
    assert_eq!(keys(&other), before);
    other.shapes["ball"]["at"] = json!([0, 0.2, 0]);
    assert_ne!(keys(&other)[0], before[0]);
    assert_ne!(keys(&other)[1], before[1]);
}

#[test]
fn mistakes_in_shapes_with_names_are_explained() {
    let with = |shapes: Value, shape: Value| {
        error(json!({ "name": "t", "shapes": shapes, "parts": [{ "name": "a", "shape": shape }] }))
    };
    let ball = json!({ "op": "sphere", "radius": 1 });
    let message = with(json!({ "ball": ball, "rod": ball }), json!("bal"));
    assert!(
        message.contains("no shape `bal`; `shapes` has ball, rod"),
        "{message}"
    );
    assert!(message.contains("parts[0].shape"), "{message}");
    let message = with(json!({}), json!("ball"));
    assert!(message.contains("the recipe has no `shapes`"), "{message}");
    let round = json!({ "a": { "op": "offset", "child": "b", "distance": 1 },
        "b": { "op": "union", "children": [ball, "a"] } });
    let message = with(round, json!("a"));
    assert!(
        message.contains("made of itself: `a` -> `b` -> `a`"),
        "{message}"
    );
    let message = with(
        json!({ "ball": { "op": "sphere", "radius": -1 } }),
        json!("ball"),
    );
    assert!(message.contains("shapes.ball"), "{message}");
    let message = with(
        json!({ "ball": { "op": "sphere", "radius": "=i" } }),
        json!("ball"),
    );
    assert!(message.contains("shapes.ball.radius"), "{message}");
    let message = with(json!({ "my ball": ball }), json!("my ball"));
    assert!(message.contains("`my ball` is no name"), "{message}");
}

#[test]
fn simpler_flat_faces_stay_closed_around_thin_edges() {
    for turn in 0..24 {
        let shape = json!({ "op": "difference", "children": [
            { "op": "box", "size": [0.022, 0.004, 0.022] },
            { "op": "thread", "form": "trapezoid", "diameter": 0.016, "pitch": 0.004,
              "length": 0.006, "hole": true, "chamfer": "none", "rotate": [0, turn * 15, 0] }] });
        let shape = crate::Shape::parse(shape, "shape", &no_meshes).expect("shape");
        let solid = crate::mesher::polygonize(&shape, 100).expect("mesh");
        let mut mesh = solid.mesh;
        let before = crate::analyze::analyze_indexed(&mesh);
        crate::flat::simplify(&mut mesh, solid.cell_size);
        let after = crate::analyze::analyze_indexed(&mesh);
        assert!(after.watertight, "{turn}: {}", after.bad_edges);
        assert!(after.triangles * 2 < before.triangles);
        assert!((after.volume / before.volume - 1.0).abs() < 1e-6);
    }
}

fn text(text: &str, height: f64, z: f64) -> Value {
    json!({"op": "text", "text": text, "size": 0.2, "height": height, "at": [0, -0.1, z]})
}

/// Area of the letters, from a plate that they go through.
fn letter_area(line: &str) -> f64 {
    let plate = json!({"op": "box", "size": [4, 1, 0.1]});
    let cut = build_at(
        json!({"op": "difference", "children": [plate, text(line, 0.3, 0.0)]}),
        24,
    );
    (0.4 - cut.report.mesh.volume) / 0.1
}

#[test]
fn text_on_flat_faces_is_exact_at_any_resolution() {
    let line = "Ring Bell 8 é";
    let area = letter_area(line);
    assert!((0.05..0.15).contains(&area), "{area}");
    let plate = json!({"op": "box", "size": [4, 1, 0.1]});
    for resolution in [16, 40] {
        let raised = build_at(
            json!({"op": "union", "children": [plate, text(line, 0.1, 0.05)]}),
            resolution,
        );
        close(raised.report.mesh.volume, 0.4 + area * 0.05, 1e-6);
        let cut = build_at(
            json!({"op": "difference", "children": [plate, text(line, 0.04, 0.05)]}),
            resolution,
        );
        close(cut.report.mesh.volume, 0.4 - area * 0.02, 1e-6);
        // The plate itself may be thin for the grid.
        let mut warnings = (raised.report.warnings.iter()).chain(&cut.report.warnings);
        assert!(!warnings.any(|w| w.contains("text") || w.contains("separate")));
    }
}

#[test]
fn text_is_turned_and_scaled_with_what_it_is_on() {
    let area = letter_area("Ab");
    let turned = build_at(
        json!({"op": "union", "at": [1, 2, 3], "rotate": [20, 40, 70], "scale": 2, "children": [
            {"op": "box", "size": [1, 1, 1]},
            {"op": "text", "text": "Ab", "size": 0.2, "height": 0.1, "rotate": [0, 90, 0],
             "at": [0.5, 0, 0]}
        ]}),
        24,
    );
    close(turned.report.mesh.volume, 8.0 * (1.0 + area * 0.05), 1e-5);
}

#[test]
fn text_that_something_else_cuts_or_fills_keeps_its_shape() {
    let plate = json!({"op": "box", "size": [4, 1, 0.1]});
    // The upper half of the letters is taken off, or the pocket is filled up again.
    let trimmed = json!({"op": "difference", "children": [
        {"op": "union", "children": [plate, text("HI", 0.1, 0.05)]},
        {"op": "box", "size": [5, 2, 0.1], "at": [0, 0, 0.125]}
    ]});
    let area = letter_area("HI");
    let built = build_at(trimmed, 320);
    close(built.report.mesh.volume - 0.4, area * 0.025, 0.02);
    let filled = json!({"op": "union", "children": [
        {"op": "difference", "children": [plate, text("HI", 0.06, 0.05)]},
        {"op": "box", "size": [3, 0.9, 0.08], "at": [0, 0, 0]}
    ]});
    let built = build_at(filled, 320);
    close(0.4 - built.report.mesh.volume, area * 0.01, 0.05);
}

#[test]
fn text_that_does_not_fit_leaves_others_exact() {
    let area = letter_area("HI");
    let mut off = text("O", 0.1, 0.05);
    off["at"] = json!([2.0, -0.1, 0.05]);
    let alone = json!({"op": "union", "children": [{"op": "box", "size": [4, 1, 0.1]}, off]});
    let mut both = alone.clone();
    both["children"]
        .as_array_mut()
        .unwrap()
        .push(text("HI", 0.1, 0.05));
    let more = build_at(both, 200).report.mesh.volume - build_at(alone, 200).report.mesh.volume;
    close(more, area * 0.05, 1e-3);
}

#[test]
fn text_has_its_own_color() {
    let red = json!([0.8, 0.1, 0.1]);
    let mut raised = text("HI", 0.1, 0.05);
    raised["color"] = red.clone();
    let mut painted = text("HI", 0.1, 0.05);
    painted["color"] = red.clone();
    let plate = json!({"op": "box", "size": [4, 1, 0.1]});
    let part = json!({"name": "p", "shape": plate, "paint": [painted], "resolution": 24});
    let recipe = json!({"name": "m", "parts": [part]});
    let built = solid_of(&Recipe::from_value(recipe).unwrap());
    let color = &built.report.colors[0];
    close(color.area, letter_area("HI"), 1e-5);
    assert_eq!(color.pieces, 2);
    close(built.report.mesh.volume, 0.4, 1e-6);

    let both = build_at(json!({"op": "union", "children": [plate, raised]}), 24);
    assert_eq!(both.mesh.areas.len(), 1);
}

/// Area of the polygon that round holes are cut with.
fn circle(radius: f64) -> f64 {
    let sides = 64.0;
    0.5 * sides * (std::f64::consts::TAU / sides).sin() * radius * radius
}

fn cut(tools: Vec<Value>) -> Value {
    let mut children = vec![json!({"op": "box", "size": [4, 0.2, 2]})];
    children.extend(tools);
    json!({"op": "difference", "children": children})
}

fn hole(radius: f64, height: f64, y: f64) -> Value {
    json!({"op": "cylinder", "radius": radius, "height": height, "at": [0.5, y, 0.3]})
}

#[test]
fn small_round_holes_are_exact() {
    let area = circle(0.05);
    // A frustum, as a part of the prism over its larger end.
    let cone = |r: f64, s: f64, h: f64| circle(1.0) * h * (r * r + r * s + s * s) / 3.0;
    let sink = json!({"op": "cone", "radius_bottom": 0.05, "radius_top": 0.15, "height": 0.1,
        "at": [0.5, 0.1, 0.3]});
    let cases = [
        // Through, from either side only so deep, with a step, and with a countersink.
        (vec![hole(0.05, 1.0, 0.0)], area * 0.2),
        (vec![hole(0.05, 0.2, 0.0)], area * 0.2),
        (vec![hole(0.05, 0.2, 0.15)], area * 0.05),
        (vec![hole(0.05, 0.2, -0.15)], area * 0.05),
        (
            vec![json!({"op": "union", "children": [hole(0.05, 1.0, 0.0), hole(0.1, 0.2, 0.15)]})],
            area * 0.15 + circle(0.1) * 0.05,
        ),
        (
            vec![json!({"op": "union", "children": [hole(0.05, 1.0, 0.0), sink]})],
            area * 0.15 + cone(0.05, 0.1, 0.05),
        ),
    ];
    for (tools, volume) in cases {
        let what = format!("{tools:?}");
        let part = build_at(cut(tools), 24);
        let gone = 1.6 - part.report.mesh.volume;
        assert!(
            (gone - volume).abs() < volume * 1e-4,
            "{gone} {volume} {what}"
        );
        // All normals are those of a circle around the axis, or flat.
        for (p, n) in part.mesh.positions.iter().zip(&part.mesh.normals) {
            let (x, z) = (f64::from(p[0]) - 0.5, f64::from(p[2]) - 0.3);
            if x.hypot(z) < 0.16 && n[1].abs() < 0.99 {
                let along = (x * f64::from(n[0]) + z * f64::from(n[2])) / x.hypot(z);
                assert!(
                    along < 0.0 && along.hypot(f64::from(n[1])) > 1.0 - 1e-5,
                    "{what}"
                );
            }
        }
    }
}

#[test]
fn holes_that_meet_others_keep_their_shape() {
    let volume = |tools: Vec<Value>| 1.6 - build_at(cut(tools), 320).report.mesh.volume;
    let one = volume(vec![hole(0.05, 1.0, 0.0)]);
    // A thin channel from the side goes through it.
    let channel = json!({"op": "cylinder", "radius": 0.025, "height": 3, "rotate": [0, 0, 90],
        "at": [0.5, 0, 0.3]});
    let alone = volume(vec![channel.clone()]);
    let both = volume(vec![hole(0.05, 1.0, 0.0), channel]);
    // Close to a slab through the cylinder as wide as the channel.
    let common = std::f64::consts::PI * 0.025 * 0.025 * 0.1;
    assert!(
        (one + alone - both - common).abs() < common * 0.3,
        "{one} {alone} {both}"
    );

    // The lowest part is closed again.
    let plug = json!({"op": "box", "size": [0.3, 0.02, 0.3], "at": [0.5, -0.09, 0.3]});
    let closed = json!({"op": "union", "children": [cut(vec![hole(0.05, 1.0, 0.0)]), plug]});
    let gone = 1.6 - build_at(closed, 320).report.mesh.volume;
    close(gone, one * 0.9, 0.01);
}

#[test]
fn texts_are_measured() {
    let plate = json!({"op": "box", "size": [4, 1, 0.1]});
    let shape = json!({"op": "union", "children": [
        {"op": "difference", "children": [plate, text("il", 0.04, 0.05)]},
        {"op": "text", "text": "H", "size": 0.2, "bold": true, "height": 0.1, "at": [1, 0, 0.05]}
    ]});
    let report = build_at(shape, 24).report;
    let [low, high] = [&report.texts[0], &report.texts[1]];
    assert_eq!((low.text.as_str(), high.text.as_str()), ("il", "H"));
    close(low.min[2], 0.03, 1e-6);
    close(low.max[2], 0.05, 1e-6);
    close(high.min[2], 0.05, 1e-6);
    close(high.max[2], 0.1, 1e-6);
    close(high.max[1], 0.2, 1e-6);
    close((high.min[0] + high.max[0]) * 0.5, 1.0, 1e-6);
    assert!(high.gap.is_none() && low.gap.is_some_and(|gap| (0.01..0.05).contains(&gap)));
}

/// Where a point of an unjointed part is at a time of the first clip.
fn led(model: &BuiltModel, part: &str, point: DVec3, time: f64) -> DVec3 {
    let mut transform = c3d_scene_schema::Transform::IDENTITY;
    let paths = model.animations[0].paths.iter();
    let paths: Vec<_> = paths.filter(|path| path.entity == part).collect();
    assert_eq!(paths.len(), 2, "{part}");
    paths.iter().for_each(|p| p.apply(time, &mut transform));
    let pivot = model
        .parts
        .iter()
        .find(|p| p.name == part)
        .expect("part")
        .pivot;
    transform.rotation.as_dquat() * (point - pivot) + transform.translation.as_dvec3()
}

#[test]
fn parts_follow_formulas_and_lines() {
    let ball = json!([
        { "name": "ball", "repeat": 2, "shape": { "op": "sphere", "radius": 0.01, "at": [0.1, 0, "=i"] } },
        { "name": "car", "shape": { "op": "box", "size": [0.02, 0.01, 0.01] } },
        { "name": "wheel", "parent": "car", "joint": { "type": "revolute", "axis": "z" },
          "shape": { "op": "cylinder", "radius": 0.01, "height": 0.01, "rotate": [90, 0, 0] } }
    ]);
    let circle: Vec<Value> = (0..9)
        .map(|k| {
            let angle = f64::from(k % 8) * std::f64::consts::FRAC_PI_4;
            json!([0.1 - 0.1 * angle.cos(), 0, -0.1 * angle.sin()])
        })
        .collect();
    let model = jointed(
        ball.clone(),
        json!([{ "name": "go", "duration": 4,
            "parameters": { "angle": "=turn + 90 * i", "turn": "=speed * t" },
            "tracks": [
                { "part": "ball", "move": { "point": [0.1, 0, "=i"],
                    "to": ["=0.1 * cos(angle)", "=0.01 * t", "=-0.1 * sin(angle)"], "rotate": [0, "=angle", 0] } },
                { "part": "car", "move": { "point": [0, 0, 0], "ahead": [1, 0, 0],
                    "along": circle } },
                { "part": "wheel", "formula": "=-720 * t * t" }
            ] }]),
    )
    .expect("model");
    for i in 0..=50 {
        let time = f64::from(i) * 0.08;
        for copy in [0.0, 1.0] {
            let angle = (90.0 * time + 90.0 * copy).to_radians();
            let name = format!("ball_{copy}");
            let center = led(&model, &name, DVec3::new(0.1, 0.0, copy), time);
            let expected = DVec3::new(0.1 * angle.cos(), 0.01 * time, -0.1 * angle.sin());
            assert!(center.distance(expected) < 1e-5, "{center} at {time}");
            // The point behind it is turned about it.
            let behind = led(&model, &name, DVec3::new(0.09, 0.0, copy), time);
            let way = DVec3::new(0.01 * angle.cos(), 0.0, -0.01 * angle.sin());
            assert!(behind.distance(expected - way) < 1e-5, "{behind} at {time}");
        }
        // The front of the car is ahead on the line, which is about a circle.
        let middle = DVec3::new(0.1, 0.0, 0.0);
        let [back, front] = [-0.005, 0.005].map(|x| led(&model, "car", DVec3::X * x, time));
        let out = (front + back) * 0.5 - middle;
        assert!((out.length() - 0.1).abs() < 0.002, "{out}");
        assert!((front - back).normalize().dot(out.normalize()).abs() < 0.05);
        assert!((front - back).cross(out).y > 0.0, "backwards at {time}");
    }
    let wheel = &model.animations[0].tracks[0];
    let at = wheel.sample(1.5, 4.0).to_degrees();
    assert!((at + 1620.0).abs() < 0.1, "{at}");

    let error = |track: Value, parameters: Value| {
        let clip =
            json!([{ "name": "go", "duration": 4, "parameters": parameters, "tracks": [track] }]);
        jointed(ball.clone(), clip)
            .expect_err("must fail")
            .to_string()
    };
    let message = error(
        json!({ "part": "wheel", "move": { "point": [0, 0, 0] } }),
        json!({}),
    );
    assert!(message.contains("without a `joint`"), "{message}");
    let message = error(
        json!({ "part": "car", "move": { "point": [0, 0, 0] } }),
        json!({}),
    );
    assert!(
        message.contains("`to`") && message.contains("`along`"),
        "{message}"
    );
    let message = error(
        json!({ "part": "car", "move": { "to": ["=t", 0, 0] } }),
        json!({}),
    );
    assert!(message.contains("`point`"), "{message}");
    let message = error(
        json!({ "part": "wheel", "formula": "=u" }),
        json!({ "u": "=1 / (t - 4)" }),
    );
    assert!(
        message.contains("parameter `u`") && message.contains("t = 4"),
        "{message}"
    );
    let message = error(
        json!({ "part": "wheel", "formula": "=t" }),
        json!({ "speed": 1 }),
    );
    assert!(message.contains("taken"), "{message}");
    let message = error(
        json!({ "part": "car", "move": { "point": [0, 0, 0], "along": [[0, 0, 0], [1, 0, 0]],
            "distance": "=t" } }),
        json!({}),
    );
    assert!(message.contains("1.00000 m long"), "{message}");
    let message = error(json!({ "part": "wheel", "formula": "=x" }), json!({}));
    assert!(
        message.contains("unknown parameter `x`") && message.contains("t"),
        "{message}"
    );
}

#[test]
fn moves_take_linkages_along_but_do_not_tear_them() {
    let parts = json!([
        { "name": "cart", "shape": { "op": "box", "size": [0.3, 0.01, 0.1], "at": [0, -0.05, 0] } },
        { "name": "crank", "parent": "cart", "joint": { "type": "revolute", "axis": "z" },
          "shape": { "op": "box", "size": [0.01, 0.02, 0.01], "at": [0, 0.01, 0] } },
        { "name": "rod", "parent": "crank", "joint": { "type": "revolute", "axis": "z", "at": [0, 0.02, 0] },
          "pin": { "to": "slider", "at": [0.09, 0, 0] },
          "shape": { "op": "capsule", "from": [0, 0.02, 0], "to": [0.09, 0, 0], "radius": 0.002 } },
        { "name": "slider", "parent": "cart", "joint": { "type": "prismatic", "axis": "x" },
          "shape": { "op": "box", "size": [0.01, 0.01, 0.01], "at": [0.09, 0, 0] } }
    ]);
    let clip = |part: &str| {
        json!([{ "name": "go", "duration": 2, "tracks": [
            { "part": part, "move": { "point": [0, 0, 0], "to": ["=t", 0, 0] } },
            { "part": "crank", "keys": [[0, 0], [2, 360]], "ease": "linear" }] }])
    };
    let model = jointed(parts.clone(), clip("cart")).expect("engine on wheels");
    assert_eq!(model.animations[0].tracks.len(), 3);
    let mut apart = parts;
    apart[3]["parent"] = json!("other");
    let other = json!({ "name": "other", "shape": { "op": "sphere", "radius": 0.01 } });
    apart.as_array_mut().expect("parts").push(other);
    let message = jointed(apart, clip("cart")).expect_err("torn").to_string();
    assert!(message.contains("tear apart"), "{message}");
}

#[test]
fn inflated_bodies_are_built_cut_and_joined() {
    let body = json!({ "op": "inflate", "thickness": [[0.0, 0.03, 0.02], [0.04, 0.05, 0.012]],
        "points": [[-0.02, -0.01], [0.02, -0.01], [0.015, 0.03, "curve"], [0.03, 0.04, "curve"],
            [0.055, 0.045, "curve"], [0.05, 0.06, "curve"], [0, 0.07, "curve"], [-0.02, 0.05, "curve"]] });
    let built = build(json!({ "op": "intersect", "children": [body,
        { "op": "box", "size": [1, 1, 1], "at": [0, 0.5, 0] }] }));
    assert!(built.report.mesh.watertight);
    assert!(built.report.mesh.min[1].abs() < 1e-5);
    assert!((built.report.mesh.max[2] + built.report.mesh.min[2]).abs() < 1e-4);
    assert!(
        built.report.warnings.is_empty(),
        "{:?}",
        built.report.warnings
    );
}

#[test]
fn round_loft_ends_by_hollow_outlines_point_to_inflate() {
    let horse: Vec<Value> = [
        [8, 14],
        [5, 30],
        [7, 36],
        [15, 33],
        [18, 39],
        [6, 53],
        [0, 57],
        [-8, 51],
        [-11, 36],
        [-9, 14],
    ]
    .iter()
    .map(|[x, y]| json!([f64::from(*x) * 1e-3, f64::from(*y) * 1e-3, "curve"]))
    .collect();
    let built = build(
        json!({ "op": "loft", "sections": [{ "z": -0.008, "round": true },
        { "z": 0, "points": horse }, { "z": 0.008, "round": true }] }),
    );
    let warnings = built.report.warnings.join(" ");
    assert!(warnings.contains("`inflate`"), "{warnings}");
}

#[test]
fn blends_with_curved_profiles_are_smooth() {
    let recipe = Recipe::from_value(json!({ "name": "m", "parts": [{ "name": "k", "shape":
        { "op": "union", "smooth": 0.0015, "children": [
            { "op": "cylinder", "radius": 0.008, "height": 0.03, "at": [0, 0.025, 0] },
            { "op": "revolve", "points": [[0, 0.001], [0.0152, 0.001], [0.016, 0.003, "curve"],
                [0.0135, 0.007, "curve"], [0.011, 0.01, "curve"], [0.0125, 0.013, "curve"],
                [0.011, 0.016, "curve"], [0.008, 0.0176, "curve"], [0, 0.0182]] }] } }] }))
    .expect("recipe");
    let parts = recipe.parts(&|_| unreachable!()).expect("parts");
    let shape = parts[0].shape.as_ref().expect("shape");
    // Heights of the surface along a line outward through the blend.
    let heights: Vec<f64> = (0..80)
        .map(|n| {
            let r = 0.0083 + 0.00002 * f64::from(n);
            let (mut low, mut high) = (0.0165, 0.0200);
            for _ in 0..50 {
                let y = (low + high) * 0.5;
                if shape.distance(crate::Vec3::new(r, y, 0.0)) < 0.0 {
                    low = y;
                } else {
                    high = y;
                }
            }
            low
        })
        .collect();
    let slopes: Vec<f64> = heights
        .windows(2)
        .map(|h| (h[1] - h[0]) / 0.00002)
        .collect();
    let bend = slopes.windows(2).map(|s| (s[1] - s[0]).abs());
    let most = bend.fold(0.0, f64::max);
    assert!(most < 0.06, "{most}");
}

#[test]
fn blends_have_no_grooves_at_sharp_edges() {
    // The edge of a post that stands in a ball runs out in the blend between them.
    let shape = crate::Shape::parse(
        json!({ "op": "union", "smooth": 0.003, "children": [
            { "op": "box", "size": [0.016, 0.03, 0.012], "at": [0, 0.025, 0] },
            { "op": "sphere", "radius": 0.013, "at": [0, 0.008, 0] }] }),
        "shape",
        &no_meshes,
    )
    .expect("valid");
    for y in [0.0178, 0.0172, 0.0168, 0.0164, 0.016] {
        let edge = crate::Vec3::new(0.008, y, 0.006);
        let out = crate::Vec3::new(1.0, 0.0, 1.0) / 2f64.sqrt();
        let across = crate::Vec3::new(1.0, 0.0, -1.0) / 2f64.sqrt();
        let heights: Vec<f64> = (-14..=14)
            .map(|i| {
                let (mut low, mut high) = (-0.003, 0.003);
                for _ in 0..40 {
                    let middle = (low + high) * 0.5;
                    let p = edge + across * (f64::from(i) * 0.00005) + out * middle;
                    if shape.distance(p) < 0.0 {
                        low = middle;
                    } else {
                        high = middle;
                    }
                }
                low
            })
            .collect();
        let highest = heights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let top = heights.iter().position(|h| *h == highest).expect("one");
        let falls = |way: &mut dyn Iterator<Item = &f64>| {
            way.fold((0.0_f64, f64::INFINITY), |(up, least), h| {
                (up.max(h - least), least.min(*h))
            })
            .0
        };
        let up = falls(&mut heights[top..].iter()).max(falls(&mut heights[..=top].iter().rev()));
        assert!(up < 2e-6, "{up} at {y}: {heights:?}");
    }
}

#[test]
fn hollows_with_rounded_rims_are_smooth() {
    let shape = json!({ "op": "difference", "smooth": 0.0004, "children": [
        { "op": "tube", "ends": "round", "radius": [0.0021, 0.002, 0.00135, 0.00025], "points":
            [[0.0006, 0.0515, 0.002], [0.0003, 0.0555, 0.0025], [0.0002, 0.059, 0.003],
                [0.0009, 0.06175, 0.0031]] },
        { "op": "tube", "ends": "round", "radius": [0.0009, 0.00095, 0.0002], "points":
            [[0.0029, 0.0556, 0.0029], [0.0021, 0.058, 0.0031], [0.0017, 0.0606, 0.00325]] }] });
    let shape = Shape::parse(shape, "s", &no_meshes).expect("valid");
    // Where lines from the side of the opening meet the hollow, along its length.
    let step = 0.00002;
    let places: Vec<f64> = (0..140)
        .map(|n| {
            let y = 0.0562 + step * f64::from(n);
            let middle = 0.0029 - (y - 0.0556) / 3.0;
            let (mut low, mut high) = (middle - 0.0012, middle);
            for _ in 0..50 {
                let x = (low + high) * 0.5;
                if shape.distance(crate::Vec3::new(x, y, 0.003)) < 0.0 {
                    low = x;
                } else {
                    high = x;
                }
            }
            low
        })
        .collect();
    let slopes: Vec<f64> = places.windows(2).map(|x| (x[1] - x[0]) / step).collect();
    let bend = slopes.windows(2).map(|s| (s[1] - s[0]).abs());
    let most = bend.fold(0.0, f64::max);
    assert!(most < 0.045, "{most}");
}
