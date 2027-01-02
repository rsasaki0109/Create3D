# Unreleased

AI agents can model without Blender.

- **`create3d-mcp`** — MCP server: build parametric recipes, see and measure the result, adjust, export
- **`c3d-solid`** — JSON recipes with expressions, primitives, booleans, blends, shells, arrays; closed manifold meshes with sharp edges
- **Imported meshes in booleans** — GLB, STL, Collada, or scene entities become recipe shapes; leaky, inverted, and overlapping meshes are handled
- **Surfaces** — recipe parts take metallic, roughness, emissive, and textures: nine seamless patterns with real-world tile sizes, or imported images
- **Several colors on one part** — shapes inside a part take a `color`, for cut faces, bands, and grips, and `paint` lists shapes that only color, for marks and labels. Borders are sharp at any resolution. GLB, USD, and GLB import keep them. GLB meshes made of several primitives are now imported as one mesh, unless a further one has a texture
- **Transparent parts** — a fourth number in `color` is the opacity, for glass and clear plastic. Drafts, the studio look, the view in the chat, GLB, and USD show what is behind; shadows get lighter
- **Shapes on surfaces** — `on` puts a shape where a line meets the surface of another one and turns it to face away from that, for eyes, pits, knobs, and labels on slanted or round bodies
- **Grooves and ridges along surfaces** — the `strip` shape follows a line on the surface of another shape, as wide and as deep all along, for manes, mouths, and panel seams
- **Eyes and pits that are round** — the `dome` shape is a circle as seen from one side, also on a slant, and as high or deep as told
- **Quicker builds** — parts made of smoothly swelling bodies take a third less time, and measuring a named shape again takes none
- **Smooth blends at sharp edges** — where an edge runs out in a blend there is no groove anymore
- **Quicker web page** — all threads mesh parts, and parts that did not change are kept; samples chosen while the page starts stay chosen
- **Limit for bends** — `bend` keeps curves of outlines from bending too tightly, as close to the given points as possible
- **Smooth tubes** — tubes that get thinner along a bend no longer have steps in their surface
- **Smooth hollows** — hollows with a rim rounded by `smooth` have no ripples inside, and the outer edge of a blend has no fine crease anymore
- **Outlines, grooves, and eyes are measured** — `outlines` in `measure` tells how far an outline is from points it should go through, `relief` how deep and wide a pit or groove is, or how far an eye stands out
- **Smoothness except around cuts** — `measure` can leave out places where named shapes are used, or `"cuts"` for everything that is subtracted and every strip and dome, with a `margin` around them
- **Cross-sections by dimensions** — `through` in the `sections` of a `loft` takes the top and a width or two instead of all points of the outline
- **No folds at rims** — triangles that were folded over where a pit runs out of a surface are gone
- **Ends of lofts** — a round end with a tip of your own no longer makes a hump next to it, and `round` takes a number for blunter or more pointed ends
- **Ends of threads** — the ridge of a rod gets lower over its last quarter turn instead of stopping in a step, and its chamfer ends where a cylinder of the core's size goes on evenly
- **Fewer tools** — `scene_edit` places and deletes entities, and brings in meshes, images, and robots; the tools it stands for still answer to their names
- **Looseness of fits** — `facing` in `measure` takes `up_to`, beyond which surfaces belong to no fit, and `at_most`
- **Less to read for agents** — the recipe reference comes with its topics in one answer, and the basics are a third shorter; `measure` takes what is wanted, such as the largest `turn` or a gap's limits, and tells what is as wanted in one number
- **Comparing values** — `try` in `measure` takes values for parameters of a recipe and answers questions about its `shapes` for all combinations in one table, without changing the model
- **Hollows of outlines** — `outlines` in `measure` tells where an outline bends inward, how deep and how long
- **Clean rims** — the rims of pits and holes in slanted surfaces are round, without spikes and folds, and most parts need fewer triangles
- **Joints and animation** — recipe parts take a `parent` and a `joint`, `repeat` builds copies that move on their own, and `animations` move them by keyframes or waves. GLB and USD exports play; URDF robots can be animated too
- **Pick and place** — `held` in recipe animations and `animation_set` lets a part be taken, carried, handed over, and put down; `check_motion` measures whether it was really touched and set down on something
- **Inverse kinematics** — `reach` in recipe animations and `animation_set` takes a point of a part along a path or through walking steps, can keep a tool pointing one way, respects joint limits, and explains what is in the way when it fails
- **Linkages** — `pin` ties a part to a second one, so that cranks, pistons, four-bar linkages, hydraulic cylinders, and pins in slots move together: animate one joint, or a point with `reach`, and the others follow. `check_motion` finds how far a linkage can go before it locks
- **Gears** — the `gear` and `rack` shapes make involute teeth, straight or slanted, outside or inside a ring, that run together without gaps or overlap. `geared` turns them until the teeth fit, finds the ratio, and lets a whole train follow one joint, planetary gears included; mistakes in distance, module, or numbers of teeth are explained. With `ratio` it couples belts, screws, and bevel gears
- **Interference check** — `check_motion` and `create3d-cli check-motion` find parts that joints push into each other, with depth, place, time, and joint values, and measure the free range of each joint
- **Measuring** — `measure` finds the smallest gap between parts, also during an animation, the thinnest wall, the material along a line, and how much a vessel holds before it runs over, and where
- **Tubes** — the `tube` shape follows a smooth curve through a few points, with a radius that may change along it, for handles, spouts, and pipes
- **Curved outlines** — points of `revolve` and `extrude` outlines can be rounded corners or lie on a smooth curve, so that a pot takes 7 points instead of 100. Outlines that cross themselves are refused, with the place
- **Lofts** — the `loft` shape makes a smooth surface through cross-sections given as outlines, for bodies such as mice, bottles, handles, and ducts. Ends are flat, round, or pointed
- **Text** — the `text` shape writes raised, engraved, cut out, or painted lines in regular or bold letters that come along, Latin, Greek, and Cyrillic. On flat faces it follows the exact outlines at any resolution, so that small letters no longer need a part of their own
- **Round holes** — small holes in flat faces, also countersunk, stepped, or blind, are smooth and exact at any resolution
- **Text is measured** — a build tells the box, strokes, and smallest gap of each line of text
- **Inflate** — the `inflate` shape swells from a side view, as thick as is told at a few places, and is smooth for any outline, for animals, heads, leaves, and cushions. Round ends of lofts next to such outlines are creased, which the warning now says, and that there is a better way
- **Motion by formulas and along curves** — `formula` gives the value of a joint as a function of time, and `move` leads a part without a joint to places given by formulas, or along a smooth curve, turned to where it goes
- **Blends stay local** — `smooth` changes only the surroundings of where shapes cross. It used to thin floors and raise faces that merely had another surface close behind them. It fills corners only: faces that shapes share stay flat, also with rounded rims, while an L of two plates used to come out a third too thick
- **Fewer refusals** — booleans take a single child, `geared` takes joint names without `ratio`, tips on the axis of `revolve` can be rounded, expressions know `asin`, `acos`, `atan`, and `atan2`, and errors in a shape name the part
- **Thin things come out whole** — the points of needles, hands, and blades reach their exact end instead of stopping up to a few grid cells short or breaking into pieces, and sheets and wires thinner than a grid cell have no holes. What is still too thin is reported, with the place
- **Colors are measured** — a build tells the box and surface of each `paint` and each colored cut. Colors no longer run around the edge of a cut
- **Closer motion in exported files** — GLB and USD follow waves, eased keys, and linkages within 0.005 degrees, where swift swings used to be up to 0.25 degrees off between keys and pinned parts 0.15 mm apart. Eased keys and waves also follow their formula more closely
- **Shorter answers** — many marks of one size, such as those of a scale, are reported together, entities go by their names instead of ids, and values that say nothing are left out. The tool list is a fifth shorter
- **Less to read for agents** — `measure` tells even series on a line, such as the ridges of a thread, once, and leaves out digits of lengths that are smaller than the fifth digit of the size of the model. A build that looks like the last one comes without its image. The reference has its parts on lofts and on robots as topics of their own. `measure` only counts lines that go through surfaces where they are expected to, a build tells parts of one size together, and only names those that are as in the last build
- **Clearer measurements** — `facing` tells the ends of a nut, which look at the screw outside, apart from the fit inside, and `paths` count whole turns
- **Fix** — the tip of a hand or blade could come off as a piece of its own at some resolutions
- **Fix** — small details could make a build fail with "face has zero area"
- **Fix** — GLB files no longer have two nodes of one name if a model is called like one of its parts
- **Fix** — flat cuts could stand out by up to a tenth of a grid cell along an edge when a grid line ran right next to it
- **Exact contact** — `check_motion` tells at which angle or distance a joint first makes parts touch each way, which parts, and where
- **Smooth small roundings** — roundings about as small as a grid cell no longer have wavy edges, and no longer leave streaks on the faces next to them. Meshes follow curves more closely where they bend a lot
- **Clean reflections on small roundings** — the border between a rounding and the flat face next to it is far less ragged in the light, down to radii of one grid cell, and real edges shallower than 32 degrees stay sharp. The parts of the samples get about a fifth more triangles
- **Finer gear teeth** — the flanks and fillets of outer gears follow their curve in twice as many, even steps
- **No notches in thin edges** — rims and wedges that end in a sharp, acute edge follow it in a clean line, where they used to have teeth up to a grid cell deep, and round ones are rounder. Lofts that are hollowed or cut no longer have small faults on the inside
- **Measured smoothness** — `measure` tells how much a surface turns between places a given distance apart, where it turns the most, and where it has edges
- **Shapes with names** — `shapes` in a recipe names shapes that any part can use, so that a body which several parts are cut from is written once. `measure` tells the smoothness of such a shape before it is cut, and where a line is inside it, exactly
- **Presses and pulses** — `"ease": "sine"` moves from key to key along half a cosine wave, so that a press and release that follows a squared sine takes three keys
- **Shorter measurements** — lines tell colors only where they differ from that of the part, builds tell only what is not as it should be, and say which parts an exported file will put inside others
- **Round ends of lofts** — `{"z": z, "round": true}` closes a `loft` like an ellipsoid, with the tip where it is smoothest; a single `"curve"` point does so with a tip of your choice, which used to be pointed and creased. A build tells where such an end is much sharper than the outline next to it
- **Smoother lofts** — points of smooth outlines need not be at matching places any more, which used to leave ridges. Existing lofts of this kind change a little between their sections
- **Loosest place of a fit** — `measure` tells with `facing` how far the surface of a part is from another one wherever that is in front of it, such as in threads and bearings, where `gaps` only tells the closest place
- **Lines with names** — lines in `measure` take a `name` that the answer repeats, and each piece of material on them is `[part, entered, left, length]`, half as long as before
- **Quicker large parts** — flat faces of finely resolved parts are simplified first: a plate of 200 x 200 mm with six M6 holes takes 5 s instead of 11 s
- **Screw threads** — the `thread` shape makes rods and holes by size, such as `"M8"` or `"1/4-20"`, or by diameter and pitch, for bolts, nuts, jars, and lead screws. Ridges are turned to fit those of the other part, and sizes that do not fit are explained. A `screw` joint advances as it turns, and `geared` moves the nut of a lead screw
- **Coils** — the `coil` shape winds a wire or any other section around an axis, for springs, spirals, and augers
- **Fix** — building a model again without a part that has several joints failed
- **No specks in the light** — very narrow triangles on smooth surfaces take the direction of the surface below them. Some had a wrong one, up to 40 degrees off
- **Thinning on all processors** — meshes are thinned in blocks at the same time, which takes about a third of the time for large parts
- **Faster coloring** — parts with several colors build in about half the time at high resolutions
- **Less to read for agents** — the recipe reference is about a fifth shorter where it is read for most models, with spouts, vessels, and textures as topics of their own, and the descriptions of the tools are a tenth shorter
- **Full rounds** — two rounded corners that meet exactly in the middle of a side are no longer refused at some places
- **Every mark is reported** — a build tells where the marks of a scale or dial are, as a rule with first, step, and count where they are evenly spaced, and else one by one, with length and width also of those that are turned
- **Files tell their sizes** — `export` lists the nodes that get larger through the nodes in them, such as a tray with its pins
- **Breakdowns name the part** — should the modeler break down, the answer tells the part that it was building and the cause
- **No crash with flat tube ends** — a tube with flat ends that is blended with something else could stop the modeler ("The modeler broke down")
- **Reports say where** — the largest deviation, pieces on their own, closed cavities, and the smallest feature come with their place
- **Pictures are filled** — `render` and the picture after a build show the scene as large as it fits, instead of with room for turning it. Views along an axis keep a common scale
- **Check what was exported** — `measure` gives the colors where a line enters and leaves a part, and `paths` of points with the turn of the part during an animation, also for an imported .glb
- **Clean cut faces** — edges where a curved surface meets another one are exactly where the two meet, up to 0.08 grid cells closer than before. Next to a cut face, colors no longer leave tiny triangles of the wrong color
- **Blends stay below faces** — where a shape meets a slightly wider one, such as a rod a box, `smooth` no longer raises a wrinkle at the edge of the wider one or a small mark on its side
- **`separate` for carriers without a shape** — a moving part whose shapes are all in other parts, such as an arm of two bars, now also gets what it carries beside it instead of inside, and `export` tells about it
- **Wall thickness at edges** — `measure` no longer takes tiny triangles at the edge of a hole for a wall of no thickness
- **Better advice** — a rounded corner that does not fit says which radius would, and tubes that fold in tight bends are reported, with the place
- **Less to read** — `recipe_reference` starts with the basics, a bit more than a third of the text, and gives details on motion, gears, linkages, and so on when asked
- **Several motions of one part** — `joint` takes a list, so that a lid turns while it rises and a wheel steers and rolls. Parts without a `shape` are invisible and carry others
- **Quick rebuilds** — building a model again computes only the parts whose shape changed: a toy car of 22 parts takes 2 s instead of 21 s after a change of color. The first build takes about 40% less time. Empty shapes are reported right away, all at once, instead of after meshing everything else
- **Overlaps at rest** — `check_motion` warns about parts that move against each other but are stuck in each other from the start, with the place. Parts attached to each other are left out of that list
- **Whole assemblies measured** — gaps from `measure` include everything attached to the two parts and name the closest pieces; `boxes` gives the outer size of parts, also at a moment of an animation
- Gaps between complex parts such as gears are found two to three times faster, and long studio exposures take about a third less time, as light is collected only where a picture is still grainy
- Repeated poses of an animation are checked once. `check_motion` on an engine takes 3 s instead of 20 s; gaps during an animation take 25 to 70% less time than before, and about a third of what they took at first
- **Fix** — the MCP package broke down in rare cases with "memory access out of bounds", because of a fault in Node.js when memory grows while several threads work
- **Fix** — slanted sharp edges and round rims were cut short by up to half a grid cell in places, which looked ragged
- **Fix** — small chamfers were partly shaded like the faces beside them, and flat faces next to rounded edges had faint streaks
- **Fix** — flat faces next to small rounded edges had fan-shaped streaks
- **Exports can be checked** — `import_gltf` reads animations, so that `render`, `measure`, and `check_motion` work on an exported GLB, or on one from elsewhere. Changes of size or shape are left out, with a warning
- **Parts side by side in files** — the MCP tool `export` now by default (`separate`) puts parts that move on their own beside the part that carries them instead of inside its node, for GLB and USD
- **`c3d-render-cpu`** — multi-view PNG previews without a GPU
- **Studio look** — `render` with `look: "studio"` traces light for soft shadows, reflections, and bounced light, with a built-in denoiser. On a CPU, from start to picture in less than half the time of [Blender's Cycles](docs/render-comparison.md)
- **`create3d-web`** — modeling, animation, rendering, and export in a web page, with links that carry a model, with the same code compiled to WebAssembly; published to GitHub Pages
- **Ask Claude on the web page** — describe a change or a new model; Claude edits the recipe, builds, looks, measures, and corrects itself, with your own API key, which stays in the page's memory
- **MCP server without compiling** — `create3d.mcpb` for Claude Desktop and an `npx` package run on any system with an ordinary Claude account, keep to one folder, and show the work live on a page where you can change it too
- **Model in the chat** — in Claude Desktop and other apps with MCP Apps, `live_view` shows the model right in the conversation, to turn, play, and change with sliders
- **CLI** — `build` and `render` commands; `render` takes `orbit:<azimuth>:<elevation>` views and a `--focus` to zoom, and shows animations as contact sheets or GIFs
- **Fix** — USD exports could not be opened by USD tools; they now pass the official validators, with working textures and smooth surfaces
- **Fix** — glTF import gave nodes the wrong mesh when a file had meshes with several primitives, and dropped all but one of them
- **Fix** — GLB export and import, and USD export, keep metallic, roughness, and emissive
- **All processors in the packages for Claude** — `create3d.mcpb` and the `npx` package used only one. With four, building three test models takes 12 to 18 seconds instead of 52 to 63, and studio pictures take a quarter to a third of the time
- Models build up to three times faster in the native programs as well, with exactly the same result: long outlines such as gears, and removing needless triangles, take much less time
- GIFs are written about seven times faster and several times smaller, with one steady palette
- **Fix** — USD exports rounded numbers to six decimals, which made animated parts wobble slightly between samples
- **Fix** — sliding URDF joints ignored the rotation of their joint frame and moved in the wrong direction
- **Fix** — the desktop editor showed textures upside down and did not repeat them
- **Fix** — the built-in unit cube was inside out, so its normals and GLB exports pointed inward. Projects saved earlier keep the old mesh
- **Fix** — meshes with triangles under about 0.5 mm across were rejected as zero-area

---

# Create3D Beta (0.1.10-beta)

Point cloud GLB export v0: scene point cloud entities as glTF POINTS primitives.

## Highlights

- **Point cloud GLB export** — `c3d-export-gltf` writes `PointCloudRef` entities as glTF `POINTS` with `POSITION` + optional `COLOR_0`
- **Entity transforms** — per-entity node transforms and crop filters applied before writing vertices
- **CLI + Desktop** — existing `export-gltf` / **Export GLB** now include point cloud entities alongside meshes

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.10-beta -m "Create3D Beta 0.1.10 release"
git push origin v0.1.10-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.9-beta)

