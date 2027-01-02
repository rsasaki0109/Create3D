# Create3D recipe reference

Meters and degrees. +Y is up, +Z faces the viewer in the `front` view.

```json
{ "name": "bracket", "parameters": { "width": 0.08, "hole": "=width / 16" }, "resolution": 96,
  "parts": [
    { "name": "body", "color": [0.8, 0.3, 0.1], "resolution": 160,
      "shape": { "op": "difference", "children": [
        { "op": "box", "size": ["=width", 0.01, 0.04], "round": 0.002 },
        { "op": "cylinder", "radius": "=hole", "height": 0.02, "at": ["=width / 4", 0, 0] }] } }] }
```

- `name`: letters, digits, `-`, `_`. Building the same name again updates that model; parts with the
  same shape are not computed again.
- `parts`: each is one mesh, which can have several colors. Only what moves on its own has to be a part.
- `resolution`: grid cells along the part's longest side, 8..320, default 96. Flat faces, sharp edges,
  and points are exact at any; small holes, thin walls, and fine curves need at least 2 cells, roundings 1.
  Small details on a large part are better as a part of their own.
- `shapes` names shapes that several parts are cut from, such as the body of a housing. The name then
  goes wherever a shape does: `"shapes": { "body": {...}, "wall": { "op": "difference", "children":
  ["body", { "op": "offset", "child": "body", "distance": -0.002 }] } }`, or as
  `{ "op": "shape", "name": "body" }` with `at`, `rotate`, `scale`, `color`.
- `"repeat": 4` builds a part four times, `leg_0` to `leg_3`, with `i` = 0..3 in expressions.
- Any number may be an expression starting with `=`: parameters, `+ - * / ( )`, `pi`, `sin cos tan
  asin acos atan atan2(y, x)` (degrees), `sqrt abs floor ceil round min max clamp(x, low, high)`.

## Shapes

Centered on the origin. All also take `scale: s`, `rotate: [x,y,z]` (about X, then Y, then Z, around the
own origin), and `at: [x,y,z]`, applied in this order.

`"on": { "shape": "body", "from": [x,y,z], "to": [x,y,z] }` puts any shape onto the surface of another
one, where the line first meets it, for knobs, rivets, and labels on slanted or round bodies. Its
origin is then that place and +Y points away from the surface, and `at` and `rotate` count from there. With `"up": "line"` in `on`,
+Y points back along the line instead, which overhangs on slanted surfaces. On walls, -Z points up: text and
`extrude` stand upright there with `"rotate": [-90, 0, 0]`. Wrap it in `mirror` for both sides.

| op | fields |
|---|---|
| `box` | `size: [x,y,z]`, `round` |
| `sphere` | `radius` |
| `cylinder` | `radius`, `height` (along Y), `round` |
| `cone` | `radius_bottom`, `radius_top` (default 0), `height` (along Y) |
| `torus` | `radius` (ring), `tube` (thickness radius); axis Y |
| `capsule` | `from: [x,y,z]`, `to: [x,y,z]`, `radius` |
| `tube` | `points: [[x,y,z],...]` on its center line, `radius` or a list with one per point, `wall`, `ends`, `curved` |
| `extrude` | `points: [[x,y],...]` closed outline, `height` along Z, centered |
| `revolve` | `points: [[radius,y],...]` closed outline spun around Y |
| `text` | `text`, `size` (height of capitals), `height` along Z, centered; `bold`, `align`, `spacing`: see below |
| `loft` | a smooth surface through cross-sections, for bodies such as mice, bottles, hulls: see topic `lofts` |
| `inflate` | `points: [[x,y],...]` closed outline, `thickness`: swells from it, for animals, heads, cushions, leaves: see below |
| `strip` | `surface`, `points: [[x,y,z],...]`, `width`, `height`: a band along a line on a surface, for grooves and ridges: see below |
| `dome` | `surface`, `from`, `to`, `width`, `height` or `depth`: an eye or pit, round as seen along the line: see below |
| `gear`, `rack` | see topic `gears`; do not draw teeth yourself |
| `thread`, `coil` | screw threads, springs, augers, turning gutters and ramps, see topic `threads` |
| `mesh` | an imported file, see topic `meshes` |
| `union`, `intersect` | `children`, `smooth` |
| `difference` | `children`: first minus all others, `smooth` |
| `shell` | `child`, `thickness`: hollow, walls grow inward; subtract an opening to reach the inside |
| `offset` | `child`, `distance`: grow (+) or shrink (-) |
| `mirror` | `child`, `axis: "x"/"y"/"z"`: the original and its reflection |
| `linear_array` | `child`, `count`, `step: [x,y,z]` |
| `polar_array` | `child`, `count`, `axis` (default `"y"`), `angle` (default 360, copies evenly around) |

