# Create3D

[![Models described in JSON, resized, cut, textured, and animated by create3d-cli](docs/assets/montage.gif)](docs/assets/montage.mp4)

Create3D is an AI-native, GPU-native, cloud-native 3D creation platform built in Rust.

This repository is in **Beta (0.1.10-beta)**: open any project directory, export GLB/USD/PLY/3DGS snapshots, URDF import, live ROS2 joint/TF sidecar bridge, and CI release artifacts on version tags.

## Fast pictures without a GPU

[![Six models rendered by Create3D and by Cycles, side by side in time](docs/assets/render-race.gif)](docs/render-comparison.md)

An agent has to look at its model again and again, so waiting for pictures adds up. On the same 4 CPU cores,
Create3D goes from start to a finished picture **more than twice as fast as Blender's Cycles**, with 64 light paths
per pixel each, and the picture has less noise left. With a GPU, which Create3D cannot use for this, Cycles is far
faster. [All measurements, and how to repeat them](docs/render-comparison.md).

This was measured with the command-line program built from this repository. The packages for Claude Desktop and
Claude Code (`create3d.mcpb`, `create3d-mcp.tgz`) take up to a quarter longer. The web page is slower.

## Architecture

- SceneDB is authoritative; ECS is a runtime projection.
- All scene edits are typed transactions.
- Assets are content-addressed in `assets/blobs/` with an index manifest.
- Renderer code depends on `c3d-rhi`, not a backend directly (egui bootstrap in desktop is the only exception).
- AI agents mutate scenes only through typed tools.

See `Create3D/docs/architecture/create3d_master_architecture_design.md` for the full master design.

## Build

```bash
cargo test --workspace
cargo run -p xtask -- check
cargo run -p xtask -- package   # release binaries
cargo run -p xtask -- samples   # regenerate sample projects
cargo run -p xtask -- bench     # scene replay benchmark
```

## Model with an AI agent

`create3d-mcp` gives AI agents a full modeling loop with no Blender, GPU, or display: write a
parametric recipe, get measurements and a rendered image back, adjust, animate, export GLB/USD.

It works with your ordinary Claude account; no API key is involved. Nothing has to be compiled:

