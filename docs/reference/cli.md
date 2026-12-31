# CLI reference (native `sculta` and npm `sculta`)

Sculta ships two command-line executables backed by the same `sculta-lang` and `sculta-core` crates (`v0.4.6`):

- `sculta`: native Rust binary compiled from `crates/sculta-cli/src/main.rs`.
- npm `sculta` (also installed under the package name `sculta-3d`): Node.js (`>=18.0.0`) WebAssembly wrapper at `bin/sculta.mjs` (`package.json` `bin`).

## Subcommands

| Subcommand | Native `sculta` | WASM `sculta` | Description |
| --- | --- | --- | --- |
| `eval` | Yes | Yes | Evaluate a script from a file path or stdin (`-` or omitted), print observation, and optionally export mesh, PNG, or SVG. |
| `lint` | Yes | Yes | Evaluate a script and run deterministic Layer A craftsmanship lint + pairwise assembly contact graph. |
| `render` | Yes | Yes | Evaluate a script and render a software PNG preview (`--out preview.png` required; pass `--scene` for all parts). |
| `draw` | Yes | Yes | Evaluate a script and generate a 3-view orthographic SVG blueprint (`--out blueprint.svg` required; pass `--scene` for all parts). |
| `inspect` | Yes | No | Inspect invariants and features of a mesh file (`.glb`, `.obj`, `.stl`). See [inspect](#inspect). |
| `shot` | Yes | No | Render every frame of an animated shot file (`SHOT.json`) in one process. See [shot](#shot). |
| `sprite` | Yes | No | Render game sprites, team masks and ground shadows from `JOB.json` files. See [`docs/sprite.md`](../sprite.md). |
| `motion` | Yes | No | Browse the built-in humanoid and animal clips: `list`, `show` (contact sheet), `mannequin` (print a rigged figure or animal), `pack`. See [motion](#motion). |
| `spec` | Yes | Yes | Print the compiled `Sculta-Pipe` or `Sculta-DSL` specification, a progressive `--topic` spec, or the `--gbnf` grammar. |
| `mcp` | Separate binary (`sculta-mcp`) | Yes (`sculta mcp` / `sculta-mcp`) | Start the stdio JSON-RPC 2.0 MCP server. |
| `version` / `--version` / `-V` | Yes | Yes | Print the CLI version string (`sculta 0.4.6`). |
| `help` / `--help` / `-h` | Yes | Yes | Print usage summary. |

Run `sculta help <subcommand>` or `sculta <subcommand> --help` (also `-h`) for focused usage.
Use `--` before filenames that start with a dash. For example, `sculta eval -- --help` reads a file named `--help`.
Run `sculta spec` for the language reference.

## `eval` options

| Flag | Default | Native `sculta` | WASM `sculta` | Behavior |
| --- | --- | --- | --- | --- |
| `--dialect`, `-d <pipe\|compact>` | `pipe` | Yes | Yes | Select `Sculta-Pipe` (`pipe`) or `Sculta-DSL` (`compact`). |
| `--unit`, `-u <m\|cm\|mm\|um\|in\|ft>` | `m` | Yes | Yes | Set initial scene model unit before evaluating script. |
| `--strict` | Enabled | Yes | Yes | Enforce watertightness, zero non-manifold edges, finite vertices, and non-degenerate volume. |
| `--no-strict` | Disabled | Yes | Yes | Disable strict invariant rejection and exit code `3`. |
| `--critique` | Disabled | Yes | Yes | Append deterministic craftsmanship lint & assembly contact diagnostics. |
| `--json` | Disabled | Yes | Yes | Print full `Observation` JSON to stdout instead of compact text. |
| `--pivot <origin\|center\|base>` | `origin` | Yes | Yes | Default glTF node origin for every part (`.glb`/`.blend`): geometry is written relative to the pivot and the node is translated to it, so world placement is unchanged. `base` is the bottom centre engines expect. A script `pivot(...)` statement or `part \| pivot(...)` overrides it. Part pivots disable mesh deduplication. [Group origins](language-and-formats.md#group-origins-in-scene-glbs) are independent. |
| `--smooth <deg>` | `35` | Yes | Yes | Auto-smooth angle for parts that never call `smooth()` / `flat()` (`0` = flat). A script `smooth(...)` / `flat()` statement overrides it. |
| `--scene` | Disabled | Yes | Yes | Export/render/draw ALL named parts together (`.glb`/`.blend` nodes, multi-object `.obj`/`.3mf`, multi-solid `.step`, combined `.stl`, and full-scene `.png`/`.svg`). Without `--scene`, only the last-modified part exports (a stderr `NOTE:` warns when `parts > 1`). |
| `--out`, `-o <path>` | None | Yes | Yes | Export mesh (`.glb`, `.obj`, `.stl`, `.3mf`, `.step`, `.blend` via Blender bridge). Repeat the flag or separate paths with commas (`-o a.obj,a.stl`). A `.png` path writes a `--size` preview; any other extension (for example `.svg` or `.fbx`) exits `1`. |
| `--render <path.png>` | None | Yes | Yes | Render PNG preview alongside `eval`. |
| `--view <view>` | `quad` | Yes | Yes | Camera view for `--render` / `render`: `quad`, `front`, `back`, `right`, `left`, `top`, `iso`, and `uv` (UV layout; verified on native only). Any other name is an error (exit `1`). |
| `--size <px>` | `512` | Yes | Yes | Output PNG dimension in pixels (`quad` renders 4-view preview at `size`). |
| `--draw <path.svg>` | None | Yes | Yes | Emit 3-view orthographic SVG engineering drawing. |
| `--profile <general\|mechanical\|print>` | `general` | Yes | No | Lint thresholds for `--critique` and `lint` (see [Lint codes](#lint-codes)). Implies `--critique`. |
| `--raw-box` | Disabled | Yes | Yes | Report an un-beveled 6-face box as `RAW_BOX` (info). |
| `--contact-tolerance <LEN>` | per profile | Yes | No | Absolute `NEAR_GAP` window in model units. Must be a positive finite number, else exit `2`. |
| `--report-disjoint` | Disabled | Yes | No | Also list `DISJOINT` pairs in the contact graph. |
| `--no-fs` | Allowed | Yes | No | Refuse host-disk `load()` / `import()`. |
| `--allow-import-dir <DIR>`, `--fs-root <DIR>` | None | Yes | No | Folder that `load()` / `import()` may read from (`--fs-root .` loads a file from the current folder). |
| `--max-statements <N>` | `4096` | Yes | No | Script statement limit; `0` = no limit. Exceeding it exits `1`. |
| `--max-macro-calls <N>` | `2048` | Yes | No | Total macro-call limit; `0` = no limit. |
| `--max-faces <N>` | `200000` | Yes | No | Face limit for each part; `0` = no limit. Above the default, `blend` and `offset` may also use a grid of 100 million nodes instead of 16 million (about 1 GB of memory). |
| `--rig <rig.json>` | Script's own rig | Yes | No | Rig JSON that replaces the rig defined in the script. Pose options draw a PNG; see [Pose, rig and clip rendering](#pose-rig-and-clip-rendering). |
| `--pose <NAME\|FILE[,..]>`, `--time <T[,..]>`, `--frames <N>`, `--cols <N>`, `--frame-to <rest\|union\|BOX>` | see section | Yes | No | Posed PNG renders (need `--render` / `--out` with a `.png` path). Only `eval` and `render`; rejected by `lint` and `draw`. |
| `--rigged` | Disabled | Yes | No | `eval` only. Write a skinned `.glb` (implies `--scene`). See [Pose, rig and clip rendering](#pose-rig-and-clip-rendering). |
| `--external-textures` | Disabled | Yes | No | Save the images of a `.glb` as files beside it, so models that share a [texture](../textures.md) share its file. |
| `--game-ready` | Disabled | Yes | No | With `--rigged`: join all bound parts into one skinned mesh with one material and one colour atlas. See [Game-ready characters](#game-ready-characters). |
| `--atlas-size <PX>` | `2048` | Yes | No | Atlas side for `--game-ready`: a power of two from `64` to `2048`, else exit `2`. |
| `--roughness-map` | Disabled | Yes | No | With `--game-ready`: write a second texture that keeps each part's roughness and metalness. |
| `--bone-names <NAME\|FILE>` | `keep` | Yes | No | With `--rigged`: name humanoid bones for `godot`, `unity`, `unreal`, `blender` or `mixamo`, or as a JSON file says. See [Bone names](#bone-names). |
| `[file\|-]` | stdin | Yes | Yes | Script file path; reads stdin when omitted or `-`. Use `--` before a file name that starts with `-`. |

## `render`, `draw`, and `spec` options

### `render`

The default `quad` shows front, right, top and isometric views. When a projected bounding box is more than 8 times as wide as it is tall or vice versa, that panel switches to an alternate isometric view (`ISO-B`, `ISO-L`, then `ISO-F` in panel order). To inspect a thin edge directly, request a single view such as `--view front`.

- Native: `sculta render [--dialect pipe|compact] [--unit m|cm|mm|um|in|ft] [--scene] [--view quad|front|back|right|left|top|iso|uv] [--size 512] --out preview.png [file|-]`
- Native explicit camera: `sculta render --camera frame.json --out preview.png scene.sculta`. `--camera` is accepted by `render` only (on `eval` it is an unknown flag, exit `2`) and cannot be combined with `--size` or `--view` (exit `2`). A camera that fails to parse, has an unknown field, has a width or height outside `1..2048`, or has zero or two projection parameters exits `1`. `"transparent": true` writes RGBA with a transparent background. `"ground_shadow": [x, y, z]`, the direction the light travels (z below 0), draws the model flattened onto z = 0 from the same camera, so shadow and picture line up.
  One file describes one frame, e.g.
  `{"eye":[3,-4,2],"target":[0,0,0],"up":[0,0,1],"width":800,"height":600,"ortho_height":4}`.
  Vectors use Sculta scene units and axes (Z up). Supply exactly one vertical projection
  parameter: `ortho_height` in scene units or `fov_y_degrees` between 0 and 180.
  Each image dimension accepts 1 through 2048 pixels. The near plane is 0.0001 times
  the eye-to-target distance. These frames can be stored in a list for a camera path.
- WASM: `sculta render [--dialect pipe|compact] [--unit m|cm|mm|um|in|ft] [--scene] [--view quad|front|back|right|left|top|iso] [--size 512] --out preview.png [file|-]`

### `draw`

- Native: `sculta draw [--dialect pipe|compact] [--unit m|cm|mm|um|in|ft] [--scene] --out blueprint.svg [file|-]`
- A path that ends in `.dxf` gives a 1:1 DXF (AutoCAD 2000 text) in the script's unit, which the header names:
  - `--view front`, a list such as `front,top`, or `quad` (the default) for front, top, right and iso on one sheet, lined up
  - layers `OUTLINE`, `EDGES` (visible sharp edges and contours) and `DIMENSIONS` (overall size); hidden lines are left out
  - `--section 12.5` draws the cut at that height on the layer `CUT` instead, as closed loops for laser cutting; `--section x=0` and `y=0` cut the other ways
  - above 50,000 triangles, inner lines come from a depth map of 1,600 cells, so they are good to about 1/1,600 of the size; outlines and cuts are taken from the mesh itself
  - `sculta eval ... --draw part.dxf` writes one next to the 3D file
- WASM: `sculta draw [--dialect pipe|compact] [--unit m|cm|mm|um|in|ft] [--scene] --out blueprint.svg [file|-]`

### `spec`

- Both CLIs: `spec [--dialect pipe|compact] [--topic <deform|curves|uv|normals|remesh|scene|rig|motion|animal|character>] [--gbnf]` (also accepts topic as a positional argument, e.g. `sculta spec deform`). Aliases: `pose` = `rig`, `characters` and `soft` = `character`, `normals` = `uv`. An unknown topic exits `2`. Source: `crates/sculta-lang/src/lib.rs` `spec_topic`.

## Output formats

- Text (stdout, default): `OK [<ms>ms] parts=<n>`, then one line per part with `V` (vertices), `F` (faces), `WT` (watertight), `NM` (non-manifold edges), `B` (boundary edges), `g` (genus), `vol`, `bbox` and `size`, a `tags:` line, and a final `diff:` line. Example from `sculta eval box.sculta` (a 1 m cube):

  ```
  OK [0.27ms] parts=1
  - body: V=8 F=6 WT=ok NM=0 B=0 g=0 vol=1.000 bbox=[-0.50,-0.50,-0.50]..[0.50,0.50,0.50] size=[1.00,1.00,1.00]
    tags: back(1) bottom(1) front(1) left(1) right(1) top(1)
  diff: +body (vol=1.000)
  ```

- `--json` (stdout, one line): `ok`, `boolean_approximate`, `elapsed_ms`, `parts` (part name to invariants), `diff`, `warnings`, `text`. `--critique` adds a `lint` object.
- `lint` text (stdout): `OK lint: 0 findings`, or `LINT: <n> finding(s)` followed by `- [SEVERITY|CODE] part: message` lines. A `contacts:` line lists the pairs when there are any (seen with two overlapping boxes: `contacts: a<->b=INTERSECTING`). `lint --json` (stdout) has the keys `clean`, `findings` (`code`, `severity` as `warn` or `info`, `part`, `message`), `contacts` (`a`, `b`, `kind`, `min_distance`), `warnings` and `boolean_approximate`.
- Errors: text mode writes `ERR: <message>` to stderr. With `--json`, stdout gets `{"ok":false,"error":"..."}` instead, and the exit code is unchanged (`1` or `3`). Usage errors (exit `2`) are always text on stderr.
- Notes on stderr: `NOTE:` when a scene has several objects but `--scene` is absent (under `--json` the same note is also added to `warnings`), and when `--scene` includes consumed helper parts. Text-mode lint warnings are printed as `WARN:` on stderr.
- Pose renders print a `sheet:` legend line on stdout, one entry per cell (for example `sheet: 4 cells, 4 per row ...: 1=wave@0.000s ...`). `--json` suppresses it.
- `inspect` text starts with `OK [<ms>ms]`. `inspect --json` has the keys `ok`, `elapsed_ms`, `part`, `unit`, `invariants`, `features` and `text`, plus `parts` for a multi-node `.glb`.

## inspect

```
sculta inspect [--unit|-u m|cm|mm|um|in|ft] [--yup|--no-yup] [--json] <file.(glb|obj|stl)>
```

`inspect` reads an existing mesh and reports its invariants and features (planes, cylinders, symmetry, wall thickness). Example with a 1 m cube exported by `eval`:

```
sculta eval -o box.glb box.sculta
sculta inspect box.glb
```

A missing input file exits `1`. A missing file argument or an unknown unit exits `2`. `--yup` / `--no-yup` set the glTF up-axis handling on import.

## motion

```
sculta motion list walk                          # names holding every word, with lengths; --json for a list
sculta motion list hero.glb                      # the clips in a skinned humanoid .glb
sculta motion show "ual1/Walk,kaykit/Throw" --frames 8 --view right -o sheet.png
sculta motion show "kaykit/Throw" --on hero.sculta -o throw.png     # on your own rig
sculta motion mannequin > hero.sculta            # a whole rigged humanoid to edit
sculta motion list land                          # animal clips: land, air, sea; gaits with their speed
sculta motion show "land/Walk,land/Run" --on cat.sculta -o cat.png
sculta motion mannequin land > cat.sculta        # a rigged dog; air is an eagle, sea a shark
```

`show` draws one row per clip on the built-in mannequin (the figure's left is blue, its right orange), or on the dog, eagle or shark for `land/`, `air/` and `sea/` clips. Clips for different mannequins need separate calls, or `--on`. `pack` rebuilds the built-in library; use `tools/lrd/pack_motion.py`. With `--onto FILE` it adds packs to a library file, or replaces those of the same name, and leaves the others as they are.

## Pose, rig and clip rendering

Rigs are defined inside the script with `bone`, `bind`, `pose` and `key`; `sculta spec --topic rig` lists them. `examples/rig/humanoid.sculta` is a working rig.

```
sculta render --pose wave --frames 4 --view front -o wave.png examples/rig/humanoid.sculta
sculta render --pose cheer,bow --cols 2 --view front -o sheet.png examples/rig/humanoid.sculta
sculta render --pose wave --time 0,0.5 --view front -o times.png examples/rig/humanoid.sculta
sculta render --rig rig.json --pose pose.json --view front -o posed.png examples/rig/humanoid.sculta
sculta eval --rigged -o humanoid.glb examples/rig/humanoid.sculta
```

- `--pose NAME|FILE[,..]`: `rest`, a pose or clip name from the rig, or a pose JSON file `{"Bone": [rx, ry, rz]}` (degrees). A comma list makes a contact sheet, one cell per pose and time.
- `--time T[,..]`: seconds to sample a clip at (default `0`). `--frames N` (`1` to `64`) samples N evenly spaced times from the first to the last key. Both need `--pose`.
- `--cols N` (`1` to `64`): sheet columns. The default is up to 4.
- `--frame-to rest|union|x0,y0,z0,x1,y1,z1`: how the camera is framed. `union` (default) fits every cell together, `rest` fits the rest pose so the model keeps its size (parts that leave the frame are cut), and a box keeps the camera fixed. Any other value exits `2`.
- Posed renders need a PNG output (`--render` or `-o x.png`) and show all parts; otherwise they exit `2`.
- `--rig FILE` replaces the rig defined in the script. Its JSON keys (`crates/sculta-core/src/rig.rs`): `bones` (`name`, `parent`, `head`, `tail`), `bind` (part to one bone, or a list of bones for smooth skinning), `poses` (name to `{bone: [rx, ry, rz]}`), `anims` (name to `{length?, tracks: {bone: [[t, rx, ry, rz], ...]}}`), and optional `springs`, `skin`, `weights`, `limits` and `transfer`.
- `--rigged` (`eval` only, implies `--scene`): writes a skinned `.glb`. It needs `-o model.glb` (a `.png` may be added) and exits `2` otherwise. It also writes two sidecars named after the full output path: `<out>.springs.json` (the spring-bone settings; `[]` when the rig has none) and `<out>.hitboxes.json` (bone hitboxes and a body capsule). For `-o humanoid.glb` they are `humanoid.glb.springs.json` and `humanoid.glb.hitboxes.json` (`crates/sculta-core/src/rig_export.rs:55-66`). Parts with no `bind` are exported static, and a `NOTE:` lists them.

### Game-ready characters

```
sculta eval --rigged --game-ready -o humanoid.glb examples/rig/humanoid.sculta
sculta eval --rigged --game-ready --atlas-size 1024 --roughness-map -o humanoid.glb examples/rig/humanoid.sculta
```

`--game-ready` changes what `--rigged` writes (`crates/sculta-core/src/rig_join.rs`):

- All bound parts become one skinned mesh named `Character`, with at most 4 weights per vertex. Positions, normals, weights, bone names and clips are the same as in the multi-part file. Parts with no `bind` stay separate static meshes with their own materials.
- The parts are unwrapped together and their colours (material and vertex colours) are baked into one PNG inside the `.glb`. Islands do not cross a part or material border.
- Image textures are drawn into the atlas through the part's own UVs, tinted by the material colour. Existing UVs are replaced, unless the bound parts have images and their UVs together already are one layout from 0 to 1 without overlaps: then the layout stays, and with `--atlas-size` equal to the image size so do its pixels. Normal, roughness and occlusion maps are not in the result; the export prints a note when a part has them.
- Vertices keep the order of the multi-part file, part after part; the copies that UV seams add come after all of them. Shapes (morph targets) are carried over, and parts that share a shape name share one target.
- The vertex count rises, because a vertex on a UV seam is stored once per side. A 69-part figure went from 22,068 to 25,087.
- One texture holds colour only, so the material gets one roughness and one metalness, averaged over the surface. Glossy parts such as eyes lose some shine. `--roughness-map` keeps the values per part, in a second texture.
- A bound part with transparency, emission (also from an image), transmission or a custom `ior` is an error that names the part, because the atlas cannot hold it.

`marker("RacketGrip", at=(x,y,z), rot=(rx,ry,rz), bone="RightHand")` in the script adds an attachment point: an empty node parented to the bone, with or without `--game-ready`. `at` and `rot` are given in model space for the rest pose. A bone that is not in the rig is an error.

### Editing a rigged GLB

`load_rig("hero.glb")` loads a character that already has a skeleton: its parts as `load_scene` would, plus the bones,
rest pose, skin weights and animation clips. Written again with `--rigged` and nothing changed, bones, hierarchy, rest
transforms and clip keys are the numbers of the file, and every vertex keeps its weights.

```
load_rig("hero.glb")
bone("LeftUpTwist", "LeftUpLeg", (0.1, 0, 0.45), (0.1, 0, 0.35))
weight("legs", "LeftUpTwist", (0.1, 0, 0.4), 0.08, strength=0.6)
marker("Hat", at=(0, 0, 1.6), bone="Head")
```

- Most game characters are not closed solids, which `sculta` refuses by default: add `--no-strict`.
- It comes before the first `bone(...)`, and after the unit is set.
- `bone(...)` adds a bone, or moves the head and tail of a loaded one: its children stay where they are, and the clips
  are adjusted for the new joint. A loaded bone keeps its parent.
- `weight(...)` paints over the loaded weights, `bind(...)` replaces those of one part. Sculpting a part so that its
  faces change gives each vertex the weights of the nearest point on the loaded surface.
- `key("walk", t, "Head", ...)` on a loaded clip replaces the keys of that bone and leaves the other bones alone.
- `load_rig("hero.glb", parts=false)` takes only the skeleton, weights and clips, for parts with the same names that
  are in the scene already.
- Limits: four bones per vertex (the strongest are kept), morph targets and the clips of nodes that are not bones are
  left out with a warning. Bone scale keys are written back but not shown in previews. Vertex normals are computed again.

### Retargeting a clip

`retarget("Walk", from="mocap.glb")` takes a clip of another skinned `.glb` over to this rig, scripted or loaded
(`crates/sculta-core/src/retarget.rs`).

```
load_rig("hero.glb")
retarget("Walk", from="mocap.glb", name="walk")
retarget("Drink", from="mocap.glb", map=[("Spine", "spine_02")], hands=[("RightHand", "CupGrip")])
```

- Bones are matched by the part they play in a humanoid (the names `--bone-names` knows: Godot, Unity, Unreal, Blender,
  Rigify, Mixamo), then by equal names. `map` pairs a bone here with one in the file and wins over both. Source bones
  that nothing takes are listed in a warning.
- Limbs are first laid along the source's limbs, so an A-pose can take a clip made for a T-pose. Hip movement is scaled
  by leg length.
- Each foot follows the scaled path of the source's foot, rolling over heel and toes, and the hips sink where a leg would
  not reach. `feet=false` turns this off. The note after the run says how far a foot on the ground slides, in millimetres,
  against the scaled source: a foot that slides in the source, or on the spot in an in-place walk, still does.
- `hands=[("RightHand", "Grip")]` keeps the head of the hand bone on a marker, which may hang from a bone or stand free.
- Onto a skeleton with the same bones and rest pose the keys are copied as they are. Otherwise the clip is written at
  30 fps plus the source's key times, with turns for every bone and moves for the hips; other bones' stretch and scale
  keys are left out.

### Shapes (morph targets)

```
shape("blink", "lid_l", _lid | rot(45, 0, 0) | move(0.04, -0.098, 1.675))
shape("smile", "lips", at=[(0.03, -0.11, 1.6), (-0.03, -0.11, 1.6)], radius=0.03, move=(0, 0, 0.012))
key("talk", 0.4, "blink", 1, "Head", (6, 0, 0))
```

`shape` gives a part a named variant, which `--rigged` writes as a glTF morph target (`extras.targetNames`), with or without `--game-ready` (`crates/sculta-core/src/rig_morph.rs`). The variant is either a mesh with the same vertices in the same order, or a brush that moves the vertices within `radius` of `at` and fades out towards the edge; brushes with the same name and part add up. A variant with another vertex or face count is an error that names the shape and the part. `key` takes a weight where a bone takes angles, and exports as a `weights` channel. Weights are linear between keys.

Limits: a shape moves vertices in straight lines, so a lid that turns over an eye passes a little closer to it halfway. `--pose` previews and `.springs.json`/`.hitboxes.json` ignore shapes. `examples/rig/face.sculta` has a blink, a smile, four mouth shapes and a clip.

### Bone names

```
sculta eval --rigged --bone-names mixamo -o face.glb examples/rig/face.sculta
```

`--bone-names` renames the humanoid bones it recognises, in the skeleton, clips, markers, springs and hitboxes (`crates/sculta-core/src/bone_names.rs`):

| Scheme | Upper left arm | Second index joint |
|---|---|---|
| `godot` (`SkeletonProfileHumanoid`) | `LeftUpperArm` | `LeftIndexIntermediate` |
| `unity` (`HumanBodyBones`) | `LeftUpperArm` | `LeftIndexIntermediate` |
| `unreal` (Manny, Quinn) | `upperarm_l` | `index_02_l` |
| `blender` (`.L`/`.R`, for mirroring) | `upper_arm.L` | `f_index.02.L` |
| `mixamo` | `mixamorig:LeftArm` | `mixamorig:LeftHandIndex2` |

Any of these spellings is understood in the script, and common ones such as `ElbowL`, `LeftForeArm`, `pelvis` and `calf_r`; twist bones too. Bones that are not recognised (`BrowL`), or that the scheme has no name for (`Jaw` and eyes in `mixamo` and `unreal`), keep their name and are listed. Two bones that would get the same name are an error naming both. A part whose name a renamed bone takes (a part `head` with `unreal`) gets `_mesh` added. Only names change: rest pose, axes and bone roll also differ between engines and stay as they are.

A JSON file sets names of your own. Keys are bones of the script or Godot humanoid names, and `base` (default `keep`) names the rest: `{"base": "mixamo", "names": {"LeftHand": "paw_l", "Tail1": "tail_a"}}`.

Checked in the real program: Godot 4.7 finds every bone its `SkeletonProfileHumanoid` requires, under the right parent, in a full humanoid exported with `godot`; Blender 5.0 pastes a flipped pose from left to right exactly with `blender`. Checked by name only: `unity`, `unreal` and `mixamo`. Godot shows `mixamorig:Hips` as `mixamorig_Hips`, because it does not allow a colon in a bone name; the file has the colon.

## shot

```
sculta shot SHOT.json ((--out|-o) PATTERN | --cook DIR [--texture-size PX]) [--frames A..B|N[,..]] [--threads N] [--changed] [--draft] [--timings] [--compare PATTERN]
```

`shot` loads a shot file once and renders its frames in parallel. The shot file format is in [`docs/shot.md`](../shot.md). Output paths take `%04d` or `####` for the frame number. Minimal example (a shot of `box.glb`, 160x90, frames 1 to 3):

```
sculta shot shot.json -o frames/f_%04d.png
sculta shot shot.json -o stills/s_%04d.png --frames 2
sculta shot shot.json -o frames/f_%04d.png --changed
sculta shot shot.json --cook game/   # the models with their shot materials baked into images
```

- `--frames A..B|N[,..]`: frames to render (default: the shot's `frames` range).
- `--threads N`: worker threads (default: all cores).
- `--changed`: skip frames whose inputs are unchanged and whose file exists. Per-frame keys go in a keys file beside the frames (`frames/f_keys.txt` for `f_%04d.png`).
- `--draft`: 2 samples and shadow maps of at most 1024, for look checks.
- `--timings`: CPU time per stage, per frame and on average.
- `--compare PATTERN`: after rendering, PSNR and worst pixel against the same frame of `PATTERN`.
- Success prints `OK frames=<n> parts=<n> tris=<n> load=<s> render=<s> (<ms>/frame wall, <n> threads)`.
- Every `shot` error exits `1`, including usage errors such as a missing `-o`, an unknown option or a bad `--frames` item.

## sculta-gamedev compile `--drop-hidden` and `--share-equal`

`sculta-gamedev compile <input> --out <file.glb> --drop-hidden` leaves out faces that nothing outside the model can see, such as a small box wholly inside a big one. It is off by default, because see-through parts need their faces.

`--share-equal` makes pieces (faces joined through shared vertices) of the same shape and material use one patch of the texture atlas, also when turned or mirrored. Equal means congruent: a scaled piece, a piece with different vertex or face colours, or a piece with a moved vertex is not equal. The first piece keeps its patch, and each copy takes it; a mirrored copy has its UVs reflected across the patch so that it still winds the right way in UV space. Shared pieces also share baked wear and shadow, so use it only where that is wanted. The report counts the pieces that reuse a patch as `shared_equal_pieces`, and the printed `COMPILED` line shows it as `shared_pieces=<n>`.

- It needs `--uv0-mode atlas`. Other modes are rejected with an error: `box` and `trim_sheet` do not pack pieces into patches, and `palette` (set by `--palette-uv` and `--lowpoly`) colours the model from one swatch.
- It cannot be combined with `--bake-maps`, which needs its own patch per piece; that is rejected with an error.
- It works with `--drop-hidden`: hidden faces are removed before the patches are made, so they use no atlas space.

- A face counts as hidden only when all of it lies inside one other closed piece. Faces under several pieces together, open meshes, the inside of a cup or open box, and partly covered faces are all kept.
- With `--parts` (or `--lowpoly`), each named part is judged on its own, so a part that moves does not lose faces because another part covers them.
- The JSON report field `hidden_faces` counts the faces dropped (text output shows `hidden=N` when the flag is on). A box inside a box drops 6 faces, which is 12 triangles.

## sculta-gamedev `--lowpoly` and `--ps1`

Both are presets for `compile`, `batch`, `split` and `check`. See [low-poly models in a game](../lowpoly.md#in-a-game) and [PS1 models](../shot.md#models-and-game-files-for-this-look).

- Both convert the script's `units(...)` to metres; `--scale` or `--height` on `compile` wins over that.
- With `--lowpoly`, a piece that nothing holds is an error and nothing is written; `--allow-loose` lets it through.
- `check` always reports a script's sizes in metres, and counts `inst(...)` copies.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Evaluation and all requested exports/renders succeeded. With `--no-strict`, invariant failures also exit `0`. |
| `1` | Script syntax/evaluation error, export error, file I/O error, `shot` error, camera error, or `--max-statements` exceeded. |
| `2` | Invalid CLI argument, missing required flag value, or unknown subcommand. |
| `3` | Strict manifold/invariant check failed (`--strict` auto-rollback or `obs.ok == false`, e.g. `WT!=ok`, `NM>0`, self-intersection). Example: `a = box(1,1,1) \| cut(box(1,1,1))` exits `3` under the default `--strict` and `0` with `--no-strict`. |

## `sculta-gamedev compile --texture-layout unity`

`--texture-layout <unity>` also writes a Unity Standard-shader map beside the `.glb`, from its glTF metallic-roughness image. The only value is `unity`; any other value exits `2`. The `.glb` keeps its glTF maps. The file is named after the glTF image with `_orm` replaced by `_metallic_smoothness`, e.g. `wood_metallic_smoothness.png`. A further file is written when the same image is used with other factors or a different occlusion use, and a `_2`, `_3`… suffix is added whenever the name is already taken, including by a different image with the same or an empty name. Its channels:

| Channel | Holds |
| --- | --- |
| R | metalness (`metallicFactor` applied) |
| G | occlusion from `occlusionTexture`, or 255 when no material uses the image as its occlusion map |
| B | 0 |
| A | 1 minus roughness (`roughnessFactor` applied) |

A model with no metallic-roughness map gets a warning and no file. A failed repack (the image cannot be read or written) exits `1`. See [Textures](../textures.md#unity-standard-shader).

## Lint codes

`sculta lint`, `eval --critique`, MCP `inspect({ lint: true })` and JS `session.lint()` report these codes.
Thresholds appear in the order `general` (default), `mechanical` and `print`. Select a profile with `--profile` (native CLI only; the npm CLI rejects `--profile` and always uses `general`). Lint findings never change the exit code: `lint` exits `0` with warnings and `3` only on a strict invariant failure.

Even a clean `sculta lint --profile print` report can miss an unsupported shelf.
Use [`sculta-print check part.sculta`](../../contribute/sculta-print.md) to check overhangs, bridges, cantilevers and bed adhesion.

| Code | Severity | Reported when |
| --- | --- | --- |
| `INVALID_SOLID` | warn | The part is open or non-manifold, has inconsistent winding or non-finite vertices, or has negligible volume. Lint skips the other per-part checks. |
| `FLOATING_SHELL` | warn | A part has more disconnected bodies than expected. Lint allows one body per placement, including copies in linear and radial patterns with `union=false`. It excludes sealed cavities and exempts parts made entirely of `text3d`. |
| `DEGENERATE_FACES` | warn | More than 0.5% of the part's faces are slivers (all profiles). |
| `THIN_WALL` | warn | The wall thickness estimate `2 * volume / area` is under 0.5% / 0.5% / 1% of the bounding box diagonal. |
| `EXTREME_ASPECT` | warn | The longest bounding box side divided by the shortest exceeds 45 / 25 / 20. For sheets (middle side at least 3 times the shortest), the limits are 200 / 100 / 80. |
| `RAW_BOX` | info | With `--raw-box`, the only object has 8 vertices and 6 faces. |
| `OVERLAPPING_SHELLS` | warn | Shells of one valid part, or of an instance prototype, pass through each other. |
| `SELF_INTERSECTION` | warn | Faces of one shell pass through each other. |
| `PART_INTERSECTION` | warn | Two parts interpenetrate (contact kind `INTERSECTING`). |
| `GRAZING_GAP` | warn | Two parts do not touch but are closer than 0.03% / 0.05% / 0.05% of the diagonal of their joint bbox, or than `--contact-tolerance LEN` when given (contact kind `NEAR_GAP`). |
| `COPLANAR_FACES` | warn | Two parts whose colours differ by at least 0.15 (display sRGB distance) have same-facing faces within 0.01% of their joint bbox diagonal of one plane, sharing more than 0.01% of the squared diagonal of the smaller part. They flicker in real-time renderers. At most 5 pairs are listed, largest first. `info` on `scene` if the check stops at its budget. |
| `CONTACT_CHECK_INCOMPLETE` | warn | More than 4,096 candidate pairs need contact checks. The warning on `scene` reports how many were checked and skipped. “At least” marks a lower bound when counting stops early. With `--report-disjoint`, every pair counts and the total is exact. |
| `SCULTA_BOOLEAN_APPROXIMATE` | warn | A Boolean operation in the scene history used a shifted tool. The shift distance does not bound the error in the result. Reported on `scene`. |
| `EMPTY_SCENE` | warn | The scene has no part or instance to check. `eval --critique` omits this warning because the observation already says `parts=0`. |

## Environment variables

| Variable | Surface | Default | Effect |
| --- | --- | --- | --- |
| `BLENDER_BIN` | Native `sculta`/`sculta-mcp` and Node `sculta`/`sculta-mcp` | `blender` on `PATH` (or macOS `/Applications/Blender.app/Contents/MacOS/Blender`) | Path to local Blender binary invoked when exporting `.blend`. |
| `SCULTA_BIN` | `sandbox/sculta.py` | Auto-discovered | Explicit path to static `sculta` binary in air-gapped Python sandboxes. |
| `SCULTA_MCP_ROOT` | Native `sculta-mcp`, npm `sculta-mcp` / `sculta mcp` | Unrestricted | `DIR[:DIR]` folders that MCP file arguments must stay inside. Same as repeated `--root DIR`. |
| `SCULTA_MCP_LOG` | Native `sculta-mcp`, npm `sculta-mcp` / `sculta mcp` | Off | Session journal file. Same as `--log FILE`. |
| `SCULTA_BIND` | `sculta-server` | `127.0.0.1:8080` | TCP `host:port` the HTTP server binds to. Same as `--bind`. |
| `SCULTA_WORKERS` | `sculta-server` | `available_parallelism().clamp(1, 8)` | HTTP worker threads, clamped to `1..=64`. Same as `--workers`. |

## Native vs WASM parity matrix

| Capability | Native `sculta` | WASM `sculta` | Notes |
| --- | --- | --- | --- |
| `Sculta-Pipe` and `Sculta-DSL` evaluation | Yes | Yes | Identical `sculta-lang` and `sculta-core` code. |
| In-script `units("mm")` declaration | Yes | Yes | Portable across every runtime surface. |
| CLI `--unit` / `-u` flag | Yes | Yes | Sets initial unit before evaluating the script. |
| CLI `--view` single-angle PNG flag | Yes | Yes | Both CLIs support `quad`, `front`, `back`, `right`, `left`, `top`, `iso`. Native also accepts `uv`. |
| `inspect`, `shot`, `sprite`, `--camera`, `--rig`, `--pose`, `--time`, `--frames`, `--cols`, `--frame-to`, `--rigged`, `--game-ready`, `--external-textures`, `--bone-names` | Yes | No | Native only (`bin/sculta.mjs` rejects these flags). |
| `--profile`, `--no-fs`, `--allow-import-dir` / `--fs-root`, `--max-statements`, `--max-macro-calls`, `--max-faces`, `--report-disjoint`, `--contact-tolerance` | Yes | No | Native only. The npm CLI rejects these as unknown flags. |
| `.glb`, `.step`, `.3mf`, `.stl`, `.obj`, `.png`, `.svg` | Yes | Yes | Identical exporters and software rasterizer. |
| `.blend` stock-Blender bridge export | Yes | Yes (Node CLI/MCP) | Uses local Blender (`BLENDER_BIN` or `blender` on `PATH`). |
| Built-in `mcp` subcommand | Separate binary (`sculta-mcp`) | Yes (`sculta mcp`) | Native builds separate `sculta` and `sculta-mcp` binaries. |
