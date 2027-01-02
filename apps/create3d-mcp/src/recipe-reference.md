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
| `loft`, `inflate` | smooth bodies through cross-sections, or from a side view: topics `lofts`, `inflate` |
| `strip`, `dome` | grooves, ridges, eyes, and pits on curved surfaces: topic `surfaces` |
| `text` | topic `text`; do not draw letters yourself |
| `gear`, `rack`, `thread`, `coil` | topics `gears`, `threads`; do not draw teeth yourself |
| `mesh` | an imported file: topic `meshes` |
| `union`, `intersect` | `children`, `smooth` |
| `difference` | `children`: first minus all others, `smooth` |
| `shell` | `child`, `thickness`: hollow, walls grow inward; subtract an opening to reach the inside |
| `offset` | `child`, `distance`: grow (+) or shrink (-) |
| `mirror` | `child`, `axis: "x"/"y"/"z"`: the original and its reflection |
| `linear_array` | `child`, `count`, `step: [x,y,z]` |
| `polar_array` | `child`, `count`, `axis` (default `"y"`), `angle` (default 360, copies evenly around) |

- `smooth` is a blend width in meters that fills or rounds the corners where children cross; without it
  edges are hard. Flush and coplanar cutters are fine. Where surfaces meet at a shallow angle, make it about
  three times as wide, or the blend looks like a crease.
- **Outline points**: `[x, y]` is a sharp corner, `[x, y, 0.002]` one rounded with that radius,
  `[x, y, "curve"]` one that a smooth curve passes through, from the last corner to the next. One per 45
  degrees of turn is enough; many make it wavy. With all points `"curve"`, the outline is a smooth
  loop. A `revolve` point `[0, y, "curve"]` closes a dome or bowl smoothly at the axis.
  `"bend": 0.002` next to `points`: no curve bends with a radius below that, as close to the points as it
  can, and `notes` tell how far off. To turn at most A degrees over a length L, take `1.05 * L * 57.3 / A`.
- **Tubes** are smooth curves through all points, for example 5 for a handle, with bends wider than the
  radius. `"curved": false` makes straight pieces with round corners. Ends are cut flat, or round with
  `"ends": "round"`. `wall` makes a pipe, open at both ends.
- Round holes by `cylinder` and `cone` are exact in flat faces, however small.

## Surfaces

Fields of a part, next to `shape`. Colors are linear RGB in 0..1.

- `color`: `[r,g,b]` or `[r,g,b,opacity]`: 0 to 0.1 for clear glass, 0.2 to 0.5 for tinted, with a low
  `roughness`. Glass does not bend or blur what is behind it.
- `metallic`: 0 (default) or 1 for bare metal. `roughness`: 0 mirror to 1 matte, default 0.6.
- `emissive`: light given off, `[r,g,b]`; does not light other parts.
- `texture`: wood and other patterns, or an image: topic `textures`.

**Several colors on one part**: give a shape inside `shape` a `color`, or add shapes to `paint`, which only
color. Whatever surface of the part lies in or on such a shape takes its color, sharp at any `resolution`.

```json
{ "name": "gauge", "color": [0.9, 0.9, 0.88],
  "shape": { "op": "difference", "children": [
    { "op": "cylinder", "radius": 0.03, "height": 0.01, "rotate": [90, 0, 0] },
    { "op": "sphere", "radius": 0.004, "at": [0, 0, 0.006], "color": [0.7, 0.03, 0.02] }] },
  "paint": [{ "op": "box", "size": [0.0015, 0.006, 0.02], "at": [0, 0.024, 0], "color": [0, 0, 0] }] }
```

- A shape that cuts colors the faces it cuts. Rounding by `smooth` belongs to the part, or to a `color`
  on the `union` itself.
- `paint` is level with the surface. Its shapes have to reach through that; later ones cover earlier ones.
  One that ends level with an edge also colors the face around it as deep as it reaches in; 0.00001 is
  enough there.
- `metallic`, `roughness`, `emissive` may go with the `color`; the first two default to those of the part.

## Reading the result

- `min` and `max` are corners of the box around a part, with every joint at 0. Parts of the same size are
  told together, with the `centers` of their boxes. `unchanged` lists parts that are as in the last build.
