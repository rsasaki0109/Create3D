//! Drives the real binary the way an MCP client does.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use base64::Engine;
use serde_json::{json, Value};

struct Client {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: u64,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_create3d-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start server");
        Self {
            input: child.stdin.take().expect("stdin"),
            output: BufReader::new(child.stdout.take().expect("stdout")),
            child,
            next_id: 0,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").expect("write");
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.output.read_line(&mut line).expect("read");
        serde_json::from_str(&line).expect("one JSON message per line")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(
            &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
        );
        let reply = self.receive();
        assert_eq!(reply["id"], id);
        reply
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let reply = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        let result = &reply["result"];
        if result["isError"] == true {
            Err(result["content"][0]["text"].as_str().expect("text").into())
        } else {
            Ok(result["content"].clone())
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn body(content: &Value) -> Value {
    serde_json::from_str(content[0]["text"].as_str().expect("text")).expect("json body")
}

/// Base64 data of the only image in a result.
fn image(content: &Value) -> &str {
    let mut images = content.as_array().expect("content").iter();
    images.find_map(|c| c["data"].as_str()).expect("image")
}

#[test]
fn protocol_basics() {
    let mut client = Client::start();
    let reply = client.request("initialize", json!({ "protocolVersion": "2025-03-26" }));
    assert_eq!(reply["result"]["protocolVersion"], "2025-03-26");
    // Notifications are silent, so the next line answers the ping.
    client.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!(client.request("ping", json!({}))["result"], json!({}));

    client.send("not json");
    assert_eq!(client.receive()["error"]["code"], -32700);
    assert_eq!(client.request("nope", json!({}))["error"]["code"], -32601);
    let unknown = client.request("tools/call", json!({ "name": "nope" }));
    assert_eq!(unknown["error"]["code"], -32602);

    // Every advertised tool must exist and survive empty arguments.
    let tools = client.request("tools/list", json!({}));
    for tool in tools["result"]["tools"].as_array().expect("tools") {
        let reply = client.request("tools/call", json!({ "name": tool["name"] }));
        assert!(reply["result"]["content"][0]["text"].is_string(), "{reply}");
    }
}

#[test]
fn model_measure_adjust_export() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("demo.c3d");
    let mut client = Client::start();
    let recipe = json!({
        "name": "plate",
        "parameters": { "width": 0.1 },
        "resolution": 48,
        "parts": [{ "name": "body", "shape": { "op": "difference", "children": [
            { "op": "box", "size": ["=width", 0.02, 0.05] },
            { "op": "cylinder", "radius": 0.01, "height": 0.04 }
        ]}}]
    });

    let mut broken = recipe.clone();
    broken["parts"][0]["shape"]["children"][1]["radius"] = json!("=widht / 10");
    let message = client
        .call(
            "model_build",
            json!({ "project": project, "recipe": broken }),
        )
        .expect_err("typo");
    assert!(
        message.contains("children[1].radius") && message.contains("widht"),
        "{message}"
    );
    assert!(
        !project.exists(),
        "a rejected recipe must not leave a project behind"
    );

    let built = client
        .call(
            "model_build",
            json!({ "project": project, "recipe": recipe, "size": 64 }),
        )
        .expect("build");
    let part = &body(&built)["parts"][0];
    // What is as it should be is not told.
    assert!(part.get("watertight").is_none() && part.get("shells").is_none());
    assert_eq!(part["max"], json!([0.05, 0.01, 0.025]));
    let png = base64::engine::general_purpose::STANDARD
        .decode(built[2]["data"].as_str().expect("image"))
        .expect("base64");
    assert!(png.starts_with(b"\x89PNG"));

    let changed = client
        .call(
            "model_set_parameters",
            json!({
                "project": project, "model": "plate", "parameters": { "width": 0.2 }, "size": 64
            }),
        )
        .expect("set");
    assert_eq!(body(&changed)["parts"][0]["max"][0], 0.1);
    // A part that did not change is only named.
    let again = client
        .call(
            "model_set_parameters",
            json!({
                "project": project, "model": "plate", "parameters": { "width": 0.2 }, "size": 64
            }),
        )
        .expect("set");
    assert_eq!(body(&again)["parts"], json!([]));
    assert_eq!(
        body(&again)["unchanged"],
        json!([body(&changed)["parts"][0]["name"]])
    );
    let message = client
        .call(
            "scene_edit",
            json!({ "project": project, "action": "export" }),
        )
        .expect_err("another tool");
    assert!(message.contains("mesh_import"), "{message}");
    let saved = client
        .call("model_get", json!({ "project": project, "model": "plate" }))
        .expect("get");
    assert_eq!(body(&saved)["parameters"]["width"], 0.2);

    client
        .call("scene_edit", json!({
            "action": "entity_transform", "project": project, "entity": "plate", "translation": [0, 1, 0], "rotation": [10, 20, 30]
        }))
        .expect("transform");
    let scene = body(
        &client
            .call("scene_list", json!({ "project": project }))
            .expect("list"),
    );
    let entity = scene["entities"]
        .as_array()
        .expect("entities")
        .iter()
        .find(|e| e["name"] == "plate" && e.get("parent").is_none())
        .expect("root");
    assert_eq!(entity["translation"], json!([0, 1.0, 0]));
    for (axis, expected) in [10.0, 20.0, 30.0].into_iter().enumerate() {
        let angle = entity["rotation"][axis].as_f64().expect("angle");
        assert!((angle - expected).abs() < 1e-3);
    }

    // An entity can be turned into a solid and cut in another recipe.
    client
        .call(
            "mesh_import",
            json!({ "project": project, "name": "placed", "entity": "plate" }),
        )
        .expect("mesh import");
    let cut = client
        .call(
            "model_build",
            json!({ "project": project, "size": 64, "recipe": {
                "name": "cut", "resolution": 48, "parts": [{ "name": "a", "shape":
                    { "op": "difference", "children": [
                        { "op": "mesh", "name": "placed" },
                        { "op": "box", "size": [1, 1, 1], "at": [0.5, 1, 0] }
                    ]} }]
            }}),
        )
        .expect("cut");
    assert!(body(&cut)["parts"][0].get("watertight").is_none());
    assert!(body(&cut)["parts"][0]["max"][0].as_f64().expect("x").abs() < 1e-4);

    // The exported file must survive a round trip through the importer.
    let glb = temp.path().join("plate.glb");
    client
        .call("export", json!({ "project": project, "path": glb }))
        .expect("export");
    let copy = temp.path().join("copy.c3d");
    client
        .call("import_gltf", json!({ "project": copy, "path": glb }))
        .expect("import");
    client
        .call(
            "render",
            json!({ "project": copy, "views": ["iso"], "size": 64 }),
        )
        .expect("render");
    let studio = |samples: u32| json!({ "project": copy, "views": ["iso"], "size": 32, "look": "studio", "samples": samples });
    client.call("render", studio(2)).expect("studio");
    let message = client.call("render", studio(0)).expect_err("no light");
    assert!(message.contains("samples"), "{message}");
    client
        .call("render", json!({ "project": copy, "floor": true }))
        .expect_err("floor needs the studio");
}

#[test]
fn images_texture_parts_and_renders_zoom() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("demo.c3d");
    let mut client = Client::start();
    let recipe = json!({ "name": "sign", "resolution": 16, "parts": [{
        "name": "board", "texture": { "image": "label" },
        "shape": { "op": "box", "size": [1, 1, 0.1] }
    }]});
    let build = json!({ "project": project, "recipe": recipe, "size": 64 });
    let message = client
        .call("model_build", build.clone())
        .expect_err("image is missing");
    assert!(message.contains("label"), "{message}");
    assert!(!project.exists());

    // Any rendered PNG serves as an image file.
    let plain = json!({ "name": "p", "parts": [
        { "name": "a", "shape": { "op": "sphere", "radius": 1 } }] });
    let other = temp.path().join("other.c3d");
    let built = client
        .call(
            "model_build",
            json!({ "project": other, "recipe": plain, "size": 32, "views": ["front"] }),
        )
        .expect("build");
    let png = base64::engine::general_purpose::STANDARD
        .decode(image(&built))
        .expect("base64");
    let label = temp.path().join("label.png");
    std::fs::write(&label, png).expect("write");

    client
        .call(
            "image_import",
            json!({ "project": project, "name": "label", "path": label }),
        )
        .expect("image import");
    client.call("model_build", build).expect("build");
    let mut shoot = |focus: Value| {
        client.call(
            "render",
            json!({ "project": project, "views": ["orbit:20:10"], "size": 64, "focus": focus }),
        )
    };
    let near = shoot(json!([0, 0, 0, 0.2])).expect("near");
    let far = shoot(json!([0, 0, 0, 2])).expect("far");
    assert_ne!(image(&near), image(&far));
    assert!(shoot(json!([0, 0, 0, -1])).is_err());
}

#[test]
fn recipe_and_urdf_animations_render_and_export() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("demo.c3d");
    let mut client = Client::start();
    let mut recipe = json!({ "name": "fan", "resolution": 16,
        "parts": [{ "name": "blade", "joint": { "type": "revolute", "axis": "z" },
            "shape": { "op": "box", "size": [1, 0.2, 0.1] } }],
        "animations": [{ "name": "spin", "duration": 1, "tracks": [
            { "part": "blde", "keys": [[0, 0], [1, 360]], "ease": "linear" }] }] });
    let build = |recipe: &Value| json!({ "project": project, "recipe": recipe, "size": 64 });
    let message = client
        .call("model_build", build(&recipe))
        .expect_err("typo");
    assert!(message.contains("animations[0].tracks[0]") && message.contains("blde"));
    assert!(!project.exists());
    recipe["animations"][0]["tracks"][0]["part"] = json!("blade");
    let built = client.call("model_build", build(&recipe)).expect("build");
    assert_eq!(body(&built)["animations"], json!(["fan.spin"]));