URDF Collada (`.dae`) mesh import v0 for triangle Collada geometry referenced from URDF visuals.

## Highlights

- **Collada import** — new `c3d-import-collada` crate parses triangle `<triangles>` and triangle-only `<polylist>` geometry
- **URDF wiring** — `load_urdf_mesh_file()` accepts `.dae` alongside `.stl`, `.glb`, and `.gltf`
- **Import tests** — project importer covers relative `.dae` references next to the URDF file

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.9-beta -m "Create3D Beta 0.1.9 release"
git push origin v0.1.9-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.8-beta)

Binary PLY import/export v0: round-trip point cloud snapshots in binary little-endian format.

## Highlights

- **Binary PLY import** — shared header parser in `c3d-import-ply`; reads `float` + `uchar` vertex properties from binary little-endian files
- **Binary PLY export** — `c3d-export-ply` defaults to binary little-endian; ASCII available via CLI `--ascii`
- **Round-trip** — export binary PLY from scene entities and re-import with existing chunking pipeline

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.8-beta -m "Create3D Beta 0.1.8 release"
git push origin v0.1.8-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.7-beta)

3DGS PLY export: ASCII Gaussian splat snapshots from scene splat entities.

## Highlights

- **3DGS export** — new `c3d-export-gsplat` crate merges scene `GaussianSplatRef` entities into one 3DGS PLY
- **Render settings aware** — applies entity transforms, crop filters, opacity scale, and size scale before writing
- **CLI + Desktop** — `export-gsplat` subcommand and **Export 3DGS** toolbar / command palette action

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.7-beta -m "Create3D Beta 0.1.7 release"
git push origin v0.1.7-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.6-beta)

