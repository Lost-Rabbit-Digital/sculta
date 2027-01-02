# `sculta shot`: animated shots in one process

`sculta shot` loads the models once and renders every frame of a camera track,
in parallel on all cores. It is for cinematics and turntables: where
`sculta render --camera` draws one studio preview, a shot file describes cuts,
moving cameras and keyed part transforms.

```bash
sculta shot intro.json -o frames/f_%04d.png            # every frame in the shot
sculta shot intro.json -o stills/s_%04d.png --frames 75,250,450,650
```

Output paths take `%04d` or `####` for the frame number. `--frames` takes a list (`75,250`) or a range (`1..3`).

## Contact sheet

`--sheet` writes one PNG that shows a shot at a glance, to check every camera before rendering all
its frames. The models load once, the chosen frames render once, and `-o` is not needed.

```bash
sculta shot intro.json --sheet sheet.png --draft                  # two pictures of every camera
sculta shot intro.json --sheet sheet.png --per-camera 3 --cols 9
sculta shot intro.json --sheet sheet.png --frames 1,75,250..253   # exactly these, in this order
sculta shot intro.json --sheet sheet.png -o stills/s_%04d.png     # the full-size frames too
```

| Option | Meaning |
|---|---|
| `--sheet FILE.png` | Write the sheet. Without `--frames` it picks two frames for each camera, 35 % and 85 % of the way through the time that camera is on within the shot's `frames`. A camera on for only a frame gives one picture; one never on is left out, and said so. |
| `--per-camera N` | Pictures per camera (default 2, at most 100): picture `k` of `N`, counting from 0, is `(k + 0.7) / N` of the way through. Not with `--frames`. |
| `--frames` | With `--sheet`, exactly these frames, in this order. Each must be in the shot's `frames`; at most 10000. |
| `--safe AREA` | Outline a safe area on each picture, to check that faces and signs stay clear of what a video player lays over them. `AREA` is `left,top,right,bottom` as fractions of the frame, or `shorts` for a 9:16 frame (x 48 to 888 and y 288 to 1248 of 1080x1920). On the sheet only: frames written with `-o` are untouched. |
| `--cols N` | Pictures per row. By default the sheet comes out near 16:9 and, when the frames are picked, a row holds a multiple of `--per-camera` pictures. |
| `--cell-width PX` | Widest a picture may be, 32 to 8192 (default 270); frames are never enlarged. In the PS1 look a frame is shrunk by keeping every `k`th pixel, with `k` the smallest whole number that fits and keeps all PS1 pixels one size, so a picture can be narrower than asked. Otherwise pixels are averaged. |

Above each picture is its frame number and camera number (the camera's place in `cameras`, counting
from 1). The pictures are the frames `-o` would write with the same options. With `-o`, only the
sheet's frames are written. `--sheet` does not go with `--changed`, and `--compare` needs `-o`.
A sheet may be at most 16384 pixels a side and 64 million pixels.

## Shot file

Coordinates are Sculta's right-handed Z-up. Keys are `[[frame, [x, y, z]], ...]`,
interpolate linearly and hold outside their range; any vector may be a constant instead.
Numbers that can be keyed (`scale`, `alpha`, `energy`, `exposure`) take `[[frame, value], ...]` the same way. A key list may not be empty, and its frames may not go backwards: `[]` or `[[10, ...], [5, ...]]` fails with exit code 1 (`keys need at least one ...`, `keys must be listed in increasing frame order`; `crates/sculta-cine/src/shot.rs:851-857`).

A key may say how it travels to the next one, as a third element: `[frame, value, "smooth"]`.
To ease a whole track, write `{"ease": "smooth", "keys": [...]}`; that sets every key that has no ease of its own.

| Ease | From this key to the next |
|---|---|
| `linear` | A straight line (the default). |
| `smooth` | A curve through the neighbouring keys, like Blender's automatic Bezier handles. Speed carries through a key without a kink, levels off at the first and last keys and at peaks and dips, and never goes past a key. Use it for camera and object moves. |
| `ease` | Slow out of this key and slow into the next: a stop at each end. |
| `step` | Hold this key's value until the next key. |

```json
"eye": {"ease": "smooth", "keys": [[1, [-10, -55, 10]], [90, [5, -48, 7]], [165, [12, -30, 4]]]}
```

```json
{
  "width": 1280, "height": 720, "fps": 30, "frames": [1, 720],
  "root": "models",
  "background": [0.01, 0.012, 0.02],
  "models": [{"glb": "ship.glb", "group": "ship"}, {"glb": "field.glb"}],
  "groups": {
    "ship": {"loc": [[1, [-130, 4, -2]], [720, [150, 10, 5]]], "rot": [[1, [-6, 0, 0]], [720, [0, 0, 0]]]}
  },
  "cameras": [
    {"start": 1,   "lens": 30, "eye": [[1, [-10, -55, 10]], [150, [5, -48, 7]]], "target": [40, 0, 0]},
    {"start": 150, "lens": 28, "eye": [-5, -22, -3], "target_group": "ship"},
    {"start": 360, "lens": 35, "parent": "ship", "eye": [-30, -7, 4], "target": [60, 0, 5]}
  ],
  "cull": [{"prefix": "rock", "radius": 11, "segments": [[[-10, -55, 10], [40, 0, 0]]]}]
}
```