    let shoot = |times: Value| json!({ "project": project, "animation": "spin", "times": times, "size": 64, "views": ["front"] });
    let rest = client.call("render", shoot(json!([0]))).expect("render");
    let turned = client.call("render", shoot(json!([0.25]))).expect("render");
    assert_ne!(image(&rest), image(&turned));
    let message = client.call("render", shoot(json!([2]))).expect_err("late");
    assert!(message.contains("lasts 1 s"), "{message}");
    let message = client
        .call(
            "entity_transform",
            json!({ "project": project, "entity": "blade", "translation": [0, 1, 0] }),
        )
        .expect_err("jointed");
    assert!(message.contains("fan/blade"), "{message}");

    for (file, content) in [
        ("a.glb", "glTF"),
        ("a.usda", "timeSamples"),
        ("a.gif", "GIF89a"),
    ] {
        let path = temp.path().join(file);
        client
            .call("export", json!({ "project": project, "path": path }))
            .expect("export");
        let bytes = std::fs::read(&path).expect("read");
        assert!(String::from_utf8_lossy(&bytes).contains(content), "{file}");
    }

    let urdf = temp.path().join("robot.urdf");
    std::fs::write(
        &urdf,
        r#"<robot name="r"><link name="base"/><link name="arm"><visual><geometry>
        <box size="1 0.1 0.1"/></geometry></visual></link><joint name="shoulder" type="revolute">
        <parent link="base"/><child link="arm"/><axis xyz="0 0 1"/>
        <limit lower="-1" upper="1" effort="1" velocity="1"/></joint></robot>"#,
    )
    .expect("write");
    let robot = temp.path().join("robot.c3d");
    client
        .call("import_urdf", json!({ "project": robot, "path": urdf }))
        .expect("urdf");
    let mut animate = |degrees: f64| {
        client.call(
            "animation_set",
            json!({ "project": robot, "name": "wave", "duration": 1,
                "tracks": [{ "joint": "shoulder", "wave": { "swing": degrees } }] }),
        )
    };
    assert!(animate(90.0).expect_err("limits").contains("57.2958"));
    animate(45.0).expect("animate");
    // The box is centered on the link, so its end is 0.5 m out.
    let mut reach = |to: [f64; 3]| {
        client.call(
            "animation_set",
            json!({ "project": robot, "name": "touch", "duration": 1, "tracks": [
                { "link": "arm", "reach": { "point": [0.5, 0, 0], "keys": [[0, to]] } }] }),
        )
    };
    let message = reach([0.0, 0.0, 9.0]).expect_err("too far");
    assert!(message.contains("`arm` cannot reach"), "{message}");
    let cargo = json!({ "project": robot, "size": 64, "recipe": { "name": "cargo", "resolution": 16,
        "parts": [{ "name": "far", "shape": { "op": "sphere", "radius": 0.1, "at": [5, 0, 0] } },
            { "name": "crate", "shape": { "op": "box", "size": [0.2, 0.2, 0.2], "at": [0, 3, 0] } }] } });
    client.call("model_build", cargo).expect("cargo");
    let mut carry = |by: &str| {
        client.call(
            "animation_set",
            json!({ "project": robot, "name": "carry", "duration": 1, "tracks": [
                { "joint": "shoulder", "keys": [[0, 0], [1, 45]] },
                { "link": "crate", "held": [{ "by": by, "from": 0.2, "to": 0.8 }] }] }),
        )
    };
    assert!(carry("crate").expect_err("itself").contains("cannot hold"));
    carry("arm").expect("carry");
    let check = json!({ "project": robot, "animation": "carry", "size": 64 });
    let checked = client.call("check_motion", check).expect("check");
    let texts = checked.to_string();
    assert!(
        texts.contains("bring the holder closer") && texts.contains("will float"),
        "{texts}"
    );
    client
        .call(
            "render",
            json!({ "project": robot, "animation": "wave", "size": 64 }),
        )
        .expect("render");
}

