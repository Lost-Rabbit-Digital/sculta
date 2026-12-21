# Lost Rabbit Digital pipeline

First-pass models are made in Sculta, then exported for Godot 4.7.

| Step | Tool |
| --- | --- |
| Model, UVs, LODs, colliders, sockets | `sculta`, `sculta-gamedev compile` |
| Pre-broken chunks for destructible props (lrd_destruction) | `fracture("part", n=8)`, then `LRDFractureBake.from_scene()` |
| Tiling PBR materials | `tools/lrd/material_maps.py` (MaterialCraft), then `--texture <material>=<folder>` |
| Baked lighting and AO atlas per room | `sculta-gamedev bake-light` |
| Skinned models with animation clips | `sculta eval --rigged` |
| Poses made at runtime (GDScript walks, IK, creatures) baked to a clip for `sculta shot` | `tools/lrd/bake_clip.gd` |
| Procedural animal skeletons and spring bones | `lrd_animal_actions` (`animal_skeleton.gd`) |
| Humanoid skeleton and spring bones | `lrd_npc_actions` (`humanoid_skeleton.gd`) |

## Destructible props

`fracture("part", n=8, seed=0, inner=(r,g,b), at=, grain=, stretch=)` cuts a closed part into Voronoi
chunks named `part_frag0`, `part_frag1`, ... in a `part_frags` group, next to the intact part. Every
chunk is watertight and together they hold the part's volume; the faces the cuts make are tagged
`inner` and use a `<material>_inner` material (`inner=` sets its colour, default the outside darkened),
so stone, wood grain or concrete shows inside when it breaks. `at=` packs small chunks near an impact
point; `stretch=6, grain=(0,0,1)` makes splinters along a beam. The same `seed` gives the same chunks.

```sh
sculta eval --strict --scene --out column.glb <<'EOF'
column = cyl(0.4, 2.4, z0=0) | mat("stone", color=(0.7,0.68,0.63))
fracture("column", n=10, seed=4, inner=(0.45,0.42,0.38))
EOF
```

In Godot (lrd_destruction 1.5.0 or later) the chunks become the part's shards as they are:

```gdscript
var pieces := preload("res://props/column.glb").instantiate()
shatter.fracture_bake = LRDFractureBake.from_scene(pieces.get_node("column_frags"))
```

## Filming poses made at runtime

`sculta shot` plays a `.glb`'s animation clips (`models[].clip`), but a character walked by GDScript or
posed by IK has no clip to play. `tools/lrd/bake_clip.gd` plays the scene in Godot and records one:

```sh
godot --path <game> --headless --fixed-fps 30 -s res://tools/bake_clip.gd -- \
    --scene res://crew.tscn --fps 30 --frames 480 --out /abs/crew_walk.glb --clip Walk [--warmup 30]
```

Copy the script into the game first (`res://tools/` here). It records every bone's final pose (after IK
and other `SkeletonModifier3D`s) and every `Node3D`'s local transform, one key per frame, drops tracks
that never move, and writes the scene with that clip. Then use it in the shot with
`{"glb": "crew_walk.glb", "clip": {"name": "Walk", "start": <first shot frame>, "loop": false}}` and the
same `fps`. `--warmup` frames play before recording starts, for walks that need to settle. The scene's
scripts should step by frame or by `delta`, which `--fixed-fps` keeps at 1/fps.

## Still done in Blender

- Hand-made animation beyond rotation, offset and IK keys.
- Sculpting, Geometry Nodes, shader work and final renders.
- Hand-drawn edge flow for facial animation and similar.

## Retopology

```
hero = load("sculpt.glb") | retopo(faces=4000, quads=true)
```

`retopo` rebuilds a part with evenly shaped triangles on the original surface, at or under `faces`
triangles (a quad counts as two). Edges folded more than `crease` degrees (40), open borders, material
borders and UV seams are kept, UVs and vertex colours are carried over, and the evaluation reports the
largest and mean distance from the source. `loops=[(x,y,z, nx,ny,nz), ...]` runs an edge loop through a
point across a direction, for a joint that has to bend. Very thin features need a budget high enough to
resolve them.

Thin shells (a cup or helmet made with `shell`) keep each side on its own surface: a vertex only snaps to
source faces facing its way, so the inside and outside walls don't trade places. A curved wall still
self-intersects if its edges sag across the gap: an edge of length `L` on a curve of radius `R` sags
`L²/(8R)`, so keep edges under about `sqrt(8·R·t)` for wall thickness `t` (a 1 cm wall on a 50 cm radius
wants edges under 6 cm). If the result self-intersects, raise `faces` or thicken the wall.