- **Claude Desktop**: download [create3d.mcpb](https://rsasaki0109.github.io/Create3D/create3d.mcpb) and open it.
  If that does nothing: Settings > Desktop app > Extensions > Manage > Advanced settings > Install Extension.
- **Claude Code** (needs Node.js 20 or later):
  `claude mcp add create3d -- npx -y https://rsasaki0109.github.io/Create3D/create3d-mcp.tgz`

To update, open the new create3d.mcpb, or for Claude Code delete the folder `~/.npm/_npx` (on Windows
`%LocalAppData%\npm-cache\_npx`), since npx keeps what it once downloaded.

Then ask for something: "Make a desk lamp with a jointed arm". In Claude Desktop the model appears in the chat, where
you can turn it, play its animation, and move sliders. Claude also gives you a link to a page on your own computer
that follows its work, with the recipe and files to save. Claude continues from what you change in either. Projects are kept in `Documents/Create3D`, and no other files are touched.

See the [agent modeling guide](docs/guides/agent-modeling-guide.md). Pictures can be drafts or
[path traced](docs/render-comparison.md). The montage above is real output;
`python3 tools/montage/montage.py` rebuilds it.

## In the browser

[rsasaki0109.github.io/Create3D](https://rsasaki0109.github.io/Create3D/) runs the modeler and renderer
as WebAssembly: change a recipe, turn the model, play its animation, trace light, save GLB or USD.
"Copy link" puts the model and the view into the address, so a link is all it takes to share them.
Nothing is uploaded, unless you ask Claude.

"Ask Claude" changes the model, or makes a new one, from a description: Claude edits the recipe, builds it
in the page, looks at the pictures and measurements, and corrects itself. This needs your own
[Claude API](https://platform.claude.com/) key and is billed to it. The page has no server: the request, the
recipe, and pictures of the model go straight from your browser to Anthropic's API. The key stays in memory
until you reload or close the page; it is never stored or put in links. Best use one made for this, with a low
spending limit.

To build the page into `target/web` (needs Node.js):

```bash
rustup target add wasm32-wasip1 wasm32-wasip1-threads
apps/create3d-web/build.sh
python3 -m http.server -d target/web
```

## Desktop editor

![Create3D editor preview — point cloud viewport orbit](docs/assets/editor-preview.gif)

```bash
cargo run -p create3d-desktop
```

The window includes Month 5/6 interaction tools plus Month 7 point cloud, Month 8 Gaussian splat, Month 9 Copilot, Month 10 robotics, and Month 11 collaboration features:

- **Import PLY**: toolbar button or command palette (`Import PLY Point Cloud`); auto-detects 3DGS PLY when using the generic PLY button
- **Import 3DGS PLY**: toolbar button or command palette (`Import 3DGS PLY`)
- **Import URDF**: toolbar button or command palette (`Import URDF`); builds link/joint hierarchy with primitive visuals
- **Robotics panel**: topic list, TF tree, live joint states, mock bridge, sidecar bridge start/stop
- **Collaboration panel**: sync server connect, presence, entity comments, branch proposals (including Copilot)
- **Point cloud viewport**: chunked GPU upload with residency (only nearby chunks are uploaded)
- **Gaussian splat viewport**: alpha-blended splat quads with opacity/size scales and crop filters
- **Copilot panel**: ask scene questions, preview AI-proposed transactions, approve/reject before commit
- **Color modes**: RGB, Intensity, Classification (point clouds)
- **Crop filter**: scene-level crop box in the inspector (point clouds and Gaussian splats)
- **Derived crop asset**: create a cropped asset from the selection
- **Create primitives / shading / material inspector / thumbnails** from Month 6
- **Hierarchy / Inspector / Gizmo / Command palette** from Month 5

Imported GLB meshes render with base color and baked base-color textures. The desktop app persists a demo project under the system temp directory.

Copilot examples (local mock without API key; remote LLM with `CREATE3D_COPILOT_API_KEY`):

- `how many entities?`
- `what is selected?`
- `move up 1` (requires selection; preview then Approve)
- `rename to Lamp`
- `create entity Marker`

## CLI import

Import a GLB into a project directory:

```bash
cargo run -p create3d-cli -- import \
  --input /path/to/model.glb \
  --output /path/to/project.c3d \
  --name my-project
```

Import a PLY point cloud:

```bash
cargo run -p create3d-cli -- import-ply \
  --input /path/to/cloud.ply \
  --output /path/to/project.c3d \
  --name my-pointcloud
```

Import a 3D Gaussian splat PLY:

```bash
cargo run -p create3d-cli -- import-gsplat \
  --input /path/to/splat.ply \
  --output /path/to/project.c3d \
  --name my-gsplat
```

Import a URDF robot:

```bash
cargo run -p create3d-cli -- import-urdf \
  --input /path/to/robot.urdf \
  --output /path/to/project.c3d \
  --name my-robot
```

Run a local collaboration sync server:

```bash
cargo run -p create3d-sync-server -- --bind 127.0.0.1:9731 --workspace default-workspace
```

Open two desktop editor instances, connect both to the sync server, and move a shared selection to sync transforms.

Create a project from a built-in template:

```bash
cargo run -p create3d-cli -- list-templates
cargo run -p create3d-cli -- create \
  --output /tmp/my-project \
  --name "My Project" \
  --template mesh-scene
```

Sample projects live under `samples/` (see `samples/README.md`).

Export mesh snapshots:

```bash
cargo run -p create3d-cli -- export-gltf \
  --project /path/to/project.c3d \
  --output /path/to/snapshot.glb

cargo run -p create3d-cli -- export-usd \
  --project /path/to/project.c3d \
  --output /path/to/snapshot.usda
```

In the desktop editor, use **Open Project** to load a sample or your own project directory, and **Export GLB** / **Export USD** to write snapshots.

## Alpha guides

- [User guide](Create3D/docs/guides/user-guide.md)
- [Plugin guide v0](Create3D/docs/guides/plugin-guide-v0.md)
- [AI tool guide](Create3D/docs/guides/ai-tool-guide.md)
- [Robotics guide](Create3D/docs/guides/robotics-guide.md)
- [Known limitations](Create3D/docs/known-limitations.md)
- [CHANGELOG](Create3D/CHANGELOG.md)

Project layout:

```text
project.c3d/
  manifest.c3d.toml
  scenes/main.c3dscene.json
  assets/
    index.c3dassetdb
    blobs/<hash-prefix>/<content-hash>
  models/
    <name>.c3dmodel.json    # parametric recipe source
  thumbnails/
    <mesh-asset-id>.png
```

## Workspace layout (current)

```text
Create3D/
├── ai/
│   ├── c3d-ai-tool-protocol/ # tool schema, registry, permission checks
│   ├── c3d-ai-context/       # compact scene/selection context packs
│   └── c3d-ai-copilot/       # mock provider, executor, preview/commit flow
├── robotics/
│   ├── c3d-robotics-core/    # ROS2 bridge IPC, mock bridge, kinematics, TF tree
│   └── c3d-urdf/             # URDF parser and import planning
├── collaboration/
│   ├── c3d-collab-core/     # operation log entries, comments, presence, proposals
│   └── c3d-sync/             # sync protocol, hub, server, client, conflict policy
├── apps/
│   ├── create3d-desktop/    # winit + egui editor shell
│   ├── create3d-cli/        # import and project commands
│   ├── create3d-mcp/        # MCP server for AI agents (stdio)
│   ├── create3d-ros2-bridge/ # TCP JSONL sidecar for robotics IPC
│   └── create3d-sync-server/ # TCP sync server prototype
├── asset/
│   ├── c3d-export-gltf/    # GLB snapshot exporter
│   ├── c3d-export-usd/     # USDA snapshot exporter
│   ├── c3d-asset-db/       # content hash + blob storage + index
│   ├── c3d-asset-mesh/     # mesh asset blobs
│   ├── c3d-asset-material/ # basic PBR material blobs + material graph
│   ├── c3d-asset-pointcloud/ # point cloud metadata + chunk payloads + residency
│   ├── c3d-asset-gsplat/   # Gaussian splat metadata + chunk payloads + residency
│   ├── c3d-import-ply/     # ASCII + binary PLY import + spatial chunking
│   ├── c3d-import-gsplat/  # ASCII 3DGS PLY import + spatial chunking
│   ├── c3d-solid/          # parametric recipes, SDF booleans, manifold meshing
│   ├── c3d-texture/        # seamless procedural patterns
│   ├── c3d-mesh-authoring/ # primitives, topology validation, thumbnails
│   ├── c3d-import-gltf/    # glTF/GLB importer
│   ├── c3d-import-stl/     # STL mesh importer
│   └── c3d-import-collada/ # Collada (.dae) mesh importer
├── project/c3d-project/   # manifest + scene + AssetDB persistence
├── engine/
│   ├── c3d-core/            # IDs, errors, math, logging, versioning
│   └── c3d-ecs/             # Bevy ECS runtime projection from SceneDB
├── renderer/
│   ├── c3d-render-cpu/      # GPU-free PNG previews
│   ├── c3d-rhi/             # backend-agnostic GPU traits
│   └── c3d-rhi-wgpu/        # wgpu backend implementation
├── editor/
│   ├── c3d-editor-core/     # selection state + command registry
│   └── c3d-viewport/        # orbit camera, picking, gizmo, mesh + point rendering
├── scene/
│   ├── c3d-animation/       # joint clips: keyframes, evaluation, baking
│   ├── c3d-scene-schema/    # Transform, Name, MeshRef, MaterialBinding, PointCloudRef, GaussianSplatRef, RobotRoot/Link/Joint
│   ├── c3d-scene-doc/       # SceneDB document + serialization
│   └── c3d-scene-ops/       # operations, transactions, undo/redo
├── tools/
│   ├── xtask/               # fmt/clippy/test/samples/bench/package
│   └── readme-preview/      # offscreen viewport capture for README assets
├── samples/                 # template-generated demo projects
├── tests/golden-scenes/     # golden replay harness
└── docs/                    # architecture, RFCs, guides, known limitations
```

## License

Licensed under either of:

- Apache License, Version 2.0 (`LICENSE-APACHE`)
- MIT license (`LICENSE-MIT`)

at your option.

The letters of the `text` shape come from the [Inter](https://github.com/rsms/inter) typeface, under
the SIL Open Font License (`asset/c3d-solid/fonts/OFL.txt`).
