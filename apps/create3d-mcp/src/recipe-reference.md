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

- `name`: letters, digits, `-`, `_`. Building the same name again updates that model.
- `parts`: each part is one mesh with one surface look, see Surfaces.
- `resolution`: grid cells along the part's longest side, 8..320, default 96. Flat faces and
  sharp edges are reproduced at any resolution; raise it for small holes, thin walls and fine
  curves. A feature needs at least 2 cells.
- Any number may be an expression string starting with `=`: parameters, `+ - * / ( )`, `pi`,
  `sin cos tan` (degrees), `sqrt abs floor ceil round min max`.

Every shape also accepts `at: [x,y,z]`, `rotate: [x,y,z]` (about X, then Y, then Z, around the
shape's own origin) and `scale: s`. Order: scale, rotate, then move to `at`.

## Primitives (centered on the origin)

| op | fields |
|---|---|
| `box` | `size: [x,y,z]`, `round` |
| `sphere` | `radius` |
| `cylinder` | `radius`, `height` (along Y), `round` |
| `cone` | `radius_bottom`, `radius_top` (default 0), `height` (along Y) |
| `torus` | `radius` (ring), `tube` (thickness radius); lies flat, axis Y |
| `capsule` | `from: [x,y,z]`, `to: [x,y,z]`, `radius` |
| `extrude` | `points: [[x,y],...]` closed outline, `height` along Z, centered |
| `revolve` | `points: [[radius,y],...]` closed outline spun around Y |

## Surfaces

Fields of a part, next to `shape`. All colors are linear RGB in 0..1.

| field | meaning |
|---|---|
| `color` | base color, `[r,g,b]`; multiplies the texture |
| `metallic` | 0 plastic, wood, paint (default); 1 bare metal |
| `roughness` | 0 mirror to 1 matte, default 0.6 |
| `emissive` | light given off, for lamps and screens |
| `texture` | `{ "pattern": "wood", "size": 0.3, "colors": [[r,g,b],[r,g,b]] }` or `{ "image": "label" }` |

- `size` is the width of one square tile in meters. Without it one tile covers each side, which
  suits labels and screens. `turned: true` rotates the texture by 90 degrees.
- One tile holds: `checker` 2x2 squares, `stripes` one band of each color, `dots` one dot, `grid`
  one bordered square, `bricks` 6 rows, `wood` 4 planks, `weave` 8x8 threads, and `noise` and
  `brushed` irregular texture. `colors` is optional.
- Textures are projected straight from the six sides in the part's own axes, so slanted faces
  stretch slightly. Images come from `image_import`.

## Imported meshes

`{ "op": "mesh", "name": "engine" }` uses a mesh brought in with `mesh_import`. It works
anywhere a primitive does, keeps the coordinates of its file, and takes `at`, `rotate`, `scale`.

- STL files are often in millimeters with Z up: `"scale": 0.001, "rotate": [-90, 0, 0]`.
- The mesh is resampled on the grid. `max_detail_loss` tells how far its original vertices are
  from the result; start at `resolution` 160 or more for detailed meshes.
- Materials, colors and UVs are not carried over. Leaky meshes work, but holes get capped.
- To modify only one area, `intersect` and `difference` with boxes to split the mesh into parts.

## Combining

| op | fields |
|---|---|
| `union` | `children`, `smooth` |
| `difference` | `children`: first minus all others, `smooth` |
| `intersect` | `children`, `smooth` |
| `shell` | `child`, `thickness`: hollow, walls grow inward. Subtract an opening to reach the inside |
| `offset` | `child`, `distance`: grow (+) or shrink (-) |
| `mirror` | `child`, `axis: "x"/"y"/"z"`: keeps the original and adds its reflection |
| `linear_array` | `child`, `count`, `step: [x,y,z]` |
| `polar_array` | `child`, `count`, `axis` (default `"y"`), `angle` (default 360) |

`smooth` is a blend width in meters; 0 keeps hard edges. Flush and coplanar cutters are fine.
`shell` walls can come out thicker than asked where booleans meet underneath.

## Reading the result

- `watertight`, `bad_edges`: closed manifold surface.
- `shells`: connected surfaces. More than expected means floating pieces or sealed cavities.
- `size`, `min`, `max`, `volume`, `area`: check them against what you intended.
- `max_detail_loss`: only with imported meshes, see above.
- `max_deviation`: sampled distance between mesh and exact shape.
- In renders, magenta means you are looking at the inside of a surface.