| Field | Meaning |
|---|---|
| `models[].glb` | A `.glb` (for example from `sculta eval --scene --out`); each named node is a part, with its materials and UVs. Paths are relative to `root`, itself relative to the shot file. |
| `models[].group` | The parts follow this group's transform. |
| `models[].clip` | Play one of the `.glb`'s animations, e.g. `{"name": "Walk", "start": 10, "speed": 1, "loop": true}`. Skinned meshes follow their joints (`JOINTS_0`/`WEIGHTS_0`, up to four per vertex) and other meshes their animated nodes, posed again every frame. Morph targets (shape keys, such as `shape()` in a rigged export) move positions and normals by the clip's `weights` keys, or else by the node's or mesh's default weights, before the skin; a model whose default weights are not all zero is shaped by them without a `clip` too. That covers `sculta eval --rigged` exports and Blender or Godot characters; for poses made at runtime (GDScript, IK), `tools/lrd/bake_clip.gd` records the played scene to a clip (see [the LRD pipeline](lrd-pipeline.md#filming-poses-made-at-runtime)). `name` is case-sensitive and defaults to the first animation (an unknown name fails, listing the file's animations); `start` is the frame the clip's time 0 falls on (default the shot's first frame); `speed` is clip seconds per film second (1); with `"loop": false` the last pose holds. One part per mesh node, with the material factors (base colour, metallic, roughness, emissive, `doubleSided`, `BLEND` alpha), the base colour and emissive images inside the file, and vertex colours (`COLOR_0`); a `textures` folder still applies by material name and wins over the images inside. Clip parts are never `cull`ed or `displace`d. Motion blur follows the pose too: each sub-frame poses the clip at its own time, so swinging limbs smear along their arc. Shading is shared between sub-frames by finding each spot again on its triangle in the frame's pose. Shadow maps use the frame's own pose. |
| `models[].clip.springs` | Cloth, hair and straps that swing behind the clip: `{"colliders": [{"bone": "LeftUpperLeg", "to": "LeftLowerLeg", "radius": 0.09}], "wind": [0.5, 0, 0], "gust": 0.8, "floor": 0}`. The bones that swing are the `spring(...)` ones of the model's script, read from the `<model>.glb.springs.json` that `sculta eval --rigged` writes beside it. `colliders` are capsules from one bone to another (or balls) that they stay out of, `wind` (m/s²) pushes them, `gust` 0..1 is how far it comes and goes, and `floor` is a height none goes below. Works for each of `clips` too; every clip is solved on its own, once at load over its whole length, at 60 steps a second, so any frame still renders on its own. |
| `models[].clips` | Several clips one after the other instead of one `clip`: a list of the same objects, each playing from its own `start` until the next begins. `blend` is how many frames a clip takes to fade in over the one before it (0 = a cut). For characters who fight each other, let [`fight`](#fights) write these. |
| vertex colours | A mesh's `COLOR_0` (for example from `vcolor()`) multiplies the base colour, textured or not, as glTF defines it. A procedural material's `colors` replace the result. Alpha in `COLOR_0` is ignored. |
| `groups.NAME` | `loc`, `rot` (XYZ Euler degrees, Blender's default order) and an optional `parent` group. |
| `groups.NAME.scale` | Uniform scale about the group's origin (its pivot), constant or keyed; `0` draws nothing. Grows a model in place: `{"scale": [[1, 0], [60, 1]]}`. Children inherit it. |
| `groups.NAME.visible` | `true`/`false`, or steps `[[frame, bool], ...]`, each holding until the next. A hidden group draws nothing and casts no shadow. Children inherit it. |
| `groups.NAME.alpha` | Opacity multiplied into every material of the group, constant or keyed, for cross-fades. Below 1 the group draws in the blended pass; below 0.5 it stops casting shadows. Children multiply it in. |
| `cameras[]` | A cut holds from `start` until the next cut, and frames before the first cut use the first cut (`Shot::camera_at`, `shot.rs:1157-1168`). Each cut needs one of `lens` or `fov_y`, and one of `target` or `target_group` (`Shot::validate`). `lens` is mm on a 36 mm sensor fitted to the longer image side (Blender's Auto fit); `fov_y` (degrees) is the alternative. `target` or `target_group`; `parent` puts `eye` and `target` in a group's space; `up` defaults to `+Z`; `clip` to `[0.1, 2000]`. `shake` adds smooth noise on top of the keyed camera: `{"angle": 0.5, "offset": 0.02, "speed": 2, "seed": 0}`, where `angle` is the typical turn in degrees (roll gets half), `offset` the typical eye movement in metres (both constant or keyed, so a hit can be keyed in and out), and `speed` the wobbles per second. Motion blur sees the shake, because it is smooth within the shutter. `kicks` jolts the camera at blows: `[[frame, degrees], ...]`, each a knock that rings out within 0.8 s. |
| `cull[]` | Drops parts whose name starts with `prefix` and whose bounds centre is within `radius` of a segment, to keep lines of sight clear. |
| `background` | Shorthand for `world.color`: the display sRGB colour behind everything when `world` gives none. A `world` with a `color`, `image` or `daylight` is used instead, with a warning if they differ. To darken a sky without changing the light, set `world.color` to the sky and `world.ambient` (linear) to the light you want. |

### Edit: cuts and slow motion

```json
"edit": [
  {"from": 310, "to": 360},
  {"from": 420, "to": 470, "speed": [[430, 1], [434, 0.25], [440, 0.25], [446, 1]]}
]
```

`edit` lists the stretches of the scene that the finished film shows, in order. `from` (shown) and `to` (not shown) are
scene frames and may have fractions; `speed` (1) is how many scene frames pass per frame of film, and may be keyed over scene
frames for a ramp. All other keys stay in scene frames. The frames written, and those `--frames` and the sheets ask for,
are then counted from 1 in the finished film. The shutter opens for the same share of a frame of film, so slow motion is
sharper, as in a high-speed camera. Bake clips at more than the film's frame rate (48 a second is plenty) if they are
slowed down: between keys a bone moves in a straight line. It does not go with `--audio` or the photoreal style.

To cut sound to the same list, start at `from`, and for each frame of film add `max(speed(at + speed(at) / 2), 0.02)`,
while `at < to - 0.001`.

## Fights

`fight` films several characters who fight each other. You list who strikes whom and when; Sculta works out where
everybody stands, walks them there in step with the ground, turns them to face each other, starts both halves of a matched
pair on the same frame and fades from clip to clip. [`examples/fight`](../examples/fight/fight.json) is a whole shot with three.

```json
"models": [{"glb": "knight.glb", "group": "red"}, {"glb": "knight.glb", "group": "blue"}],
"fight": {
  "fighters": {
    "red":  {"at": [0, 2],  "idle": "idle", "walk": ["forward", "back", "left", "right"]},
    "blue": {"at": [0, -1], "idle": "idle", "walk": ["forward", "back", "left", "right"]}
  },
  "beats": [
    {"start": 60,  "who": "red",  "on": "blue", "clip": "exchange_a", "answer": "exchange_b"},
    {"start": 200, "who": "blue", "on": "red",  "clip": "cut", "answer": "stagger", "after": 15},
    {"start": 260, "who": "red",  "on": "blue", "clip": "finish_a", "answer": "finish_b", "down": ["blue"]}
  ]
}
```

A fighter's name is the `group` of their model, whose `.glb` holds the clips named here. The fight writes that model's clips
and that group's `loc` and `rot`, so leave those out; `scale`, `visible`, `alpha` and `parent` still work, and
cameras can use `target_group`. Two models may share a file. Characters may be made facing either way.

| Field | Meaning |
|---|---|
| `fighters.NAME.at` | Where they stand at first, `[x, y]` in metres. |
| `.idle` | The clip that loops while they have nothing to do. |
| `.walk` | Clips that walk on the spot. The one whose steps go the way they have to travel is played, at the speed that keeps the lower foot still. Measured on bones named `LeftFoot` and `RightFoot`; without them, or without `walk`, they glide. |
| `.pace` | Metres per second between beats. Default: 1.3 times the walk clip's own. They hurry if a beat leaves less time. |
| `.face` | Whom they look at first, or degrees (0 looks along -Y, 90 along +X). Default: the first they meet. |
| `beats[].start` | The frame `clip` starts on. They walk up **before** it, as late as they can. |
| `.who`, `.clip` | Who does what. |
| `.on` | Whom it is done to. `who` stands `distance` from them, facing them. Several fighters may take on one. |
| `.answer`, `.after` | What `on` plays, turned to face `who`, and how many frames after `start`: 0 for a matched pair, the moment of the blow for a hit. Without an `answer`, `on` carries on with their own business. |
| `.distance` | Metres between the two. Default: 1.8 for figures 1.8 m tall, more or less with their height: what the `fight/Duel_` pairs are made for. |
| `.from` | The side of `on` they come from, degrees as in `face`. Default: the side they are on. Use it to spread out several who go for one. |
| `.to` | Instead of a `clip`: walk to `[x, y]`, leaving at `start`; with `on`, looking at them. |
| `.speed` | Clip seconds per second, for both. |
| `.down` | Names of those who stay as their clip leaves them and are out of the fight. |
| `.interrupt` | `true` cuts short what the two are doing. Without it, a beat for somebody busy fails and says until which frame. |
| `blend` | Frames each clip takes to fade in (5). |

The command says so when two fighters come within 0.6 m of each other. Check a fight with `--sheet` before rendering it.

The built-in `fight/` clips (`sculta motion list fight`) are made for this, for longsword, greatsword, spear, and sword with or without
a shield. In `Duel_High`, `Duel_Right` and `Duel_Left` the blades meet 0.5 s in; in `Duel_Exchange` at 0.5, 1.12, 1.84, 2.52 and
3.26 s; `Duel_Finish` is a parry at 0.5 s and a thrust at 1.28 s that brings `_B` to their knees. The single cuts land at about 0.5 s, the
one-handed `Sword_Light` ones at 0.24 s. Put sounds and sparks there. Weapons are yours to add: grip in the middle of the fist, and with the arm hanging
the blade points straight ahead ([`fighter.sculta`](../examples/fight/fighter.sculta)).

## Lights and world (step 2)

```json
"world": {"color": [0, 0, 0],
          "nebula": [{"scale": 1.4, "octaves": 8, "color": [0.02, 0.11, 0.14], "ramp": [0.42, 0.75]}],
          "stars": {"count": 60000, "brightness": 3.0, "seed": 7}},
"lights": [{"type": "sun", "rot": [50, 10, 140], "color": [1.0, 0.82, 0.62], "energy": 9}],
"shadows": {"size": 2048, "distance": 120}
```

| Field | Meaning |
|---|---|
| `world.color` / `world.image` | sRGB colour, or an equirectangular PNG (Z up), times `strength`. Baked once into a cube map. A keyed `color` tints the baked sky each frame by its ratio to the first frame's colour (and the default ambient with it), so a sky can run from dawn to dusk. |
| `world.sky_light` | 0..1: light and reflections come from where the sky is bright instead of evenly from all round (0, the default). Metal then mirrors the sky, and a face turned to the sunset is warmer than one turned away. `ambient` still sets the average level. |
| `world.image` as `.hdr` | A Radiance HDR panorama (an HDRI) keeps its full brightness, sun included. |
| `world.turn` | Degrees the image is turned about Z, to put its sun where the shot wants it (0). |
| `world.daylight` | A clear sky worked out from the sun's place, with that sun as a light: `elevation` and `azimuth` in degrees (from +X towards +Y), `strength` (5, the sun's irradiance above the air), `dust` (1 is a clear day, 5 a hazy one), `ground` (linear colour below the horizon) and `"sun": false` for the sky alone. Low suns turn red by themselves. Works in every style; not together with `image`. |
| `world.nebula[]` | Fractal-noise clouds added over it: linear `color` faded in across `ramp`. |
| `world.stars` | `count` point stars, splatted sub-pixel each frame so they do not flicker. |
| `world.ambient` | Linear ambient light, constant or keyed; defaults to the world's average colour. |
| `lights[]` | `sun` (`rot` as Blender XYZ Euler degrees shining down local -Z, or `dir`; `energy` is irradiance like Blender's Strength) or `point` (`pos`, optional `group`; `energy` in W). Suns cast PCF shadow-mapped shadows unless `"shadow": false`. `rot`, `dir`, `color` and `energy` may all be keyed (a moving sun, a reddening dusk). A sun needs exactly one of `rot` or `dir`, a point light needs `pos`, a spot needs `pos` and one of `rot` or `dir`, `blend` applies to spots only and `angle` to spots and, in the [photoreal style](#photoreal-style), suns (`Shot::validate`). |
| `lights[]` spot | `"type": "spot"`: a point light (`pos`, `energy` in W, optional `group`) that shines only within a cone aimed by `rot` (down local -Z, like a sun) or `dir`. `angle` is the full cone in degrees (Blender's Spot Size, default 45) and `blend` the share of it over which the rim softens (Blender's Blend, default 0.15); both may be keyed. With a `group` the aim turns with it, so a torch can be carried. Spots cast shadows from a perspective map over their cone (`"shadow": false` turns it off). With `fog.glow`, a spot shows as a beam: the same scattering as a point light's halo, but only inside the cone and shadowed by its map, so a pillar in the beam leaves a dark shaft. |
| `lights[].range` | Point and spot lights: metres beyond which the light fades smoothly to nothing (`(1 - (d/range)^4)^2`, as game engines do), constant or keyed. None by default (Blender's behaviour). |
| `lights[].shadow` | Suns and spots cast shadows unless `false`. Point lights cast them only with `true`, from a cube of six perspective maps (about 15 % more frame time per lamp on the Marauders intro). |
| `shadows` | `size`: map resolution per sun; `distance`: how far from the camera sun shadows reach; `local_size` (1024): resolution per spot and per face of a point light's cube. `--draft` caps them at 1024 and 512. |

Surfaces use Lambert diffuse plus GGX specular from each material's colour, metallic and roughness.

## Textures and procedural surfaces (step 3)

```json
"models": [{"glb": "ship.glb", "group": "ship",
            "textures": {"dir": "tex", "skip": ["thruster", "navlight", "glass"]}}],
"materials": {"rock": {"procedural": {"scale": 3, "detail_scale": 14, "bump": 0.8, "displace": 0.35,
                                      "colors": [[0.05, 0.045, 0.04], [0.28, 0.23, 0.19]]}}}
```

| Field | Meaning |
|---|---|
| embedded images | Base colour and emissive images inside the `.glb` (PNG or JPEG, as Godot and Blender export them) are used as glTF defines: the base colour image times the material's colour, the emissive image times its emissive colour. Maps from `models[].textures` replace an embedded base colour where they exist; a shot `emissive` replaces the emissive image. The [photoreal style](#photoreal-style) also uses the normal and metallic-roughness images; the other styles leave them out. |
| `models[].textures` | PBR maps for the model's materials: `dir/pattern` with `{mat}` and `{channel}` (default `mesh_{mat}_{channel}.png`, TextureCraft's export names). `baseColor` (sRGB), `roughness`, `metallic` and `normal` (tangent space, +Y up) are read; `ambientOcclusion` too with `"ao": true`, and `emissive` with `"emissive": true` (see below). Sampled through the faces' UVs (`unwrap()`), with mip maps picked by distance. |
| `models[].textures.emissive` | `true` reads `{channel}` = `emissive` (sRGB) as the glow of each material that has one, with or without a `baseColor` map. Off by default, so a `textures` folder that already holds such a file renders as before. The image, not the material's emissive colour, gives the colour (and replaces an image inside the `.glb`), times the material's emissive strength; `materials.NAME.emissive_strength` overrides that strength, and `materials.NAME.emissive` replaces the image. A `.glb` from `mat()` keeps a strength only if the material also has an `emissive` colour, so set it in the shot otherwise. A strength above 1 makes white texels bloom at the default `threshold`. `--changed` re-renders when the image changes. |
| `model_maps` | `true`: use the normal and metallic-roughness images inside the models in the plain style too, as the photoreal style always does. Off by default, so older shots look as they did. |
| `texture_filter` | `"linear"` (the default) smooths textures; `"nearest"` shows every texel as a hard-edged square, for pixel art, like nearest filtering without mipmaps in Godot. It applies to every texture in the shot, embedded or from a folder. Mip maps are not used, so a texture seen from far away can shimmer: raise `samples`. `--nearest` sets it without editing the shot file. |
| `materials.NAME` | Overrides `color`, `roughness`, `metallic` (and, for the [photoreal style](#photoreal-style), `transmission` and `ior`) for every material of that name. `color` may be keyed (leaves from green to autumn). |
| `materials.NAME.alpha_mode` | How the base colour image's alpha is used, embedded or from a `textures` folder; by default the `.glb` material's `alphaMode`, else `"opaque"` (alpha ignored). `"mask"` cuts holes where it is below `alpha_cutoff` (default the file's `alphaCutoff`, else 0.5), and shadows take the same shape. `"blend"` mixes by it, drawn with the translucent materials; its shadow covers where it is at least half opaque. |
| `materials.NAME.tiles[]` | Photo textures laid over the material at their real size, in every style; the model needs no UVs. `from` is a folder as downloaded from [ambientCG](https://ambientcg.com) or [Poly Haven](https://polyhaven.com/textures) (unzipped, PNG or JPEG): the colour, roughness, metalness, OpenGL normal, height (displacement), ambient occlusion and emission images are found by name, and any may be missing. `from` can also be what [`mat(texture=)`](textures.md) takes: a built-in surface (`"wood"`), a `.tcgraph` recipe or one image, with `seed`, `texture_size` (pixels) and `color` (display sRGB) as there; a folder of that name goes first. `size` is the metres one tile covers (1, or what the recipe states), `bump` how deep the normal map looks (1), `depth` the metres between the highest and lowest point of the height image (0 = flat; plaster 0.003, rough concrete 0.02 to 0.05), `angle` a turn in degrees, `saturation` how much colour the image keeps (1; 0 = grey) and `tint` a linear factor for the colour, which may be above 1. The images are projected along the part's axes, upright on walls. With several sets the colours multiply and the bumps add up, so a second one at another size hides the repeat, and a "leaking" set adds stains; roughness and metalness come from the first that has them, `depth` from the first that sets it, and occlusion multiplies. With `depth` the view shifts into the pits, and in the photoreal style ridges shade what is behind them; outlines stay straight. Occlusion dims light from the sky and from bounces, not from lamps, and gives way to `depth` in the photoreal style. An emission image multiplies the material's `emissive`, or `emissive_strength` (1) where no colour is set. The colours also multiply the material's own, so set `"color": [1, 1, 1]` to see them as photographed. |
| `materials.NAME.procedural` | Two-tone fractal-noise `colors` and a noise `bump`, over the part's bounds scaled to 0..1 (`"space": "object"`, like Blender's Generated coordinates) or per metre (`"world"`). `displace` subdivides the part twice and pushes it out by noise up to that many metres, with smooth normals. `"pattern": "bands"` swaps the noise colours for stripes along `axis` (`x`/`y`/`z`), bent by `distortion`, matching Blender's Wave texture in Bands mode (same `scale` and Distortion in object space), e.g. a gas giant: `{"pattern": "bands", "scale": 1.6, "distortion": 9, "bump": 0, "colors": [[0.3,0.16,0.08],[0.75,0.55,0.36]]}`. |
| `"pattern": "cells"` | Voronoi cells, `scale` across the part (or per metre in `world` space), for cracked mud or dry lakebeds. Each cell is its own mix of `colors`, shaded by the noise; the borders are `crack` coloured (linear, default a quarter of the first colour) over `crack_width` of a cell (0.05), and sink by `crack_depth` (0.6) in the bump. About four times the cost of `noise`; `crack_depth: 0` saves most of it. Example: `{"pattern": "cells", "space": "world", "scale": 1.2, "colors": [[0.22,0.15,0.09],[0.36,0.26,0.16]], "crack": [0.03,0.02,0.015]}`. |
| `materials.NAME.wear` | Weathering over the colour, after textures and `procedural`, e.g. rust on painted steel: `{"color": [0.28,0.09,0.03], "streaks": 0.5, "grime": [0, 0.8], "roughness": 0.9}`. `streaks` (0..1, default 0) is how much of a steep face is covered by runs hanging from the top of the part, each reaching its own way down; `streak_scale` is runs per metre across (3). `grime` is `[full, none]` world heights: covered below the first, clean above the second, with a ragged edge. With the higher one first it runs down from the top instead, as below a ledge. `roughness` is the worn roughness (default the material's), `strength` (0..1, default 1) how far `color` (linear) replaces the surface. `corners` (metres, default 0 = none) gathers dirt where something else is that near: along seams, where walls meet the floor, in grooves; it works in the photoreal style only. Worn areas lose their metal look. Costs about as much as a `noise` pattern where it applies; opaque surfaces only. |
| `materials.NAME.fuzz` | Short fibres standing on the surface, as on a soft toy, velvet or felt: `{"length": 0.005, "spacing": 0.0009}`. Outlines turn soft and catch the light, and the fibres stay in place on a part that a clip bends. `length` (metres, 0.004) is how far the longest stand off, `uneven` (0..1, 0.5) how much shorter some are and `spacing` (0.0007) the distance from one to the next; about a pixel looks best. `layers` (8, up to 32) is how many copies of the surface they are cut from: more for longer fibres. `sheen` (1) is how brightly they catch light at the edges, in the linear `color` (default: half way from the surface's to white), `soft` (0..1, 0.35) how far light creeps round into the shade, `depth` (0..1, 0.45) how dark it is between the roots. `nap` (0.35) makes tufts of `tuft` fibres (9) lean apart, for a brushed or matted look, and `vary` (0..1, 0.12) is how much the fibres differ in brightness. A frame full of plush takes about twice as long. Lengths are in the model's metres. Default style only: the photoreal style has `hair`, the PS1 look leaves it out, and so does `--cook`. |
| `decals` | Soft patches of colour projected onto the opaque surfaces, for oil stains, scorch marks and wet ground: `[{"pos": [2, -1, 0], "radius": [1.2, 0.8], "angle": 30, "color": [0.01,0.01,0.012], "alpha": 0.9, "roughness": 0.1}]`. Each projects along `dir` (default `[0, 0, -1]`, straight down) onto surfaces within `depth` metres of `pos` (0.5) that face it. `radius` is the two half-widths of an ellipse, turned by `angle` degrees about `dir`. `soft` (0.3) is the share of the radius the edge fades over, and `ragged` (0.25) how far noise pushes it in and out; `seed` picks the shape. `color` is linear, `alpha` the opacity at the centre, and `roughness` the surface's under the patch (default its own). Stains hide metal. They apply in order, after `wear`. `from` is the frame a decal appears at (always there without it), and `dent` presses it in by so many metres, so that the light catches its walls: footprints and dents. Hundreds cost little: each spot looks up only those near it. |

### Taking the look to a game

`tiles`, `procedural` and `wear` exist only in the render. `--cook` writes the shot's models again with that look baked into images, so that Godot or another engine shows it too:

```bash
sculta shot shot.json --cook game/
sculta shot shot.json --cook game/ --texture-size 1024
```

![The shot on the left, the cooked model in Godot on the right](assets/cook-godot.jpg)

Each material with such a look gets UVs of its own and a base colour, a normal and an occlusion-roughness-metallic image, `--texture-size` pixels wide (2048); the command prints how many millimetres a texel covers. Plain changes such as `color` or `roughness` go into the material without an image. The rest of the `.glb` stays as it is: nodes, pivots, normals, skins, clips, morph targets and other materials.

- The look is that of the shot's first frame, with each model where it stands then (`grime` depends on it). A model used more than once is cooked as the first one looks.
- Large surfaces need many texels. For a floor or a wall, `mat(texture=)` in the script repeats a small image instead.
- `displace` moves the vertices of the cooked model. A part with a skin or morph targets cannot have it.
- `fade`, wear in `corners`, `decals`, lights and fog are not part of a model and are left out; the command names the first two.
- To see a cooked model in a shot, leave its `materials` out and set `"model_maps": true`.

## Bloom and view transform (step 4)

```json
"post": {"view": "agx", "look": "punchy", "exposure": 0, "bloom": {"strength": 0.6, "threshold": 1.0}}
```

Shading runs in linear HDR. `bloom` adds glow around values above `threshold` from a blurred half-resolution
pyramid (`levels`, `tint`). `view` is `standard` (clip) or `agx` (Blender's default view transform, optional
`punchy` look); `exposure` is in stops, constant or keyed. `white` is a white balance: the sRGB colour of light that should come out neutral, such as `[1, 0.94, 0.86]` for a low sun. `contrast` (1) deepens the shade and brightens the light about middle grey. Emissive materials (`emissive_strength` above 1) bloom.

`flare` adds a lens flare from what is brighter than `threshold`: a horizontal, anamorphic-style streak and
ghosts mirrored through the image centre. Every key is optional:

```json
"flare": {"strength": 0.3, "threshold": 4.0, "length": 0.3, "tint": [0.55, 0.75, 1.0], "ghosts": 0.01}
```

`strength` is the share of the light over the threshold that goes into the streak; `length` is the streak's
reach either side as a share of the image width (it fades exponentially); `ghosts` is the ghosts' strength
(0 for none). It is worked out at a quarter of the width and half the height, after bloom.

Lens and film effects, all off by default and each constant or keyed:

```json
"post": {"vignette": 0.35, "chromatic": 1.5, "grain": 0.03, "grain_size": 1.3, "grain_seed": 0}
```

| Key | Effect |
|---|---|
| `vignette` | Darkens towards the corners after bloom: 0 is none, 1 is black corners. |
| `chromatic` | Lateral chromatic aberration: red moves out from the centre and blue moves in, by this many pixels at the corners. Green stays put. |
| `grain` | Film grain on the 0..1 display scale, strongest in the mid-tones and new every frame. `grain_size` is in pixels (1); `grain_seed` picks another pattern. |

`"grade": {"shadows": [0.95, 0.99, 1.04], "highlights": [1.05, 1, 0.94], "saturation": 1.02}` tints the finished picture:
`shadows` colours the dark end and `highlights` the bright end, with a smooth mix between; neither changes the brightness.
`saturation` 0 is grey.

## Anti-aliasing, motion blur and translucency (step 5)

```json
"samples": 8, "shutter": 0.35,
"materials": {"plume": {"emissive": [3.0, 1.65, 0.66],
                        "fade": {"axis": "x", "from": [1.0, 0.85], "to": [0.3, 0.0]}}}
```

| Field | Meaning |
|---|---|
| `samples` | Sub-frames per frame, each shifted by a Halton sub-pixel offset (anti-aliasing) and averaged in HDR before bloom and tone mapping. |
| `motion_blur` | `"samples"` (default) averages the sub-frames, so a thing that crosses many pixels in the shutter shows as that many copies. `"smooth"` also draws each moving surface out along its way to the next sub-frame, and small fast particles as streaks: 8 samples then blur like dozens. Shadows are not drawn out. |
| `shutter` | Spreads the samples over this many frames around each frame (Blender's motion blur Shutter). Shadow maps are built once per frame. |
| `materials.NAME.alpha` / `fade` | Translucent materials (`alpha < 1`, or a `fade` ramp of alpha along one axis of each part's bounds, 0..1) draw after the opaque scene, sorted back to front and blended over it, both faces. `emissive` (linear) and `emissive_strength` override the glow; `emissive_strength` alone scales the model's own, and may be keyed (`[[1, 0], [24, 3]]`) to fade or flicker a lamp. |

## Contact shadows, fog and depth of field (step 6)

```json
"ao": {"radius": 0.7, "strength": 1.0, "samples": 10},
"fog": {"color": [0.36, 0.43, 0.56], "density": 0.002, "falloff": 32, "start": 8, "glow": 0.0025},
"cameras": [{"start": 1, "lens": 40, "eye": [0, -4, 2], "target": [0, 0, 2], "focus": [[1, 3.0], [60, 2.0]], "aperture": 0.035}]
```

| Field | Meaning |
|---|---|
| `ao` | Screen-space ambient occlusion from the depth buffer: surfaces within `radius` metres of each other shade each other. `strength` scales it, `samples` is per pixel and sub-frame (default 8), and `direct` (0.3) is the share that also darkens direct light. Ambient light gets all of it. The photoreal style finds nearby surfaces with rays instead, on what the camera sees, and lays the result over the light it traced: real contact shading is there without `ao`, so set it only to make corners darker than that. |
| `fog.color` / `density` | Display sRGB colour and extinction per metre, both keyable. |
| `fog.falloff` / `base` | Height fog: `density` holds at z = `base` and falls by e every `falloff` metres up. `falloff` 0 (default) is the same at every height. |
| `fog.sun` / `forwards` | `sun` (0, keyable) is the share of a sun's light that the fog scatters to the camera, with the sun's shadows cut out of it: shafts between trees, and a glow towards a low sun. It needs a sun with a shadow; shadows count over the first 40 m. `forwards` (0.6) is how much of it keeps its direction: near 1 it shows only when looking towards the sun. |
| `fog.start` | Metres of clear air in front of the camera. |
| `particles` | Seeded emitters of soft puffs for smoke, exhaust and dust, e.g. a chimney: `[{"pos": [0,0,2.6], "frames": [0,200], "rate": 5, "life": 150, "velocity": [0,0,0.8], "spread": 0.15, "radius": 0.1, "wind": [2,0.4,0], "drag": 0.6, "lift": 0.3, "turbulence": 0.6, "size": [0.2,1.3], "alpha": [0.45,0], "color": [[0.35,0.33,0.31],[0.6,0.6,0.6]]}]`. Puffs are born `rate` per frame over `frames` (first, last) and live `life` frames. They leave `pos` (up to `radius` off on each axis; `[x, y, z]` gives each its own, for snowfall over a field) at `velocity` m/s plus up to `spread` either way, are pulled towards `wind` by `drag` (per second, default 1; with 0 the wind does nothing), rise by `lift` m/s² and swirl by `turbulence` m/s, growing with age. Puffs born together swirl together, so a plume bends as one. `size` (radius, metres), `alpha` (default `[0.5, 0]`) and `color` (linear) go from birth to death. With `sheet` the puffs are pictures instead of soft discs: `{"image": "fx/smoke.png", "grid": [8, 8], "turn": 180}` cuts a PNG with transparency into columns and rows. Each puff runs through them once in its life; `play` shows that many pictures per frame of film from a random start instead, and 0 holds one random picture. `turn` rolls each puff by up to so many degrees either way and `mirror` (true) flips half of them. The sheet's brightness is evened out to 1 on average, so `color` still sets the colour and the picture only adds light and dark. With `group` the emitter rides that group, and `pos` and `velocity` are in its space: each puff starts where the group was at its birth, for exhaust trails. Each puff is a soft disc facing the camera, lit once at its centre by the ambient light and the lights with their shadows, plus `glow` times its colour (fire, sparks). Puffs thin out where they pass into a surface, and fog covers them. Simulated in closed form, so any frame renders on its own. At most 100000 alive at once (`rate` × `life`). |
| `fog.sky_distance` | How far away the background counts as being (1000). Upward rays leave height fog and stay clear; the horizon fills in. |
| `fog.glow` | Scattering per metre around point lights, keyable: halos round lamps in thick air, not shadowed; surfaces in front still cut it off. Spot lights scatter only inside their cone, as shadowed beams (16 jittered steps per ray). |
| `cameras[].focus` / `aperture` | Distance in focus and the lens opening's diameter, in metres, both keyable. Blur is capped at 2.5 % of the image height. |
| `cameras[].lens` / `fov_y` keyed | Either takes keys for a zoom within a cut: `"lens": [[1, 24], [90, 85]]`. A dolly zoom keys `lens` against the distance `eye` travels. |
| `cameras[].roll` | Degrees the camera turns about its view direction, constant or keyed, for a Dutch angle or a bank: positive tips its top left, so the picture turns clockwise. Applied after `up`. |

`ao` and focus are screen-space: translucent materials cast no occlusion and are blurred with what is behind them.

## Lines, contours and labels

For technical pictures: edges, frames and waterlines of a set width, depth lines on a seabed, and text.

```json
"lines": [
  {"edges": "hull", "width": 3, "color": [0.05, 0.1, 0.2], "hidden": 0.15},
  {"section": {"of": "hull", "axis": "x", "every": 0.75}, "width": 1.5, "draw": [[0, 0], [30, 1]]},
  {"section": {"of": "hull", "axis": "z", "at": [-0.5], "space": "world"}, "width": 4, "color": [0.9, 0.2, 0.1]},
  {"points": [[-6, -2.4, 0], [6, -2.4, 0]], "group": "ship", "dash": [14, 8]}],
"labels": [
  {"text": "Waterline", "at": [5.5, 0, -0.5], "group": "ship", "offset": [70, 60], "leader": 2},
  {"text": "Length  12.0 m\nBeam     3.2 m", "screen": [0.03, 0.05], "background": [1, 1, 1]}],
"materials": {"seabed": {"contours": {"every": 0.5, "width": 1.2, "color": [0.95, 0.97, 1]}}}
```

Lines and labels are drawn over the finished picture: glow, tone mapping, blur and grain leave them as they are, and `color` is exactly the display sRGB given. Widths are in pixels of the frame, so a shot rendered at twice the size needs twice the width. In motion blur they stand where the frame's own time has them. `sculta shot --cook` leaves them out.

| Field | Meaning |
|---|---|
| `lines[].edges` | Draw the edges of every part whose name starts with this (`""` for all): where faces meet at more than `angle` degrees (30), open borders and, unless `"outline": false`, where a rounded surface turns away from the camera. |
| `lines[].section` | Draw where parts whose name starts with `of` cross planes across `axis`: `at` a list of places (up to 1000) or `every` so many metres. A part that would take more than 1000 planes is an error, so use a larger `every`. With `"space": "object"` (the default) the planes move with the model, like the frames of a hull; with `"world"` they stand still, like a waterline. |
| `lines[].points` | Draw a path through these points, in the space of `group` if there is one; `"closed": true` joins its ends. |
| `width`, `color`, `alpha`, `draw` | Pixels wide (2), display sRGB (black), opacity (1) and how much of each line's length is drawn (1), each constant or keyed. Edges and sections also fade with their part's group. |
| `dash` | `[drawn, left out]` in pixels. |
| `hidden` | What is left of the opacity behind an opaque surface: 0 (the default) hides it, 1 draws it in front of everything. |
| `labels[].at` / `screen` | Fix the text to a point (constant or keyed, in the space of `group`), or to a place in the picture from `[0, 0]` at the top left to `[1, 1]`. |
| `labels[].offset`, `leader` | Pixels right and down from the point to the near side of the text, and the width of a line between them (0, none). |
| `size`, `color`, `alpha`, `align`, `background`, `hidden` | Pixels per em (28); display sRGB; opacity; how lines of text line up (`left`, `center`, `right`); the colour of a box behind it; and the opacity left when a surface is in front of the point (1). The font, Hack, has even widths, so tables line up with spaces. |
| `materials.NAME.contours` | Lines on the surface `every` so many metres along `axis` (`"z"`), counted `from` a height (0). They are worked out per pixel, so they stay sharp at any size. `width` is in pixels (1.5), every `bold_every`th line (5, 0 for none) is `bold_width` wide (twice `width`), and `color` is display sRGB. `strength` (1) may be keyed to fade them. `"space": "object"` counts from the model's own origin. Light falls on them as on paint. Where they would crowd closer than about twice their width they fade out. |

## Low-poly style

`"style": "lowpoly"` or `--lowpoly` lights a shot for chunky flat-coloured models: warm sun, cool shade, contact
shadows and a little glow. `"lowpoly": {"mood": "dusk"}` picks `day` (default), `dusk` or `clay`. Whatever the file
sets itself wins. See [the low-poly style](lowpoly.md).

## PS1 style

![The same frame of a textured crate without the style (left) and with it (right)](assets/shot-ps1.png)

`"style": "ps1"` in the shot file, or `--ps1` on the command line, draws the shot the way the first PlayStation
did: vertices jump between whole pixels, textures warp, and the picture is small, in dithered 15-bit colour.
It is off by default. It also sets `samples` to 1, `shutter` to 0 and `texture_filter` to `nearest`, unless the
shot file sets them; a file that says `"samples": 8` stays anti-aliased.

Every part can be adjusted or turned off on its own:

```json
"style": "ps1",
"ps1": {"resolution": [240, 427], "upscale": 4, "snap": 1.0, "affine": 1.0, "color_bits": 5, "dither": true, "lighting": "vertex"}
```

| Key | Effect |
|---|---|
| `resolution` | Size to render at; the frames written are `resolution` times `upscale`, whatever `width` and `height` say. Left out, the frames stay `width` x `height`: the shot renders at that size divided by `upscale` (rounded up, the last row and column of blocks cropped). |
| `upscale` | Whole-number enlargement with hard pixels, up to 64. By default it brings the short side near 240 (3 for 1280x720), or 1 when `resolution` is given. |
| `snap` | Projected vertices round to a grid this many rendered (not enlarged) pixels apart; default 1, 0 is off. Corners shared between faces round the same way, so no cracks open. A vertex that sits on the edge of another face, without being one of its corners, can leave a gap, as it did on the console. |
| `affine` | How textures are mapped: 0 is perspective-correct, 1 (default) is affine as on the PS1, between is a blend. Lighting, shadows, vertex colours, procedural materials and decals stay perspective-correct. |
| `color_bits` | Bits per channel of the finished picture, after bloom, grain and tone mapping; default 5 (32 levels), 8 leaves colour alone. |
| `dither` | The PS1's 4x4 ordered pattern (default `true`), applied before enlarging. |
| `lighting` | Where the light from lamps and suns is worked out: `"pixel"` (default), `"vertex"` (at each triangle's corners and blended across it, Gouraud, as on the PS1) or `"face"` (once per triangle, at its centre: flat). |

Affine mapping warps large faces far more than small ones. That is authentic, but subdivide floors and walls,
as PS1 games did, if the swimming is too much. Pixel-sized settings (`post.chromatic`, `grain_size`) count
rendered pixels.

With `"lighting": "vertex"` or `"face"`, only the light is coarser: textures, vertex colours, emission, ambient
light, occlusion (`ao`), fog, decals, wear and procedural colours stay per pixel.

- `vertex` uses the model's corner normals, so a smooth surface shades smoothly and a hard edge stays hard.
  `face` uses each triangle's own normal; the two halves of a quad are lit separately, so a near lamp can show
  the diagonal.
- Shadows are looked up at the same points as the light. With `vertex` a shadow is blended between corners:
  one that covers no corner of a large triangle does not show at all, and one that covers a corner smears across
  the face. With `face` a triangle is shadowed as a whole, up to the soft edge of the shadow map at its centre.
  Subdivide floors and walls to get shadows on them, or use `"pixel"` to keep sharp ones.
- Normal maps and bumps do not catch the light, and highlights follow the material's own `roughness`, not a
  roughness map or wear.
- `adaptive` shading does not share colour between sub-frames here; each one is shaded.

### Models and game files for this look

The style changes how a shot is drawn. For the models themselves (`sculta spec --topic ps1` is the short version):

- `mat("crate", texture="wood", style="retro")` makes a 64-pixel, 16-colour, unfiltered [texture](textures.md).
- `sculta lineup a.glb b.glb --ps1 -o set.png` shows a set side by side in this look; `--mood` picks the light.
- `sculta-gamedev compile x.sculta --out x.glb --ps1` writes the game file: textures shrunk to at most 256 pixels, cut to
  15-bit colour and unfiltered, no normal, roughness or occlusion maps, one node per part, metres, and no tangents or
  lightmap UVs. It also shrinks images of your own and those of `--texture`. Add `--bake-ao` for shading in the vertex
  colours, or `--palette-uv` for models without textures. It cannot be combined with `--bake-maps`. `batch` and `split`
  take `--ps1` too, and `gamedev_compile` over MCP takes `"ps1": true`.
- `sculta-gamedev check x.sculta --ps1` allows 1000 triangles (`--max-tris` changes it) and names textures over 256 pixels.
- `sculta eval --rigged --game-ready --atlas-size 256` joins a character into one mesh; its atlas stays unfiltered when
  every image on the model is.

A `.glb` cannot hold the jumping vertices, the warping or the dither: the game needs a shader for those.

## Photoreal style

![A white room lit only by the sun and sky through its window](assets/shot-photoreal.jpg)

`"style": "photoreal"` in the shot file, or `--photoreal` on the command line, path traces the shot instead of
rasterising it. Light then behaves as it does in a room: it bounces from wall to wall, takes on the colour of what it
hits, comes in through windows, mirrors and bends in chrome and glass, and shows as shafts in dusty air. It is
off by default and other shots are not touched. It cannot be combined with `ps1`.

The picture above is `examples/white_room`:

```bash
sculta eval --strict --scene --out examples/white_room/room.glb examples/white_room/room.sculta
sculta shot examples/white_room/day.json -o day_%04d.png            # add --draft for a quick look
sculta shot examples/white_room/evening.json -o evening_%04d.png    # the same room by lamplight
```

```json
"style": "photoreal",
"world": {"daylight": {"elevation": 32, "azimuth": -2}},
"photoreal": {"samples": 64, "bounces": 12,
              "portals": [{"pos": [6.12, 3.5, 1.55], "size": [1.3, 2.1], "dir": [-1, 0, 0]}],
              "haze": {"density": 0.1, "anisotropy": 0.4, "box": [[0, 0, 0], [6, 5, 3]]}}
```

| Key | Effect |
|---|---|
| `samples` | Paths per pixel (64). Noise halves with four times as many. `--draft` caps it at 16. |
| `bounces` | How often light goes on after the first surface seen (8). 0 is light straight from the lamps and sky only; white rooms want 12 or more. |
| `cache` | Work bounced light out ahead, once per patch of surface and box of haze, and let paths end there from their second bounce on (`true`). About ten times faster at the same quality. What is seen directly or in a mirror, shadows and the first bounce are never taken from it. `false` follows every path to its end, to check against. |
| `denoise` | Filter the noise that is left (`true`), guided by the surfaces so textures and edges stay sharp. |
| `clamp` | Most light one path may bring by way of a bounce (10), which removes stray bright pixels and a little energy with them. 0 is no limit. |
| `poses` | Poses that moving parts are traced in over the shutter (8). Hair and skin are set up again for each one, which can be half of a frame's time: 3 or 4 will do for gentle motion. |
| `seed` | Another noise pattern (0). The same seed gives the same picture on any number of threads. |
| `haze` | Air that scatters light. `density` is the share lost per metre, constant or keyed (0.02 is a clean room, 0.1 a dusty one); `color` the share of it scattered on (0.98); `anisotropy` from 0 (evenly) towards 1 (mostly forwards, so beams shine when looking towards the light; default 0.5); `box` two opposite corners (default: the whole scene). |
| `portals[]` | A rectangle over each window: `pos` its middle, `size` [width, height], `dir` the way light comes in. They only tell the renderer where to look for the sky, which takes much of the noise out of a room; they do not change how bright it is. |

### Photo textures and an HDRI

![Concrete stairs in the sun, seen through an opening in a wall](assets/shot-concrete-stairs.jpg)

`examples/concrete_stairs` is lit by nothing but an HDRI and one warm lamp, and every large surface is a set from ambientCG or Poly Haven.
The textures are not in the repository; the script downloads them (105 MB, all CC0).

```bash
sh examples/concrete_stairs/fetch_textures.sh
sculta eval --strict --scene --out examples/concrete_stairs/stairs.glb examples/concrete_stairs/stairs.sculta
sculta shot examples/concrete_stairs/shot.json -o stairs_%04d.png   # add --draft for a quick look
```

```json
"world": {"image": "textures/kloofendal_43d_clear_puresky.hdr", "turn": 18.6},
"materials": {"wall": {"color": [1, 1, 1], "tiles": [
  {"from": "textures/Concrete006", "size": 4.2, "depth": 0.045, "tint": [0.74, 0.75, 0.77]},
  {"from": "textures/Concrete028", "size": 2.3, "tint": [7.1, 7.7, 8.4]}]}}
```

### People, hair, skin and eyes

All of it is opt-in, inside `photoreal`; shots without these keys render exactly as before.

| Key | Effect |
|---|---|
| `humans[]` | People made from [MakeHuman](http://www.makehumancommunity.org)'s files (CC0; Sculta has none of its code). `assets` is the folder that `tools/makehuman/fetch.sh FOLDER` fills (about 420 MB). `gender` 0 (woman) to 1 (man), `age` 18 to 90, `weight`, `muscle`, `height`, `proportions` (0..1), `ancestry`, `targets` (any MakeHuman shape; those in `expression/` stretch the skin), `clothes`, `skin`, `pose` (turns of bones in degrees), `arms` and `legs` (how far they stand off), `hair`, `eyes`, `brows`, `lashes`. They stand at the origin of their `group`, facing -Y, and hold one pose for the whole shot. |
| `hair[]` | Strands on every part whose name starts with `part`: `count`, `length`, `width`, `comb`, `lift`, `fall`, `volume`, `lock` and `gather` (locks), `curl` and `turn`, `frizz`, `stray`; colour by `melanin` and `redness`, or `color`. `where` limits it to ellipsoids. |
| `skin.MATERIAL` | Light wanders under this material (`scatter`, metres for red, green and blue), below skin (`roughness`) and a film of oil (`oil`, `oil_roughness`). `pores` stretch and flatten as the part is posed; `wrinkles` come up where it is squeezed. `flush` and `freckles` colour it. |
| `eyes[]` | Layered eyes on ball-shaped parts named `part`: a cornea that bends light, an iris behind it, the white with `veins`, and a line of `tears`. `forward` or a keyed `target` to look at, keyed `pupil`, `iris` and `inner` colours. |

`examples/stair_portrait` puts a woman in the concrete stairwell. Prepare `examples/concrete_stairs` as above first, then:

```bash
tools/makehuman/fetch.sh examples/stair_portrait/makehuman
sculta shot examples/stair_portrait/shot.json -o portrait_%04d.png
```

A complete draft film in this style (four shots, two people, an interior set, photo textures, keyed eyes,
title and edit) is the Lost Rabbit Digital sample `all_in_her_head_photoreal` in
`lrd_godot_consulting/marketplace/samples/`; its README lists the lighting and timing numbers that worked.

What gives light:

- **Sky**: `world.daylight`, a `.hdr` picture, or a plain colour. `world.ambient` is ignored, as real bounces take its place. `ao` still darkens contacts, on top of the traced light.
- **Lamps** in `lights[]`, in the same units as before. They have a size here, so shadows soften with distance: `angle` is a sun's disc in degrees (0.53) and `radius` a point or spot lamp's in metres (0.03). Lamps themselves are not visible. All cast shadows unless `"shadow": false`.
- **Glowing surfaces**: anything `emissive` lights what is around it.

Glass is `transmission` 1 with `ior` 1.5, from `mat()` or a material override. Model a pane or a vase as a closed
solid. Sun and lamps shine straight through glass smoother than `roughness` 0.1, so a clear pane does not darken the
room, but curved glass does not focus light into bright patterns (caustics).

Good to know:

- Colours should leave room for the light: real white paint is about 0.91 in sRGB, not 1.
- Interiors are dark next to daylight. Raise `post.exposure`, use `"view": "agx"`, and set `post.white` to the colour of the light.
- It is far slower than the rasteriser. The room above, 1280x720 with 64 paths and haze, takes about a minute on 4 cores (20 seconds with `--draft`).
- Each frame is filtered by itself, so moving shots need more `samples` than stills to stay calm.
- `stars`, `fog` and translucent sprites are laid over the finished picture; they are not lit by bounces.

## Speech

Characters talk when the shot lists their lines:

```json
"speech": [
  {"track": "lines/halt.mouth.json", "start": 12, "group": "guard"},
  {"track": "lines/moo.mouth.json", "start": 60, "group": "cow", "jaw": {"part": "jaw", "open": 18}}
]
```

| Field | Meaning |
|---|---|
| `track` | A mouth track relative to `root`: `{"version": 1, "fps": 50, "frames": [[aa, ee, oo, mbp], ...]}`, each 0 to 1 (open, wide, round, lips shut). |
| `start` | The frame the line starts on (default the shot's first). |
| `group` | Only models in this group talk. Without it, every model with the parts below does. |
| `shapes` | Which of the model's face shapes (morph targets, such as `shape()` in a rigged export or Blender's shape keys) each sound drives. A sound left out drives the shape with its own name, so a face with shapes called `aa`, `ee`, `oo` and `mbp` needs nothing here. For other names, give one or a list: `{"aa": "jawOpen", "ee": ["mouthSmileLeft", "mouthSmileRight"], "oo": "mouthPucker", "mbp": "mouthClose"}`. A name that no model in the group has is an error. |
| `mouth` | For faces without such shapes: parts whose name starts with this (default `mouth`) are stretched about their middle: `aa` tall, `ee` wide, `oo` narrow, `mbp` flat. |
| `jaw` | Parts that swing open instead: `{"part": "jaw", "open": 20, "hinge": [x, y, z]}`. `open` is in degrees for a face towards +Y (negative for -Y); `hinge` is Z up in the mesh's own space, by default the parts' top edge at the back. |
| `sound` | The line's 16-bit WAV (default: the track's name with `.wav`). Only `--audio` reads it. |

A model that has the face shapes speaks with them: lips, cheeks and chin move together, and its `mouth`
parts are not stretched as well (a `jaw` still swings if the line has one). Speech adds to the clip: a smile or
a blink the clip keys stays, and where both move the same shape the larger weight counts. `examples/rig/face.sculta`
is a head with the four shapes.

The mouth moves before the model's `clip` poses it, so a walking, nodding head can talk, and motion
blur and `--changed` see it. A model that talks is not `cull`ed or `displace`d, like a clip's.

`--audio mix.wav` writes every line at its own frame into one sound file that starts with the first
frame rendered:

```bash
sculta voice say "Halt! Who goes there?" --voice "bm_george;pitch=-2" -o lines/halt.wav
sculta shot scene.json -o f/f_%04d.png --audio f/mix.wav
ffmpeg -framerate 30 -start_number 1 -i f/f_%04d.png -i f/mix.wav -pix_fmt yuv420p scene.mp4
```

`sculta voice` hands its arguments to a separate speech program (`SCULTA_VOICE`, else `lrd-voice`
beside `sculta` or on the PATH) that writes `NAME.wav` and `NAME.mouth.json`. Sculta contains no
speech code or model; anything that writes the two files will do.

## Speed

```bash
sculta shot intro.json -o frames/f_%04d.png --changed            # only frames whose inputs moved
sculta shot intro.json -o look/f_%04d.png --frames 240 --draft   # 2 samples, 1024 shadows: look checks
sculta shot intro.json -o new/f_%04d.png --frames 130,240 --timings --compare old/f_%04d.png
```

| Option or field | Meaning |
|---|---|
| `"shading": "adaptive"` | The default. Every sub-frame still finds its own visible surface (edges and motion blur need that), but a spot's colour is reused once its first sub-frames agree, so most pixels are shaded four or five times instead of `samples` times. Spots are filed by where they sit in the frame's middle view, so moving textures slide rather than smear. Glints, shadow edges, side-on surfaces and parts that move more than a few pixels in the shutter go on being shaded every time. Within noise of `full` against a 64-sample render. |
| `"shading": "quick"` | As `adaptive`, but settles after three sub-frames and on a rougher match (5% instead of 1.2%): about a tenth less time, with differences that light grain hides. |
| `"shading": "full"` | Shade every sub-frame of every pixel: the exact, slower path. |
| `--changed` | Keeps a key per frame in `f_keys.txt` beside the frames: the camera over the shutter, the lights, the look, and every part in view or within shadow range, with its mesh, materials and textures. Frames whose key is unchanged and whose file exists are skipped, so a stopped render resumes where it stopped. |
| `--draft` | `samples` 2 (photoreal: at most 16) and `shadows.size` at most 1024, without editing the shot file. |
| `--nearest` | `"texture_filter": "nearest"` without editing the shot file. |
| `--ps1` | `"style": "ps1"` without editing the shot file (see [PS1 style](#ps1-style)). |
| `--photoreal` | `"style": "photoreal"` without editing the shot file (see [Photoreal style](#photoreal-style)). |
| `--timings` | CPU time per stage (shadows, raster, ao, shade, stars, translucent, post, png), per frame and on average, with the share of samples shaded and the shadow-map memory. |
| `--compare PATTERN` | After rendering, compare each frame with the same frame of `PATTERN`: PSNR, the worst pixel, and the share of pixels more than 4 levels off. |
| `--threads N` | With fewer frames than threads, each frame is split into bands, so a single still uses every core. The picture is the same on any number of threads. |

Shadow maps are drawn in 64-texel tiles only where something in view looks them up, so a 4096 map takes a fraction of its 64 MB. A thread that still cannot get memory hands its frame back and stops; the others finish the job.

### A faster build for this machine

On an x86-64 CPU with AVX2 and FMA (Intel Haswell, AMD Excavator or later), build for that level for about 10 % faster renders with the same pixels:

```bash
cargo build --release -p sculta-cli --config 'build.rustflags=["-C", "target-cpu=x86-64-v3"]'
```

Measured on an i5-12400F, best of three: the Marauders intro check frames went from 2.63 to 2.31 s CPU per frame (`shade` 1.96 to 1.68 s), `bench/shot` from 533 to 490 ms, and every frame was identical to the default build. The binary will not start on older x86 CPUs, so it is not the default. `lto = "fat"` gave nothing over the default thin LTO.

Profile-guided optimisation (PGO) adds more on top, again with identical pixels. `bench/shot/pgo.py` builds an instrumented `sculta`, renders `bench/shot` with it (plus any `--train SHOT.json FRAMES` you give it), and rebuilds with the profile into `target/pgo/release`. It needs `rustup component add llvm-tools` once:

```bash
python bench/shot/pgo.py --cpu x86-64-v3 --train intro.json 60,180,420
```

Measured on the same i5-12400F with `--threads 4`, each build against the plain one in the same round, median of four or five rounds; every frame was identical:

| Build | Marauders frames 130/240/330/500 | Frame 214, `"shutter": 1.0` |
|---|---|---|
| release | 2.75 s CPU per frame | 3.56 s |
| PGO, trained on `bench/shot` only | 2.58 s (−6 %) | 2.92 s (−18 %) |
| PGO, trained on other Marauders frames | about −7 % | about −15 % |
| x86-64-v3 | about −10 % | about −15 % |
| PGO + x86-64-v3 | about −13 % | about −19 % |

The bench alone trains the profile as well as the intro did, so `--train` is optional. `bench/shot` itself is too short to show a difference.

`bench/shot/run.py` renders a small self-contained scene (displaced procedural rocks, a textured crate, three suns, point lights, stars, plumes, motion blur, occlusion) with `--timings` and compares it with references made by `--reference` in `full` shading.
