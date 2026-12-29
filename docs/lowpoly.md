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
sculta-gamedev compile cottage.sculta --out game/cottage.glb --engine godot --palette-uv
```

`sculta spec --topic lowpoly` is the short version for agents.

## The style file

`style("village")` or `style("mine.json")` at the top of a script. Built in:
[`village`](../crates/sculta-core/assets/styles/village.json) (crooked, storybook) and
[`modern`](../crates/sculta-core/assets/styles/modern.json) (straighter, for vehicles, furniture and
concrete). To make your own, copy one of those;
[`handheld.json`](../examples/lowpoly/handheld.json) is one in centimetres, for things held in a hand, used by
[`pistol.sculta`](../examples/lowpoly/pistol.sculta). Every model of a set must use the same file.

| Key | Meaning |
|---|---|
| `chamfer` | `[small, big]` in model units, for tiles and boards, and for beams and stones. Not a share of the piece: a mug and a house get the same edge. |
| `min_thickness` | No piece is thinner. |
| `trim_scale` | Beams, roof edges and tiles are this much thicker than life. |
| `wobble` | How far corners stray, as a share of a piece's thickness (0 to 0.25). |
| `chips` | Share of corners with a chunk knocked off. |
| `tile_width`, `tile_gaps` | `[narrow, wide]` roof tiles, and the share that is missing. |
| `shade_low` | Tint at the foot of each material, fading out to the top. |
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

`kit([a, b, ...])` joins pieces as they are and shades their feet (`shade=false` leaves that out). Pieces
should pass into each other; overlaps are meant, so strict mode and `lint` accept them in a kit.
Do not `union` or `cut` a finished kit: cut a piece before it goes in.

`| settle(sag=, flare=, spread=, lean=, eave=)` comes last and bends the whole building, so that tiles,
beams and walls follow one shape: `sag` sinks the middle of the ridge, `flare` kicks the eaves up,
`spread` widens the walls towards the eaves (0.05 = 5 %), `lean` tips the top towards +X.

## Making it look handmade

- **One big idea per model**: a huge roof, a tiny door. Then a clear big, medium and small shape.
- **Bend the whole, not only the parts.** `settle` does more than any `wobble`.
- **Keep walls plain.** Put detail at doors, corners and roof edges.
- **One colour per surface.** Variety comes from shapes and gaps, not from tinting each tile.
- **Use the same few pieces everywhere.** It does the most to tie a set together.

`lint` reports `STYLE_TRIS`, `STYLE_PALETTE`, `STYLE_NO_CHAMFER` (square corners longer than 7 big chamfers) and
`STYLE_SMOOTH`. It cannot see a dull shape: use `lineup` for that.

![The pistol of the examples, from both sides](assets/lowpoly-pistol.png)

## Rendering

`"style": "lowpoly"` in a [shot](shot.md), or `--lowpoly`: warm sun, cool shade, contact shadows and a
little glow. `"lowpoly": {"mood": "day"|"dusk"|"clay"}` picks the light. It fills in `lights`, `world`, `ao`,
`post` and `samples` only where the file leaves them out.

`sculta lineup A.glb B.glb ... -o SET.png [--size 1600x1000] [--mood clay]` stands models side by side
at one scale and prints their sizes.

## In a game

`--palette-uv` packs all colours into one 64 x 64 image and one draw call. Glow goes into a second image, and
the shading into vertex colours (`COLOR_0`), which the engine's material must multiply in.