- Every part is one closed (watertight) surface, close to its exact shape, unless `shells` counts several,
  such as floating pieces or sealed cavities, `watertight` is `false`, or `max_deviation` tells how far off it is.
- `colors` tells what each `paint` and colored cut covers, and `texts` the box around each text and the
  smallest `gap` between letters; do not measure these again. Areas of the same size are together: `each`, or
  length and width as `flat` if they do not lie along the axes, with a `pattern` of even steps from the center
  of the `first`, less those in `without`, or `centers`, or the `ends` of flat ones.
- Use `measure` instead of computing or writing scripts. Tell it what you want, as with `expect`: what is
  right is then only counted, and the rest told in detail.

## Moving parts

Model everything assembled; that pose is 0 for every joint. `parent` names the part that carries this
one, and `joint` says how it moves on it. The topics tell the rest.

## Topic `lofts`: smooth bodies through cross-sections, such as mice, bottles, handles, hulls

`{ "op": "loft", "sections": [{ "z": -0.05, "round": true }, { "z": 0, "points": [[x, y], ...] }, ...] }`

- **Bodies with two equal sides** need no points: `{ "z": 0, "through": [[0, 0.036], [0.018, 0.033],
  [0.030, 0.012]] }` is an oval through the top at x = 0 and one or two places on the +x side, the last one
  near its widest. Give what you know; it is met to about 0.01 mm. It goes as far down as up, or to a
  second place at x = 0; cut it flat with a box. `"widest": y` in a section is the height at which it
  is widest; if left out, one that suits all sections, which mostly is smooth, also at ends with `"round": true`. With a higher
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
- To find the best ends, `widest`, or `round`, make them `parameters` and use `try` of `measure`.
- `outlines` of `measure` takes `{ "shape": "body", "along": "x", "points": [[z, y], ...], "within": 0.0001 }` and tells how
  far the outline seen along that axis is `most_off` from points that it should go through, the numbers of those `beyond`
  `within`, with how far it goes past them, below 0 if it falls short, and the deepest `hollows`, where it bends
  inward by more than `within`, wanted or not. Along y, points are `[x, z]`, along z `[x, y]`. `part` instead of
  `shape` asks about a part, with what hides its outline.
- `smoothness` takes `{ "shape": "body", "apart": 0.002, "at_most": 25 }` and tells the most that the surface `turn`s, in
  degrees, between places that far apart along it, the worst `spots` as `[x, y, z, turn]`, and the `edges`, where it
  jumps. `"box": [[x, y, z], [x, y, z]]` limits it. Ask about the `shape` before it is cut, or about a `part` with
  `"except": ["cuts"]` for all that is subtracted, strips, and domes, or names of `shapes` used in it, or boxes,
  with a `margin` around them.
## Topic `inflate`: smooth bodies from a side view, such as animals, heads, cushions, leaves

`{ "op": "inflate", "points": [[x, y, "curve"], ...], "thickness": 0.02 }` swells from a closed outline, smooth
for any one, also hollow ones, round at the outline, and symmetric about z = 0. `thickness` is the largest one, or a
list `[[x, y, thickness], ...]` of the full thickness along Z at places inside, a few of which are enough;
between them it changes smoothly. Where it joins something or is cut flat, let the outline go on beyond that.

`measure` tells with `outlines` how far the side view is from points that it should go through, and the `smoothness`
as in topic `lofts`.

## Topic `surfaces`: knobs, labels, eyes, pits, grooves, and seams on curved or slanted surfaces

Do not offset copies of a body for these. Wrap them in `mirror` for both sides.

- `"on": { "shape": "body", "from": [x,y,z], "to": [x,y,z] }` puts any shape onto the surface of another
  one, where the line first meets it. Its origin is then that place and +Y points away from the surface, and `at` and
  `rotate` count from there. With `"up": "line"`, +Y points back along the line instead, which overhangs on
  slanted surfaces. On walls, -Z points up: text and `extrude` stand upright there with `"rotate": [-90, 0, 0]`.
- `{ "op": "strip", "surface": "head", "points": [[0.005, 0.06, 0.01], [-0.002, 0.05, 0.012], [0, 0.04, 0.01]],
  "width": 0.0015, "height": 0.001 }` runs smoothly through the closest places on the surface, which `notes`
  tell if they are farther away than `width`, and reaches `height` out of it and as deep into it: subtract it
  for a groove as deep all along, or add it for a ridge. `ends` are `"round"` or `"flat"`; `round` rounds the
  long edges. Points at the outline of a side view lead it around the edge.
