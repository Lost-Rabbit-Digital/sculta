# Language, units, and formats reference

Authoritative specification for Sculta's two modeling dialects, semantic selectors, progressive topic extensions, unit system, and import/export formats (`v0.4.6`). For the exact live compiled prompt text, run `sculta spec` or `npx sculta-3d spec`.

## Coordinate system and evaluation rules

- **Axes**: Right-handed Z-up internally. `glTF` (`.glb`) export automatically converts to Y-up (`[x, z, -y]`).
- **Default unit**: `1.0` equals one meter (`Unit::Meter`) unless overridden by `units("...")`, `--unit`, JS `{ unit }`, or HTTP `unit`.
- **Export target**: The last assigned or modified part exports by default unless a specific `part` or multi-part `scene` export/render (`scene: true` / `--scene` for `.glb`, `.blend`, `.obj`, `.3mf`, `.stl`, `.step`, `.png`, or `.svg`) is requested.
- **Variables & scope**: Scalar variables persist across stateful `eval` calls (such as MCP sessions) and roll back with `tx`. Mesh variables prefixed with `_` (for example `_tmp = ...`) stay local to the script and do not pollute `scene.parts` or `scene: true` exports. Use `del("name")` to delete a named part from `scene.parts`.
- **Comments** start with `#` and run to the end of the line in both dialects. Put one on its own line or after a statement such as `base = box(4, 2, 0.4)  # plate`. Sculta-Pipe keeps a quoted `#` as text, uses `//` for floor division and rejects `/* */` comments.
- **Line continuation**: a `\` as the last character of a line joins it to the next line. It works with LF and CRLF endings, as in `p = box(2,2,2) \` followed by `  | move(5,0,0)`; both give the same part (`crates/sculta-lang/src/pipeline.rs:86-95`). A line that starts with `|` also continues the previous pipeline without a backslash.
- **Undo and rollback** apply to the session. A successful edit creates one undo step for the entire `eval_script` call. Read-only queries and checkpoints leave the undo stack unchanged. If a statement fails or violates strict invariants, Sculta restores the previous geometry, scalar variables, units and history. To return to a point within a script, use `checkpoint("x")` before editing and `rollback("x")` to restore it. In Compact, use `ckpt x` and `rb x`.
- **Error fixes**: When a `Sculta-Pipe` script fails, the error ends with `; fix: <corrected line>`. Several fixed lines appear as `; fix line N: ...`, and an error that still remains further down appears as `; next: ...`. Fixes cover common foreign idioms, such as method chaining (`box(...).cut(...)`), mesh `+`/`-`, OpenSCAD `cube`/`difference`/`$fn`/`center=true`/vector arguments, `fillet`/`chamfer`, named colours, and misspelt names or keywords. A fix is shown only if the patched script evaluates past that line on a scratch copy of the scene, so the grammar is unchanged and working scripts behave as before. When nothing verifies, the error may end with `; hint: ...` instead. Checking a fix never reads files and stops after about 0.4 seconds, so a mistake below a line that loads a file or takes long gets the plain error.

## Dialects

| Dialect | CLI `--dialect` values | Structure | Formal grammar |
| --- | --- | --- | --- |
| `Sculta-Pipe` (default) | `pipe`, `sculta-pipe`, `a`, `default` | Expression pipeline: `name = prim \| op \| op` with multi-line `\|`, macros (`def name(p1, p2=default) = expr`; a `def` may not take a core name such as `box`, `cut` or `sin`, but one named like a later built-in such as `limb` or `bone` replaces it, with a warning), list comprehensions (`[expr for i in range(n)]`, 1/2/3-arg `range`, `[expr for x in xs]`, `[expr for (x,z) in pairs]`), list concatenation (`[..] + [..]`), arithmetic (`+ - * / // % sqrt sin cos tan asin acos atan atan2 abs deg rad floor ceil round min max clamp pow rand len sum pi`, see [Expression maths](#expression-maths)), keyword arguments, and coordinate lists `at=[(x,y,z), ...]`. | `grammar/sculta_pipe.gbnf` (`spec --gbnf`) |
| `Sculta-DSL` (compact) | `compact`, `dsl`, `sculta-dsl`, `b` | Line-oriented imperative statements (`new`, `add`, `sub`, `int`, `bev`, `shl`, `ext`, `ins`, `subdiv`, `mov`, `rot`, `scl`, `z0`, `mir`, `del`, `ckpt`, `rb`, `undo`, `units`). | Built-in EBNF (`spec --dialect compact`) |

## Expression maths

Every expression in `Sculta-Pipe` can use these, inside `at=[...]` comprehensions as well as in scalar assignments.

| Name | Meaning | Error |
| --- | --- | --- |
| `a // b` | Floor division has the same precedence as `*`, `/` and `%`. For example, `-7 // 2` gives `-4`. Start comments with `#`. | Zero divisor or non-finite result |
| `a % b` | Floored remainder, as in Python: the result has the sign of `b`, so `-1 % 3` is `2`. Binds like `*` and `/`. | `b` is `0` |
| `floor(x)`, `ceil(x)` | Largest whole number not above `x`, smallest not below it. | - |
| `round(x)` | Nearest whole number; halves go away from zero (`round(2.5)` is `3`, `round(-2.5)` is `-3`). | - |
| `min(a, b, ...)`, `max(a, b, ...)` | Smallest or largest of two or more numbers. Bare `min` and `max` are still selector keywords, as in `align(z, min)`. | Fewer than two numbers |
| `clamp(x, lo, hi)` | `x` held inside `[lo, hi]`. | `lo > hi` |
| `"tile_" + i` | When either operand is a string, join strings and numbers from left to right. Use parentheses for arithmetic, as in `"tile_" + (i + 1)`. | Invalid operand or more than 16 MiB of combined join results in one evaluation |
| `len(xs)` | Count the top-level items in a list or the Unicode scalar values in a string. | The input is neither a list nor a string |
| `sum(xs)` | Add the numbers in a list from left to right. An empty list gives zero. | The input is not a numeric list or the total is non-finite |
| `pow(base, exp)` | `base` raised to `exp`. | A result that is not finite, such as `pow(-8, 1/3)` |
| `rand(i, seed=0)` | A number in `[0, 1)` fixed by `i` and `seed`. It has no state, so the same whole-number arguments give the same number on every run, platform and call order; use the loop index and a literal seed, as in `rand(i, 7)`. | `i` or `seed` is not a whole number from `-2^32` to `2^32` |