Live ROS2 TF forwarding: sidecar publishes `tf_tree` snapshots from `/tf` and `/tf_static`.

## Highlights

- **Live TF sidecar** — `bridge.py` subscribes to `/tf` + `/tf_static`, emits `TfTreeMessage` over JSONL IPC
- **Desktop integration** — Robotics panel shows live TF tree; matching URDF link frames update scene transforms
- **Config** — `CREATE3D_ROS2_TF_TOPIC`, `CREATE3D_ROS2_TF_STATIC_TOPIC`, `CREATE3D_ROS2_TF_ROOT`, `CREATE3D_ROS2_BRIDGE_NO_TF=1`

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.6-beta -m "Create3D Beta 0.1.6 release"
git push origin v0.1.6-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.5-beta)

Point cloud PLY export: ASCII snapshots from scene point cloud entities.

## Highlights

- **PLY export** — new `c3d-export-ply` crate merges scene `PointCloudRef` entities into one ASCII PLY snapshot
- **World/crop aware** — applies entity transforms and per-entity crop filters before writing vertices
- **CLI + Desktop** — `export-ply` subcommand and **Export PLY** toolbar / command palette action

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.5-beta -m "Create3D Beta 0.1.5 release"
git push origin v0.1.5-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.4-beta)

URDF external mesh import: resolve `package://` and relative paths; load STL and GLB/GLTF visuals.