- `{ "op": "dome", "surface": "head", "from": [0.008, 0.047, 0.05], "to": [0.008, 0.047, 0], "width": 0.003,
  "height": 0.0009 }` is an eye, where the line first meets the surface: a circle of `width` as seen along the
  line, also on a slant, that stands out `height` in the middle. Add it. With `depth` instead of `height` it is a
  pit to subtract.
- Two cells of `resolution` across are enough for strips and domes.
- `relief` of `measure` takes `{ "shape": "head", "from": [x,y,z], "to": [x,y,z] }`, with the shape uncut and a line
  into the middle of a pit, groove, eye, or mark, and tells its `height` over the shape along the line, below 0
  if it is cut in, the `most` around there, and `width` and `length`, the shortest and longest way across
  as seen along the line.

## Topic `text`: letters and numbers, raised, engraved, or painted

`{ "op": "text", "text": "AB 1", "size": 0.01, "height": 0.001 }` stands on y = 0, reads from +Z, and is centered
on x = 0, or has its `"left"` or `"right"` end there by `align`. `size` is the height of capitals, `height` is along
Z, centered: put half of it into a face to raise the text, subtract it to engrave, or use it in `paint`. On flat
faces it is exact at any `resolution`, even if tiny. Letters take about 0.65 `size` each, `bold` capitals 0.85;
`spacing` adds to that, `\n` starts a line. Strokes are 0.13 `size` wide, or 0.2 if `bold`. Latin, Greek, and
Cyrillic only. For curved or slanted surfaces see `on` in topic `surfaces`.

## Topic `motion`: joints and animation; for anything that moves, also with the topics below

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
- Motion along a curve or by a formula of the time: topic `routes`.
- Do not compute keys that follow from others: see `reach`, `linkages`, `gears`, `threads`.
- Tools call the animation `<recipe name>.<animation name>`. Look at it with `render`, then call
  `check_motion`, with the animation for collisions in it, and without for how far each joint can go; set
  `limits` to that. `touches` gives the exact value at which parts meet, such as a hammer and its
  bell, for the keys.
- Parts may overlap where they turn on each other if one of them is round about the axis there, like a
  pin in a hole. Separate others that `overlaps_at_rest` lists.
- In exported files a part with a joint is beside its parent, on an empty node that moves; one without
  is inside the node of its parent. Files follow the exact motion, also between keys.

## Topic `routes`: move along a curve or by a formula of the time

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
- `paths` of `measure` takes `{ "part": "car", "point": [x, y, z], "times": [0, 0.5] }` and tells where the point is
  then, and how far the part has `turned`, whole turns included, as axis times degrees.

## Topic `reach`: arms, legs, and tools: say where they go, not how far each joint turns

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

## Topic `linkages`: `pin`, for cranks, pistons, bar linkages, hydraulic cylinders, pins in slots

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

## Topic `gears`: `gear`, `rack`, `geared`, for trains of gears, belts, chains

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

## Topic `threads`: `thread`, `coil`, `screw`, for bolts, nuts, screw caps, lead screws, springs, augers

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
- Ends of a rod are cut off at 45 degrees down to the core, where a shaft of its size goes on evenly.
  Ends of holes are widened, so make a hole exactly as long as the
  material is thick. `chamfer` says where: `both` (default), `top`, `bottom`, `none`. An end in solid
  material, such as the bottom of a blind hole, needs none. Where an open end has none, let the hole
  stick out of the material, or a thin skin can stay.
- Ridges of a rod are turned to fit its hole in another part on the same axis, wherever both are. Threads
  that cannot fit are an error.
- `"form": "trapezoid"`, with flanks at 15 degrees, is for lead screws and vises. `depth` is the height of the ridges, half of outer
  minus core diameter: give it if the core diameter matters. By default it is 0.55 pitches, and 0.613
  for metric threads. Bottles and jars have lower ones: 0.0012 at a `pitch` of 0.004.
- `starts` is the number of ridges side by side, and the way per turn is `pitch * starts`.
  `"left": true` for left-hand threads.