A zero result is always `0`, never `-0`, and a result that is not finite is an error.
Pass one input to `len` or `sum`, either by position or with the keyword `xs=` or `list=`.
For example, `p = box(len([1,2,3]), sum([1,2,3]), len("abcd"))` builds a 3 × 6 × 4 box.

`sin`, `cos`, `atan2` and `pow` come from the platform maths library and can differ in the last bit between native and WASM.
`floor`, `ceil`, `round` and `%` of such a value can therefore differ between the two when it sits exactly on a boundary, as in any language that uses the platform library.
`rand` takes whole numbers so that passing such a value straight in fails with an error on at least one of the two instead of moving a part; a whole number computed from it, for example with `round` or a subtraction, can still differ.
`rand` is SplitMix64 over the IEEE-754 bits of both arguments, with `-0` taken as `0`: `(mix(bits(i) ^ mix(bits(seed))) >> 11) / 2^53`.

```text
tiles  = box(0.9, 0.9, 0.1, at=[(i % 3, floor(i / 3), 0) for i in range(12)])
apples = sphere(0.04, at=[(0.3 * rand(i, 1), 0.2 * rand(i, 2), 0.04) for i in range(21)])
```

## Core `Sculta-Pipe` primitives

| Primitive | Signature | Notes |
| --- | --- | --- |
| `box` | `box(sx, sy, sz, at=, z0=)` | Centered at origin unless `at` or `z0` is given. |
| `cyl` | `cyl(r, h, segs=32, axis=z, at=, z0=)` | `segs=6` places vertices at `k * 60` degrees. |
| `cone` | `cone(r0, r1, h, segs=32)` | Tapered frustum or cone when `r1=0`. |
| `sphere` | `sphere(r, segs=32, rings=)` | Closed watertight UV/polyhedral sphere. `segs` sets the longitude sectors and `rings` the latitude bands (default `max(segs/2, 12)`, range 3-48), so `sphere(r, segs=6, rings=4)` gives a low-poly ball. |
| `icosphere` | `icosphere(r, subdiv=1)` | Closed watertight icosphere: an icosahedron with every triangle split into four per subdivision level and the new vertices pushed out to `r`. `subdiv` 0-5 gives `20 * 4^subdiv` near-equal triangles (20 to 20,480) with no poles. Compact syntax is `new p ico 1 2` for radius 1 and level 2. Both dialects reject negative, fractional and over-limit levels. |
| `torus` | `torus(R, r, segs=32, rings=)` | Major radius `R`, minor tube radius `r`. `segs` sets the segments around the ring (range 3-96) and `rings` the segments around the tube (default `max(segs/2, 12)`, range 3-48), so `torus(R, r, segs=6, rings=4)` gives a low-poly ring. |
| `terrain` | `terrain(size=(x, y), cells=(64, 64), noise=[(frequency, height), ...], ridged=false, seed=0, skirt=1, heightmap=, heights=, anchor=, reach=, at=, z0=)` | Height field ground centred on the origin, `cells` grid cells split into two triangles each (at most 250,000 cells). `heightmap=` also reads a survey: a GeoTIFF with one height per point, or a text file with a line `x y z` in metres per grid point. `size` and `heights` then come from the file and `cells` from its number of points, up to the limit; points without a height are filled in from their neighbours, with a warning. Give `size` for a GeoTIFF in degrees. Scattered soundings must be gridded first. Each noise layer adds up to `±height`; `ridged=true` gives sharp crests. UVs are in metres. `skirt` is the depth of walls and base below the lowest point; `skirt=0` leaves an open sheet, which needs `--no-strict`. Shape it with `flatten(path=, width, z, falloff=)` (exactly `z` within `width/2` of the path), `raise(at=, radius, height)` and `dig(at=, radius, depth)`, colour it with `ground_color(low=, high=, steep=, slope=(25, 40))` (writes `COLOR_0`), and read a surface height with `ground_z(ground, x, y)`. Shaping and `ground_z` work along Z, so turn a terrain about Z only. `heightmap="hills.png", heights=(black, white)` reads the ground from an image stretched over `size`: the corner pixels sit on the corners, the top row is the +Y edge, and a smooth spline runs between pixels. PNG (8 or 16 bit; use 16 bit to avoid terraces) or JPEG, grey or colour (read as luminance, no gamma conversion), at most 8192 pixels per side, 16,785,409 pixels and 64 MiB; noise layers add to it. An image much finer than `cells` is point sampled, so shrink it first. The file is read under the same rules as `load()`. Image reading needs the native `sculta` binary (the `textures` feature of `sculta-core`), so it is not available in the WASM build. `anchor=(x, y)` keeps the cell count and `size` but makes cells finest at that point, such as under the camera, and wider with distance: a cell `reach` away (default a tenth of the shorter side) is twice as wide as one at the anchor. The point is in the terrain's own coordinates, before `at=` and `rot=`. Grid lines stay straight, so cells level with the anchor in one direction are long and thin far away. |
| `revolve` | `revolve([(r, z), ...], segs=32)` | Lathe profile around Z. Open profiles close to `r = 0`. For a hollow ring, repeat the first point as in `revolve([(5,0),(10,0),(10,5),(5,5),(5,0)])`. `segs` ranges 3-128, so a low count gives a faceted solid (`segs=5` is five-sided). |
| `arc_tube` | `arc_tube(center=(x, y, z), rx=, rz=, start=-90, end=90, r=0.08)` | Swept tube along an XZ elliptical arc (degrees). |
| `tube` | `tube([(x, y, z), ...], r=0.08)` | Circular tube along a 3D polyline or `bezier()`/`nurbs()` path. `r=[0.1, 0.06, 0.01]`, one radius per point, tapers it (horns, roots, tentacles). `r=[(a0, b0), (a1, b1), ...]` gives an oval section per point: `a` is the half-width across the path and `up`, `b` the half-height along `up=(x, y, z)` (default `(0, 0, 1)`), so a bent limb keeps its wide side where `up` puts it. |
| `extrude2d` | `extrude2d([(x, y), ...], z0, z1, holes=)` | Watertight 2D polygon extrusion with optional inner hole loops. |
| `pipe` | `pipe(ro, ri, h)` | Hollow cylinder (outer radius `ro`, inner radius `ri`); `segs=32`, range 3-128. |
| `gear` | `gear(teeth, module=1.0, h=1.0, pressure_angle=20, bore=0)` | Involute spur gear with tooth 0 on `+X`. Use center distance `m*(z1+z2)/2` and rotate the second gear by `180/z2` degrees for even `z2` or zero for odd `z2`. The 32-sided bore rotates with the gear. For a flush fit, rotate `cyl(bore, h)` by the same angle. Offsets of a whole facet (11.25°) also align. Otherwise use a smaller shaft to avoid `PART_INTERSECTION`. |
| `loft` | `loft([(z, [(x, y), ...]), ...])` | Equal-size profiles connect their original corners directly. With different vertex counts, `segs` (default 24, range 8–128) sets the ring size. Shorter profiles gain points along edges, longer ones are resampled by perimeter and may lose corners. Use `exact=true` to reject mismatched counts. |
| `thread` | `thread(r0, r1, pitch, turns)` | Helical screw thread solid (`r0`/`r_minor`, `r1`/`r_major`). |
| `sweep` | `sweep(profile2d, path3d, scale_end=1.0, scale=, up=, twist=0.0, closed=false)` | Parallel-transport 3D rail sweep with optional taper and twist. `scale=` is a list with a number or a `(width, thickness)` pair for each path point, or fewer spread evenly along the path. `up=(x,y,z)` keeps the profile's +y side facing that way at every point, so a flat spiral stays flat. |
| `text3d` | `text3d("TEXT", height=0.5, depth=0.1)` | Watertight 3D extruded vector text (`size=` alias supported). |