## Placing UVs by hand

```
crate = box(1,1,1) | uv_project(rect=(0,0,0.5,0.5), faces="front") | uv_project(rect=(0.5,0,1,0.5), faces="top")
post  = cyl(0.1, 2) | uv_project(rect=(0,0.5,1,1), faces="sides", project="cylinder")
```

`uv_project` puts the chosen faces in a rectangle of the texture, with `(0, 0)` at the bottom left.
`project` is `planar` (default), `box` or `cylinder`; `axis` picks the side looked from (or the axis
wrapped around); `rotate` turns by quarters, `flip` mirrors, and `fit="keep"` keeps proportions.
Faces are not moved by later calls on other faces.

For an automatic unwrap with your own seams, `unwrap(seams=[(x,y,z, nx,ny,nz), ...])` cuts along planes,
and `unwrap(islands=["top", "sides"])` gives each selection its own chart. Add `angle=` to also cut hard
edges. A chart that cannot flatten without folding is still split. `sculta render --view uv -o uv.png model.sculta`
draws the layout, with shared texels in red.

## Baking a room's lighting

```sh
cargo build --release -p sculta-gamedev
sculta-gamedev bake-light room.sculta --out room_baked.glb --light 0,0,2.4,40,1,0.85,0.6 --png atlas.png
```

The result is one mesh with one unlit material, so Godot draws it with no lights. It traces a sun, a sky,
point lights, emissive materials, bounced light and ambient occlusion. Units follow the old Blender bake:
sun strength 3 and sky `0.6,0.7,0.85,0.7` by default, `--light x,y,z,power[,r,g,b]` in model coordinates.
`--size` (1024), `--samples` (64), `--bounces` (4), `--ao` (0.5) and `--ao-distance` (1) trade quality for time.

Light bounces 4 times by default, as in Cycles. Against Cycles 5.3 on a test room lit through a window,
sun, sky and a 100 W lamp land within about 6% everywhere, indoors included. The remaining 3-4% on surfaces in
direct light is Blender's Principled BSDF sending that much to its specular layer, which a diffuse
lightmap leaves out. `--bounces 1` gives the old result, which was up to 5 times too dark in corners
lit only by bounced light; each bounce past the first adds a pass of a quarter of `--samples` rays
(4 bounces took the test room from 7 s to 12 s). Note that the old Blender script multiplied its AO
into gamma-encoded pixels with Cycles' AO distance, which darkened even sunlit floors to about a
quarter, so its atlases were darker than either bake's lighting.
Parts ending in `_col`, `-col` or `colonly` are kept as they are and not baked (`.sculta` input only).
The bake samples base-colour and emissive textures: those in a `.glb` input, or `--texture <material>=<folder>`
(faces without UVs are box-projected, one repeat per `--box-uv` metres, default 1). The traced light is
denoised, textures are not (`--no-denoise` turns it off). A `--texture` folder's normal map (OpenGL, +Y up)
tilts the baked light; roughness changes nothing in a diffuse bake and `orm` is not read. A `.glb` input is merged
into one mesh first, so prefer the `.sculta`.

On a big room the atlas runs out of texels: a 40 × 30 m hall at 1024 px gets about 7 cm per texel, and
a 1 m crate gets about 15 texels across a face. Two options spend the texels where the player looks:

- `--view x,y,z` (repeatable) marks places the player can stand. Faces none of them can see, such as the
  outsides of the walls and roof and the bottoms of crates, still cast shadows and bounce light but get no
  atlas space and are left out of the output. On that hall, five views at eye height left out 495 faces,
  and the floor and walls got about 1.4 times the texels in each direction. Put a view anywhere the player
  goes; a face seen only from somewhere else will be missing.
- `--texel-scale part=N` gives a part (and its copies `part_1`, `part.2`...) N times the texels in each
  direction, from 0.1 to 16. Area grows as N², so 1.5 to 2 is usually enough: on that hall, with the
  views, `crates=1.5` doubled the crates' texels across and left the floor 1.3 times; `crates=2.5` took
  half the atlas.

![Atlas of the hall before and after](assets/bake-atlas-views.jpg)

## Rigging a Sculta model

