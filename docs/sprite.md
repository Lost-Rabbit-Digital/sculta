# `sculta sprite`: game sprites with a Blender Cycles look

One command renders a scene as the pictures a 2D game wants: the sprite on a transparent
background, a team-colour mask and the shadow it throws on the ground. It is made to match
a Blender Cycles sprite kit, so that a game's art can move from Blender to Sculta without
changing its style. `sculta shot` is not touched.

```bash
sculta sprite job.json more.json [--threads N]
```

## Run a Blender sprite recipe as it is

`tools/sprite-bpy` is a stand-in for the part of `bpy` such a kit uses. The recipe runs in
plain Python and every `bpy.ops.render.render` becomes one `sculta sprite` job.

```bash
pip install mathutils numpy pillow
PYTHONPATH=tools/sprite-bpy SCULTA=target/release/sculta python3 recipe.py
```

It covers:

- meshes from `from_pydata`, ico spheres (Blender's own vertex order), planes and circles,
  `join` and `transform_apply`;
- Bevel, Edge Split, voxel Remesh and Smooth modifiers;
- point and corner attributes named `rest` and `panel` (dirt and panel lines that stay on a model);
- one sun, a plain world, a tilted orthographic camera, render borders and the resolution percentage;
- Principled and Emission materials, a Mix Shader that fades to transparent, and the nodes Noise,
  Math, Vector Math, Separate XYZ, Color Ramp, Map Range, Mix, Bump, Mapping, Brick, Image Texture,
  Geometry (position, normal), Object Info (location), Attribute, Ambient Occlusion and Bevel;
- camera and shadow visibility, holdouts, and shadow catchers on the ground or on objects.

An unknown node, math operation or modifier raises an error that names it. A setting the
stand-in has never heard of is only stored, so compare a new kind of recipe with Blender once.
`SCULTA_SPP=2` doubles the samples; `SCULTA_SPP=0.5` halves them in every pass (about 1.7 times
faster, noise about as far off as another seed would be); `SCULTA_JOBS=dir` keeps the job files.

## The job file

```json
{"width": 128, "height": 128,
 "camera": {"px_per_unit": 64, "elevation": 45, "pixel_aspect": 1.4142135, "anchor": [64, 90]},
 "sun": {"dir": [1, -0.55, -1.25], "energy": 3.6, "color": [1, 0.94, 0.84], "angle": 4},
 "world": {"color": [0.62, 0.74, 0.95], "strength": 0.55},
 "samples": 64,
 "materials": {"wood": {"base": {"n": 2}, "roughness": 0.85, "nodes": [
    {"op": "object"},
    {"op": "noise", "vector": {"n": 0}, "scale": 9, "detail": 3},
    {"op": "ramp", "a": {"n": 1}, "stops": [[0.3, [0.12, 0.07, 0.03]], [0.7, [0.25, 0.15, 0.07]]]}]}},
 "objects": [{"material": "wood", "matrix": [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1], "bevel": 0.015,
    "verts": [[-0.3,-0.3,0],[0.3,-0.3,0],[0.3,0.3,0],[-0.3,0.3,0],[-0.3,-0.3,0.6],[0.3,-0.3,0.6],[0.3,0.3,0.6],[-0.3,0.3,0.6]],
    "faces": [[0,3,2,1],[4,5,6,7],[0,1,5,4],[1,2,6,5],[2,3,7,6],[3,0,4,7]]}],
 "picture": "box.png", "team": "box_t.png", "shadow": "box_s.png"}
```

| Field | Meaning |
|---|---|
| `camera` | Orthographic, looking toward +Y and down by `elevation` degrees. The world origin lands on pixel `anchor`. `pixel_aspect` is a pixel's width over its height; √2 with 45° keeps a ground tile square. |
| `sun`, `world` | Linear colours. `energy` is irradiance like Blender's sun strength; `angle` is the disc in degrees. |
| `samples`, `bounces`, `seed` | Paths per pixel (64), bounces (4), noise pattern. `shadow_samples` defaults to a quarter. |
| `denoise` | Filter the remaining noise, keeping surface colour and edges (default `true`). |
| `materials` | `base` (linear), `roughness`, `metallic`, `specular`, `emission`, `alpha`, `bump {height, strength, distance}`, `team`, and `nodes`. A value is a number, a colour, or `{"n": i}` for node `i`; a node only reads earlier ones. |
| `objects` | `matrix` is row-major object to world, so noise follows the object. `smooth`, `split` (Edge Split, degrees), `bevel` (width, two segments, edges over 30°), `shadow: false` for what throws none. |
| `objects` (more) | `camera: false` hides it from the camera only; `holdout` cuts a hole in the picture; `catcher` shows the shadow on it instead of on the ground; `rest` is the matrix that `rest` nodes read; `remesh {voxel, iterations, factor}`; `slots` and `face_slot` for a material per face. |
| `border` | `[left, top, right, bottom]` in pixels: only these are drawn. |
| `picture`, `team`, `shadow` | PNG paths relative to the job file. Leave one out to skip that pass. |

## What matches Cycles

Perlin fBM as in the Noise Texture, the colour ramp, the Bump node's tilt, GGX over Lambert,
the Brick Texture, one-sample
Ambient Occlusion, the Blackman-Harris pixel filter (1.5 px), the Standard view, transparent film and the
shadow catcher's alpha. The noise filter is not OpenImageDenoise, and very fine texture can
come out a little crisper.

The Bevel node and `bounces: 0` are close rather than equal: the rounded normal comes from a
simpler probe than Cycles', and direct sky light is measured with four rays.