#[test]
fn collisions_are_found_and_fixed() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("demo.c3d");
    let mut client = Client::start();
    let gate = |wall: f64| {
        json!({ "project": project, "size": 64, "recipe": { "name": "gate", "resolution": 32,
            "parts": [
                { "name": "wall", "shape": { "op": "box", "size": [0.2, 1, 1], "at": [0, wall, 0] } },
                { "name": "bar", "joint": { "type": "revolute", "axis": "z", "at": [-1, 0, 0], "limits": [0, 90] },
                  "shape": { "op": "box", "size": [2, 0.1, 0.1] } }],
            "animations": [{ "name": "open", "duration": 1, "tracks": [
                { "part": "bar", "keys": [[0, 0], [1, 90]] }] }] } })
    };
    let check = json!({ "project": project, "animation": "open", "size": 64 });
    client.call("model_build", gate(1.2)).expect("build");
    let hit = client.call("check_motion", check.clone()).expect("check");
    image(&hit);
    let report: Value = serde_json::from_str(hit[1]["text"].as_str().expect("text")).expect("json");
    assert_eq!(report["collisions"][0]["parts"], json!(["wall", "bar"]));
    let message = client
        .call(
            "check_motion",
            json!({ "project": project, "tolerance": -1 }),
        )
        .expect_err("tolerance");
    assert!(message.contains("tolerance"), "{message}");

    client.call("model_build", gate(3.0)).expect("build");
    let clear = client.call("check_motion", check).expect("check");
    let text = clear[0]["text"].as_str().expect("text");
    assert!(text.starts_with("No collisions deeper than"), "{text}");
    assert_eq!(clear.as_array().expect("content").len(), 2);

    // Stuck in the wall from the start, and turning in place there.
    let stuck = json!({ "project": project, "size": 64, "recipe": { "name": "gate", "resolution": 32,
        "parts": [
            { "name": "wall", "shape": { "op": "box", "size": [1, 1, 1] } },
            { "name": "bar", "joint": { "type": "revolute", "axis": "y" },
              "shape": { "op": "cylinder", "radius": 0.2, "height": 2 } }],
        "animations": [{ "name": "open", "duration": 1, "tracks": [
            { "part": "bar", "keys": [[0, 0], [1, 90]] }] }] } });
    client.call("model_build", stuck).expect("build");
    let check = json!({ "project": project, "animation": "open", "size": 64 });
    let stuck = client.call("check_motion", check).expect("check");
    assert!(
        stuck[0]["text"].as_str().expect("text").contains("at rest"),
        "{stuck}"
    );
    let warning = stuck[2]["text"].as_str().expect("text");
    assert!(warning.contains("`wall` and `bar`"), "{warning}");
}