- `smooth` is a blend width in meters that fills or rounds the corners where children cross; without it
  edges are hard. Flush and coplanar cutters are fine. Where surfaces meet at a shallow angle, as a neck
  on its foot, the blend is narrow and looks like a crease: make `smooth` about three times as wide there.
- **Outline points**: `[x, y]` is a sharp corner, `[x, y, 0.002]` one rounded with that radius,
  `[x, y, "curve"]` one that a smooth curve passes through, from the last corner to the next. One per 45
  degrees of turn is enough; many make it wavy. With all points `"curve"`, the outline is a smooth
  loop. A `revolve` point `[0, y, "curve"]` closes a dome or bowl smoothly at the axis.
  `"bend": 0.002` next to `points`, for `extrude`, `revolve`, `inflate`: no curve bends with a radius
  below that; it passes as close to the points as it can, and `notes` tell how far off. Use it instead of
  trying points. To turn at most A degrees over a length L, take about `1.05 * L * 57.3 / A`.
- **Tubes** are smooth curves through all points, for example 5 for a handle, with bends wider than the
  radius. `"curved": false` makes straight pieces with round corners. Ends are cut flat, or round with
  `"ends": "round"`. `wall` makes a pipe, open at both ends.
- **Inflate** makes a rounded body from its side view: smooth for any outline, also hollow ones, round at
  the outline, symmetric about z = 0. `thickness` is the largest one, or a list `[[x, y, thickness],
  ...]` of the full thickness along Z at places inside, a few of which are enough; between them it
  changes smoothly. Where it joins something or is cut flat, let the outline go on beyond that.
- **Strips and domes** follow a `surface`, which is another shape, mostly one of `shapes`; do not offset copies
  of a body for that. Wrap them in `mirror` for both sides. Two cells of `resolution` across are enough.
  - `{ "op": "strip", "surface": "head", "points": [[0.005, 0.06, 0.01], [-0.002, 0.05, 0.012], [0, 0.04, 0.01]],
    "width": 0.0015, "height": 0.001 }` runs smoothly through the closest places on the surface, which
    `notes` tell if they are farther away than `width`, and reaches `height` out of it and as deep into it: subtract it for a groove as deep all
    along, as of a mane, mouth, or panel seam, or add it for a ridge. `ends` are `"round"` or `"flat"`;
    `round` rounds the long edges. Points at the outline of a side view lead it around the edge.
  - `{ "op": "dome", "surface": "head", "from": [0.008, 0.047, 0.05], "to": [0.008, 0.047, 0], "width": 0.003,
    "height": 0.0009 }` is an eye, where the line first meets the surface: a circle of `width` as seen
    along the line, also on a slant, that stands out `height` in the middle. Add it. With `depth`
    instead of `height` it is a pit to subtract.
- **Round holes** by `cylinder`, `cone`, or both on one axis in a `union`, as for countersunk screws,
  are exact in flat faces, however small.
- **Text** stands on y = 0, reads from +Z, and is centered on x = 0, or has its `"left"` or `"right"`
  end there by `align`. Put half of its `height` into a face to raise it, subtract it to engrave, or use
  it in `paint`. On flat faces it is exact at any `resolution`, even if tiny; do not draw letters
  yourself. Letters take about 0.65 `size` each, `bold` capitals 0.85; `spacing` adds to that, `\n`
  starts a line. Strokes are 0.13 `size` wide, or 0.2 if `bold`. Latin, Greek, and Cyrillic only.

## Surfaces

Fields of a part, next to `shape`. Colors are linear RGB in 0..1.

- `color`: `[r,g,b]` or `[r,g,b,opacity]`: 0 to 0.1 for clear glass, 0.2 to 0.5 for tinted, with a low
  `roughness`. Glass does not bend or blur what is behind it.