Sculta writes the skinned model itself; Blender is not needed:

```sh
sculta eval --rigged --out model.glb model.sculta                  # rig written in the script
sculta eval --rigged --rig rig.json --out model.glb model.sculta   # or given as JSON
```

The `.glb` holds a `Skeleton` of the rig's bones, one skinned mesh per bound part (same part names,
materials and textures as the ordinary export), and one glTF animation per clip, sampled at 30 fps plus
every key time. MCP: `export` with `rigged: true`.

- Author each movable thing as its own part (`forearm_l`, not one welded body).
- A part bound to one bone is rigid. A part bound to a list of bones bends along them (tails, aerials,
  torsos). A part with no `bind` is written as a static mesh and listed in a note.
- Joints sit at each bone's `head` with no rest rotation, on the model's axes, so the engine moves exactly
  like the posed preview. Bone tails only steer weighting.
- For humanoids use the `SkeletonProfileHumanoid` bone names so Godot can retarget clips onto them.
- Spring bones cannot be stored in glTF. Declare them with
  `spring("tail_1", "tail_3", stiffness=1.2, drag=0.3)` (or `springs` in the JSON); they are written to
  `model.glb.springs.json`. Copy `tools/lrd/springs.gd` into the game and call `apply(instance, path)`.
- Named `pose(...)`s are for previews only; make a clip with `key(...)` for anything the game should play.
- Without `--rigged` the export is the unskinned rest pose, byte for byte the same whether or not there is a rig.

`tools/lrd/rig_model.py` (Blender headless) still reads the same JSON if a model has to go through Blender.

### Weights

```
bind("torso", ["Hips", "Spine", "Chest"], falloff=8, influences=3)
weight("torso", "Spine", (0, 0, 1.2), 0.15, strength=0.8, hardness=0.5)
```

By default each vertex shares the two nearest bones of its bind, weighted by `1 / distance^4`. `falloff`
changes the exponent and `influences` the bone count (1 to 4). `weight` is a sphere brush in model
coordinates: inside `radius` it moves weight to the bone, in full up to `hardness * radius` and fading
after. Parts must be bound first. `sculta render --pose weights -o w.png model.sculta` colours each bone's
share; the legend is printed. In JSON these are `skin` (per part) and `weights` (list of brushes).

## Posing and previewing a rig without Blender

Sculta can pose a rigged model and draw it, so gestures and door or ramp animations are checked before Godot or Blender.
Posing is a preview only: it writes PNGs and changes no export.

The rig is written in the `.sculta` script (or as JSON, below), in the same Z-up numbers as the model:

```
bone("Hips",  "",      (0, 0, 0.95), (0, 0, 1.05))     # name, parent ("" = root), head, tail. Parents come first.
bone("Spine", "Hips",  (0, 0, 1.05), (0, 0, 1.50))
bind("pelvis", "Hips")                                  # a part follows one bone rigidly
bind("torso", ["Hips", "Spine"])                        # or bends along several (nearest two bones, smooth)
pose("bow", "Spine", (35, 0, 0))                        # named pose: bone, (rx, ry, rz) degrees
key("wave", 0.5, "ElbowR", (0, 55, 0))                  # clip key: clip, time in seconds, bone, rotation
spin("run", "Prop", axis=y, rpm=600, duration=2.4)     # steady spin: two keys, 24 turns (no 180° limit)
```

Instead of guessing angles, place the end of a limb and let Sculta solve it:

```
reach("touch", "ElbowR", (-0.05, -0.35, 1.30), bend=(-1, 0, -1))       # named pose
reach_key("walk", 0.0, "ShinL", (0.12, -0.30, 0.08), bend=(0, -1, 0))  # clip key
```

`reach` turns the named bone and its parent so the named bone's `tail` lands on the target, in model
coordinates. `bend` says where the elbow or knee points; a limb already bent at rest can leave it out.
Pose the bones above the limb first. `chain=5` solves that many bones at once (tails,
tentacles, spines), with `bend` setting which way the middle arches. A target out of range is an error. A clip meets the target at its
keys and interpolates angles between them, so add keys where a foot must stay planted.

A rotation turns the bone about its `head` on the model's own axes (Euler XYZ, the same as `rot()`), and a child follows
its parent. A six-number tuple `(rx, ry, rz, ox, oy, oz)` also offsets the bone. Clip keys are interpolated linearly and
held before the first and after the last key. Parts with no `bind` stay where they are.