#[test]
fn measures_a_cup() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("cup.c3d");
    let mut client = Client::start();
    let cup = json!({ "project": project, "size": 64, "recipe": { "name": "cup",
        "shapes": { "round": { "op": "sphere", "radius": 0.01, "at": [0.1, 0, 0] } }, "parts": [
        { "name": "cup", "shape": { "op": "union", "children": [
            { "op": "difference", "children": [
                { "op": "cylinder", "radius": 0.04, "height": 0.1 },
                { "op": "cylinder", "radius": 0.036, "height": 0.1, "at": [0, 0.005, 0] }] },
            { "op": "tube", "points": [[0.038, 0.03, 0], [0.065, 0.02, 0], [0.065, -0.02, 0], [0.038, -0.03, 0]],
              "radius": [0.006, 0.004, 0.004, 0.006] }] } },
        { "name": "ball", "shape": "round" }] } });
    client.call("model_build", cup).expect("build");
    let found = client
        .call(
            "measure",
            json!({ "project": project, "gaps": [["cup", "ball"], ["cup", "saucer"]],
                "thickness": [{ "part": "cup", "within": [0, -0.05, 0, 0.02] }],
                "smoothness": [{ "part": "ball", "apart": 0.001,
                    "box": [[0.09, 0, -0.01], [0.11, 0.01, 0.01]] },
                    { "shape": "round", "apart": 0.001 }, {}],
                "lines": [{ "from": [-0.1, 0, 0], "to": [0, 0, 0] },
                    { "shape": "round", "from": [0, 0, 0], "to": [1, 0, 0] },
                    { "shape": "round", "from": [-1, 0, 0], "to": [1, 0, 0], "expect": [0.0], "name": "off" },
                    { "from": [-0.1, 1, 0], "to": [0.1, 1, 0], "expect": [] }],
                "outlines": [{ "part": "ball", "along": "y", "points": [[0.11, 0], [0.1, 0.0098]] }, { "points": [] }],
                "relief": [{ "shape": "round", "from": [-1, 0, 0], "to": [1, 0, 0] }],
                "boxes": [{}, { "parts": ["ball"] }],
                "capacity": [{ "parts": ["cup"] }] }),
        )
        .expect("measure");
    let found: Value =
        serde_json::from_str(found[0]["text"].as_str().expect("text")).expect("json");
    let near = |value: &Value, expected: f64, share: f64| {
        let value = value.as_f64().expect("number");
        assert!(
            (value / expected - 1.0).abs() < share,
            "{value} {expected} {found}"
        );
    };
    near(&found["thickness"][0]["thinnest"], 0.005, 0.02);
    near(&found["smoothness"][0]["turn"], 5.73, 0.1);
    near(&found["smoothness"][1]["turn"], 5.73, 0.05);
    assert!(found["smoothness"][2]["error"].is_string(), "{found}");
    assert!(found["lines"][0][0].get(4).is_none(), "{found}");
    near(&found["lines"][0][0][3], 0.004, 0.05);
    near(&found["lines"][1][0][3], 0.02, 1e-4);
    assert_eq!(found["lines"][2]["name"], "off");
    assert_eq!(found["lines"][2]["expected"], json!([0]));
    assert_eq!(found["lines"].as_array().map(Vec::len), Some(3));
    assert_eq!(found["lines_as_expected"]["count"], 1);
    near(&found["outlines"][0]["most_off"], 0.0002, 0.05);
    assert_eq!(found["outlines"][0]["beyond"][0][0], 1, "{found}");
    assert!(found["outlines"][1]["error"].is_string(), "{found}");
    near(&found["relief"][0]["height"], 0.13, 0.05);
    near(&found["capacity"][0]["volume"], 0.0003868, 0.02);
    near(&found["boxes"][0]["size"][0], 0.15, 0.01);
    near(&found["boxes"][1]["size"][1], 0.02, 0.01);
    assert!(
        found["gaps"][0]["gap"].as_f64().expect("gap") < 0.025,
        "{found}"
    );
    assert!(found["gaps"][1]["error"]
        .as_str()
        .expect("error")
        .contains("saucer"));
    let message = client
        .call("measure", json!({ "project": project }))
        .expect_err("nothing asked");
    assert!(message.contains("gaps"), "{message}");
    let timed = json!({ "project": project, "boxes": [{ "time": 1 }] });
    let message = client.call("measure", timed).expect_err("no animation");
    assert!(message.contains("animation"), "{message}");
}

