# Textures

## On a part

```python
crate = box(1) | mat("crate", texture="wood")
door = box(1, 0.1, 2, at=(2, 0, 0)) | mat("door", texture="paint", color=(0.55, 0.12, 0.1), seed=2)
wall = box(3, 0.2, 2) | mat("brick", texture="brick.tcgraph", tile=1.5)
sign = box(1, 0.05, 1, at=(0, -0.2, 1.4)) | mat("sign", texture="maps/sign", tile=1)
```

```sh
sculta eval --scene --out wall.glb wall.sculta
```

| `mat()` argument | Meaning |
| --- | --- |
| `texture` | A [built-in surface](#built-in-surfaces), a `.tcgraph` recipe (below), a folder with `*basecolor.png`, `*normal.png` and `*orm.png` (any of the three; [one folder can serve several materials](#one-folder-for-several-materials)), or one PNG or JPEG for the colour. Paths are found the way `load()` finds them |
| `tile` | Width of one repeat in the scene's unit. Default: what the recipe states, or 1 m |
| `texture_size` | Width in pixels a recipe is made at. Default: the recipe's own |
| `seed` | Another surface of the same recipe |
| `color` | The main colour of a built-in surface, or of a recipe that exposes `red`, `green` and `blue`. Otherwise it is multiplied with the images |
| `style` | `"retro"`: a recipe's colours only, 64 pixels wide (or `texture_size`) in 16 colours, shown unfiltered |

- Faces without UVs get them from their position, flat along whichever axis they face, so textures are upright on walls and line up between parts. Faces that have UVs (from `unwrap`, `uv_project` or a loaded model) keep them unless `tile` is given.
- On round sides that projection shows steps where the axis changes. Use `uv_project(project="cylinder")` there.
- The images are multiplied by `color`, `metallic` and `roughness`. With a texture those start at 1, so `color=` tints and nothing is dimmed by default.
- A colour image with an alpha channel is cut out where alpha is under 0.5.
- However many parts use an image, a `.glb` holds it once. `--external-textures`, on `sculta eval` and `sculta-gamedev compile`, saves the images beside the `.glb` instead, so models in one folder that share a texture share its file. Godot imports such files as 2D images at first: open the scene once in the editor, or turn on Mipmaps in their import settings, or they shimmer from afar.
- Images are as large as the recipe says, often 1024 pixels. `texture_size=512` is a quarter of the download.
- `sculta render` shows the plain material colour. To see the images, use [`sculta shot`](shot.md) on the `.glb`; normal and roughness maps need its `photoreal` style or `"model_maps": true`. A shot can use the same surfaces in its `tiles`, and [`--cook`](shot.md#taking-the-look-to-a-game) bakes a shot's materials into the model.
- The WebAssembly build and the HTTP server read attached images, but not recipes or built-in surfaces.

## Unity Standard shader

Unity's Built-in Standard shader reads metalness from the red channel and smoothness from alpha of its Metallic slot, and occlusion from green of its Occlusion slot. A glTF `.glb` packs occlusion, roughness and metalness differently, so `sculta-gamedev compile --texture-layout unity` writes a second image beside the `.glb`, `<name>_metallic_smoothness.png`, with R = metalness, G = occlusion, B = 0 and A = 1 minus roughness. One image then serves both slots. The `.glb` keeps its glTF maps. The channels are listed in the [CLI reference](reference/cli.md#sculta-gamedev-compile---texture-layout-unity).

## Built-in surfaces

![The ten built-in surfaces](assets/texture-surfaces.jpg)

| Name | Looks like | One repeat |
| --- | --- | --- |
| `wood` | Six planks with joints and grain | 1 m |
| `stone` | A wall of rounded field stones | 2 m |
| `brick` | Running bond with even joints | 1 m |
| `metal` | Bare steel with fine scratches | 1 m |
| `paint` | Painted metal, chipped to the steel | 1 m |
| `rust` | Rust all over, metal showing in patches | 1 m |
| `leather` | Pebbled leather | 0.3 m |
| `cloth` | Plain weave | 0.2 m |
| `concrete` | Cloudy, with small air holes | 2 m |
| `ground` | Packed earth with pebbles | 2 m |

`metal`, and the bare parts of `paint` and `rust`, are true metals: they look black in a scene with no sky or reflection probe.

They are simplified on purpose, to sit well beside stylised models, and cook at 512 pixels. For a realistic close-up, a photo texture is better ([side by side](assets/texture-surfaces-vs-photos.jpg); photos from [Poly Haven](https://polyhaven.com), CC0). Their recipes are in [`crates/sculta-texture/surfaces`](../crates/sculta-texture/surfaces) and make good starting points. A folder or file with one of these names needs a path: `texture="./wood"`.

## Layers: paint, wear and dirt

`layer()` lays a material over the part, and `mask()` says where it shows. Everything is baked into one set of images when the script ends.

```python
crate = box(1) | bevel(all, 0.03) | unwrap()
crate = crate | layer("steel")
crate = crate | layer("paint", color=(0.55, 0.08, 0.05), roughness=0.45) | mask("edge_wear", invert=true)
crate = crate | layer("dirt", color=(0.12, 0.09, 0.06), roughness=0.9) | mask("dirt_cavities")
```

![Layered props in Godot](assets/layers-godot.jpg)

*In Godot: the crate above, a barrel and its lid sharing one atlas, and brick under chipped plaster.*

**`layer(name, color=, metallic=, roughness=, opacity=, texture=, tile=, atlas=, mat=)`**

- 72 materials are known by name, such as `steel`, `copper`, `rust`, `wood_oak`, `rubber` or `snow`, and need nothing else. An unknown name without a colour lists them all.
- `texture=` takes what [`mat()`](#on-a-part) takes. It repeats over the surface without UVs.
- The part's own `mat()` is the bottom layer. `mat="body"` layers only that material of a part that has several.
- `atlas=` is the size of the images, 128 to 4096, usually 1024.

**`mask(name, invert=, amount=, scale=, seed=)`** belongs to the layer before it. `amount=1.3` spreads it, `amount=0.7` draws it back, `scale=` makes its pattern finer.

![All masks](assets/layer-masks.jpg)

*From the left, first row:* `edge_wear`, `edge_chipped`, `dirt_cavities`, `dust_top`, `ground_dirt`, `rust_leaks`, `scratches`, `grunge`. *Second row:* `paint_chips`, `fingerprints`, `edges_soft`, `edges_sharp`, `exposed`, `thin_areas`, `dust_cavities`, `moss_top`. *Third row:* `water_stains`, `sun_faded`, `snow_top`, `moss_ground`, `rust_cavities`, `edge_scratches`, `dirt_streaks`, `occluded`.

Good to know:

- Put `unwrap()` after the last cut or add. A part without UVs is an error, never a wrong texture.
- Parts with the same `mat()` name and the same layers share one atlas, and are baked where they stand, so a lid shades its barrel. For parts that move apart, use different names.
- A part takes a few seconds. The same script gives the same file each time.
- The mask and material tables come from [TextureCraft](https://github.com/storytold/texturecraft), as does the code that applies them. Sculta keeps it in `vendor/texturecraft`.

## Logos, lettering and lines

These put a picture, a text or a stripe into the texture. The part gets no new faces.

```python
crate = box(1) | bevel(all, 0.03) | mat("crate", texture="wood") | unwrap()
crate = crate | lettering("FRAGILE\nThis side up", at=(0, -0.5, 0.25), size=0.1)
crate = crate | decal("logo.png", at=(0, -0.5, -0.15), size=0.5) | mask("paint_chips", invert=true)
crate = crate | line([(0.42, -0.5, -0.5), (0.42, -0.5, 0.5), (0.42, 0.5, 0.5)], width=0.04, color=(0.75, 0.08, 0.06))
```

![Logo, lettering and lines in Godot](assets/marks-godot.jpg)

- **`decal(image, at=, dir=, up=, rot=, size=, depth=)`** puts on a PNG or JPEG, transparency included. `size=0.5` is its longest side, `size=(w, h)` stretches it. `anchor="label"` takes the place of a `decal_anchor` instead.
- **`lettering(text, at=, dir=, up=, rot=, size=, font=)`** writes text. `size=` is the height of a capital letter, and `\n` starts a new line. `font="stencil.ttf"` uses a TrueType or OpenType file, otherwise it is Hack.
- **`line(points, width=, smooth=)`** follows the surface between the points, over edges and UV seams. `smooth=true` makes it a curve.
- **`paint(..., texture=true)`** draws any [`paint()`](reference/language-and-formats.md) shape into the texture instead of cutting it into the mesh.

All take `color=`, `metallic=`, `roughness=`, `opacity=`, `atlas=` and `mat=`, and are [layers](#layers-paint-wear-and-dirt): the order counts, and a `mask()` after one wears it off.

Good to know:

- `dir=` is the way you look at the surface: `(0, 1, 0)` for the front, `(-1, 0, 0)` for the right side, `(0, 0, -1)` for the top. The mark lands on the first surface that way through `at=`.
- It shows on what faces it within `depth=`, so text wraps round a barrel but does not appear on the back.
- Sharpness comes from the atlas. A 1 m crate with `atlas=1024` has roughly 300 texels to a side. You get a note when letters are too small to read.
- Put a point of a line on each edge it crosses. Between two far points it takes the nearest surface, which can bend.
- Marks move with the part. Put them after `mirror()`, or the copy reads backwards, and after `deform()`, which they do not follow.
- The bumps and shade of the surface stay visible through them.

## Recipes from the command line

`sculta-texture` turns a text file into a set of tiling PBR maps. It needs no window, GPU or other program, and the same recipe, size and seed give the same bytes on any number of threads.

```sh
cargo build --release -p sculta-texture

sculta-texture cook examples/textures/brick.tcgraph --out brick
sculta-gamedev compile wall.sculta --out wall.glb --box-uv 2 --texture brick=brick
```

The last command puts the maps on every part with `mat("brick")`, repeating every 2 m. A folder may hold the maps of [several materials](#one-folder-for-several-materials).

| File | Recipe output | Contents |
| --- | --- | --- |
| `<name>_basecolor.png` | `basecolor` (or `albedo`) | sRGB, 8 bit; with alpha only where the recipe has some |
| `<name>_normal.png` | `normal` | 8 bit, +Y up (OpenGL), as glTF and Godot want it |
| `<name>_orm.png` | `ambient_occlusion` (or `ao`), `roughness`, `metallic` | red, green and blue, 8 bit |
| `<name>_height.png` | `height` | grey, 16 bit; not read by `--texture` |

Only the maps a recipe has outputs for are written. If it has some of the three ORM outputs but not all, the others are filled with occlusion 1, roughness 1 or metallic 0, and the command says so.

| Option | Effect |
| --- | --- |
| `--size <n>` | Width in pixels. Default: the recipe's `size` line, or 512 |
| `--seed <n>` | Another surface of the same kind |
| `--set <name>=<value>` | Sets a parameter the recipe exposes, such as `--set rows=12` |
| `--retro` | Only the colours, 64 pixels wide (or `--size`) in 16 colours |
| `--name <name>` | Start of the file names. Default: the recipe's file name |

### One folder for several materials

TextureCraft exports all the texture sets of a model into one folder. Name that folder for each material:

```sh
sculta-gamedev compile crate.glb --out crate_game.glb --texture wood=maps --texture metal=maps
```

As soon as a folder has two files of one kind, only those named after the material count: `mesh_wood_albedo.png` or `wood_albedo.png` for `wood`, but not `mesh_dark_wood_albedo.png`. Capitals do not matter, and `Metal 01` is `Metal_01` in a file name. A material that is not in the folder, or is in it twice, is an error. `mat("wood", texture="maps")` in a script works the same way.

## Writing a recipe

A recipe is a list of nodes. Each has a number, a kind and settings, and reads other nodes with `@<number>`:

```text
size 1024
node 1 bricks rows=26 cols=8 mortar=0.06 bevel=0.12 offset=0.5 lum_var=0.25 seed=2
node 2 fbm scale=16 octaves=6 seed=7
node 3 blend bg=@1 fg=@2 mode="multiply" opacity=0.35
node 4 normal in=@3 strength=0.6
output height 3
output normal 4
```

Build the height first, then derive colour (`colorize`), normals (`normal`) and occlusion (`ao`) from it, so that all maps agree. [`examples/textures/brick.tcgraph`](../examples/textures/brick.tcgraph) is a complete one.

- `sculta-texture nodes` lists every node with its inputs (optional ones in brackets) and settings. `sculta-texture nodes noise` shows only those that mention "noise".
- A setting that its node does not have is reported as a warning. The evaluator itself ignores it.
- To tile, a pattern has to repeat a whole number of times: use whole numbers for `scale`, `rows`, `cols` and the like, and an even number of `rows` for bricks with `offset=0.5`.
- Radii of blurs and `ao` are in pixels at the recipe's own `size`, and grow with `--size`.
- `meta tile "2"` states the width of one repeat in metres, which `mat()` uses.
- `expose <name> <node> <setting> <min> <max>` makes a setting available to `--set`.
- Images (`bitmap file="..."`) and linked recipes are found from the recipe's own folder.

The full format, with subgraphs and per-pixel functions, is in [`vendor/craft-material-graph/docs/format.md`](../vendor/craft-material-graph/docs/format.md). The evaluator comes from [craft-libs](https://github.com/storytold/craft-libs), MIT OR Apache-2.0.

## Maps of a model's shape

`sculta-gamedev bake-maps` ray-traces a model and writes what its shape says about each point of its texture. Wear belongs on the edges, dirt in the corners, dust on top.

```sh
sculta-gamedev bake-maps crate.sculta --out maps
sculta-gamedev bake-maps crate.sculta --high crate_fine.sculta --out maps
```

| Map | File | What it holds |
| --- | --- | --- |
| `ao` | `crate_ao.png` | how open the point is: corners are dark |
| `curvature` | `crate_curvature.png` | grey is flat, light an outer edge, dark an inner one |
| `thickness` | `crate_thickness.png` | how thick the model is there: thin is dark |
| `position` | `crate_position.png` | the place in the model's bounds, Y up, 16 bits |
| `normal_world` | `crate_normal_world.png` | the way the surface faces, Y up, 16 bits |
| `normal` | `crate_normal.png` | the finer model's detail as a normal map, green up (Godot) |
| `height` | `crate_height.png` | how far the finer model is from this one, 16 bits |

![A low-poly prop, the same with the baked normal map, and the finer model](assets/bake-maps-godot.png)

*In Godot: the low-poly prop, the same prop with the baked `normal` map, and the finer model it came from.*

- The model needs its own place in the texture for every face, so finish it with `| unwrap()`. Faces that share space are reported. A material with `tile` repeats its UVs and cannot be baked.
- `normal` and `height` need the finer model, `--high`. It needs no UVs, but must stand in the same place.
- `--maps ao,curvature` picks maps. `--size` is 1024, `--samples 2` or `4` smooths the edges and takes 4 or 16 times as long.
- The distance to the finer model is found by itself. If detail is cut off or a neighbour shows up in the wrong place, set it with `--cage 0.05`, in the model's unit.
- Parts already built into another one are left out. `--part name` picks parts.
- The same model gives the same files each time.

This is not the bake of `compile`, which is quicker and coarser, nor `bake-light`, which bakes the light of a room.