- `metallic`: 0 (default) or 1 for bare metal. `roughness`: 0 mirror to 1 matte, default 0.6.
- `emissive`: light given off, `[r,g,b]`; does not light other parts.
- `texture`: patterns such as wood, or an image, see topic `textures`.

**Several colors on one part**: give a shape inside `shape` a `color`, or add shapes to `paint`, which only
color. Whatever surface of the part lies in or on such a shape takes its color.

```json
{ "name": "gauge", "color": [0.9, 0.9, 0.88],
  "shape": { "op": "difference", "children": [
    { "op": "cylinder", "radius": 0.03, "height": 0.01, "rotate": [90, 0, 0] },
    { "op": "sphere", "radius": 0.004, "at": [0, 0, 0.006], "color": [0.7, 0.03, 0.02] }] },
  "paint": [{ "op": "polar_array", "count": 12, "axis": "z", "color": [0.02, 0.02, 0.02],
    "child": { "op": "box", "size": [0.0015, 0.006, 0.02], "at": [0, 0.024, 0] } }] }
```

- A shape that cuts colors the faces it cuts. Rounding by `smooth` belongs to the part, or to a `color`
  on the `union` itself.
- `paint` is for marks, bands, and labels, level with the surface and sharp at any `resolution`. Its shapes
  have to reach through the surface; later ones cover earlier ones. One that ends level with an edge
  also colors the face around it as deep as it reaches in; 0.00001 is enough there.
- `metallic`, `roughness`, `emissive` may go with the `color`; the first two default to those of the part.

## Reading the result

- Every part is one closed (watertight) surface, close to its exact shape, unless `shells` counts
  several, such as floating pieces or sealed cavities, `watertight` is `false`, or `max_deviation`
  tells how far the mesh is off.
- Parts of the same size are told together, with the `centers` of their boxes. `unchanged` lists parts that are as
  in the last build.
- `colors`: what each `paint` and colored cut covers on the finished surface, so do not probe it again.
  Areas of the same size are together, with the size of `each`, or length and width as `flat` if they do
  not lie along the axes. `pattern` has the center of the `first`, or the middles of its short sides if
  `flat`, and even steps to `count` places, less those in `without`. Else `centers` or `ends` list them.
- `texts`: the box around each text that is seen, so on a flat face `min` to `max` has its depth or
  height, the width of upright strokes, and the smallest `gap` between letters. Do not probe these.
- Compare `size`, `min`, `max`, `volume` with what you intended. For the rest, prefer `measure` to
  computing: `outlines` for points that a side view should go through, `relief` for the depth and width
  of grooves and how far eyes stand out. Coordinates are those of the model with every joint at 0.

## Moving parts

Model everything assembled; that pose is 0 for every joint. `parent` names the part that carries this
one, and `joint` says how it moves on it. The topics tell the rest.

## Topic `lofts`: smooth bodies through cross-sections

Bodies such as mice, bottles, handles, hulls, and ducts.

`{ "op": "loft", "sections": [{ "z": -0.05, "round": true }, { "z": 0, "points": [[x, y], ...] }, ...] }`

- **Bodies with two equal sides** need no points: `{ "z": 0, "through": [[0, 0.036], [0.018, 0.033],
  [0.030, 0.012]] }` is an oval through the top at x = 0 and one or two places on the +x side, the last one
  near its widest. Give what you know; it is met to about 0.01 mm. It goes as far down as up, or to a
  second place at x = 0; cut it flat with a box. It is widest at the height `widest`; if left out, at
  one that suits all sections, which mostly is smooth, also at ends with `"round": true`. With a higher
  `widest` it bulges less below the given places, and round ends have their tip higher but are sharper.
- Otherwise give the outline by `points` at each `z` where you know it, in rising order, all with as
  many points of the same kinds, starting on the same side. Corners are joined to those of the same
  number; if all points are `"curve"`, they need not be at matching places. Radii may differ.
- The surface passes through every point; few sections make it smoothest. Two sections make straight
  sides, and between two equal ones it stays straight.
- Ends are flat. `{ "z": z, "round": true }` as the first or last section closes it round like an
  ellipsoid up to there, with the tip where it is smoothest; put no sections close to it. A single point
  `[x, y, "curve"]` does the same with a tip you choose, `[x, y]` makes it pointed. A number for
  `round`, also along with a tip, makes the end blunter, up to 2, or more pointed, down to 0.5. A round
  end next to an outline with a hollow, as of a horse's head, has a crease: `inflate` such outlines instead.