#[test]
fn what_is_as_wanted_is_told_in_a_number() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("pair.c3d");
    let mut client = Client::start();
    let recipe = json!({ "name": "pair", "resolution": 32, "parameters": { "r": 0.05, "x": 0.2 },
        "shapes": { "ball": { "op": "sphere", "radius": "=r", "at": ["=x", 0, 0] } },
        "parts": [{ "name": "ball", "shape": "ball" },
            { "name": "box", "shape": { "op": "box", "size": [0.1, 0.1, 0.02] } }] });
    let built = client
        .call(
            "model_build",
            json!({ "project": project, "size": 64, "recipe": recipe }),
        )
        .expect("build");
    let report = body(&built);
    assert!(report["triangles"].as_u64() > Some(100), "{report}");
    assert!(report["parts"][1].get("size").is_none(), "{report}");
    let mut ask = |questions: Value| {
        let mut questions = questions;
        questions["project"] = json!(project);
        let found = client.call("measure", questions)?;
        Ok::<_, String>(found[0]["text"].as_str().expect("text").to_string())
    };
    let found = ask(json!({
        "gaps": [["ball", "box", 0.09, 0.11], ["ball", "box", 0.11, 0.12]],
        "boxes": [{ "parts": ["box"], "expect": [0.1, 0.1, 0.02] },
            { "parts": ["box"], "expect": [0.1, 0.1, 0.03] }],
        "facing": [{ "part": "box", "to": "ball", "at_most": 0.11 },
            { "part": "box", "to": "ball", "at_most": 0.1 }],
        "thickness": [{ "part": "box", "at_least": 0.019 }, { "part": "box", "at_least": 0.021 }],
        "smoothness": [{ "shape": "ball", "apart": 0.01, "at_most": 15 },
            { "shape": "ball", "apart": 0.01, "at_most": 5 }, { "part": "box", "at_most": 90 }]
    }))
    .expect("measure");
    let found: Value = serde_json::from_str(&found).expect("json");
    for (name, number, wrong) in [
        ("gaps", 0.1, 1),
        ("facing", 0.1084, 1),
        ("thickness", 0.02, 1),
        ("smoothness", 11.5, 2),
    ] {
        let fine = &found[format!("{name}_as_expected")];
        assert_eq!(fine.as_array().map(Vec::len), Some(1), "{found}");
        let fine = fine[0].as_f64().expect("number");
        assert!((fine / number - 1.0).abs() < 0.05, "{found}");
        assert_eq!(found[name].as_array().map(Vec::len), Some(wrong), "{found}");
    }
    let facing = &found["facing"][0];
    assert_eq!(
        json!([facing["part"], facing["to"]]),
        json!(["box", "ball"])
    );
    assert_eq!(found["boxes_as_expected"], json!([0]));
    assert_eq!(found["boxes"][0]["size"], json!([0.1, 0.1, 0.02]));

    let table = ask(json!({ "try": { "r": [0.05, 0.08], "x": [0.2, 0.3] },
        "smoothness": [{ "shape": "ball", "apart": 0.01 }],
        "lines": [{ "name": "front", "shape": "ball", "from": [0, 0, 0], "to": [1, 0, 0] },
            { "name": 7, "shape": "ball", "from": [0, 0, 0], "to": [1, 0, 0], "expect": [0.15] }] }))
    .expect("table");
    let rows: Vec<Value> = table
        .lines()
        .map(|row| serde_json::from_str(row).expect("row"))
        .collect();
    let columns = json!(["r", "x", "smoothness.turn", "front.entered", "7.off"]);
    assert_eq!(rows[0], columns);
    assert_eq!(rows.len(), 5, "{table}");
    assert_eq!(rows[2][0], json!(0.05));
    assert_eq!(rows[2][1], json!(0.3));
    assert_eq!(rows[2][3], json!(0.25));
    assert_eq!(rows[2][4], json!(0.1));
    let line = json!([{ "shape": "ball", "from": [0, 0, 0], "to": [1, 0, 0] }]);
    for (wrong, why) in [
        (
            json!({ "try": { "r": [0.1] }, "gaps": [["ball", "box"]] }),
            "no parts",
        ),
        (json!({ "try": { "q": [0.1] }, "lines": line }), "only r, x"),
        (json!({ "try": { "r": 0.1 }, "lines": line }), "list"),
        (
            json!({ "try": { "r": vec![0.1; 25] }, "lines": line }),
            "24",
        ),
    ] {
        let message = ask(wrong).expect_err("wrong");
        assert!(message.contains(why), "{message}");
    }
}

