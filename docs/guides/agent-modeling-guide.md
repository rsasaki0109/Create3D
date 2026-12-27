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
| `render` | Look from other angles |
| `import_gltf`, `export` | GLB/glTF in, GLB or USDA out |

The recipe format is documented in
[`recipe-reference.md`](../../apps/create3d-mcp/src/recipe-reference.md), the same text the agent sees.

## Without MCP

```bash
cargo run --release -p create3d-cli -- build \
  --recipe samples/recipes/quadcopter.json --output /tmp/drone.c3d
cargo run --release -p create3d-cli -- render --project /tmp/drone.c3d --output /tmp/drone.png
```

## How it works

- `c3d-solid` evaluates the recipe as a signed distance field, so coplanar faces and touching
  pieces do not break booleans, then meshes it into closed surfaces with sharp edges.
- `c3d-render-cpu` draws previews in software.
- `Project::build_model` stores the recipe in `models/<name>.c3dmodel.json`. Rebuilding keeps
  entity ids and transforms; a failed build changes nothing.

## Limits

- Curves are approximated on a grid; check `max_deviation`. Millimeter detail on a large part
  needs a higher `resolution` or its own part.
- One color per part. No UVs, textures, bevel-by-edge, sculpting, rigging, or animation.
- Imported meshes can be placed and rendered but not used in booleans.
- Previews show meshes only, not point clouds or splats, and ignore textures.
- MCP edits have no undo; go back by building the earlier recipe.
- Do not edit a project from the desktop editor and an agent at the same time; the last save wins.