## Highlights

- **URDF mesh paths** — `resolve_urdf_mesh_path` handles `package://`, `file://`, relative, and absolute references from the URDF directory
- **External mesh formats** — new `c3d-import-stl` crate; URDF `<mesh>` visuals load `.stl`, `.glb`, and `.gltf`
- **Import tests** — project importer covers relative STL references next to the URDF file

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.4-beta -m "Create3D Beta 0.1.4 release"
git push origin v0.1.4-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.3-beta)

Live ROS2 sidecar: Python `rclpy` bridge for real `/joint_states` over TCP JSONL IPC.

## Highlights

- **Live ROS2 sidecar** — `create3d-ros2-bridge --ros2 --no-mock` delegates to `tools/ros2_sidecar/bridge.py` (`rclpy` subscription, joint name filtering)
- **Desktop integration** — set `CREATE3D_ROS2_BRIDGE_ROS2=1` to spawn live mode; `CREATE3D_ROS2_JOINT_STATES_TOPIC` for topic override
- **Mock sidecar unchanged** — default TCP mock bridge still works without ROS2 installed

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.3-beta -m "Create3D Beta 0.1.3 release"
git push origin v0.1.3-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.2-beta)

Export polish: GLB textures/UVs and USDA material parity.

## Highlights

- **GLB export materials** — embedded base-color textures and `TEXCOORD_0` when mesh UVs are present
- **USDA export materials** — UsdPreviewSurface / UsdUVTexture with sidecar texture files and UV primvars
- **Release CI** — unchanged; builds Linux release binaries on `v*` tags via `xtask package`

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.2-beta -m "Create3D Beta 0.1.2 release"
git push origin v0.1.2-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.1-beta)