#[test]
fn exports_can_be_checked() {
    let temp = tempfile::tempdir().expect("tempdir");
    let [project, copy] = ["door.c3d", "copy.c3d"].map(|name| temp.path().join(name));
    let file = temp.path().join("door.glb");
    let mut client = Client::start();
    let door = json!({ "project": project, "size": 64, "recipe": { "name": "door", "parts": [
        { "name": "leaf", "color": [0.1, 0.2, 0.8],
          "joint": { "type": "revolute", "axis": "y" },
          "shape": { "op": "box", "size": [1, 2, 0.1], "at": [0.5, 0, 0] },
          "paint": [{ "op": "box", "size": [0.4, 0.4, 0.1], "at": [0.5, 0, 0.05],
                      "color": [0.9, 0.1, 0.1] }] }],
        "animations": [{ "name": "open", "duration": 2,
            "tracks": [{ "part": "leaf", "keys": [[0, 0], [2, -90]], "ease": "linear" }] }] } });
    client.call("model_build", door).expect("build");
    let export = json!({ "project": project, "path": file });
    client.call("export", export).expect("export");
    let import = json!({ "project": copy, "path": file });
    client.call("import_gltf", import).expect("import");
    let asked = json!({ "project": copy, "animation": "door.open",
        "lines": [{ "from": [0.5, 0, 1], "to": [0.5, 0, -1] }, { "from": [0.5, 0, 1], "to": [0.5, 0, 0] }],
        "paths": [{ "part": "leaf", "point": [1, 0, 0], "times": [0, 1, 2] },
                  { "part": "leaf", "point": [1, 0, 0], "times": [3] }] });
    let found = client.call("measure", asked).expect("measure");
    let found: Value =
        serde_json::from_str(found[0]["text"].as_str().expect("text")).expect("json");
    let near = |value: &Value, expected: [f64; 3]| {
        for (i, expected) in expected.iter().enumerate() {
            let value = value[i].as_f64().expect("number");
            assert!(
                (value - expected).abs() < 2e-3,
                "{value} {expected} {found}"
            );
        }
    };
    let solid = &found["lines"][0][0];
    near(&solid[4]["colors"][0], [0.9, 0.1, 0.1]);
    near(&solid[4]["colors"][1], [0.1, 0.2, 0.8]);
    // This one ends inside.
    assert!(found["lines"][1][0][4]["colors"][1].is_null(), "{found}");
    let half = std::f64::consts::FRAC_1_SQRT_2;
    let path = &found["paths"][0];
    near(&path["at"][1], [half, 0.0, half]);
    near(&path["at"][2], [0.0, 0.0, 1.0]);
    near(&path["turned"][1], [0.0, -45.0, 0.0]);
    assert!(found["paths"][1]["error"].is_string(), "{found}");
    let still = json!({ "project": copy, "paths": [{ "part": "leaf", "point": [1, 0, 0] }] });
    let message = client.call("measure", still).expect_err("no animation");
    assert!(message.contains("animation"), "{message}");
}

