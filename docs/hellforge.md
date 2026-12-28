# HellForge export

`sculta-hellforge` writes a script's model for the HellForge mod loader:

- onto the joints of a skeleton file, which keep their exact place, turn and scale (weapons, vehicles, suits), or
- onto joints made from the script's own bones (creatures).

A part on one joint is a rigid mesh under it. Parts that bend over several joints become one skinned mesh. Clips are written into the model and as HellForge's `animations` file.

```bash
cargo build --release -p sculta-hellforge

# A bone(...) line per joint, to start the script from
sculta-hellforge joints skeleton.gltf > gun.sculta

sculta-hellforge export gun.sculta --skeleton skeleton.gltf --out gun.glb --body boss

# A creature with joints and clips of its own: bug.glb and bug_anims.json
sculta-hellforge export bug.sculta --out bug.glb --loop idle,walk
```

`export` prints a JSON report: joints, added joints, moved joints, the triangles and bones per mesh, the clips, and what the checks found.

```bash
# Only the checks, without a skeleton
sculta-hellforge check gun.sculta
```

## The script

```
units("m")
hull = box(0.05, 0.4, 0.1, at=(0, 0, 0.05))
knob = cyl(0.01, 0.06, axis="y") | move(0.028, 0.06, 0.08)
bone("boss", "", (0, 0, 0.05), (0, 0, 0.07))
bone("bolt", "boss", (0.028, 0.06, 0.08), (0.028, 0.06, 0.1))
bind("hull", "boss")
bind("knob", "bolt")
```