- For a flat side along Z, let sections by `points` go about as far below the widest place as
  above it, and `intersect` with a box: outlines that are low there have sharp sides.
- `measure` tells the `hollows` of its `outlines`, and the `smoothness`, also of a shape from `shapes`
  before it is cut, or of a part `except` within a `margin` of its `"cuts"`.

## Topic `motion`: joints and animation

For anything that moves; the other topics on moving parts build on it.

```json
"parts": [
  { "name": "body", "shape": { "op": "box", "size": [0.2, 0.05, 0.1] } },
  { "name": "wheel", "repeat": 2, "parent": "body",
    "joint": { "type": "revolute", "axis": "z", "at": ["=0.16 * i - 0.08", -0.03, 0.06] },
    "shape": { "op": "cylinder", "radius": 0.03, "height": 0.01, "rotate": [90, 0, 0],
               "at": ["=0.16 * i - 0.08", -0.03, 0.06] } }],
"animations": [{ "name": "drive", "duration": 2, "tracks": [
  { "part": "wheel", "keys": [[0, 0], [2, -720]], "ease": "linear" }] }]
```

- `joint`: `at` is a point on the axis in model coordinates, `axis` is `"x"`, `"y"`, `"z"` or a vector.
  `revolute` turns in degrees, counterclockwise when the axis points at you; `prismatic` slides in
  meters. `"limits": [-90, 90]` is optional.
- For several ways to move, `joint` is a list with names. The first is next to the parent and carries
  the others. Tracks then say which one they move, for example for a drill:
  `"joint": [{ "name": "feed", "type": "prismatic", "axis": "y" }, { "name": "spin", "type": "revolute",
  "axis": "y" }]` with `{ "part": "drill", "joint": "spin", "keys": [[0, 0], [3, 1080]] }`.
- A part without a `shape` is invisible. With a `joint`, it carries several parts that move as one:
  give them this `parent` and no `joint`.
- Copies of `repeat` move on their own, unlike those of `polar_array`. If the `parent` is also
  repeated, each goes with the copy of the same number. A track for `wheel` moves all copies, with `i`
  in its values, one for `wheel_0` only that.
- `keys` are `[seconds, value]`. `ease`: `smooth` (default, never passes beyond the keys), `linear`
  (constant speed, for spinning), `sine` (half a cosine wave from key to key, at rest at each: a press
  and release that follows sin² is `[[0, 0], [0.5, 2], [1, 0]]`), `step` (jumps). To loop, end in the starting pose or on whole turns.
- `"wave": { "center": 0, "swing": 25, "cycles": 2, "phase": "=180 * i" }` instead of `keys` swings
  as `center + swing * sin(...)`, with whole `cycles` per clip.
- **Formulas** of the time `t`, in seconds, instead of keys: `"formula": "=90 * sin(180 * t)"` is the value of a
  joint. A part without a `joint` is led with its `point` to a place, in model coordinates, and takes
  along what it carries:
  `{ "part": "ball", "move": { "point": [0, 0.01, 0], "to": ["=0.1 * cos(90 * t)", 0.01, "=0.1 * sin(90 * t)"] } }`,
  also with `rotate: [x, y, z]` about that point, or
  `{ "part": "car", "move": { "point": [0, 0, 0], "along": [[0, 0, 0], [0.2, 0, 0.1], ...], "ahead": [1, 0, 0] } }` on a
  smooth curve through points, closed if it ends where it starts, at constant speed or with the way gone in meters as
  `distance: "=..."`. `ahead` is the direction of the part that points along the curve; it stays upright.
- `parameters` next to `tracks` may depend on `t` and each other: `"parameters": { "s": "=0.2 * t", "a": "=clamp(s
  / 0.05 * 180 / pi, 0, 180)" }` for a way made of pieces.
- Do not compute keys that follow from others: `reach` moves a point and works out the joints,
  `pin` makes linkages follow, `geared` gears and belts, a `screw` joint advances as it turns;
  see the topics.