#[test]
fn nothing_is_told_twice() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("rack.c3d");
    let mut client = Client::start();
    let mut build = |width: f64| {
        let slat = json!({ "op": "box", "size": [0.01, 0.1, width], "at": [-0.08, 0, 0] });
        let recipe = json!({ "name": "rack", "parts": [{ "name": "slats", "shape":
            { "op": "linear_array", "child": slat, "count": 9, "step": [0.02, 0, 0] } }] });
        let build = json!({ "project": project, "size": 128, "recipe": recipe });
        let answer = client.call("model_build", build).expect("build");
        answer
            .as_array()
            .expect("contents")
            .iter()
            .any(|content| content["type"] == "image")
    };
    assert!(build(0.05));
    assert!(!build(0.05));
    assert!(!build(0.05001));
    assert!(build(0.08));
    let line =
        json!({ "project": project, "lines": [{ "from": [-0.2, 0, 0], "to": [0.2, 0, 0] }] });
    let found = client.call("measure", line).expect("measure");
    let found: Value =
        serde_json::from_str(found[0]["text"].as_str().expect("text")).expect("json");
    let expected =
        json!([[{ "repeat": 9, "step": 0.02, "first": [["slats", 0.115, 0.125, 0.01]] }]]);
    assert_eq!(found["lines"], expected);
}