## Core `Sculta-Pipe` operators and queries

| Category | Operators |
| --- | --- |
| Booleans | `add(b, at=)`, `cut(b, at=)`, `intersect(b)` (`at` accepts `(x,y,z)` or `[(x,y,z), ...]`), `cut(b, k=0.05)` (soft hollow, see below) |
| Patterns and symmetry | `mirror(x\|y\|z)`, `array(n, step)` / `pattern_linear(n, step)`, `radial(n, r=, axis=z)` / `pattern_radial(n, r=, axis=z)` |
| Topology modifiers | `shell(t, open_top=true)`, `subsurf(levels=1, crease=false)`, `bevel(edges, w, segs=1)`, `extrude(faces, d, along=)`, `inset(faces, amt, depth=0)` |
| Transforms and placement | `move(x, y, z)`, `rot(rx, ry, rz)`, `scale(sx, sy, sz)`, `align(x\|y\|z, min\|center\|max, val)`, `on(base, gap=0)`, `align_z0(z)` |
| Materials | `mat(name, color=(r, g, b[, a]), metallic=0.0, roughness=0.5, alpha=1.0, emissive=(r, g, b), emissive_strength=1.0, transmission=0.0, ior=1.5, double_sided=false, texture=, tile=, texture_size=, seed=, faces=)` ([textures](../textures.md)), `color(r, g, b[, a], alpha=)` (display sRGB converted to linear RGB in glTF `.glb` export) |
| Export pivots & smoothing | `pivot("origin"\|"center"\|"base")` and `smooth(50)` / `flat()` as bare statements set scene export defaults (parts are auto-smoothed at 35 degrees otherwise); `part \| pivot("base")` or `part \| pivot((x, y, z))` sets one part's glTF node origin |
| Queries, state, and units | `clearance(a, b)`, `section(part, z)`, `units("m\|cm\|mm\|um\|in\|ft")`, `checkpoint(tag)`, `rollback(tag)`, `undo()`, `del(name)` |

> **`on(base, gap=0)` is a Z-only, absolute placement.** It sets the part's lowest point to `base`'s highest point plus `gap`, and leaves the part's own X/Y untouched — it does **not** centre the part on `base`. Chain `| move(x, y, 0)` afterwards to offset or centre it. Because the placement is absolute, a part authored at `z=100` and one authored at `z=-100` land in the same place.

### Operators not listed above

Each form below ran under `sculta eval --strict` (binary 0.4.6) unless its row says it came from code or spec text.