- Tools call the animation `<recipe name>.<animation name>`. Look at it with `render`, then call
  `check_motion`, with the animation for collisions in it, and without for how far each joint can go; set
  `limits` to that. `touches` gives the exact value at which parts meet, such as a hammer and its
  bell, for the keys.
- Parts may overlap where they turn on each other if one of them is round about the axis there, like a
  pin in a hole. Separate others that `overlaps_at_rest` lists.
- In exported files a part with a joint is beside its parent, on an empty node that moves; one without
  is inside the node of its parent. Files follow the exact motion, also between keys.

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
- `aim` keeps a direction fixed to the part, `axis` with all joints at 0, pointing `toward`
  (default: where it points then). Rotation about it stays free.
- `stride` walks around `point`: the foot slides back by `step` at constant speed for the share
  `ground` (default 0.5) of each cycle, then swings forward, `lift` high. The model walks in place,
  at `step * cycles / (ground * duration)` m/s. `cycles` as in `wave`.
- Of all ways to reach the point, the one closest to the modeled pose is used. Model knees and
  elbows slightly bent, and use `limits` to allow bending one way only.
- A build fails if a point is out of reach, saying how close it gets and which joints are at their
  limits, or if joints would have to jump, as when passing right over a turntable's axis; add keys
  that lead around it.

## Topic `linkages`: `pin`

Cranks, pistons, bar linkages, hydraulic cylinders, pins in slots, parts on two parallel arms.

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
- Give a track to one joint of the loop, usually the one that keeps turning. Each of the others needs
  a `joint`, but no track. `reach` drives linkages too: move the bucket, and the hydraulic cylinders
  follow, each a barrel with a `revolute` joint that carries a rod with a `prismatic` one, pinned to the arm.
- `"slide": "y"` lets the point slide in that direction, fixed to the part `to`, as in a slot.
- `pin` takes a list, too. With `repeat`, `i` works in it, and `to` finds the copy of the same number.
- Do not model the linkage stretched out flat, from where it could fold either way, unless a track turns
  the crank of a piston.
- A build fails if the parts would come apart, saying when and by how much: a bar is too short, or a
  joint is at its limits. `check_motion` without an animation shows how far each joint of a
  linkage can go, with the others following (`along`).

## Topic `gears`: `gear`, `rack`, `geared`

Teeth and trains of gears, belts, chains.

```json
{ "name": "pinion", "joint": { "type": "revolute", "axis": "z" },
  "shape": { "op": "gear", "teeth": 12, "module": 0.002, "height": 0.01, "rotate": [90, 0, 0] } },
{ "name": "wheel", "geared": { "to": "pinion" },
  "joint": { "type": "revolute", "axis": "z", "at": ["=0.002 * (12 + 36) / 2", 0, 0] },
  "shape": { "op": "gear", "teeth": 36, "module": 0.002, "height": 0.01, "rotate": [90, 0, 0],
             "at": ["=0.002 * (12 + 36) / 2", 0, 0] } }
```

- Gears of the same `module` run together. The pitch diameter is `module * teeth`; teeth reach one
  `module` beyond it, and gaps 1.25 below it. Centers are `module * (a + b) / 2` apart, and `(a - b)`
  inside a ring.
- `ring: 0.06` makes a ring of that outer radius, with teeth inside.
- `helix` slants the teeth, in degrees. Two gears side by side need opposite values, a gear in its
  ring the same. For herringbone gears, stack two halves with opposite `helix`.
- A `rack` is a straight bar along X with teeth toward -Z, upwards after `"rotate": [90, 0, 0]`. The
  pitch line goes through its origin, `module * teeth / 2` from the center of its gear. `back` is
  the thickness below the teeth.
- `pressure_angle` (default 20) has to be the same for gears that mesh. `backlash` is the gap between
  teeth, by default 0.05 modules; for 3D printing about 0.0002 for each gear.
- Cut holes and spokes with `difference`, and join a hub or a second gear with `union`.
- A `resolution` of 4 per tooth is the least, 6 or more looks good. Make gears parts of their own.

`geared` turns teeth until they fit into each other and makes joints move together:

```json
{ "name": "planet", "repeat": 3, "parent": "carrier", "geared": [{ "to": "sun" }, { "to": "ring" }], ... }
{ "name": "pulley", "geared": { "to": "motor", "ratio": 0.5 }, ... }
```

