# The low-poly style

Chunky, chamfered, slightly crooked models in flat colours, for a set of assets that look made by
the same hand. PS1 and photoreal are ways to *render*; this one is first of all a way to *model*.

![A storybook cottage with one big sagging roof](assets/lowpoly-cottage.png)

```bash
cd examples/lowpoly
sculta eval --out cottage.glb cottage.sculta          # build it
sculta lint cottage.sculta                            # check it against its style
sculta eval --out ground.glb ground.sculta
sculta shot shot.json -o cottage_%04d.png             # look at it
sculta lineup cottage.glb barrel.glb -o set.png       # judge it beside the others
sculta-gamedev compile cottage.sculta --out game/cottage.glb --engine godot --lowpoly
```

`sculta spec --topic lowpoly` is the short version for agents.

## The style file

`style("village")` or `style("mine.json")` at the top of a script. Built in:
[`village`](../crates/sculta-core/assets/styles/village.json) (crooked, storybook) and
[`modern`](../crates/sculta-core/assets/styles/modern.json) (straighter, for vehicles, furniture and
concrete). To make your own, copy one of those;
[`handheld.json`](../examples/lowpoly/handheld.json) is one in centimetres, for things held in a hand, used by
[`pistol.sculta`](../examples/lowpoly/pistol.sculta), and
[`garden.json`](../examples/lowpoly/garden.json) is the village in small, for ornaments under a metre. Every model of a set must use the same file.

| Key | Meaning |
|---|---|
| `chamfer` | `[small, big]` in model units, for tiles and boards, and for beams and stones. Not a share of the piece: a mug and a house get the same edge. |
| `min_thickness` | No piece is thinner. |
| `trim_scale` | Beams, roof edges and tiles are this much thicker than life. |
| `wobble` | How far corners stray, as a share of a piece's thickness (0 to 0.25). |
| `chips` | Share of corners with a chunk knocked off. |
| `tile_width`, `tile_gaps` | `[narrow, wide]` roof tiles, and the share that is missing. |
| `shade_low` | Tint at the foot of each material, fading out to the top. |
| `edge_light` | How much darker flat faces are than their worn, light edges (0 to 1; try 0.1). |
| `crease_dark` | How much darker short pieces get where they go into another one (try 0.2). |
| `max_tris`, `max_prop_tris` | Budget of a part, and of one under 2 units across. |
| `palette` | Names to display sRGB `[r, g, b]`, or `{"color":, "roughness":, "metallic":, "emissive":, "emissive_strength":}`. |

With a style set, `mat("wood")` with only a name takes the palette's colour. Without `style()`, the
pieces below use `village`.

## Pieces

All take `mat=`, `seed=`, `at=` and `rot=`. The same call always gives the same piece; equal pieces in
two places differ.

| Piece | |
|---|---|
| `chunk((w,d,h), taper=, wobble=, chamfer=, chips=)` | A block, 44 triangles. For flat walls: `wobble=0, chips=0`. |
| `timber(a, b, thick=0.15)` | A beam between two points, thicker at `a`. `thick` is life size, before `trim_scale`. |
| `boards((w,t,h), n=4)` | Upright boards, one of them short. Foot at z = 0. |
| `cobbles((w,h), n=5)` | A few stones showing through a wall, facing -Y; `rot=(0,0,90)` for a +X wall. |
| `gable_roof((across,along), rise, over=0.35, rows=5, under=, trim=)` | Ridge along Y, eaves at z = 0: a sheet, loose tiles, ridge caps and thick edge boards. |
| `turned([(radius,z), ...], sides=10)` | Pots, barrels, domes, columns. |
| `foliage(r, squash=0.85)` | A faceted clump: leaves, straw, snow. |
| `slab([(x,z), ...], thick, holes=[[...]], chamfer=)` | A flat shape cut out along its side outline: blades, guns, signs, brackets, chair sides. A short edge gets a smaller chamfer without thinning the rest. |
| `patch((w,h), points=9, shape="splash")` | A thin hard-edged patch of another colour on a wall facing -Y: peeling plaster, moss, a stain. `shape="skirt"` stands on z = 0 with a jagged top: mud, snow. |

Ready-made, all facing -Y:

| Piece | |
|---|---|
| `door((w,h), round=false, frame=, metal=)` | Leaf, frame, lintel, strap hinges and handle. Foot at z = 0, wall face at y = 0. `round=true` is cut to fill an `arch` of the same size. |
| `window((w,h), shutters=false, pane=, shutter=)` | Middle at z = 0, wall face at y = 0. `pane="glow"` lights it. |
| `arch((w,h), depth=0.35, n=9)` | Stones around an opening of that size. |
| `stairs((w,d,h), n=5)` | Rising towards +Y. |
| `fence((length,h), rail=)` | Posts and two rails along X. |
| `wheel(r, width=, spokes=8, spoke=, hub=)` | Around the origin, axle along Y. |
| `cloth((w,d), sag=, hem=0, stripes=1, stripe=)` | Hung by its corners at z = 0: awnings, sheets. `hem` hangs down in front. |

![The ready-made pieces](assets/lowpoly-pieces.png)

`kit([a, b, ...])` joins pieces as they are and shades their feet (`shade=false` leaves that out). Pieces
should pass into each other; overlaps are meant, so strict mode and `lint` accept them in a kit.
Do not `union` or `cut` a finished kit: cut a piece before it goes in.

`| settle(sag=, flare=, spread=, lean=, eave=)` comes last and bends the whole building, so that tiles,
beams and walls follow one shape: `sag` sinks the middle of the ridge, `flare` kicks the eaves up,
`spread` widens the walls towards the eaves (0.05 = 5 %), `lean` tips the top towards +X. Long beams and
sheets get extra corners where the shape bends, so they follow it.