Post-Beta update: remote Copilot LLM, ROS2 sidecar IPC, and USDA export.

## Highlights

- **Remote LLM Copilot** — OpenAI-compatible chat completions with typed tool calls (`CREATE3D_COPILOT_API_KEY`, optional `_BASE_URL` / `_MODEL`)
- **ROS2 sidecar skeleton** — `create3d-ros2-bridge` TCP JSONL IPC; desktop **Start Sidecar Bridge**
- **USDA export** — `c3d-export-usd`, CLI `export-usd`, and desktop **Export USD** mesh hierarchy snapshots
- **Release CI** — unchanged; builds Linux release binaries on `v*` tags via `xtask package`

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.1-beta -m "Create3D Beta 0.1.1 release"
git push origin v0.1.1-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Beta (0.1.0-beta)

Public Beta release after the Beta entry milestone.

## Highlights

- **Open Project** — load any Create3D project directory from the desktop toolbar or command palette
- **GLB export** — `c3d-export-gltf`, CLI `export-gltf`, and desktop **Export GLB** snapshot
- **Copilot API key stub** — `CREATE3D_COPILOT_API_KEY` / desktop field; remote provider still uses mock responses
- **Release CI** — GitHub Actions builds Linux release binaries on `v*` tags via `xtask package`

## Build

```bash
cargo run -p xtask -- check
cargo run -p xtask -- package
```

## Tag

```bash
git tag -a v0.1.0-beta -m "Create3D Beta release"
git push origin v0.1.0-beta
```

## Known limitations

See `Create3D/docs/known-limitations.md`.

---

# Create3D Alpha (0.1.0-alpha)

Public Alpha release after the Month 12 hardening milestone.

## Highlights

- Desktop editor with mesh, point cloud, Gaussian splat, Copilot, robotics, and collaboration panels
- Project templates and sample projects under `samples/`
- Crash-safe autosave/recovery in the desktop editor
- Import errors include source path context
- CLI `create`, `list-templates`, and `bench` commands
- `xtask samples`, `xtask bench`, and `xtask package` developer tasks
- User, plugin, AI tool, and robotics guides

## Tag

```bash
git tag -a v0.1.0-alpha -m "Create3D Alpha release"
git push origin v0.1.0-alpha
```