| Operator | Form | Notes |
| --- | --- | --- |
| `sheet` | `sheet(rows, thickness=0.1)` | A grid of `(x,y,z)` points, one list per row, closed into a thin solid. Two rows of two points gave 8 vertices, 6 faces and `WT=ok`. |
| `mesh` | `mesh(points=[(x,y,z), ...], faces=[[0,1,2], ...])` | Your own points and faces, counter-clockwise seen from outside, at most 200,000 of each. An open one needs `--no-strict`, and `cut` needs it closed. |
| `hull` | `part \| hull()` | Convex hull of the part. `icosphere(1, subdiv=2) \| hull()` gave `tags: hull(320)` with `WT=ok`. |
| `retopo` | `part \| retopo(faces=2000, iterations=6, crease=40, quads=false, loops=, detail=)` | Rebuilds to a triangle budget on the original surface. `box(2,2,2) \| retopo(iterations=1)` reported `12 -> 2000 triangles`. |
| `blend` | `part \| blend(other, k=0.05, radius=, smooth=, voxel_size=0)` | Blends solids through a signed distance field. `k` defaults to 0.05; `k=[k0, k1, ...]` gives one width per mesh in a list form, where `k[i]` is the width where mesh `i` joins the ones before it (`k[0]` has nothing before it, so it has no effect) (`crates/sculta-lang/src/pipeline.rs:5285`). `sphere(1) \| blend(sphere(1, at=(1.5,0,0)), k=0.3)` gave one part, `WT=ok`, spanning x -1.00 to 2.50. Pieces may overlap and cross freely. A wall thinner than a voxel is thinned out or dropped instead of stopping the build, crumbs and pinholes of up to 27 grid points are removed, and a warning says how much of the surface was lost. `--max-faces` allows a finer grid. |
| `offset` | `part \| offset(d, clip=, round=, voxel_size=)` | Offsets a closed part by `d` through an SDF. `sphere(1) \| offset(0.2)` gave bounds of ±1.20 with `WT=ok`. |
| `paint` | `part \| paint("dot", at=, dir=, up=, size=, color=)` | Surface decals, tagged `paint`. Shapes are `dot`, `oval`, `ring`, `stroke`, `arc` and `polygon`; `stroke` takes `points=[(u,v), ...]` and `width=`. `dot` and `stroke` ran with `WT=ok`. |
| `layer`, `mask` | `part \| unwrap() \| layer("steel") \| layer("paint", color=(r,g,b)) \| mask("edge_wear", invert=true)` | A material in layers, baked into one texture when the script ends. See [textures.md](../textures.md#layers-paint-wear-and-dirt). |
| `decal`, `lettering`, `line` | `part \| unwrap() \| decal("logo.png", at=, dir=, size=)`, `\| lettering("TEXT", at=, dir=, size=, font=)`, `\| line([(x,y,z), ...], width=, smooth=)` | A picture, text or stripe in the texture, without new faces. See [textures.md](../textures.md#logos-lettering-and-lines). |
| `vcolor`, `bake_color` | `part \| vcolor(color=, low=, high=, axis=z, sun=, shadow=, ambient=, steps=, ao=, faces=, multiply=)`, or as a brush with `at=, radius=, strength=, hardness=, flat=, mirror=` | Per-corner vertex colours. `low=` and `high=` must be given together: `vcolor(low=(0,0,0))` errors. `bake_color` is the same arm (`pipeline.rs:5224`). `bake_color(sun=(0,0,1), shadow=(0.2,0.2,0.2), ambient=0.3, steps=2, ao=0.5)` ran. |
| `lod` | `part \| lod(ratio=0.5)` | Alias of `decimate` (`pipeline.rs:3357`). `box(2,2,2) \| lod(ratio=0.5)` gave 5 vertices. |
| `decal_anchor` | `decal_anchor("part", name=, size=(w,h), at=(x,y,z), normal=, up=, mode=)` | Statement form. `size` takes a tuple: `size=0.5` in the pipe form is rejected. `decal_anchor("p", name="dec", size=(0.5,0.5), at=(0,0,1), normal=(0,0,1))` ran. |
| `uv_project` | `part \| uv_project(rect=(u0,v0,u1,v1), faces="top", project="planar", axis=, origin=, rotate=, flip=, fit=)` | Puts chosen faces into a UV rectangle. `box(2,2,2) \| uv_project(rect=(0,0,1,1), faces="top", project="planar")` ran. `project` also takes `box`, `cylinder` or `sphere` (spec text in `crates/sculta-lang/src/lib.rs`, topic `uv`). |
| `inst` | `inst(proto, at=[(x,y,z), ...], rot=, scale=, group=, name=)` | Placed copies of one part. `inst(b, at=[(0,0,0),(2,0,0)], name="peg")` reported `instances: 2 (1 proto: peg x2)`. The prototype must be a mesh variable: `inst("p", ...)` is rejected with `expected mesh`. |
| `marker` | `marker("name", at=(x,y,z), rot=(rx,ry,rz), bone="Bone")` | Statement. With `bone`, `eval --rigged` parents the empty node to that bone. Ran without error (`pipeline.rs:3331`). |
| `collider` | `collider("part", n=4, name=)` | Statement. Splits a part into up to `n` convex hulls named `part_0_convcolonly`, `part_1_convcolonly`, and so on; `n` is 1 to 64. `collider("p", n=2)` produced `p_0_convcolonly` and `p_1_convcolonly`. A mesh (not a part name) needs `name=`. |
| `acanthus` | `acanthus(length, width=0.6*length, lobes=4, fingers=5, curl=150, thick=)` | Leaf with fans of pointed, ridged fingers on both sides of a rib, carved on the back too; `curl` degrees roll the tip over to the front, so it ends lower than `length`. |
| `volute` | `volute(r, turns=2.5, width=, depth=0.3*r, stem=r)` | Scroll with a hollow face and raised rims around an eye; its stem stands on the right. `width` is as wide as the turns allow when left out. |
| `rosette`, `egg_dart`, `beading` | `rosette(petals=6, r=1, depth=0.4*r)`, `egg_dart(n, width, height=1.2*width, depth=0.4*width)`, `beading(n, r, reels=2)` | A flower, and two repeating bands along X. `egg_dart` is `n*width` long and joins up end to end. |
| `fits` | `fits(["head_1", "head_2"], ["body_*"], ..., min=0)` | Statement for kits. Checks every part of one list against every part of the other lists; `*` stands for any text. A pair fails when it overlaps, or is closer than `min`; touching is fine at `min=0`. The message names up to 12 pairs, worst first, with the overlap's depth, volume and place. An error in a strict build, a warning otherwise. |
| `split` | `split("part", axis=z, at=, pins=2, pin_r=, pin_h=, clearance=, wall=, name=)` | Statement. Cuts a closed part across an axis and replaces it with `part_a` (low side, with pins) and `part_b` (with holes). `at` is a coordinate, the middle when left out. Pins go where there is solid all around them, as far apart as possible; `pins=0` is a plain cut. Without sizes: `pin_r` is 2% of the part's diagonal, `pin_h` 2.5 times and `wall` 0.5 times that radius, `clearance` 5% of it. For printing, set `clearance` yourself (0.15 mm is a usual start). |
| `snap_ball`, `snap_socket` | `snap_ball(r, neck=1.6*r, neck_r=0.7*r, slot=0.4*r)`, `snap_socket(r, neck=, neck_r=, clearance=0.04*r, lip=0.09*r)` | A push-fit joint. Add the ball to one part and cut the socket from the other, with the same `at=` and `rot=`: z = 0 is where the parts meet and +z points into the part with the socket. `lip` is how much narrower the mouth is on each side, which is the click. Cutting a socket warns when the wall around it is thin. The sizes have not been test-printed. |
| `snap_test` | `snap_test(r, step=, ...)` | A plate with one ball and three sockets, with `step` less, the same and `step` more clearance (one, two and three notches). Print it before the whole set. |
| `fracture` | `fracture("part", n=8, seed=0, name=, inner=, inner_roughness=, at=, grain=, stretch=, pattern="voronoi"\|"radial")` | Statement, not a pipe op: `box(2,2,2) \| fracture(...)` is rejected as an unknown op. Splits the part into Voronoi chunks (`pattern="radial"` breaks a pane like glass) `part_frag0`, `part_frag1`, ... with their own inner material. `fracture("rock", n=6, seed=1)` gave 7 parts. `n` is a whole number from 2 to 64 (`crates/sculta-core/src/fracture.rs:19`). A mesh needs `name=`. |
| `features` | `features(mesh)` | Query: compact CAD facts (planes, symmetry, wall thickness). `features(p)` on a box printed `sym=XYZ wall_min=2.000`. A part name string is rejected with `expected mesh`. |

The rig operators (`bone`, `bind`, `pose`, `key`, `spin`, `reach`, `limit`, `weight`, `spring`) are listed in the topic table as `rig`, `motion` / `motion_pose` as `motion`, and `animal_rig` as `animal`.

### Behaviour notes and other commands

- **Colour, alpha, metallic and roughness are 0..1.** `mat()` and `color()` take colour and alpha in 0..1, not 0-255. An out-of-range value warns and is clamped (`pipeline.rs:4616` for `mat`, `:4727` for `color`, `:4628` for `metallic` and `roughness`). `box(2,2,2) | mat("x", color=(255,0,0))` warns `colour/alpha [255.0, 0.0, 0.0, 1.0] outside 0..1 is clamped; colour channels are 0..1, divide 0-255 values by 255`. `mat("x", metallic=1.4, roughness=-0.2)` warns once for each value.
- **`text3d` warns about lowercase.** `text3d("Hello")` warns `lowercase letters in "Hello" are drawn as capitals (the built-in font has capitals only)` (`pipeline.rs:3722-3726`). `text3d("HELLO")` gives no such warning.
- **`wrap` lays a flat part around the Z axis.** Model it facing the front: X runs around the surface, Z along the profile from its first point, and what stands towards you (-Y) stands off the surface. `y = 0` lies on the surface and `x = 0` stays at the front. `wrap(2)` is a cylinder of radius 2; `wrap(profile=[(r, z), ...])` any turned shape, and the profile may curl over past vertical. Long edges are cut first (`segs=96` to a full turn). A part wider than once around, or thick enough to reach the axis, is refused.
- **`deform("bend")` keeps each shell's orientation.** `deform_simple` records each shell's signed volume before and after the bend and flips any shell whose sign changed (`crates/sculta-core/src/deform.rs:1132-1135`, `:1215-1221`). `box(1,1,6) | add(box(1,1,6, at=(3,0,0))) | deform("bend", axis="z", angle=90)` has two shells, both positive, with `vol=11.923`, about twice the single-shell `5.962`.
- **`cut(b, k=)` is a smooth subtraction, and it rebuilds the whole part.** It is `smax(part, -b, k)` on a voxel grid, so the rim of the hollow is rounded over about `k` where the hard `cut` leaves an edge. Use it for eye sockets, nostrils and the gap between toes. Like `blend`, the result is a new surface from the grid: sharp edges everywhere soften by about one voxel, UVs, vertex colours and face tags are dropped (the faces are tagged `sdf`), and the triangle count rises a lot (a 1 m box cut by a 0.3 m sphere at `k=0.05` gave 22066 faces). Set the grid with `voxel_size=` (only with `k=`; the default is about `min(size/100, k/2)`). A part with a piece thinner than the voxel loses it, and a warning gives the share lost. `k` must be > 0 (`k=0` is an error: leave `k` out for the exact hard cut). Without `k` nothing changes. `at=` and a list of cutters are one pass (their union). The soft cut is watertight, and the result never grows past the part. Walls from a cutter with no colour take the part's first colour, as in a hard cut. `k=` and `voxel_size=` are accepted by `cut`, `sub` and `diff` only.
- **`cut()` with an axis-aligned box.** If the operand is watertight and the cut box is a closed box that is wider than the operand on two axes and crosses one face of it, `cut` uses the same exact half-space clip as `bisect` (`crates/sculta-core/src/remesh.rs:824-860`, called from `crates/sculta-lang/src/pipeline.rs:4271`). Any other case uses the general Boolean. `box(4,4,4) | cut(box(6,6,2, at=(0,0,2)))` and `box(4,4,4) | bisect(normal=(0,0,1), offset=1.0)` return the same part, `V=12 F=20 vol=48` with `bisect_cap` tags.
- **bake-maps (`sculta-gamedev`).** `sculta-gamedev bake-maps model.sculta --out folder [--high finer.sculta]` writes ray-traced occlusion, curvature, thickness, position and normal maps for an unwrapped model ([textures.md](../textures.md#maps-of-a-models-shape)).
- **bake-light (`sculta-gamedev`).** `sculta-gamedev bake-light room.sculta --out room_baked.glb --png atlas.png` bakes lighting and ambient occlusion into a UV atlas. `--bounces N` counts diffuse bounces as Cycles does: default 4, range 1 to 16 (`crates/sculta-gamedev/src/light.rs:54-56`, `:84`, `:757`; usage text in `crates/sculta-gamedev/src/main.rs:739`). `--bounces 1` gives the old one-bounce result (commit `97ab5b9`). The gamedev binary is not in the scratch build, so this command was not run here.

## Group origins in scene GLBs

```text
stand = box(0.3,0.2,0.4, at=(2,0,0.2)) | group("desk/monitor", pivot="base")
screen = box(0.8,0.05,0.5, at=(2,0,0.65)) | group("desk/monitor")
```

Equivalently, assign both parts after creating them with `group("desk/monitor", ["stand", "screen"], pivot="base")`.
Export with `--scene` to turn the monitor around (2, 0, 0) in a viewer.
The last explicit `pivot=` sets the whole path until changed, even if members change.
Omitting it leaves the setting alone.

- `"origin"` clears the override, restoring the imported frame or the world origin for a plain group.
- `"center"` and `"base"` use the centre or bottom centre of the world-axis bounding box of all descendant parts and instances at export.
- `(x, y, z)` sets a world point in model units, for example a door hinge.

Group origins change only the exported translations.
Children keep their world positions and part pivots, and group pivots alone allow mesh sharing.
`load_scene()` bakes transforms into geometry.
To preserve rigid parent frames as well, use `load_scene("cabinet.glb", frames=true)`.
Mesh edits still use world coordinates.
A group pivot changes the world point while keeping the imported axes.
Use `pivot=(0,0,0)` to request the world origin explicitly.
Each placement is written relative to its current parent, so changing a hinge leaves other groups and meshes in place.
New groups start at the world origin with world axes.

Frames and pivot settings stay on empty paths for reuse until reset or rollback.
A default `load_scene` clears imported frames and their overrides on incoming group paths, including shared ancestors.
Plain authored pivots are unaffected.
A framed import with a conflicting frame on the same path fails.

Use distinct group paths of named, mesh-free parents with rigid TRS or matrix transforms.
Anonymous parents, names containing slashes, scaled, mirrored or sheared groups and GPU-instanced inputs are unsupported with `frames=true`.
Mesh origins and animation are not preserved.

## Semantic selectors

| Selector kind | Built-in selectors |
| --- | --- |
| Edge selectors (`bevel`) | `vertical`, `horizontal`, `top_rim`, `bottom_rim`, `outer_rim`, `sharp`, `sharp:<deg>`, `boundary`, `all` |
| Face selectors (`extrude`, `inset`, `mat`) | `top`, `bottom`, `front`, `back`, `left`, `right`, `sides`, `all`, `"tag:<name>"` |

- `all` and `horizontal` skip edges that lie flat inside one plane (under 2 degrees), such as the triangle edges a boolean leaves behind. `bevel("all", w)` therefore bevels the same edges on a plain box and on one with a hole.
- `top_rim`, `bottom_rim` and `outer_rim` bevel the outline only. A warning says when hole rims were skipped; use `between(top, sides)` to include them.
- `inset` treats neighbouring selected faces in one plane as a single surface, so a face with a hole gets one border around the outline and one around the hole.

A bare direction word selects faces by their normal (`front` is -y, `back` is +y), not by tag. `"tag:<name>"` (quoted) selects the faces carrying that tag. This matters for `sheet`, which tags its two large faces `front` and `back` whichever way they point: use `"tag:front"` or `"tag:back"` for them. `eval` warns when `front` or `back` picks other faces than the tag of that name, unless the part also has `left` or `right` tags, as a box does.

`extrude(faces, d)` moves all selected faces one way, along their average normal; faces whose normals cancel (`sides` of a box, `rim` of a `sheet`) are rejected. `extrude(faces, d, along=normals)` moves each vertex along the normals of the selected faces around it, mitred so every selected face moves out by `d` (`d > 0` only): `box(1,1,1) | extrude(sides, 0.1, along=normals)` is 1.2 x 1.2 x 1.

## Progressive `spec_topic` domains

Query via `sculta spec --topic <name>`, `npx sculta-3d spec --topic <name>`, `GET /spec?topic=<name>`, `getSpecTopic(name)`, or MCP `inspect({ topic })`.

| Topic | Aliases | Exposed operators / behavior |
| --- | --- | --- |
| `deform` | `deform` | `solidify(t, offset=-1.0, open_top=false)`, `wrap(r)` or `wrap(profile=[(r,z),...], segs=96)`, `deform("bend"\|"twist"\|"taper", axis=, angle=, factor=, subdivs=)`, `deform("curve", path=, axis=)`, `deform("lattice", corners=[8 Vec3 points in (x,y,z) bit order])`, `deform("noise", amount=0.2, scale=1, octaves=4, seed=0)` (pushes vertices along their normals; subdivide first, as in `box(2,2,2) | subdiv(1) | deform("noise", amount=0.1, scale=1, octaves=2, seed=3)`, which runs with `WT=ok`) |
| `curves` | `curves` | `bezier([(x,y,z), ...], segs=24)`, `nurbs([(x,y,z), ...], degree=3, segs=32, weights=)`, `extrude2d(outer, z0, z1, holes=...)`, `sweep(profile2d, path3d, scale_end=1.0, twist=0.0, closed=false)` |
| `uv` | `uv`, `normals` | `smooth(angle=35, weighted=true)`, `flat()`, `unwrap(angle=45, margin=0.01)`, `decimate(ratio=0.5, faces=)` |
| `remesh` | `remesh` | `remesh(voxel_size=0.0)` (`0` = auto `diag/28`), `bisect(normal=(0,0,1), offset=0.0, clear_inner=false)`, `load("path.glb\|obj\|stl", yup=)` |
| `scene` | `scene` | Multi-object scene graph export & rendering (`--scene` in CLI, `scene: true` in MCP `export` for `.glb`, `.blend`, `.obj`, `.3mf`, `.stl`, `.step`, `.png`, and `.svg`, `exportSceneBytes(format)` in JS/TS); `_`-prefixed locals and `del("name")`. |
| `motion` | `motion` | Ready-made humanoid clips: `motion("clip", "pack/Name", at=, speed=, start=, end=, mirror=, in_place=, bones=)` retargets a built-in clip, or one from a skinned humanoid `.glb` (`from="Clip"`), onto the script's rig; `motion_pose("pose", "pack/Name", t, mirror=, bones=)` stores one moment as a named pose. The rig needs humanoid bone names. The built-in clips are in native builds only, not in the WASM one. |
| `animal` | `animal` | `animal_rig(spine=, neck=, head=, jaw=, ear=, tail=, front=, back=, wing=, fin=, dorsal=)` makes a skeleton from the joints of an animal's left side; `motion("walk", "land/Walk")` and the other `land/`, `air/` and `sea/` clips run on it, in native and WASM builds. |
| `rig` | `rig` | Skeleton and animation: `bone("Name", "Parent", (hx,hy,hz), (tx,ty,tz))`, `bind("part", "Bone" \| ["A","B"] \| "all", smooth=12)` (`"all"` seeds weights on the nearest bone and smooths them over the surface), `bind("part", from="body")` for clothing, `pose`, `key`, `spin`, `reach`/`reach_key`, `limit`, `weight`, `spring`. Full text: `sculta spec --topic rig`. Ran OK with bones defined: `bone`, `bind("p", "all", smooth=12)`, `bind("p", ["root","arm"])`, `pose`, `spin`, `limit`. |

## Invariant metrics (`MeshInvariants`)

| Field | Observation key | Strict requirement |
| --- | --- | --- |
| `watertight` | `WT=ok` / `WT=OPEN` | Must be `true` (`boundary_edges == 0` and every undirected edge shared by 2 half-edges). |
| `non_manifold_edges` | `NM=0` | Must be `0`. |
| `boundary_edges` | `B=0` | Must be `0`. |
| `consistent_winding` | Included in `ok` | Opposite half-edge orientation across shared edges. |
| `nan_verts` | Included in `ok` | Must be `0` (all vertex coordinates finite). |
| `degenerate_faces` | Included in `ok` | Area below `1e-12` or fewer than 3 vertices. |
| `volume`, `surface_area` | `vol=...` | Positive volume; compactness `volume / surface_area^1.5 >= 1e-9` (`MIN_COMPACTNESS`). |
| `verts`, `faces`, `genus` | `V=`, `F=`, `g=` | Reported for every named part along with `bbox`, `size`, and `tags`. |

## Unit conversion table (`crates/sculta-core/src/units.rs`)

| Symbol | Accepted aliases (case-insensitive) | Meters per unit | 3MF `model/@unit` |
| --- | --- | --- | --- |
| `um` | `micron`, `microns`, `micrometer`, `micrometers`, `micrometre`, `micrometres` | `1e-6` | `micron` |
| `mm` | `millimeter`, `millimeters`, `millimetre`, `millimetres` | `1e-3` | `millimeter` |
| `cm` | `centimeter`, `centimeters`, `centimetre`, `centimetres` | `1e-2` | `centimeter` |
| `m` (default) | `meter`, `meters`, `metre`, `metres` | `1.0` | `meter` |
| `in` | `inch`, `inches` | `0.0254` | `inch` |
| `ft` | `foot`, `feet` | `0.3048` | `foot` |

## Export and import formats

Import and export support are tracked separately below for core Sculta (`sculta`, `sculta-mcp`, `sculta-3d`, `sculta-server`):

| Format | Extension | Import (core) | Export (core) | Unit handling | Axis / notes |
| --- | --- | --- | --- | --- | --- |
| Binary glTF 2.0 | `.glb` | Yes (`load()`, `inspect`) | Yes (`--out`, `--scene`) | Scaled to meters (`meters_per_unit()`) on export; converted back to scene unit on import | Y-up ↔ Z-up conversion, PBR material factors, optional `TEXCOORD_0` UVs generated via `unwrap()`; supports multi-node `--scene` / `scene: true`. See the round-trip matrix below. |
| Wavefront OBJ | `.obj` | Yes (`load()`, `inspect`) | Yes (`--out`, `--scene`) | Raw model units (format has no unit field) | Polygons/triangles. Export writes corner normals (`vn`, following `smooth()` / `flat()`) and, if the part has them, UVs (`vt`). Import reads geometry only (`v`, `f`; LF, CRLF or CR line ends); supports multi-object `o <name>` `--scene` / `scene: true`. |
| Binary / ASCII STL | `.stl` | Yes (`load()`, `inspect`) | Yes (binary `.stl`) | Raw model units (format has no unit field) | Triangulated mesh; supports combined `--scene` / `scene: true`. |
| STEP AP214 | `.step`, `.stp` | No in core (opt-in `sculta-cad` crate) | Yes (`--out`, `--scene`) | Declares model unit in header | Lifts analytic B-Rep surfaces (`PLANE`, `CYLINDRICAL_SURFACE`, `CONICAL_SURFACE`, `SPHERICAL_SURFACE`, `TOROIDAL_SURFACE`) with exact analytic edges on tagged primitives/booleans, and falls back to watertight planar facets (`PLANE` faces) on untagged, imported, or deformed meshes; supports multi-solid `--scene` / `scene: true`. |
| 3D Manufacturing Format | `.3mf` | No | Yes (`--out`, `--scene`) | Declares `model/@unit` | Ready for modern 3D-printing slicers; supports multi-object `--scene` / `scene: true`. |
| PNG preview | `.png` | No | Yes (`--render`, `sculta render`; `-o out.png` also writes it) | Scale-invariant framed view | Pure-Rust software rasterizer (4-view `quad` default; single views `front\|back\|right\|left\|top\|iso`); supports `--scene` / `scene: true`. |
| DXF drawing | `.dxf` | No | Yes (`--draw`, `sculta draw`) | 1:1 in model units, named in the header | Views without hidden lines, or a cut with `--section`; layers for outline, edges, cut and dimensions |
| SVG blueprint | `.svg` | No | Yes (`--draw`, `sculta draw`; `-o out.svg` is rejected, so use `--draw`) | Dimensioned in model units | 3-view orthographic engineering drawing; supports `--scene` / `scene: true`. |
| Blender scene | `.blend` | No | Yes (CLI & MCP via local Blender bridge) | Scaled to meters via `.glb` bridge | Export-only: invokes a local Blender executable (`BLENDER_BIN` or `blender` on `PATH`) to import Sculta's `.glb` and save `.blend`; Sculta does not read existing `.blend` files. |
| Autodesk FBX | `.fbx` | No | No | — | Not supported directly; convert to or from `.glb` in Blender or your DCC tool. |

### What survives a `.glb` import → export round trip

Sculta exports `.3mf` for slicers. To load the geometry back into Sculta at the same scale, also export `.glb`. GLB stores positions in metres with 32-bit floating-point precision. Set the same scene unit before reloading (for example, `units("mm")`) to recover the original dimensions within rounding error.

`load("asset.glb")` imports geometry and supported material properties. The table shows which attributes survive a round trip and which Sculta regenerates.

| glTF 2.0 data | Imported on `load()` | Exported on `.glb` write | Notes |
| --- | --- | --- | --- |
| Positions & triangles (`POSITION`, `indices`, mode `4`) | Yes | Yes | Y-up converted to Z-up on import (legacy Z-up GLBs auto-detected; override with `yup=true\|false`), scaled between meters and `Scene.unit`, and vertices welded. |
| Node hierarchy, world transforms & `EXT_mesh_gpu_instancing` | Baked to world coordinates | Re-emitted per named part/instance | `load()` merges visual primitives into one part. `read_glb_parts()` splits them by visual node and skips `UCX_*` collision and `*_LOD1+` helper nodes. `load_scene()` keeps named ancestors as a `group()` path. A `--scene` export rebuilds those parents with identity transforms by default (see [group origins](#group-origins-in-scene-glbs)). Part names and generated instance names must be distinct. For example, a two-member `inst(..., name="peg")` reserves `peg_0` and `peg_1`. |
| PBR scalar/color factors (`name`, `baseColorFactor`, `metallicFactor`, `roughnessFactor`, `emissiveFactor`, `doubleSided`, `KHR_materials_emissive_strength`, `KHR_materials_transmission`, `KHR_materials_ior`) | Yes | Yes | Linear ↔ display sRGB conversion; `alpha < 1` exports `alphaMode: "BLEND"`. |
| Images (`baseColorTexture`, `emissiveTexture`, `normalTexture`, `metallicRoughnessTexture`, `occlusionTexture`, their `images` and `samplers`) | Yes, as PNG/JPEG bytes when sampled through `TEXCOORD_0` | Yes, unchanged | Images are copied, never decoded or resized. An image sampled through another UV set, stored outside the GLB, or in another format is dropped, and so is an image whose `KHR_texture_transform` differs from that of the first one kept. A material none of whose faces has UVs is written without its images; faces without UVs in a material that has some get box-projected UVs. |
| Normal map `scale` and occlusion map `strength` | Dropped | Not exported (glTF default, 1) | `load()`, `import()`, `load_scene()` and `load_solid()` warn about these, and about discarded images and extra UV sets on imported primitives. |
| UV coordinates (`TEXCOORD_0`) | Yes | Yes | Imported UVs are kept, with the `KHR_texture_transform` of the material's images applied to them; `\| unwrap(...)` replaces them with new LSCM UVs. |
| Normals (`NORMAL`) & tangents (`TANGENT`) | Dropped | Recomputed on export | By default, angle-weighted normals smooth edges under 35 degrees. Use `\| smooth(angle)` or `\| flat()` on a part. A standalone `smooth(...)` or `flat()` sets the scene default. Primitives with UVs get tangents, including those with imported UVs. Use `\| unwrap(...)` or `\| tangents(...)` to generate them. |
| Vertex colors (`COLOR_0`) | Yes | Yes, for parts that have them | `\| vcolor(...)` paints per-corner colors. Moving, rotating, scaling, `smooth()`, `mirror()`, `decimate()` and booleans (`add`, `cut`, `intersect`) preserve them. Booleans interpolate colors on split faces. Faces from an unpainted part keep their material color. |
| Skeletons, skin weights (`JOINTS_0`/`WEIGHTS_0`), morph targets & animations | Dropped, except by `load_rig()`, which keeps all but morph targets | Only with `--rigged` | Written from the script's `bone`, `bind`, `shape` and `key` lines. See [the CLI reference](cli.md#game-ready-characters). |
| Cameras & lights | Dropped | Not exported | Handled downstream in Blender or dedicated companion tools. |

Import safety budgets (`crates/sculta-core/src/import.rs`): 512 MB max file size, 2,000,000 faces per import (32 MB and 200,000 in `sculta-server`), 4,096 mesh instances, and 16,384 node visits.

A list of numbers or points (from `range()`, a comprehension or `+`) holds up to 10,000 items; a list of meshes holds up to 512. Comprehensions run up to 40,000 steps per evaluation, counting every `for` clause, and reading variables may copy up to 20,000,000 values. The server keeps 512 items and 8,192 steps. An evaluation allows 2,048 macro calls. The default statement limit is 4,096 (1,024 on the server). Macro calls can nest 16 deep. The parser allows 128 levels, or about 63 nested brackets or calls.

A primitive accepts up to 512 placements in `at=[...]`; `inst(shape, at=[...])` takes up to 10,000. Boolean batches allow 512 placed tools per call. For example, split a two-tool cut into calls with at most 256 placements each.

### Blender interoperability and companion boundaries

Sculta focuses on fast headless procedural solid/mesh modeling, strict-by-default manifold booleans, CAD/slicer exports, engineering blueprints, and lightweight studio previews:

- **Use Sculta** to construct parametric geometry, run CSG booleans/bevels/shells, verify watertightness and clearances, and export `.glb`, `.step`, `.3mf`, `.stl`, `.obj`, `.svg`, `.png`, or hand-off `.blend` files.
- **Hand off to Blender or companion tools** for opening/editing existing `.blend` scenes, rigging and skinning, keyframe animation, organic sculpting, image texture painting / map baking, and final path-traced rendering. See [`ROADMAP.md`](../../ROADMAP.md) for the companion-app boundary and the [Goal Planner guide](../../examples/goal-planner/README.md) for multi-engine pipelines (`Hullyeah` for mesh conditioning/colliders, `BoneDry` for rigging/animation, `Jolteon` for lighting/rendering).