- Parts with threads get the `resolution` they need by themselves. On parts over 0.1 m with small
  threads that takes some seconds. 
- `facing` of `measure` tells how loose a fit is: `{ "part": "nut", "to": "bolt", "up_to": 0.001, "at_most": 0.0003 }` is how
  far the surface of `part` is from `to` where that is in front of it, `farthest` and `median`. What is farther than
  `up_to` belongs to no fit and only comes as `farther`. As `part`, take the shorter one: a bolt goes on beyond
  its nut. `"box": [[x, y, z], [x, y, z]]` limits it, too. Flat `ends` that `to` goes through are apart.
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

## Topic `vessels`: pots, bottles, spouts, and other hollow things with even walls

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
- Hollow glass only where the real thing is hollow.
- `capacity` of `measure` takes `{ "parts": ["pot"], "level": 0.08 }` and tells how much water the parts hold, without the
  lid, filled up to there or until they run over.

## Topic `textures`: patterns such as wood, bricks, fabric, and image files; `paint` is for marks

`"texture": { "pattern": "wood", "size": 0.3, "colors": [[r,g,b],[r,g,b]] }`, or `{ "image": "label" }`
from `image_import`, see topic `scene`. The `color` of the part multiplies it.

- `size` is the width of one square tile; without it one tile covers each side, as for labels.
  `turned: true` rotates by 90 degrees. Textures are projected from the six sides of the part.
- One tile holds: `checker` 2x2 squares, `stripes` one band of each color, `dots` one dot, `grid` one
  bordered square, `bricks` 6 rows, `wood` 4 planks, `weave` 8x8 threads; also `noise`, `brushed`.
- It does not go on areas with a `color` of their own, such as `paint`.

## Topic `meshes`: cut or join STL, GLB, or Collada files that you were given

`{ "op": "mesh", "name": "engine" }` uses a mesh brought in with `mesh_import`, see topic `scene`. It works
anywhere a primitive does, keeps the coordinates of its file, and takes `at`, `rotate`, `scale`.

- STL files are often in millimeters with Z up: `"scale": 0.001, "rotate": [-90, 0, 0]`.
- The mesh is resampled on the grid. `max_detail_loss` tells how far its original vertices are
  from the result; start at `resolution` 160 or more for detailed meshes.
- Materials, colors and UVs are not carried over. Leaky meshes work, but holes get capped.
- To modify only one area, `intersect` and `difference` with boxes to split the mesh into parts.

## Topic `scene`: place or delete things, bring in meshes, images, and URDF robots

Fields of `scene_edit` next to `project` and `action`. An `entity` is a name or id from `scene_list`.

- `entity_transform`: `entity`, and any of `translation`, `rotation`, `scale`, each `[x, y, z]`: places it, such as a
  whole model, relative to its parent. What is left out stays.
- `entity_delete`: `entity`: deletes it with everything below it. Recipes of models are kept.
- `mesh_import`: `name`, and either `path` (.glb, .gltf, .stl, .dae) or `entity` (with everything below it, in world
  coordinates): makes it usable in recipes, see topic `meshes`. The scene is unchanged.
- `image_import`: `name`, `path` (PNG or JPEG): makes it usable in recipes, see topic `textures`.
- `import_urdf`: `path`: adds a robot with its joints.
- `animation_set`: see topic `robots`.

## Topic `robots`: animate joints of an imported URDF robot

`{ "project": "arm", "action": "animation_set", "name": "wave", "duration": 2, "tracks": [...] }` of `scene_edit` replaces an
animation of the same name; no `tracks` deletes it. Names or ids are those of `scene_list`.

- `{ "joint": name, "keys": [[seconds, value], ...], "ease": "linear" }`, or `wave` as in topic `motion`.
- `{ "link": name, "reach": { "point": [x,y,z], "keys": [[seconds, [x,y,z]], ...],
  "aim": { "axis": [x,y,z], "toward": [x,y,z] } } }` moves a point of a link as in topic `reach`. `point`
  and `axis` are in the link's own coordinates, `keys` and `toward` in the world.
- `{ "link": name, "held": [{ "by": name, "from": seconds, "to": seconds }] }` carries it as in topic
  `held`.