- Model every part where it sits in the finished model. The export moves it into the space of its joint.
- Only joints that a part is bound to need a `bone(...)` line. All others come from the skeleton file.
- Every part must be bound. An unbound part is an error.
- A part bound to several bones bends: `bind("tail", ["hips", "tail1", "tail2"])`. Give it enough rings to bend, for example with `tube([...])`. `falloff=`, `influences=`, `smooth=` and `weight(...)` shape the weights; see [Weights](lrd-pipeline.md#weights).
- `load_rig("old.glb")` starts from a finished model with its weights and clips. It reads files of up to 2,000,000 triangles and computes the normals again.
- If a bone or marker has the name of a joint but another place, the joint wins. A difference over 0.1 mm is listed under `moved`.
- A bone or marker that the skeleton lacks becomes a new joint under its parent, on the model's axes. The report lists it under `added_joints`.
- Animation clips are not written. The report counts them.

## The skeleton file

| | `.gltf` | `.glb` |
|---|---|---|
| Meant for | joints exported from the game | a finished model |
| Starts at | the node named `root`; the helper nodes above it are left out | every top node |
| Axes | Z-up | Y-up |

`--root` and `--axes` change this. Nodes that only carry a mesh are left out, unless a skin follows them. Suits often move such nodes themselves: `--keep "suit_*"` keeps those as joints. A joint written as a `matrix` is an error, and so is a scale of 0.

To give a joint another transform, for example a scale of 0.001 to hide what the game attaches there, change it in the skeleton file.

## The model file

- One node per joint, and under it at most one mesh node: `mesh_<joint>`, or `body` for the joint given with `--body`. Parts that bend are in `skin`.
- One material, `m_weapon` unless `--material` says otherwise (`--own-uvs` keeps the script's), and no images inside. `--textures` writes them next to the model.
- UV set 0 is one atlas over all parts, with 4 pixels between islands. See below.
- UV set 1 is the same layout, scaled per island to 1 unit per metre for tiling detail.
- UV set 2 is (2, 2) everywhere. The weapon material draws decals inside 0..1 only.
- Two nodes with the same name are an error, also when they differ only by an ending like `.001`.

## Parts that bend

- All parts that bend go into one mesh node, `skin`, at the top of the file. Parts whose vertices all follow the same joint stay rigid.
- `--one-mesh` puts the rigid parts into `skin` too. Use it for a creature with many plates.
- `--part-meshes` writes every part as a mesh node of its own, named after the part, bending or not. Use it when the game has to hide parts one by one, such as a wing that is shot off. Each bending part then has its own skin with only the joints it uses.
- A vertex follows up to four joints. The skin lists only the joints that it uses.
- For several levels of detail, export one script per level onto the same skeleton. The exporter does not thin out a mesh.
- Shapes (morph targets) are left out, since the game's models have none. The report counts them under `shapes_left_out`.

## Joints from the script

Without `--skeleton`, every bone and marker becomes a joint at its place, on the model's axes.

A clip holds positions of up to 10 m from a joint to its parent. If a clip needs more, the export stops and says so. `--joint-scale 8` then hangs the joints from a joint `model_scale` with scale 8 and writes all below it at an eighth. The model keeps its size. Take no more than needed: the game stores positions in steps of 0.3 mm times the scale. With `--skeleton`, scale a joint in that file instead.

## Clips

`key(...)`, `reach_key(...)`, `spin(...)`, `motion(...)` and the clips of `load_rig` all come along. `gun_anims.json`, next to `gun.glb`, is the file for HellForge's `animations` resource. It needs HellForge SDK 113 or newer, where a key at 0 is the clip's own start pose.

- Each joint makes the same change from its rest as the script's bone makes from its own, so turned and scaled joints move the model the way the script does. This also holds if the skeleton file has another parent for a joint.
- A joint that a clip does not move has no keys. Joints that the script does not know follow their parent.
- Keys lie on whole milliseconds, and a clip starts at its first key.
- Without `--layers`, every clip is a state of one layer, and an event with the clip's name starts it with a blend of 0.5 s. `idle` plays first, or else the first clip that repeats.
- `--loop idle,walk` names the clips that repeat.
- `--layers layers.json` takes the state machine from a file instead: a list of layers, or a whole clip file with `layers` in it, as plain JSON. A gun needs this for its `fire` and `reload` events.
- An uneven scale above a joint that turns would shear it. That is an error.

## The atlas

`--own-uvs` skips all of this: the parts keep their UVs and their materials, by name. Use it for a creature with several textures, or for a loaded model. `--textures` does not work with it. Add `--images` to keep the images of the materials in the file, so that `sculta shot` and other viewers show the finished model.

- The islands come from the packer that `sculta-gamedev compile --uv0-mode atlas` uses. An island never crosses from one material to another.
- Equal pieces share one patch, so repeated screws or ribs cost the space of one. A piece is a connected group of faces. It may be moved, turned or mirrored, and it may be in another part or on another joint.
- Pieces with different materials never share. Give a piece a material of its own if it needs its own patch, for example for lettering.
- Shared pieces show the same baked shadow and wear.
- `--atlas-size` takes a power of two from 64 to 8192.
- `atlas` in the report has the share of the texture in use (`fill`), the number of islands, the pieces on a shared patch (`shared_copies`) and `pixels_per_metre`.

## The textures

With `--textures`, `export` also writes these files next to `gun.glb`. Their side is `--atlas-size`; at 2048, a gun of 6,000 triangles takes about a minute on four cores.

| File | Holds |
|---|---|
| `gun_data.png` | red and green: normals of the fine relief, red turned round (255 - x); blue: occlusion; alpha: wear mask |
| `gun_zones_0.png`, `gun_zones_1.png` | which row of the colour table a place uses: rows 0 to 3 and 4 to 7, one channel each, at half the size |
| `gun_lut_rows.json` | colours of the zones: row, column, `#RRGGBB` |

The name of a material picks the zone. An ending after `_` makes a material of its own in the same zone, for example `gold_letters`. Every part needs a zone; the colour given to `mat(...)` is not used.

| Zone | Row | Surface |
|---|---|---|
| `metal` | 6 | brushed; the only row that turns to bright steel |
| `gold`, `blue` | 5, 4 | painted accents; they wear little and stay light in crevices |
| `glow` | 2 | lit parts, without dirt |
| `poly` | 3 | stippled polymer |
| `body` | 1 | paint that chips |

- The wear mask is level on flat faces (110 for metal, 128 for the others). Edges, chips and scratches lie above, crevices and grime below. The weapon shader turns that into chipped paint, bare steel and dirt.
- Edges are looked for among the parts on the same joint or joints, shadows among all parts, 25 mm far.
- Scratches and chips are cut into the normals too.
- Equal pieces on one patch show the bake of the first of them in the script.
- Gaps between islands are filled with the nearest surface.
- `textures` in the report has the share of each zone and the spread of the wear mask (1, 5, 50, 95 and 99 %).
- The same script gives the same textures.

`--zones file.json` gives materials of other names a zone to wear like and a row of the colour table: `{"PAINT": {"like": "body", "row": 3}}`. A vehicle body needs this, since its colour table has other rows than a weapon's.

Add `"panels": {}` to an entry to cut staggered panel seams and rows of rivets into its relief. The sizes, in metres, are `width` (1.1), `height` (0.55), `groove` (0.009), `rivet` (spacing, 0.09), `rivet_radius` (0.009) and `band` (0.04, how far from a seam rivets sit).

## Hidden faces

`--drop-hidden` looks from the open air at every face, one joint at a time. A face that neither side can be seen is dropped, and one that only its back can be seen is turned round. It runs before the atlas, so hidden faces get no texture space. The report counts both under `hidden`. Do not use it for see-through parts.

## The checks

`check` prints them, and `export` has them under `checks` in its report. They look at all parts where the script puts them, and take well under a second for a gun. A finding does not stop the export, since it can be meant: a bolt may float in its port.

| Entry | Finds |
|---|---|
| `loose` | Pieces that touch nothing of the largest group (by surface). Up to 0.2 mm counts as touching, and so does lying inside another piece. A piece is a connected group of faces, so a loose screw in a part with many screws is found too |
| `back_faces` | Parts with faces seen from behind: a hole, or a face turned the wrong way. 30,000 rays from all sides; `rays` is how many met the model, and per part how many met a back face first |
| `flicker` | Pairs of parts with faces up to 0.25 mm apart that look the same way. They fight for the same pixels in the game. `area_mm2` is how much of it shows; hidden faces and spots under 1 mm² are left out |

- `at` is one place of the finding, in the units and axes of the script.
- Moving parts are only checked at rest.
- To cure flicker, move one of the two faces by more than 0.25 mm, or cut it away.

## Tests

`cargo test -p sculta-hellforge`. They use a made-up skeleton. Do not add game files or models from mods to this repository.