- Between parts with a `gear` or `rack`, `{ "to": ... }` is enough. The gears that fit are found, also
  among several on one part, and the ratio comes from the numbers of teeth. The build says what is
  wrong if gears do not fit.
- Every gear needs a `revolute` joint `at` its center, a rack a `prismatic` one, unless it stands
  still. Then give a track to one joint of the train, and the others follow, linkages with `pin` as well.
- With `ratio`, for belts, chains, bevel and worm gears, or two jaws, this joint moves by
  `ratio` times the value of the other, in degrees or meters. Negative turns the other way. Teeth are not
  fitted then. For parts with a list of joints, `joint` (of this part) and `to_joint` name them.
- Planetary gears: put the planets on a carrier and gear them to sun and ring. Two of sun, carrier,
  and ring decide the third: leave out the `joint` of what stands still, or give it
  `"keys": [[0, 0]]`. The teeth of the ring are `sun + 2 * planet`, and for even spacing
  `sun + ring` must be divisible by the number of planets.

## Topic `threads`: `thread`, `coil`, `screw`

Bolts, nuts, screw caps, lead screws, springs, augers.

```json
{ "name": "bolt", "shape": { "op": "union", "children": [
    { "op": "cylinder", "radius": 0.0065, "height": 0.008, "at": [0, -0.004, 0] },
    { "op": "thread", "size": "M8", "length": 0.03, "at": [0, 0.015, 0], "chamfer": "top" }] } },
{ "name": "nut", "joint": { "type": "screw", "axis": "y" }, "shape": { "op": "difference", "children": [
    { "op": "cylinder", "radius": 0.0075, "height": 0.0068, "at": [0, 0.02, 0] },
    { "op": "thread", "size": "M8", "length": 0.0068, "hole": true, "at": [0, 0.02, 0] }] } }
{ "part": "nut", "keys": [[0, 0], [2, -1080]], "ease": "linear" }
```

- A `thread` is a full rod along Y, ridges included. `size` is metric (`"M8"`, or `"M8x1"` with another
  pitch in millimeters) or in inches (`"1/4-20"`); else give `diameter` over the ridges and `pitch`.
- `"hole": true` makes what to subtract for the hole of such a rod. Give it the same size, not a larger
  one: room is added, `gap` wide, by default 0.04 pitches; for 3D printing about 0.0002.
- Ends are cut off at 45 degrees, and those of holes widened. So make a hole exactly as long as the
  material is thick. `chamfer` says where: `both` (default), `top`, `bottom`, `none`. An end in solid
  material, such as the bottom of a blind hole, needs none. Where an open end has none, let the hole
  stick out of the material, or a thin skin can stay.
- Ridges of a rod are turned to fit its hole in another part on the same axis, wherever both are. Threads
  that cannot fit are an error.
- `"form": "trapezoid"` is for lead screws and vises. `depth` is the height of the ridges, half of outer
  minus core diameter: give it if the core diameter matters. By default it is 0.55 pitches, and 0.613
  for metric threads. Bottles and jars have lower ones: 0.0012 at a `pitch` of 0.004.
- `starts` is the number of ridges side by side, and the way per turn is `pitch * starts`.
  `"left": true` for left-hand threads.
- Parts with threads get the `resolution` they need by themselves. On parts over 0.1 m with small
  threads that takes some seconds. `measure` tells with `facing` how loose a fit is at most.
- A `screw` joint turns and advances at once: keys and `limits` are degrees, and it finds the way per
  turn in the thread of its part, or takes `pitch` in meters, negative for left-hand. Positive turns
  advance along `axis`, unless the thread is left-hand.
- Lead screws: a screw that only turns (`revolute`) moves a nut that only slides (`prismatic`) with
  `"geared": { "to": "screw" }` on the nut.
- A `coil` winds around Y from the bottom, where it starts toward +X: `{ "op": "coil", "radius": 0.01,
  "height": 0.04, "turns": 7, "wire_radius": 0.001 }`. `radius` and `height` are those of the center
  line, `"radius": [0.015, 0.005]` is a cone, `"height": 0` with two radii a flat spiral. `left` as
  above, `"round_ends": true` for round ends.
- Instead of `wire_radius`, `points` give another section, upright, with x away from `radius` and y up:
  `[[-0.001, -0.001], [0.02, -0.001], [0.02, 0.001], [-0.001, 0.001]]` is an auger on a shaft that it
  reaches into. `taper` is the angle over which the section grows at each end, for a ridge that runs out.

