# Create3D recipe reference

Units are meters. +Y is up, +Z faces the viewer in the `front` view. Angles are degrees.

```json
{
  "name": "bracket",
  "parameters": { "width": 0.08, "hole": "=width / 16" },
  "resolution": 96,
  "parts": [
    { "name": "body", "color": [0.8, 0.3, 0.1], "resolution": 160,
      "shape": { "op": "difference", "children": [
        { "op": "box", "size": ["=width", 0.01, 0.04], "round": 0.002 },
        { "op": "cylinder", "radius": "=hole", "height": 0.02, "at": ["=width / 4", 0, 0] }
      ] } }
  ]
}
```

- `name`: letters, digits, `-`, `_`. Building the same name again updates that model, computing
  only parts whose shape changed.
- `parts`: each part is one mesh. It can have several colors, see Surfaces. Only what moves on its own
  has to be a part of its own.
- `resolution`: grid cells along the part's longest side, 8..320, default 96. Flat faces and sharp
  edges are exact at any resolution; raise it for small holes, thin walls, and fine curves. A
  feature, also a rounding, needs at least 2 cells. A small part of its own needs fewer cells.
  Points of needles and blades come out in full, and sheets thinner than a cell stay whole.
- `"repeat": 4` builds a part four times, named `leg_0` to `leg_3`, with `i` = 0..3 in expressions.
- Any number may be an expression starting with `=`: parameters, `+ - * / ( )`, `pi`, `sin cos tan
  asin acos atan atan2(y, x)` (degrees), `sqrt abs floor ceil round min max`.