```sh
sculta render --pose rest  --view front -o rest.png  examples/rig/humanoid.sculta
sculta render --pose cheer --view front -o cheer.png examples/rig/humanoid.sculta
sculta render --pose bow   --view right -o bow.png   examples/rig/humanoid.sculta
sculta render --pose wave --frames 4 --view front --size 1024 -o wave_sheet.png examples/rig/humanoid.sculta
```

| Option | Meaning |
| --- | --- |
| `--pose NAME\|FILE[,..]` | `rest`, a pose or clip from the rig, or a pose file `{"Bone": [rx, ry, rz]}`. Draws all parts. |
| `--time T[,..]` | Seconds to sample a clip at (default 0). |
| `--frames N` | N evenly spaced samples, first key to last key. |
| `--cols N` | Contact sheet columns (default up to 4). |
| `--frame-to rest\|union\|x0,y0,z0,x1,y1,z1` | Frame every cell on the rest pose, on all cells together (default), or on a box. A fixed frame keeps the model the same size when a projectile flies far; parts that leave it are cut at the cell edge. |
| `--rig rig.json` | Use a JSON rig instead of the script's. |
| `--view`, `--camera` | As for any render. A sheet is one view (default `front`), laid out on one shared scale so a figure does not change size between cells. `--camera` is for a single pose. |

`eval --render out.png --pose ...` does the same after evaluating the script. The legend of a sheet (`1=wave@0.000s ...`)
is printed to stdout. The MCP `eval` and `export` tools take `pose` (comma list) and `frames` with a `.png` path.
`sculta spec --topic rig` prints the reference.

The JSON rig is the format `tools/lrd/rig_model.py` reads (`bones`, `bind`, `anims`, `springs`) plus an optional
`poses` map, so one file can drive both the preview and the Blender export.

Worked example, `examples/rig/humanoid.sculta` (hips, spine, two arms with elbows):

| rest | cheer | bow (right view) |
| --- | --- | --- |
| ![rest](assets/rig/rest.png) | ![cheer](assets/rig/cheer.png) | ![bow](assets/rig/bow.png) |

The `wave` clip at 0, 0.5, 1.0 and 1.5 s as one contact sheet:

![wave](assets/rig/wave_sheet.png)

Limits: bones turn about their head with Euler keys (interpolated per angle, not as quaternions, so keep single keys under
about 180 degrees); weighting is by distance to bones of a part's `bind` list, adjusted by `weight` brushes; rig statements are not
undone by `rollback`.

## Lessons from generating game parts in bulk (walkers)

`examples/lrd/build_walkers.py` writes nine `.sculta` files from Python helpers and builds them. What it taught:

- **Axes.** Sculta is Z-up, glTF and Godot are Y-up: a Sculta point `(x, y, z)` arrives in Godot as `(x, z, -y)`.
  Game "down" is Sculta `-z`; the game Z axis is Sculta `-y`. Write a `gp(x, y, z)` helper and author in game coordinates.
- **Rotation pivots.** `box(...) | rot(a,b,c) | move(...)` rotates about the part's own centre, then places it.
  `box(..., at=(...)) | rot(...)` rotates about the origin, which throws the part away from where `at` put it.
  For anything tilted, build at the origin, `rot`, then `move`.
- **Which `rot` is which.** `rot(0,t,0)` tilts in the game XY plane; `rot(t,0,0)` tilts in the game YZ plane;
  `rot(0,0,t)` spins about the vertical, which is almost never what a lean wanted.
- **Check for floating parts.** Render a front and a side view of every generated part and look for pieces that touch
  nothing. Most mistakes were a pole not reaching its sign or a barrel on the wrong rotation axis.
- Prefer built-in `cyl(axis=)`, `cone`, `array` and `mirror` over hand-placed rotated boxes where they fit.
- **Floating pieces.** `eval` now warns when one part has groups of shells with real gaps between them
  (`part 'x' has N groups of shells with gaps...`). It uses bounding boxes, so it never flags pieces that merely sit
  close. Scattered-prop parts (spikes, banners) trigger it on purpose; for a single object it means a piece misses its mount.
- **Game units.** Games read glTF as metres. `sculta-gamedev compile --height 1.8` fits a model's Z height, or
  `--scale 0.1` multiplies it; sockets scale with the model. The MCP `compile` tool takes `scale` and `height` too.