#[test]
fn the_reference_comes_in_parts() {
    let mut client = Client::start();
    let mut read = |arguments: Value| {
        let answer = client.call("recipe_reference", arguments)?;
        Ok::<_, String>(answer[0]["text"].as_str().expect("text").to_string())
    };
    let topics = [
        "lofts", "inflate", "surfaces", "text", "motion", "routes", "reach", "linkages", "gears",
        "threads", "held", "vessels", "textures", "meshes", "scene", "robots",
    ];
    let basics = read(json!({})).expect("basics");
    assert!(basics.contains("| `box` |") && !basics.contains("## `"));
    for topic in topics {
        let alone = read(json!({ "topics": [topic], "basics": false })).expect("topic");
        assert!(alone.starts_with(&format!("## `{topic}`: ")), "{alone}");
        assert_eq!(alone.matches("\n## ").count(), 0);
        let both = read(json!({ "topics": [topic] })).expect("both");
        assert_eq!(both, format!("{basics}\n{alone}"));
    }
    // The ones that others build on come first.
    let two = read(json!({ "topics": ["gears", "motion"], "basics": false })).expect("topics");
    assert!(two.starts_with("## `motion`") && two.contains("\n## `gears`"));
    let unknown = read(json!({ "topics": ["cloth"] })).expect_err("not there");
    assert!(unknown.contains("`cloth`") && unknown.contains("linkages"));
    read(json!({ "basics": false })).expect_err("nothing");
}

#[test]
fn refuses_to_take_over_a_foreign_directory() {
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("notes.txt"), "mine").expect("write");
    let message = Client::start()
        .call(
            "model_build",
            json!({ "project": temp.path(), "recipe": {
                "name": "a", "parts": [{ "name": "a", "shape": { "op": "sphere", "radius": 1 } }]
            }}),
        )
        .expect_err("occupied");
    assert!(message.contains("not a Create3D project"), "{message}");
}

#[test]
fn export_puts_parts_side_by_side() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("demo.c3d");
    let mut client = Client::start();
    let recipe = json!({ "name": "box", "resolution": 16, "parts": [
        { "name": "case", "shape": { "op": "box", "size": [1, 1, 1] } },
        { "name": "lid", "parent": "case",
          "joint": { "type": "revolute", "axis": "x", "at": [0, 0.5, -0.5] },
          "shape": { "op": "box", "size": [1, 0.1, 1], "at": [0, 0.55, 0] } }
    ] });
    client
        .call(
            "model_build",
            json!({ "project": project, "size": 64, "recipe": recipe }),
        )
        .expect("build");
    // Without a joint, a part will be inside its parent, and the build says so.
    let plate = json!({ "name": "plate", "resolution": 16, "parts": [
        { "name": "plate", "shape": { "op": "box", "size": [1, 1, 1] } },
        { "name": "foot", "parent": "plate", "shape": { "op": "box", "size": [1, 1, 1] } }] });
    let other = json!({ "project": temp.path().join("plate.c3d"), "size": 64, "recipe": plate });
    let built = client.call("model_build", other).expect("build");
    let note = built[1]["text"].as_str().expect("note");
    assert!(note.contains("will contain `foot`"), "{note}");
    let path = temp.path().join("box.glb");
    let mut export = |separate: Option<bool>| {
        let arguments = json!({ "project": project, "path": path, "separate": separate });
        client.call("export", arguments).expect("export")
    };
    let nested = export(Some(false));
    let size = nested[1]["text"].as_str().expect("size");
    assert!(
        size.contains("`case` [1.0,1.1,1.0], alone [1.0,1.0,1.0]") && !size.contains("`lid`"),
        "{size}"
    );
    assert_eq!(export(None).as_array().expect("content").len(), 1);
}