## Everything is held, and has a job

No piece may hang in the air or hold on by a corner. `sculta eval` and `lint` measure the real gaps between
surfaces (bounding boxes hide small ones) and name the piece, its place and its size:

| Finding | Meaning |
|---|---|
| `STYLE_FLOATING` | Nothing holds the piece. Each part must hang together by itself, and either touch the rest of the model or stand on the ground. |
| `STYLE_BARELY_HELD` | Less than 1.2 % of its surface touches anything. Sink it deeper into what carries it. |

`sculta-gamedev compile --lowpoly` writes nothing while there is one; `--allow-loose` overrides that.

The check cannot tell whether a piece makes sense. Ask of each one what holds it up and what it is for:

- Beams end on posts, posts on something solid, and braces run from corner to corner.
- Hinges sit on the post side, and handles opposite them. A door fills its opening.
- What moves has something to turn on: a wheel an axle, a shutter its frame.
- Wear has a cause. Plaster falls where rain splashes, and shows what the wall is made of; mud reaches as high as splashes do.

Then look at it from behind, from the side and from above, not only from the front.

## Making it look handmade

- **One big idea per model**: a huge roof, a tiny door. Then a clear big, medium and small shape.
- **Bend the whole, not only the parts.** `settle` does more than any `wobble`.
- **Keep walls plain.** Put detail at doors, corners and roof edges.
- **One colour per surface.** Variety comes from shapes and gaps, not from tinting each tile.
- **Use the same few pieces everywhere.** It does the most to tie a set together.

`lint` reports `STYLE_TRIS`, `STYLE_PALETTE`, `STYLE_NO_CHAMFER` (square corners longer than 7 big chamfers) and
`STYLE_SMOOTH`. It cannot see a dull shape: use `lineup` for that.

![The pistol of the examples, from both sides](assets/lowpoly-pistol.png)

## People

![A man and a woman, the base characters](assets/lowpoly-people.png)

[`man.sculta`](../examples/lowpoly/man.sculta) (1.86 m with hair) and [`woman.sculta`](../examples/lowpoly/woman.sculta) (1.75 m) are bases to
copy: change colours, hair and clothes, keep the bones. About 3,000 triangles each. `body` is one closed skin, so
nothing comes apart when it moves; `hair` is a part of its own, to swap. They share the style file `people.json`.

`limb([(x, y, z, half_width, half_depth, boxy), ...], sides=8, mat=)` makes each body part from cross-sections along a path;
`mat=` may be a list, one colour per stretch, for sleeves and collars. Join them with `union([...])`, then `kit`.

```bash
sculta eval --rigged --out man.glb man.sculta              # skeleton, weights, walk and idle
sculta render --pose walk --frames 8 --view right -o walk.png man.sculta
```

The bones have Godot's humanoid names, so any clip of `sculta motion list` fits; add `motion("run", "ual1/Jog_Fwd")`. Give
realistic people the `ual1` and `ual2` clips; `kaykit` ones are made for short cartoon figures. A hand bone must reach to the
fingertips, or automatic weights tie the fingers to the thigh.

![A garden gnome](assets/lowpoly-gnome.png)

Figures that never move need no skin or skeleton: [`gnome.sculta`](../examples/lowpoly/gnome.sculta) is a plain `kit` of `limb`,
`turned` and `slab` pieces sunk into each other.

![A tabby cat sitting as a loaf](assets/lowpoly-cat.png)

[`cat.sculta`](../examples/lowpoly/cat.sculta) is made the same way, with `head` and `tail` as moving parts. Stripes that follow the
shape are a `mat=` list on one `limb`, not extra pieces.

## Rendering

`"style": "lowpoly"` in a [shot](shot.md), or `--lowpoly`: warm sun, cool shade, contact shadows and a
little glow. `"lowpoly": {"mood": "day"|"dusk"|"clay"}` picks the light. It fills in `lights`, `world`, `ao`,
`post` and `samples` only where the file leaves them out.

`sculta lineup A.glb B.glb ... -o SET.png [--size 1600x1000] [--mood clay]` stands models side by side
at one scale and prints their sizes.

## Moving parts

Make each part that moves its own named `kit`, with `| pivot((x,y,z))` at its hinge:

```text
frame = kit([...])
slide = kit([...]) | pivot((0, 8.5, 11.9))
```

`pistol.sculta` and `ak47.sculta` in the examples do so for the slide or bolt, trigger, hammer or selector, and magazine.
`lint` accepts that kits stand in each other.

![A rifle prop from both sides](assets/lowpoly-ak47.png)

## In a game

`sculta-gamedev compile x.sculta --out x.glb --lowpoly` does all of this:

- **One palette** (`--palette-uv`): all colours in one 64 x 64 image and one material. Glow goes into a second image, and
  the shading into vertex colours (`COLOR_0`), which the engine's material must multiply in.
- **Parts kept apart** (`--parts`): one node per named part, placed at its pivot, so the game can turn or slide it. Each is
  a draw call. Not together with `--lods` or `--quantize`.
- **Hidden faces left out** (`--drop-hidden`): faces that lie wholly inside one other piece. Each moving part is looked at on its own, so what
  it uncovers is there. The model is no longer closed, so use it for the game file only; colliders are made before.
- **No tangents or lightmap UVs**, which flat colours do not need.
- **Metres**, whatever `units()` the script uses. Without `--lowpoly` or `--scale`, `compile` writes the script's own numbers
  and warns.

Triangle budgets in a style count the model as built, before hidden faces go.
