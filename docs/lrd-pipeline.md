# Lost Rabbit Digital pipeline

First-pass models are made in Sculta, then exported for Godot 4.7. This is Lost Rabbit Digital's fork of Sculta (GPL-3.0-or-later): `origin` is `Lost-Rabbit-Digital/sculta` and `upstream` is `wrong-nebula/sculta`.

| Step | Tool |
| --- | --- |
| Model, UVs, LODs, colliders, sockets | `sculta`, `sculta-gamedev compile` |
| Pre-broken chunks for destructible props (lrd_destruction) | `fracture("part", n=8)`, then `LRDFractureBake.from_scene()` |
| Worn and dirty props with TextureCraft | [`tools/lrd/texture_prop.py`](#worn-props-with-texturecraft) |
| Tiling PBR materials | `sculta-texture cook` ([textures.md](textures.md)) or `tools/lrd/material_maps.py` (MaterialCraft), then `--texture <material>=<folder>` |
| Occlusion, curvature and other shape maps, and normal maps from a finer model | `sculta-gamedev bake-maps` ([textures.md](textures.md#maps-of-a-models-shape)) |
| Baked lighting and AO atlas per room | `sculta-gamedev bake-light` |
| Skinned models with animation clips | `sculta eval --rigged`, or `sculta-gamedev rigged` for a Godot character (also writes a `.tscn`) |
| Humanoid clips to start from (KayKit, Quaternius, or any humanoid `.glb`) | `motion("walk", "kaykit/Walking_A")`, `sculta motion list` and `show` |
| CC0 reference photos, laid beside the model to compare | `python tools/lrd/references.py find "Pongo pygmaeus"` ([reference photos](lowpoly.md#reference-photos)) |
| Animal skeletons and clips for land, air and sea | `animal_rig(...)`, `motion("walk", "land/Walk")` ([low-poly animals](lowpoly.md#animals)) |
| Poses made at runtime (GDScript walks, IK, creatures) baked to a clip for `sculta shot` | `tools/lrd/bake_clip.gd` |
| Animal skeletons and spring bones worked out in Godot at runtime | `lrd_animal_actions` (`animal_skeleton.gd`) |
| Humanoid skeleton and spring bones | `lrd_npc_actions` (`humanoid_skeleton.gd`) |

## Painted textures in `compile`

`compile` keeps the UVs and images a model came with, so a texture painted on an unwrapped model (TextureCraft, `unwrap()`) still fits. Faces without UVs get a box projection at one repeat per metre. `--box-uv <metres>` replaces all UVs with that projection.

A `--texture` folder may name its packed map `*orm.png` or `*OcclusionRoughnessMetallic.png`, and may hold the maps of [several materials](textures.md#one-folder-for-several-materials), as TextureCraft exports them.

## Worn props with TextureCraft

Sculta paints [layers and masks](textures.md#layers-paint-wear-and-dirt) itself, and that is the first choice: nothing to install, the same file every time, and the parts keep their names. Use `tools/lrd/texture_prop.py` for what only TextureCraft has: its smart materials (`wood_oak`, `iron_rusted`, ...), material normal maps from a layer stack, and a `.tcraft` project to finish by hand.

```sh
python tools/lrd/texture_prop.py crate.sculta --recipe tools/lrd/recipes/worn_paint.json
```

This writes `crate_textured.glb` beside the script (`--out` to choose). It needs `sculta`, `sculta-gamedev` and `texturecraft-cli` on `PATH`, or `SCULTA`, `SCULTA_GAMEDEV` and `TEXTURECRAFT_CLI`; it was tried with TextureCraft 0.7.4 (`b7ce09a`). It runs TextureCraft with `--no-prefs`, bakes at the texture size and exports with the `Godot 4 (ORM)` preset.

- Every part needs UVs: end it with `| unwrap()`. The model may also be an unwrapped `.glb`.
- A bake that fails or takes longer than `--bake-timeout` seconds (120) is run again with `--gpu-raytracing false`. Other steps, that one included, stop after `--timeout` seconds (600).
- `--open` keeps the project as `crate_textured.tcraft`.
- Arguments after `--` go to `sculta-gamedev compile`, such as `-- --height 1.2 --collider convex_hull` (the default is no collider). `compile` joins the parts into one mesh and puts the origin at its base.
- Emission maps are not carried over: `--texture` has no slot for them.

Recipes in `tools/lrd/recipes`: `worn_paint.json`, `rusty_iron.json` and `dirty_wood.json`. They give every material of the model the same look; use `sets` to tell them apart. TextureCraft's material patterns are projected in world space, so a recipe cannot turn the wood grain face by face.

| Key | Meaning |
| --- | --- |
| `steps` | TextureCraft commands (`{"id", "params"}`), run on every texture set (one per material). `texturecraft-cli --no-prefs commands` lists them |
| `sets` | `{"material": steps}`: steps of their own for that material, instead of `steps` |
| `size` | Texture and bake size: 128 to 4096, default 1024 |
| `bake` | Extra `bake.settings` parameters. The shipped recipes use `useLowAsHigh` and mesh curvature, so edge wear has edges to find |

## Script to Godot, end to end

1. Write `part.sculta` with `units("m")` (glTF is read in metres), with one part per movable thing.
2. Compile a prop. `--height` fits the model's Z extent (`--scale` multiplies instead). Sockets, colliders and the `--tscn` and `--manifest` sidecars all scale with the model:

```sh
sculta-gamedev compile part.sculta --out part.glb --engine godot --name part --height 1.8 \
    --lods 0.5,0.25 --collider convex_hull --socket Muzzle=0.5,0,0.25 --tscn part.tscn --manifest part.json
```

The `.glb` holds `part_LOD0`, `part_LOD1` and `part_LOD2` nodes, and the collider node is named `part_col_01-convcolonly`, the suffix Godot's import reads (`sculta-gamedev presets` lists it). The `.tscn` is a `StaticBody3D` with a `CollisionShape_01`, a `SOCKET_Muzzle` `Marker3D`, and a `visibility_range_begin` and `visibility_range_end` on each LOD. The manifest lists `lod_screen_sizes` and `sockets_yup`. Without `--tscn`, the compile warns that Godot draws every LOD mesh at once, because the visibility ranges are only written to the `.tscn`.
3. Check the result against the engine's budgets; it exits with code 3 on failure. `check` audits all of a file's nodes together, so a visual mesh and its collider count as one. On this build a `.glb` with a convex collider node fails `watertight_manifold` (16 non-manifold edges for this box), and a `.glb` with LOD nodes fails it too (36 triangles for this 12-triangle box), so check the visual-only compile:

```sh
sculta-gamedev compile part.sculta --out part_visual.glb --engine godot --name part --height 1.8 --collider none
sculta-gamedev check part_visual.glb --engine godot
```

4. A rigged character is written by `sculta eval --rigged --out char.glb char.sculta`, or by `sculta-gamedev rigged char.sculta --out char.glb --tscn char_body.tscn`. Both write `char.glb.springs.json` and `char.glb.hitboxes.json` beside the `.glb`. In Godot, `tools/lrd/springs.gd` and `tools/lrd/hitboxes.gd` apply them (see [Rigging a Sculta model](#rigging-a-sculta-model)).
5. Bake room lighting with `sculta-gamedev bake-light` (see below), and film cinematics from the same `.glb` files with `sculta shot` (see [shot.md](shot.md)).

## Destructible props

`fracture("part", n=8, seed=0, inner=(r,g,b), at=, grain=, stretch=)` cuts a closed part into Voronoi
chunks named `part_frag0`, `part_frag1`, ... in a `<part>_frags` group (`column_frags` below), next to the intact part. Every
chunk is watertight and together they hold the part's volume; the faces the cuts make are tagged
`inner` and use a `<material>_inner` material (`inner=` sets its colour, default the outside darkened),
so stone, wood grain or concrete shows inside when it breaks. `at=` packs small chunks near an impact
point; `stretch=6, grain=(0,0,1)` makes splinters along a beam. `pattern="radial"` breaks a pane the
way glass does: spokes from `at=` (or the middle) and rings around it, across the part's thinnest axis,
small pieces near the hit and long daggers at the frame. The same `seed` gives the same chunks. `stretch` runs from 1 to 12, `focus` is another name for `at`, `grain` defaults to `(0,0,1)`, and `inner_roughness` (0.95) sets the roughness of the cut faces.

```sh
sculta eval --strict --scene --out column.glb <<'EOF'
column = cyl(0.4, 2.4, z0=0) | mat("stone", color=(0.7,0.68,0.63))
fracture("column", n=10, seed=4, inner=(0.45,0.42,0.38))
EOF
```

```sh
sculta eval --strict --scene --out window.glb <<'EOF'
pane = box(1.0, 0.006, 1.2) | mat("glass", color=(0.75,0.86,0.9,0.25))
fracture("pane", n=36, seed=2, pattern="radial", at=(0.15,0,0.2), inner=(0.8,0.9,0.92))
EOF
```

For panes that break at runtime at any point, lrd_destruction 1.6.0's `LRDGlassPane` cuts the same
pattern itself; pre-cut glass suits a scripted break or a pane with an odd outline.

In Godot (lrd_destruction 1.5.0 or later) the chunks become the part's shards as they are:

```gdscript
var pieces := preload("res://props/column.glb").instantiate()
shatter.fracture_bake = LRDFractureBake.from_scene(pieces.get_node("column_frags"))
```

## Talking characters

`sculta voice say "..." -o line.wav` runs the studio's separate speech program and leaves a mouth track
beside the sound; a shot's `"speech"` list plays it on a character's `mouth` or `jaw` part, and
`--audio` writes the film's sound (see [Speech](shot.md#speech)). A painted mouth cannot move: model it
as a part of its own, named `mouth`.

## Filming poses made at runtime

`sculta shot` plays a `.glb`'s animation clips (`models[].clip`), but a character walked by GDScript or
posed by IK has no clip to play. `tools/lrd/bake_clip.gd` plays the scene in Godot and records one:

```sh
godot --path <game> --headless --fixed-fps 30 -s res://tools/bake_clip.gd -- \
    --scene res://crew.tscn --fps 30 --frames 480 --out /abs/crew_walk.glb --clip Walk [--warmup 30]
```

Copy the script into the game first (`res://tools/` here). It records every bone's final pose (after IK
and other `SkeletonModifier3D`s) and every `Node3D`'s local transform, the scene root included (track path `.`), one key per frame, drops tracks
that never move, and writes the scene with that clip. Then use it in the shot with
`{"glb": "crew_walk.glb", "clip": {"name": "Walk", "start": <first shot frame>, "loop": false}}` and the
same `fps`. `--warmup` frames play before recording starts, for walks that need to settle. `--clip` defaults to `Baked`. The scene's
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
point across a direction, for a joint that has to bend. `detail=[(x,y,z, radius, scale), ...]` puts edges
`scale` times the normal length inside each sphere (scale 0.1 to 10), easing back to normal over one more
radius outside, so a face or ears get small triangles and a trunk gets large ones within the same `faces`
total. Each size gets its own share of the budget: `detail=[(0,0,1, 0.3, 0.5)]` halves the edges there and
quadruples the triangle density. Very thin features need a budget high enough to resolve them.

A raw scan has noise that reads as sharp edges, so the budget is badly missed (a warning says so), and it
often has holes and stray scraps. `load("scan.obj") | retopo(faces=4000, denoise=3, fill_holes=64,
min_shell=0.01)` drops pieces under 1% of the largest one's area, closes open loops of up to 64 edges and
takes out the noise first (load with `strict` off if the scan is open). `denoise` (1 to 20 rounds) also
rounds off real edges and bevels about as fine as the noise, so leave it off for a clean model. The reported
deviation is then measured from the cleaned surface, not from the scan.

Thin shells (a cup or helmet made with `shell`) keep each side on its own surface: a vertex only snaps to
source faces facing its way, so the inside and outside walls don't trade places. A curved wall still
self-intersects if its edges sag across the gap: an edge of length `L` on a curve of radius `R` sags
`L²/(8R)`, so keep edges under about `sqrt(8·R·t)` for wall thickness `t` (a 1 cm wall on a 50 cm radius
wants edges under 6 cm). If the result self-intersects, raise `faces` or thicken the wall.

## Placing UVs by hand

```
crate = box(1,1,1) | uv_project(rect=(0,0,0.5,0.5), faces="front") | uv_project(rect=(0.5,0,1,0.5), faces="top")
post  = cyl(0.1, 2) | uv_project(rect=(0,0.5,1,1), faces="sides", project="cylinder")
planet = sphere(1, segs=96, rings=48) | uv_project(project="sphere")
```

`uv_project` puts the chosen faces in a rectangle of the texture, with `(0, 0)` at the bottom left.
`project` is `planar` (default), `box`, `cylinder` or `sphere`; `axis` (`x`, `-x`, `y`, `-y`, `z` or `-z`) picks the side looked from (or the axis
wrapped around); `rotate` turns by degrees, which must be a multiple of 90, `flip` is `"u"`, `"v"` or `"uv"`, and `fit="keep"` keeps proportions.
Faces are not moved by later calls on other faces.

`project="sphere"` is for a 2:1 equirectangular image: longitude runs across the rectangle with the front
(-Y) in the middle and the seam at the back, and latitude runs from the `axis` pole at the top of the image
to the other at the bottom. The mapping is not fitted to the chosen faces, so a cut or partial ball keeps
the same places. Directions are measured from `origin=`, else from the centre of the ball the part was made
from (else the middle of its bounding box; give `origin=` for displaced or squashed balls that were cut).
Faces across the seam stay in one piece and run past the rectangle by up to half a face, which wraps with the
default `rect` but reaches into the neighbouring cell of an atlas. A face that covers a pole without a corner
on it (the top of a box) cannot be unwrapped cleanly.

For an automatic unwrap with your own seams, `unwrap(seams=[(x,y,z, nx,ny,nz), ...])` cuts along planes,
and `unwrap(islands=["top", "sides"])` gives each selection its own chart. Add `angle=` to also cut hard
edges. A chart that cannot flatten without folding is still split. `sculta render --view uv -o uv.png model.sculta`
draws the layout, with shared texels in red.

A `seams` entry may also be a list of points, which cuts along the mesh's edges, for a seam that stops
partway: `unwrap(islands=["cap_start"], seams=[[(0,0.3,0), (0,0.3,1.25)]])` slits a capped tube up its back
from the open end. Each point snaps to the nearer end of the closest edge (it must be within 5% of the
part's diagonal of an edge), and neighbouring points are joined by the edges that stay near the straight line
between them, so give more points to steer a seam round a curve; `bezier()` output works. A seam needs two
or more edges to open inside a surface. If the chart still folds or overlaps itself, it is split and a
warning says so. Both kinds mix in one list.
On a long closed tube (a leg), take the seam most of the way to the closed end: a short slit leaves that
end crushed to a speck in the map, or cuts the chart into pieces.

A `seams` entry may also be a string: the edge selectors `bevel` takes. `"sharp:40"` cuts every fold of 40
degrees or more, `"top_rim"`, `"vertical"` and `"seam"` (the line a boolean left) pick those edges, and
`"between(tag:a,tag:b)"` cuts where two tags meet at a fold of 2 degrees or more (on a flat surface use
`islands=["tag:a"]`). A selector that matches no edge between two faces is an error, and a plane with every
face on one side is a warning.

## Baking a room's lighting

```sh
cargo build --release -p sculta-gamedev
sculta-gamedev bake-light room.sculta --out room_baked.glb --light 0,0,2.4,40,1,0.85,0.6 --png atlas.png
```

The result is one mesh with one unlit material, so Godot draws it with no lights. It traces a sun, a sky,
point lights, emissive materials, bounced light and ambient occlusion. Units follow the old Blender bake:
sun strength 3 at azimuth 35 and elevation 45 degrees, and sky `0.6,0.7,0.85,0.7` by default, `--light x,y,z,power[,r,g,b]` in model coordinates.
`--size` (1024), `--samples` (64), `--bounces` (4, from 1 to 16), `--ao` (0.5) and `--ao-distance` (1) trade quality for time.

Light bounces 4 times by default, as in Cycles. Against Cycles 5.3 on a test room lit through a window,
sun, sky and a 100 W lamp land within about 6% everywhere, indoors included. The remaining 3-4% on surfaces in
direct light is Blender's Principled BSDF sending that much to its specular layer, which a diffuse
lightmap leaves out. `--bounces 1` gives the old result, which was up to 5 times too dark in corners
lit only by bounced light; each bounce past the first adds a pass of a quarter of `--samples` rays
(4 bounces took the test room from 7 s to 12 s). Note that the old Blender script multiplied its AO
into gamma-encoded pixels with Cycles' AO distance, which darkened even sunlit floors to about a
quarter, so its atlases were darker than either bake's lighting.
Parts whose names end in `_col`, `-col`, `_colonly`, `-colonly`, `_convcolonly` or `-convcolonly` are kept as colliders and not baked (`.sculta` input only).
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
every key time, plus extra samples wherever a step would turn more than 90 degrees, since a step near 180 degrees would play backwards. MCP (native `sculta-mcp`): `export` with `rigged: true`.

For an engine or client that wants one mesh, one material and one texture, add `--game-ready`:

```sh
sculta eval --rigged --game-ready --out model.glb model.sculta
```

It joins the bound parts and bakes their colours into one atlas of up to 2048 px; details and limits are in
[the CLI reference](reference/cli.md#game-ready-characters). Give props a place to hang with
`marker("RacketGrip", at=(x,y,z), rot=(rx,ry,rz), bone="RightHand")`: Godot imports it as a `Node3D` under a
`BoneAttachment3D`, Blender as an empty parented to the bone.

- Author each movable thing as its own part (`forearm_l`, not one welded body).
- A part bound to one bone is rigid. A part bound to a list of bones bends along them (tails, aerials,
  torsos). A part with no `bind` is written as a static mesh and listed in a note.
- Joints sit at each bone's `head` with no rest rotation, on the model's axes, so the engine moves exactly
  like the posed preview. Bone tails only steer weighting.
- `bone(..., orient=true)` gives that one joint a rest turn with +Y from `head` to `tail`, so an engine can aim it
  (Godot's `LookAtModifier3D` with `forward_axis` +Y). The motion does not change. Script rigs only.
- For humanoids use the `SkeletonProfileHumanoid` bone names so Godot can retarget clips onto them, or export with
  `--bone-names godot`; the same flag names bones for Unity, Unreal, Blender and Mixamo ([details](reference/cli.md#bone-names)).
- `shape("smile", "head", ...)` adds a morph target and `key("talk", 0.4, "smile", 1)` animates it
  ([details](reference/cli.md#shapes-morph-targets)).
- `load_rig("hero.glb")` starts from a character that is rigged already
  ([details](reference/cli.md#editing-a-rigged-glb)), and `retarget("Walk", from="mocap.glb")` brings in a clip from
  another skeleton ([details](reference/cli.md#retargeting-a-clip)).
- Spring bones cannot be stored in glTF. Declare them with
  `spring("Tail1", "Tail3", stiffness=1.2, drag=0.3)`, whose arguments are bone names (or `springs` in the JSON); they are written to
  `model.glb.springs.json`. Copy `tools/lrd/springs.gd` into the game and call `apply(instance, path)`. Each bone also gets a capsule in `model.glb.hitboxes.json`, plus a body capsule; copy `tools/lrd/hitboxes.gd` and call `apply(model, path)` to get the `Area3D`s.
- `bind("body", "all", smooth=12)` binds a part to every bone defined so far, weights seeded on the nearest bone and smoothed over the surface. `bind("shirt", from="torso")` gives a clothing shell the body's bones and weights. `limit("ElbowR", min=(x,y,z), max=(x,y,z))` bounds what `reach` may turn to, in Euler degrees.
- Named `pose(...)`s are for previews only; make a clip with `key(...)` for anything the game should play.
- Without `--rigged` the export is the unskinned rest pose, byte for byte the same whether or not there is a rig.

`tools/lrd/rig_model.py` (Blender headless) still reads the same JSON if a model has to go through Blender.

### Humanoid motion

![Four clips on the mannequin](assets/rig/motion.png)

`motion("walk", "kaykit/Walking_A")` after the bones lays a ready-made clip on the rig. The 303 built-in clips are CC0: KayKit
Character Animations, Quaternius Universal Animation Library 1 and 2, and our own `fight/` moves. The first three go by the names used in GodotLibrary's
`Godot Humanoid Retarget` pack, so `ual1/Walk` here and there are the same motion. `sculta spec --topic motion` has the options.

- **How it fits.** Each limb is turned to point where the source's did, so arms-down, A-pose and T-pose rigs, and rigs with more or
  fewer spine bones, all work. Hip travel scales with leg length, and the hips are raised or lowered so the lower foot keeps
  the source's height when thigh and shin proportions differ. Hands and feet are not pinned: use `reach_key` for a hand that
  must stay on a rail.
- **Other sources.** `motion("run", "D:/clips/hero.glb", from="Run")` reads any skinned humanoid `.glb` with Godot, Mixamo, Unreal, KayKit or Blender bone
  names, resting in a standing T- or A-pose. Convert `.fbx` files first. Our own procedural moves come this way too:
  `lrd_npc_actions/tools/bake_animations.gd` writes `humanoid_moves.glb`.
- **Keep licensed clips out of this repo.** It is public and the library ships in the binary: CC0 only. Mixamo files stay on disk.
- **Fighting.** `fight/` has guards, steps, cuts, thrusts, parries and combinations for longsword, greatsword, spear, and sword with or
  without a shield, and `Duel_` pairs whose blades meet when two figures stand 1.8 m apart. `tools/lrd/fight_moves.py` makes them from where the hilt
  is and which way the blade points; `--check` measures grips, joints and contacts. To film a fight, see [Fights](shot.md#fights).
- **Facing.** Rigs may face either way (or sideways): the clip is turned to where the left arm says the front is.
- **Travel.** Most clips are in place. Dodges, some deaths and rolls move the hips; `in_place=true` takes out the drift.

### Animal motion

`animal_rig(...)` makes a skeleton from the joints of the animal's left side, and `motion("walk", "land/Walk")` lays one of the
31 `land/`, `air/` and `sea/` clips on it. They are computed on the rig, not retargeted, and are in the WASM build too.
See [Animals](lowpoly.md#animals).

### Weights

```
bind("torso", ["Hips", "Spine", "Chest"], falloff=8, influences=3)
weight("torso", "Spine", (0, 0, 1.2), 0.15, strength=0.8, hardness=0.5)
```

By default each vertex shares the two nearest bones of its bind, weighted by `1 / distance^4`. `falloff`
changes the exponent and `influences` the bone count (1 to 4). `weight` is a sphere brush in model
coordinates: inside `radius` it moves weight to the bone, in full up to `hardness * radius` and fading
after. Parts must be bound first. `sculta render --pose weights -o w.png model.sculta` colours each bone's
share; the legend is printed, with a check that names what still needs paint. `--pose weights:Spine` is a heat map of one bone.
`mode="erase"`, `mode="smooth"`, `mirror=true` and lists of centres are in [Painting weights](lowpoly.md#painting-weights). In JSON these are `skin` (per part) and `weights` (list of brushes).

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

`axis=(x, y, z)` in place of `y` spins about any direction through the bone's head. It takes a key every degree, so use it for slanted shafts, not for a plain x, y or z axis: `spin("run", "Prop", axis=(1, 0, 1), rpm=600, duration=2.4)`.

Instead of guessing angles, place the end of a limb and let Sculta solve it:

```
reach("touch", "ElbowR", (-0.05, -0.35, 1.30), bend=(-1, 0, -1))       # named pose
reach_key("walk", 0.0, "ShinL", (0.12, -0.30, 0.08), bend=(0, -1, 0))  # clip key
reach_path("walk", 0.0, 0.6, "ShinL", (0.12, -0.30, 0.08), (0.12, 0.30, 0.08), bend=(0, -1, 0), fps=30)
```

`reach` turns the named bone and its parent so the named bone's `tail` lands on the target, in model
coordinates. `bend` says where the elbow or knee points; a limb already bent at rest can leave it out.
Pose the bones above the limb first. `chain=5` solves that many bones at once (tails,
tentacles, spines), with `bend` setting which way the middle arches. A target out of range is an error. A clip meets the target at its
keys and interpolates angles between them, so a `reach_key` foot arcs between its keys. For a planted foot that must
walk a straight line, use `reach_path("walk", t0, t1, "ShinL", from, to, bend=, fps=30, lift=0)`: it solves the limb on every
frame from `t0` to `t1` against the parents as they are keyed at that frame (a moving hip is allowed for) and writes the keys,
replacing the limb's keys in that span. `lift=0.1` arches the path up in the height, for the swing. It refuses a span with
`t1` not after `t0`, more than 1000 keys (lower `fps`), and any frame out of reach, and then writes nothing. Each Euler angle
is kept near the key before, so the exported joints do not spin the long way round between frames.

Measured with `crates/sculta-lang/tests/reach_path.rs` on a 0.95 m leg with moving hips, over 0.6 s and 0.6 m of travel,
sampled every 1/300 s from the exported `.glb`: `reach_key` at 0 s and 0.6 s gives 5.7 mm of height error and 2.1 mm of slip;
`reach_path` at 30 fps gives 0.2 mm and 0.1 mm. With `lift=0.1` the arch stays within 4 mm of its curve. Slip is how far the
foot is from where a steady walk along the line would have it; height error is how far off the arched height it is.

`aim=` and `up=` also turn the bone after the solved one (a hand, a foot), so a grip gets a position
and an orientation. Both are world directions: `aim` is where the bone points head to tail (the
fingers), `up` where its upper side faces (on a T-posed or forward-held arm, the back of the hand). At rest that side is +Z made square to
the bone, or -Y (the front) for a bone within 10 degrees of vertical. `up` need not be square to `aim`
but cannot be parallel to it. `aim` alone turns the hand the shortest way from where the arm carries it;
`up` alone only rolls it. The solved bone needs exactly one child bone, and a `limit` on that child wins.

```
bone("HandR", "ElbowR", (-0.26, 0, 0.82), (-0.26, 0, 0.73))   # hangs down: its "up" side is the front
reach("grab", "ElbowR", (-0.2, -0.45, 1.20), bend=(-1, 0, -1), aim=(0, -1, 0), up=(-1, 0, 0))
```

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
is printed to stdout. The native MCP's `eval` and `export` tools take `pose` (comma list) and `frames` with a `.png` path; the npm `sculta-mcp` does not.
`sculta spec --topic rig` prints the reference.

The JSON rig is the format `tools/lrd/rig_model.py` reads (`bones`, `bind`, `anims`, `springs`) plus an optional
`poses` map, so one file can drive both the preview and the Blender export.

Worked example, `examples/rig/humanoid.sculta` (hips, spine, two arms with elbows):

| rest | cheer | bow (right view) |
| --- | --- | --- |
| ![rest](assets/rig/rest.png) | ![cheer](assets/rig/cheer.png) | ![bow](assets/rig/bow.png) |

The `wave` clip at 0, 0.5, 1.0 and 1.5 s as one contact sheet:

![wave](assets/rig/wave_sheet.png)

Limits: bones turn about their head with Euler keys (the preview interpolates each angle as written, and the exported clips are sampled as above, so a key may turn past 180 degrees); weighting is by distance to bones of a part's `bind` list, adjusted by `weight` brushes; rig statements are not
undone by `rollback`.

## Lessons from generating game parts in bulk (walkers)

`examples/lrd/build_walkers.py` writes eleven `.sculta` files (three Colossus parts for each of two looks, and five striders) from Python helpers and builds them. What it taught:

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
  `--scale 0.1` multiplies it; sockets scale with the model (in the `.glb`, the `--tscn` and the `--manifest`), and the `.glb`'s binary chunk is padded to 4 bytes. The MCP `compile` tool takes `scale` and `height` too.

## Photoreal films (people, hair, skin, eyes)

The worked example is the client sample `all_in_her_head_photoreal` in
`D:/GitHub/lrd_godot_consulting/marketplace/samples/` (22 s, four shots, 960x540 draft, ~65 minutes of
rendering on 12 threads). It is the place to look for a complete shot file: `sets.py` builds the rooms
with named materials, `film.py` lays photo textures and builds the `photoreal` block (people, skin, gaze,
lights, camera), `edit.py` handles title, cuts and the two cross-dissolves. The format itself is in
[shot.md](shot.md#photoreal-style); `examples/stair_portrait` is the minimal still-portrait example.

What is worth knowing before building one:

- **MakeHuman assets.** `tools/makehuman/fetch.sh FOLDER` fetches the CC0 mesh, shapes, rigs, skins,
  clothes and hair (~423 MB). Until 2026-12-30 its `mktemp -d` path broke native git/curl on Windows
  (MSYS `/tmp/...`); it now creates a relative temp folder beside the working directory and uses a
  `--no-cone` sparse checkout. On this machine the files live in `E:/devtools/makehuman`, and the sample's
  `make_clothes.py` adds `lrd_gown` (hospital cotton, pale blue print) and `lrd_coat` (white coat from
  MakeHuman's suit, trousers left dark) beside MakeHuman's own clothes. A clothes folder is a copy of a
  stock one with the texture repainted and the names inside `.mhclo`/`.mhmat` changed to match the folder.
- **Bone axes of `default.mhskel`** (`pose` in degrees; unknown names fail the load): sitting is
  `upperleg01.L/R` X -84, `lowerleg01.L/R` X +80; arms rest on the lap with `upperarm01.L` Z -55 /
  `upperarm01.R` Z +55. X on `upperarm01` lifts the arm sideways, Z swings it forward; hand bones are
  `wrist.L/R` and the finger chains `fingerN-M.L/R`. Head yaw is Z (positive turns the person to their
  left), pitch is X. `arms`/`legs` in the human record set how far limbs hang out.
- **Standing on the ground.** The loader lowers the whole person so their lowest corner is z = 0
  (clothes included). In a seated pose the feet are the lowest point, so place a group by its z until
  the seat height matches the table or chair; do not guess from standing height.
- **Acting in a still body.** `eyes.target` is a world point and may be keyed, and so may `pupil`; a body
  holds one pose and one set of `targets` for the whole shot. Facial expression targets live under
  `expression/units/<ancestry>/...` (`eye-left-closure`, `eye-left-opened-up`, `eyebrows-left-inner-up`,
  `nose-compression`, `mouth-compression`). To change expression or head turn mid-shot, render the two
  static states from the same shot file with identical camera/lights and cross-dissolve them in the edit.
- **Photo textures on sets.** `materials.NAME.tiles` takes `from: "textures/<ambientCG set>"`. Tints are
  linear and multiply the photo's albedo: several ambientCG sets are dark (Plastic006 ~ 0.03, Leather026
  ~ 0.10) so check the mean and use a tint above 1 or a lighter set. Tiles project in world space, so a
  curved scanner bore needs a tile whose scale matches its radius to avoid visible stretching.
- **Light in watts.** Raster lights tuned in the hundreds translate to tens to ~150 W for room spots at
  1-3 m, plus `emissive_strength` 7-14 on fluorescent panels and light strips. Set `post.exposure` around
  0.9-1.0 for a lit room, 0.35-0.45 for a dark enclosure whose only light is a strip and a window.
- **Draft budget.** 960x540, `samples` 8 (10 on skin close-up), `bounces` 4-6, `cache` and `denoise`
  on: 6-8 s per room frame, 10-14 s per eye close-up or scanner-bore frame on 12 threads; hair at 80 000
  strands is enough at this size. Hair strands at low samples carry a soft halo; `denoise` smears it
  rather than removing it, so spend extra samples there first. 1280x720 / 12 samples is 15-20 s per
  frame; 1920x1080 / 12 samples is 30-38 s per frame (a 22 s film is ~4 h on 12 threads).
- **Seating a person, and making the chair read.** A seated person is placed by the group's z: the
  loader grounds the feet, so the pelvis sits about 0.55 m above the group z — set z = seat top − 0.55
  (0.06 m error reads as floating). A chair glb in `models` needs an explicit `"group": "chair"` or it
  is drawn at the origin. From a camera behind the sitter a chair only reads if its back is wider and
  taller than the torso (the first one was hidden behind him); a rolling chair needs the one-piece
  padded back plus armrests and the 5-star castor base visible either side of the legs.
- **Sound: avoid pure tones.** Sine sweeps, harmonic "knocks", square-wave buzz and ghostly wails read
  as cartoon/robot. Build beds from filtered noise (ballast hum + airflow), events from short noise
  bursts with a low thump (solenoid clunk, gradient clatter, key clicks) and give each hit a random
  centre/gain; keep any sine only as a very low heartbeat or an ear-pressure tone at -35 dB.
- **What reads as "blurry".** Heavy post grain (0.020 at 1.5 px) plus a 4 MB upload encode eats the
  detail; `grain` 0.010 / `grain_size` 1.2, `chromatic` 0.8, and wide-shot apertures of 0.012-0.016
  with focus on the subject's plane sharpen it more than extra samples do. Judge sharpness on a full
  1080p frame and the encoded upload copy, not a 480p swatch.
