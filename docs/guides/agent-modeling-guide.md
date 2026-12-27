# Agent modeling guide

`create3d-mcp` lets an AI agent model in 3D without Blender, a GPU, or a display. The agent
writes a JSON recipe, gets back measurements and a picture, and corrects its own work.

```text
recipe (JSON) -> model_build -> measurements + warnings + image -> model_set_parameters -> export
```

![Quadcopter built from samples/recipes/quadcopter.json](../assets/quadcopter-recipe.png)

## Connect an agent

```bash
cargo build --release -p create3d-mcp
claude mcp add create3d -- "$PWD/target/release/create3d-mcp"
```

Other MCP clients: run the binary as a stdio server, no arguments. It reads and writes whatever
paths the agent passes, with your user's permissions, and makes no network connections.

## Tools

| Tool | Purpose |
|---|---|
| `recipe_reference` | Recipe format; the agent reads this first |
| `model_build` | Build or update a model; returns measurements and an image |
| `model_set_parameters` | Change parameters and rebuild |
| `model_get` | Read a model's recipe back |
| `scene_list`, `entity_transform`, `entity_delete` | Arrange the scene |
| `render` | Look from any angle, zoom in with `focus`, or see an animation at several times |
| `check_motion` | Find parts that collide when joints move, and how far each joint can go |
| `animation_set` | Animate joints that did not come from a recipe, such as a URDF robot's |
| `mesh_import` | Bring in GLB/glTF, STL, or Collada (or a scene entity) to cut, join, or hollow in recipes |
| `image_import` | Make a PNG or JPEG usable as a part's texture |
| `import_gltf`, `import_urdf` | Place a GLB/glTF unchanged, or a robot with its joints |
| `export` | Write GLB, USDA, or an animated GIF |

The recipe format is documented in
[`recipe-reference.md`](../../apps/create3d-mcp/src/recipe-reference.md), the same text the agent sees.

## Without MCP

```bash
cargo run --release -p create3d-cli -- build \
  --recipe samples/recipes/quadcopter.json --output /tmp/drone.c3d
cargo run --release -p create3d-cli -- import-mesh \
  --input part.stl --output /tmp/drone.c3d --mesh part   # then use { "op": "mesh", "name": "part" }
cargo run --release -p create3d-cli -- render --project /tmp/drone.c3d --output /tmp/drone.png
```

Drafts are instant and outlined, for checking shapes. For judging materials and for final pictures,
`--look studio` traces light instead, which takes some seconds; `render` in `create3d-mcp` has the same
`look`:

```bash
cargo run --release -p create3d-cli -- render --project /tmp/drone.c3d --look studio --samples 64 --views iso --output /tmp/drone.png
```

Animations render to a contact sheet or a GIF:

```bash
cargo run --release -p create3d-cli -- build --recipe samples/recipes/walker.json --output /tmp/walker.c3d
cargo run --release -p create3d-cli -- render --project /tmp/walker.c3d --views iso --output /tmp/walker.gif
cargo run --release -p create3d-cli -- check-motion --project /tmp/walker.c3d --animation trot
```

`check-motion` fails when parts collide, so it can guard a model in CI.

## How it works

- `c3d-solid` evaluates the recipe as a signed distance field, so coplanar faces and touching
  pieces do not break booleans, then meshes it into closed surfaces with sharp edges.
- `c3d-render-cpu` draws previews in software, and traces light for the studio look. It leaves out
  glass, depth of field, and motion blur, and its lamps are fixed. See the
  [comparison with Cycles](../render-comparison.md).
- `Project::build_model` stores the recipe in `models/<name>.c3dmodel.json`. Rebuilding keeps
  entity ids and transforms; a failed build changes nothing. Jointed parts go where their joints put them.

- Jointed parts use the same joint component as URDF links, so limits, the joint slider in the
  desktop editor, and live joint states apply to them too. `c3d-animation` stores a clip as joint
  values over time in `animations/<name>.c3danim.json` and bakes it to transforms on export.

- `check_motion` moves up to a few thousand surface points of each part through every other part.
  What counts is depth in places the parts did not occupy with all joints at 0, so pins may turn in
  their holes. Contacts shallower than 0.5% of the scene's diagonal are ignored by default,
  because round parts are polygons.

- `reach` finds joint angles that take a point along a path (inverse kinematics), for recipe parts
  and, through `animation_set`, for URDF links. Joint values are solved once and stored as an
  ordinary clip, within 0.02% of the arm's length at solved times and 0.04% between them.
  `samples/recipes/arm.json` follows a groove with a pen, `walker.json` walks by foot positions.

- `held` lets a part move with another for a while and then stay where it was left. Its place is
  computed from the grips up to that moment, so renders, exports, and checks agree. GLB and USD get
  ordinary keyframes. `samples/recipes/stacker.json` stacks three blocks.

## Limits

- Curves are approximated on a grid; check `max_deviation`. Millimeter detail on a large part
  needs a higher `resolution` or its own part.
- One surface look per part: color, metallic, roughness, emissive, and one base color texture.
  Textures are projected from six sides; there is no hand-made UV layout and there are no normal maps.
- No bevel-by-edge or sculpting.
- Animation moves rigid parts by joints and grips. Let go in mid-air, things float; nothing falls or slips. No skinning or physics.
- `reach` solves positions and one direction, not a full orientation. It does not avoid obstacles;
  use `check_motion`.
- `check_motion` measures overlap, not clearance. It can miss thin parts passing through each other,
  because their depth stays under the tolerance (pass a smaller one), and it does not try joints in
  combination unless an animation does.
- USD files hold one animation, GLB files all. glTF import drops animations. The desktop editor
  does not play them.
- Meshes used in recipes are resampled on the grid and lose materials and UVs; check
  `max_detail_loss`. Holes are capped, and open sheets without thickness disappear.
- Previews show meshes only, not point clouds or splats. Reflections come from a simple studio, not
  from the scene, and emissive parts do not light others.
- The desktop editor shows textures as colors at vertices, so patterns look coarse there.
- glTF import keeps the average of a metallic-roughness map and drops normal and emissive maps.
- MCP edits have no undo; go back by building the earlier recipe.
- Do not edit a project from the desktop editor and an agent at the same time; the last save wins.