Every shape also accepts `at: [x,y,z]`, `rotate: [x,y,z]` (about X, then Y, then Z, around the
shape's own origin) and `scale: s`. Order: scale, rotate, then move to `at`.

## Shapes (centered on the origin)

| op | fields |
|---|---|
| `box` | `size: [x,y,z]`, `round` |
| `sphere` | `radius` |
| `cylinder` | `radius`, `height` (along Y), `round` |
| `cone` | `radius_bottom`, `radius_top` (default 0), `height` (along Y) |
| `torus` | `radius` (ring), `tube` (thickness radius); lies flat, axis Y |
| `capsule` | `from: [x,y,z]`, `to: [x,y,z]`, `radius` |
| `tube` | `points: [[x,y,z],...]` on its center line, `radius` or a list with one per point, `wall`, `ends`, `curved` |
| `extrude` | `points: [[x,y],...]` closed outline, `height` along Z, centered |
| `revolve` | `points: [[radius,y],...]` closed outline spun around Y |
| `gear`, `rack` | see topic `gears`; do not draw teeth yourself |
| `mesh` | an imported mesh, see topic `meshes` |

| op | combines |
|---|---|
| `union`, `intersect` | `children`, `smooth` |
| `difference` | `children`: first minus all others, `smooth` |
| `shell` | `child`, `thickness`: hollow, walls grow inward. Subtract an opening to reach the inside |
| `offset` | `child`, `distance`: grow (+) or shrink (-) |
| `mirror` | `child`, `axis: "x"/"y"/"z"`: keeps the original and adds its reflection |
| `linear_array` | `child`, `count`, `step: [x,y,z]` |
| `polar_array` | `child`, `count`, `axis` (default `"y"`), `angle` (default 360, copies evenly around) |

`smooth` is a blend width in meters; 0 keeps hard edges. It fills or rounds corners where children
cross. Faces they share stay flat. Children that only come close are bridged. Flush and coplanar
cutters are fine. `shell` walls can come out thicker where booleans meet underneath.

**Outlines** of `extrude` and `revolve`:

```json
{ "op": "revolve", "points": [[0, 0], [0.042, 0, 0.002], [0.062, 0.012, "curve"],
  [0.075, 0.045, "curve"], [0.066, 0.073, "curve"], [0.045, 0.09, 0.0015], [0, 0.09]] }
```

- `[x, y]` is a sharp corner, `[x, y, 0.002]` one rounded with that radius, `[x, y, "curve"]` a point
  that a smooth curve passes through, from the last corner to the next. About one point per 45
  degrees of turn is enough; many close points make it wavy. With all points `"curve"`, the
  outline is a closed smooth loop.
- A `revolve` point `[0, y, "curve"]` closes a dome or bowl smoothly at the axis.
- To hollow a pot evenly, subtract `offset` with a negative `distance` of the same solid: `-0.004`
  leaves walls 4 mm thick, and a lid as well, so subtract a cylinder for the opening too.

**Tubes** for handles, spouts, pipes, wires:

```json
{ "op": "tube", "points": [[0.05, 0.02, 0], [0.09, 0.04, 0], [0.11, 0.09, 0]], "radius": [0.014, 0.01, 0.007] }
```

- The center line is a smooth curve through all points; a handle takes about 5. `"curved": false`
  makes straight pieces with round corners. Keep bends wider than the radius; folds are
  reported.
- Ends are cut flat; `"ends": "round"` rounds them. `wall` makes a pipe, open at both ends.
- A spout has to open into its pot: join a full tube to the solid pot, then subtract the inside of the
  pot and a second tube with smaller radii that reaches a little farther at both ends.

## Surfaces

Fields of a part, next to `shape`. All colors are linear RGB in 0..1.

| field | meaning |
|---|---|
| `color` | `[r,g,b]` or `[r,g,b,opacity]`; multiplies the texture |
| `metallic` | 0 plastic, wood, paint (default); 1 bare metal |
| `roughness` | 0 mirror to 1 matte, default 0.6 |
| `emissive` | light given off, `[r,g,b]`; does not light other parts |
| `texture` | `{ "pattern": "wood", "size": 0.3, "colors": [[r,g,b],[r,g,b]] }` or `{ "image": "label" }` from `image_import` |

- Opacity: 0 to 0.1 for clear glass, 0.2 to 0.5 for tinted, with a low `roughness`. Nothing is bent or
  blurred behind it. Hollow glass only where the real thing is hollow.
- `size` is the width of one square tile; without it one tile covers each side, as for labels.
  `turned: true` rotates by 90 degrees. Textures are projected from the six sides of the part.
- One tile holds: `checker` 2x2 squares, `stripes` one band of each color, `dots` one dot, `grid` one
  bordered square, `bricks` 6 rows, `wood` 4 planks, `weave` 8x8 threads; also `noise`, `brushed`.

**Several colors on one part**: give a shape inside `shape` a `color`, or add shapes to `paint`, which
only color. Whatever surface of the part lies in or on such a shape takes its color.

```json
{ "name": "gauge", "color": [0.9, 0.9, 0.88],
  "shape": { "op": "difference", "children": [
    { "op": "cylinder", "radius": 0.03, "height": 0.01, "rotate": [90, 0, 0] },
    { "op": "sphere", "radius": 0.004, "at": [0, 0, 0.006], "color": [0.7, 0.03, 0.02] }] },
  "paint": [{ "op": "polar_array", "count": 12, "axis": "z", "color": [0.02, 0.02, 0.02],
    "child": { "op": "box", "size": [0.0015, 0.006, 0.02], "at": [0, 0.024, 0] } }] }
```

- A shape that cuts colors the faces it cuts, as for a cutaway. Rounding by `smooth` belongs to the part
  or to a `color` on the `union` itself.
- `paint` is for marks, bands, and labels; make its shapes reach through the surface. They need no higher
  `resolution`. Later ones cover earlier ones. One that ends level with an edge also colors the face
  around it as deep as it reaches in, so let it reach in only 0.00001.
- `metallic`, `roughness`, `emissive` may go with the `color`; the first two default to those of the
  part. The texture of the part does not go on these areas.

## Reading the result

- `watertight`, `bad_edges`: closed surface. `shells`: connected surfaces; more than expected means
  floating pieces or sealed cavities. `max_deviation`: distance between mesh and exact shape.
- `colors`: the box and surface that each `paint` and each colored cut covers, to compare with the
  sizes you want, and in how many `pieces` if not one.
- Compare `size`, `min`, `max`, `volume` with what you intended. Coordinates are those of the model
  with every joint at 0.
- `measure` finds gaps between parts, boxes, the thinnest wall, material along a line, and what a
  vessel holds. Prefer it to computing these.
- `render` drafts are for checking shapes; magenta is the inside of a surface. `look: "studio"` shows
  materials. It is denoised: the default `samples` are enough for most pictures.

## Moving parts

Model everything assembled; that pose is 0 for every joint. `parent` names the part that carries this
one, and `joint` says how it moves on it:
`{ "type": "revolute", "axis": "x", "at": [x,y,z], "limits": [-90, 90] }`. The topics tell the rest.

## Topic `motion`: joints and animation

Joints, tracks, loops, checking for collisions. The other topics on moving parts build on it.

- `parent`: the part that carries this one. It follows whatever the parent does. In exported files its
  node is inside that of the parent. If the file needs parts side by side, model as usual and call
  `export` with `separate: true`.
- `joint`: `{ "type": "revolute", "axis": "x", "at": [x,y,z], "limits": [-90, 90] }`. `at` is a
  point on the axis in model coordinates, `axis` is `"x"`, `"y"`, `"z"` or a vector. `revolute`
  turns in degrees, counterclockwise when the axis points at you; `prismatic` slides in meters.
  Without `limits` it moves freely.
- To move a part in several ways at once, give `joint` a list, each entry with a `name`. The first
  is next to the parent and carries the others. Tracks then say which `joint` they move:

```json
{ "name": "lid", "parent": "jar", "shape": { ... }, "joint": [
    { "name": "rise", "type": "prismatic", "axis": "y" },
    { "name": "turn", "type": "revolute", "axis": "y" } ] }
{ "part": "lid", "joint": "rise", "keys": [[0, 0], [3, 0.012], [4, 0.042]], "ease": "linear" }
{ "part": "lid", "joint": "turn", "keys": [[0, 0], [3, 1080]], "ease": "linear" }
```

  A front wheel has `steer` about a vertical axis first, then `roll`. All but the last joint get
  invisible parts of their own, here `lid_rise`.
- A part without a `shape` is invisible. With a `joint`, it carries several parts that move as one
  but keep their own names, colors, and nodes in exports: give them this `parent` and no `joint`.
- Unlike copies of `polar_array`, those of `repeat` move on their own. If the `parent` is also
  repeated, each goes with the copy of the same number.

```json
"parts": [
  { "name": "body", "shape": { "op": "box", "size": [0.2, 0.05, 0.1] } },
  { "name": "wheel", "repeat": 2, "parent": "body",
    "joint": { "type": "revolute", "axis": "z", "at": ["=0.16 * i - 0.08", -0.03, 0.06] },
    "shape": { "op": "cylinder", "radius": 0.03, "height": 0.01, "rotate": [90, 0, 0],
               "at": ["=0.16 * i - 0.08", -0.03, 0.06] } }
],
"animations": [
  { "name": "drive", "duration": 2, "tracks": [
    { "part": "wheel", "keys": [[0, 0], [2, -720]], "ease": "linear" } ] }
]
```

- A track names a jointed part, or a repeated part to move all copies, and one of its joints if it
  has a list; `i` works in its values.
- `keys` are `[seconds, value]`, values as in `limits`. `ease`: `smooth` (default, never passes
  beyond the keys), `linear` (constant speed, for spinning), `step` (jumps).
- `"wave": { "center": 0, "swing": 25, "cycles": 2, "phase": "=180 * i" }` instead of `keys` swings
  as `center + swing * sin(...)`, with whole `cycles` per clip. It always loops cleanly.
- Exports follow the exact motion within 0.005 degrees or 0.02% of the way, also between keys, so
  waves need no keys of your own.
- Do not compute keys that follow from others: `reach` moves a point and works out the joints,
  `pin` makes linkages follow, `geared` gears, belts, and screws; each is a topic.
- To loop with `keys`, end in the pose you start in, or on whole turns.
- Check motion with `render` and `animation`; the image after a build shows the rest pose.
- Tools call the animation `<recipe name>.<animation name>`.
- Then call `check_motion`, with the animation for collisions in it, and without for how far each
  joint can go; set `limits` to that.
- Parts may overlap where they turn on each other if one of them is round about the axis there,
  like a pin in a hole. A square peg turning in a block is a collision.
- `overlaps_at_rest` lists parts that move against each other but overlap in the rest pose, with the
  depth and the place. Motion does not show that mistake. Where one is meant to turn or slide freely
  in the other, separate them; leave only pins that are drawn into their holes on purpose.

## Topic `reach`: say where, not how far each joint turns

Arms, legs, and tools that go to a place or walk.

```json
{ "part": "hand", "reach": { "point": [0, 0.14, 0.18], "aim": { "axis": [0, -1, 0] },
    "ease": "linear", "keys": [[0, [0, 0.05, 0.25]], [1, [0.05, 0.01, 0.2]]] } }
{ "part": "foot", "reach": { "point": ["=x0", 0, "=z0"],
    "stride": { "step": [0, 0, 0.09], "lift": [0, 0.03, 0], "phase": "=180 * i" } } }
```

- `part` needs no joint of its own. `point` is on that part, in model coordinates with all joints
  at 0. `keys` are the positions it should have, also in model coordinates.
- All joints from the part up through its parents are free to move, except those with their own
  track in the same clip: give the body a `wave`, and the feet still stay where they should.
  `"from": "shoulder"` leaves everything that carries `shoulder` alone.
- `ease: "linear"` gives straight lines at constant speed. With `smooth`, x, y, and z ease
  separately, so paths between more than two keys are curved.
- To cross a wide angle around a turntable, add keys on the way. The straight path passes close to
  its axis, where joints have to turn fast.
- `aim` keeps a direction fixed to the part, `axis` with all joints at 0, pointing `toward`
  (default: where it points then). Rotation about it stays free.
- `stride` walks around `point`: the foot slides back by `step` at constant speed for the share
  `ground` (default 0.5) of each cycle, then swings forward, `lift` high. The model walks in place,
  at `step * cycles / (ground * duration)` m/s. Offset legs with `phase`. `cycles` as in `wave`.
- Of all ways to reach the point, the one closest to the modeled pose is used. Model knees and
  elbows slightly bent, and use `limits` to allow bending one way only.
- A build fails if a point is out of reach, saying how close it gets and which joints are at their
  limits, or if joints would have to jump, as when passing right over a turntable's axis.

## Topic `linkages`: `pin`

Cranks, pistons, bar linkages, hydraulic cylinders, pins in slots.

A part hangs off one `parent`. Where a mechanism closes a loop, `pin` ties it to a second part, and
the joints in the loop follow whatever moves one of them. Do not compute their keys:

```json
{ "name": "crank", "joint": { "type": "revolute", "axis": "z" }, "shape": { ... } },
{ "name": "rod", "parent": "crank", "shape": { ... },
  "joint": { "type": "revolute", "axis": "z", "at": [0, 0.02, 0] },
  "pin": { "to": "piston", "at": [0, 0.09, 0] } },
{ "name": "piston", "joint": { "type": "prismatic", "axis": "y" }, "shape": { ... } }
{ "part": "crank", "keys": [[0, 0], [2, 720]], "ease": "linear" }
```

- `at` is the point where both parts meet, in model coordinates with all joints at 0. They stay
  together there in every animation, free to turn. Draw the bolt and its hole yourself.
- Give a track to one joint of the loop, usually the one that keeps turning. Each of the others
  needs a `joint`, but no track. `reach` drives linkages too: move the bucket, and the
  hydraulic cylinders follow, each a barrel with a `revolute` joint that carries a rod with a
  `prismatic` one, pinned to the arm.
- `"slide": "y"` lets the point slide in that direction, fixed to the part `to`, as in a slot:
  a crank pin in a yoke, or a rocker with a long hole.
- `pin` takes a list, too. With `repeat`, `i` works in it, and `to` finds the copy of the same number.
- Model the linkage so that it is not stretched out flat, unless a track turns the crank of a
  piston; from there it could fold either way. The build says so if that is the case.
- A build fails if the parts would come apart, saying when and by how much: a bar is too short, or a
  joint is at its limits. `check_motion` without an animation shows how far each joint of a
  linkage can go, with the others following (`along`).

## Topic `gears`: `gear`, `rack`, `geared`

Teeth and trains of gears, belts, chains, screws.

```json
{ "name": "pinion", "joint": { "type": "revolute", "axis": "z" },
  "shape": { "op": "gear", "teeth": 12, "module": 0.002, "height": 0.01, "rotate": [90, 0, 0] } },
{ "name": "wheel", "geared": { "to": "pinion" },
  "joint": { "type": "revolute", "axis": "z", "at": ["=0.002 * (12 + 36) / 2", 0, 0] },
  "shape": { "op": "gear", "teeth": 36, "module": 0.002, "height": 0.01, "rotate": [90, 0, 0],
             "at": ["=0.002 * (12 + 36) / 2", 0, 0] } }
```

- Gears of the same `module` run together, whatever their numbers of
  teeth. The pitch diameter is `module * teeth`; teeth reach one `module` beyond it, and gaps 1.25
  below it. Centers are `module * (a + b) / 2` apart, and `(a - b)` inside a ring.
- `ring: 0.06` makes a ring of that outer radius, with teeth inside.
- `helix` slants the teeth, in degrees. Two gears side by side need opposite values, a gear in its
  ring the same. For herringbone gears, stack two halves with opposite `helix`.
- A `rack` is a straight bar along X with teeth toward -Z, upwards after `"rotate": [90, 0, 0]`. The
  pitch line goes through its origin, `module * teeth / 2` from the center of its gear. `back` is
  the thickness below the teeth.
- Teeth are involutes with a `pressure_angle` of 20 degrees by default. Gears that mesh need the same.
- `backlash` is the gap between teeth, by default 0.05 modules. For 3D printing, give each gear
  about 0.0002. Cut holes and spokes with `difference`, and join a hub or a second gear with `union`.
- A `resolution` of 4 per tooth is the least, 6 or more looks good. Make gears parts of their own.

`geared` turns teeth until they fit into each other and makes joints move together:

```json
{ "name": "planet", "repeat": 3, "parent": "carrier", "geared": [{ "to": "sun" }, { "to": "ring" }], ... }
{ "name": "pulley", "geared": { "to": "motor", "ratio": 0.5 }, ... }
{ "name": "lid", "geared": { "to": "lid", "joint": "rise", "to_joint": "turn", "ratio": "=0.004 / 360" },
  "joint": [{ "name": "rise", "type": "prismatic", "axis": "y" }, { "name": "turn", "type": "revolute", "axis": "y" }], ... }
```

- Between parts with a `gear` or `rack`, `{ "to": ... }` is enough. The gears that fit are found, also
  among several on one part. The teeth of this part are turned until they fit, and the ratio comes
  from the numbers of teeth. The build says what is wrong if gears do not fit.
- Every gear needs a `revolute` joint `at` its center, a rack a `prismatic` one, unless it stands
  still. Then give a track to one joint of the train, and the others follow. Do not compute their keys.
- With `ratio`, for belts, chains, bevel and worm gears, screws, or two jaws, this joint moves by
  `ratio` times the value of the other, in degrees or meters. Negative turns the other way. Teeth
  are not fitted then. For parts with a list of joints, `joint` (of this part) and
  `to_joint` name them.
- Planetary gears: put the planets on a carrier and gear them to sun and ring. Two of sun, carrier,
  and ring decide the third: leave out the `joint` of what stands still, or give it
  `"keys": [[0, 0]]`. The teeth of the ring are `sun + 2 * planet`, and for even spacing
  `sun + ring` must be divisible by the number of planets.
- Gears drive linkages with `pin` and the other way round.

## Topic `held`: pick up, carry, put down

Things that a hand or gripper takes along.

```json
{ "part": "cup", "held": [ { "by": "hand", "from": 0.7, "to": 2.1 } ] }
```

- From `from` to `to` (default: the clip's end) the part moves with `by` as if stuck to it, then
  stays where it was left. List several to pick it up again or pass it on; they must not overlap.
- The held part must not have a `joint`. Leave it without a `parent`
  so that it stays put when let go. What is attached to it, or held by it, goes along.
- The hand is not aimed for you: use `reach` to bring it there before `from`, stop while the
  fingers close, and close them to the size of the part.
- `check_motion` returns `grips`: `gap_when_taken` is the distance to the holder, `gap_when_left` to
  the closest other part. Both should be about 0, or the part jumps along at a distance or floats.
- When a clip loops, things snap back to where they started, unless you bring them back.

## Topic `meshes`: shapes from files

STL, GLB, and Collada files, or things in the scene, to cut and join.

`{ "op": "mesh", "name": "engine" }` uses a mesh brought in with `mesh_import`. It works
anywhere a primitive does, keeps the coordinates of its file, and takes `at`, `rotate`, `scale`.

- STL files are often in millimeters with Z up: `"scale": 0.001, "rotate": [-90, 0, 0]`.
- The mesh is resampled on the grid. `max_detail_loss` tells how far its original vertices are
  from the result; start at `resolution` 160 or more for detailed meshes.
- Materials, colors and UVs are not carried over. Leaky meshes work, but holes get capped.
- To modify only one area, `intersect` and `difference` with boxes to split the mesh into parts.