## Topic `held`: pick up, carry, put down

Things that a hand or gripper takes along.

```json
{ "part": "cup", "held": [ { "by": "hand", "from": 0.7, "to": 2.1 } ] }
```

- From `from` to `to` (default: the clip's end) the part moves with `by` as if stuck to it, then
  stays where it was left. List several to pick it up again or pass it on; they must not overlap.
- The held part must not have a `joint`. Leave it without a `parent` so that it stays put when let go. What
  is attached to it, or held by it, goes along.
- The hand is not aimed for you: use `reach` to bring it there before `from`, stop while the
  fingers close, and close them to the size of the part.
- `check_motion` returns `grips`: `gap_when_taken` is the distance to the holder, `gap_when_left` to
  the closest other part. Both should be about 0, or the part jumps along at a distance or floats.
- When a clip loops, things snap back to where they started, unless you bring them back.

## Topic `vessels`: pots, bottles, spouts

Hollow things with even walls, and what opens into them.

```json
{ "op": "revolve", "points": [[0, 0], [0.042, 0, 0.002], [0.062, 0.012, "curve"],
  [0.075, 0.045, "curve"], [0.066, 0.073, "curve"], [0.045, 0.09, 0.0015], [0, 0.09]] }
```

- To hollow such a solid evenly, subtract `offset` with a negative `distance` of the same solid: `-0.004`
  leaves walls 4 mm thick, and a lid as well, so subtract a cylinder for the opening too. `shell` walls
  can come out thicker where booleans meet underneath.
- A spout or hollow handle is a `tube` with a list of radii. Join it full to the solid pot, then
  subtract the inside of the pot and a second tube with smaller radii that reaches a little farther at
  both ends.
- Hollow glass only where the real thing is hollow. `measure` tells the `capacity` and the thinnest wall.

## Topic `textures`: patterns and images

Wood, bricks, fabric, image files. Not for marks, labels, and fields of one color: `paint` draws them.

`"texture": { "pattern": "wood", "size": 0.3, "colors": [[r,g,b],[r,g,b]] }`, or `{ "image": "label" }`
from `image_import`. The `color` of the part multiplies it.

- `size` is the width of one square tile; without it one tile covers each side, as for labels.
  `turned: true` rotates by 90 degrees. Textures are projected from the six sides of the part.
- One tile holds: `checker` 2x2 squares, `stripes` one band of each color, `dots` one dot, `grid` one
  bordered square, `bricks` 6 rows, `wood` 4 planks, `weave` 8x8 threads; also `noise`, `brushed`.
- It does not go on areas with a `color` of their own, such as `paint`.

## Topic `meshes`: shapes from files

Only to cut or join STL, GLB, or Collada files that you were given.

`{ "op": "mesh", "name": "engine" }` uses a mesh brought in with `mesh_import`. It works
anywhere a primitive does, keeps the coordinates of its file, and takes `at`, `rotate`, `scale`.

- STL files are often in millimeters with Z up: `"scale": 0.001, "rotate": [-90, 0, 0]`.
- The mesh is resampled on the grid. `max_detail_loss` tells how far its original vertices are
  from the result; start at `resolution` 160 or more for detailed meshes.
- Materials, colors and UVs are not carried over. Leaky meshes work, but holes get capped.
- To modify only one area, `intersect` and `difference` with boxes to split the mesh into parts.

## Topic `robots`: animate what is not from a recipe

Joints of an imported URDF robot, with `animation_set`. It replaces an animation of the same name; no
`tracks` deletes it. Names or ids are those of `scene_list`.

- `{ "joint": name, "keys": [[seconds, value], ...], "ease": "linear" }`, or `wave` as in topic `motion`.
- `{ "link": name, "reach": { "point": [x,y,z], "keys": [[seconds, [x,y,z]], ...],
  "aim": { "axis": [x,y,z], "toward": [x,y,z] } } }` moves a point of a link as in topic `reach`. `point`
  and `axis` are in the link's own coordinates, `keys` and `toward` in the world.
- `{ "link": name, "held": [{ "by": name, "from": seconds, "to": seconds }] }` carries it as in topic
  `held`.
