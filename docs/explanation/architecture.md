# Architecture

Sculta is organized as a single pure-Rust geometry and language core, surrounded by runtime surfaces (a native CLI, a stdio MCP server, a universal WebAssembly npm package, and an opt-in HTTP microservice) and by opt-in addon crates (shot rendering, game assets, 3D printing, and mechanical CAD). Every surface delegates parsing, execution, invariant verification, rendering, and export to the same underlying crates so a modeling script produces identical geometry regardless of where it runs.

## Ten crates, two membership tiers

The root `Cargo.toml` lists ten workspace crates. `default-members` holds four of them: `sculta-core`, `sculta-lang`, `sculta-cli`, and `sculta-mcp`. The other six sit outside `default-members`. One of them, `sculta-cine`, is still compiled into the default CLI because `sculta-cli` depends on it (`crates/sculta-cli/Cargo.toml`).

```mermaid
flowchart LR
  subgraph Default["default-members"]
    CORE["sculta-core (f64 PolyMesh, CSG, rig, exporters)"]
    LANG["sculta-lang (Pipe, DSL, GBNF, spec topics)"]
    CLI["sculta-cli (binary: sculta)"]
    MCP["sculta-mcp (stdio MCP, binary: sculta-mcp)"]
  end
  subgraph Opt["Outside default-members"]
    CINE["sculta-cine (shot renderer, sculta shot)"]
    SRV["sculta-server (HTTP, binary: sculta-server)"]
    WASM["sculta-wasm (cdylib for the npm package)"]
    GAME["sculta-gamedev (game assets, bake-light)"]
    PRINT["sculta-print (3D printing DFM, binary: sculta-print)"]
    CAD["sculta-cad (CAD and STEP import, binary: sculta-cad)"]
  end
  LANG --> CORE
  CLI --> CORE
  CLI --> LANG
  CLI --> CINE
  MCP --> CORE
  MCP --> LANG
  CINE --> CORE
  SRV --> CORE
  SRV --> LANG
  WASM --> CORE
  WASM --> LANG
  GAME --> CORE
  GAME --> LANG
  PRINT --> CORE
  PRINT --> LANG
  CAD --> CORE
  CAD --> LANG
```

The edges above are the non-dev `[dependencies]` entries of each crate's `Cargo.toml`. `sculta-core` depends on no other workspace crate.

### Default core (`default-members`)

- **`sculta-core`**: The double-precision (`f64`) polyhedral modeling kernel. It owns `PolyMesh` storage, semantic face/edge selectors, BVH-localized tolerance-guided CSG booleans with coplanar tie-breaking and perturbation retry, subdivision and bevel/shell/deform/curve/UV/remesh modifiers, the `Scene` transaction manager, `MeshInvariants`, the pure-Rust software PNG rasterizer and SVG orthographic drafter, the `Unit` model, and all native exporters/importers. It also holds the rig and posing code (`rig.rs`: bones, part binding, named poses, clips, forward kinematics), the rigged GLB writer (`rig_export.rs`), Voronoi fracture (`fracture.rs`), surface paint (`paint.rs`), and retopology (`retopo.rs`), as listed in `crates/sculta-core/src/lib.rs`.
- **`sculta-lang`**: The language front end. It implements the `Sculta-Pipe` pipeline dialect, the line-oriented `Sculta-DSL` compact dialect, the embedded GBNF grammar (`grammar/sculta_pipe.gbnf`), and the compiled core and on-demand topic specifications.
- **`sculta-cli`**: The native command-line binary (`sculta`). It wires terminal flags and exit codes onto `sculta-lang` and `sculta-core` (including the `.blend` Blender bridge in `sculta-core::export`). It also dispatches the `shot` subcommand to `sculta-cine` (`crates/sculta-cli/src/main.rs`) and implements pose and rigged export in `crates/sculta-cli/src/pose.rs`.
- **`sculta-mcp`**: The native stdio JSON-RPC 2.0 MCP server (`sculta-mcp`). It exposes four tools (`eval`, `inspect`, `tx`, `export`) and is designed to stay within the compact token budget set in `CONTRIBUTING.md`.

### Runtime surfaces (outside `default-members`)

- **`sculta-wasm`**: Compiles `sculta-lang` and `sculta-core` to `wasm32-unknown-unknown` using `[profile.wasm-release]` (`opt-level = "z"`, full LTO, single codegen unit, stripped symbols, plus optional `wasm-opt -Oz`). The zero-dependency npm package `sculta` wraps this module across three conditional entry points: `lib/workerd.mjs` (zero-boilerplate Cloudflare Workers), `lib/edge.mjs` (pure Web-standard Edge/browser loader with automatic trap-recovery cache eviction), and `lib/index.mjs` (Node.js/Bun/Deno with lazy local file loading).
- **`sculta-server`**: A zero-dependency, multi-threaded HTTP/1.1 worker microservice built with `[profile.static-release]` (`lto = true`, `codegen-units = 1`, `strip = "symbols"`; no `panic` override, so unwinding stays on for the per-request `catch_unwind`). While `Scene::new()` defaults to `allow_fs_import = true` and `max_statements = 4,096` for local CLI use (`crates/sculta-core/src/scene.rs:282,286`), `sculta-server` sets `allow_fs_import = false` and `max_statements = 1,024` (`crates/sculta-server/src/main.rs:254-255`), caps request bodies at 16 MiB (`:25`), runs a bounded worker queue of `workers * 8` (`:667`), and uses 15-second request read and write deadlines (`:27`, `:481`).

### Addon crates (outside `default-members`)

- **`sculta-cine`**: Depends only on `sculta-core`. A CPU visibility-buffer renderer for animated shots. It reads a shot file and its `.glb` models once, then renders every frame of a camera track with keyed part transforms in one process, with frames in parallel (`crates/sculta-cine/src/lib.rs:1-7`). It is reached through `sculta shot`, documented in `docs/shot.md`.
- **`sculta-gamedev`**: Depends on `sculta-core` and `sculta-lang` and ships its own binary (`sculta-gamedev`). It compiles scripts or GLB files into engine-ready assets: world-scale UV0 and lightmap UV1, MikkTSpace tangents, AO baked into `COLOR_0`, Forsyth vertex-cache ordering, convex colliders, LODs, sockets, Godot 4 `.tscn` and manifest sidecars, and a QA gate. Its subcommands are `compile`, `split`, `batch`, `lods`, `collider`, `rigged`, `bake-light`, `bake-maps`, `check`, and `presets`, plus `--mcp` for a stdio MCP server (`crates/sculta-gamedev/src/main.rs`, dispatch near line 1255).
- **`sculta-hellforge`** (by Echo-0-Code): Depends on `sculta-core`, `sculta-lang` and `sculta-gamedev` and ships its own binary (`sculta-hellforge`). It exports a script's parts onto the joints of an existing skeleton file for the HellForge mod loader, packs them into one atlas and checks the result ([`hellforge.md`](../hellforge.md)).
- **`sculta-print`**: Depends on `sculta-core` and `sculta-lang`. 3D printing DFM audit, orientation, heatmap, and slicer-ready `.3mf`/`.step` export (`crates/sculta-print/Cargo.toml`).
- **`sculta-cad`**: Depends on `sculta-core` and `sculta-lang`. Mechanical CAD, STEP/NURBS import, NURBS surfacing, CNC machinability DFM, and an ISO 286 tolerance plugin (`crates/sculta-cad/Cargo.toml`).

## Inside the transactional kernel

Every script evaluation flows through the same deterministic lifecycle inside `sculta-lang` and `sculta-core`:

```mermaid
flowchart LR
  P["Pipe / DSL Script"] --> PARSE["sculta-lang Parser + GBNF"]
  PARSE --> SNAP["Scene: Push O(1) Arc CoW Snapshot"]
  SNAP --> EXEC["PolyMesh Ops & BVH CSG"]
  EXEC --> GATE{"MeshInvariants Gate (WT=ok, NM=0)"}
  GATE -- "strict fail / error" --> RB["Auto-Rollback (Restore Arc + Unit)"]
  RB --> SNAP
  GATE -- "pass" --> OBS["~100-tok Spatial Diff"]
  GATE -- "export" --> EXP["Unit-Aware GLB / STEP / 3MF / PNG / SVG"]
```

1. **Parsing**: `sculta-lang` parses either `Sculta-Pipe` or `Sculta-DSL` into operations against a `Scene`. Because the GBNF grammar is compiled directly into the crate, local LLM samplers and the parser stay aligned.
2. **Copy-on-write snapshotting**: Before executing statements, `Scene` pushes a lightweight `SceneSnapshot` onto its undo stack. Named parts are held in a `BTreeMap<String, Arc<CachedPart>>` (`crates/sculta-core/src/scene.rs:158`), and each `CachedPart` holds an `Arc<PolyMesh>` (`scene.rs:50`), so a snapshot shares immutable mesh buffers in `O(1)` time without copying vertex or face arrays. The snapshot also records `op_counter`, `last_modified`, and the active `Unit`.
3. **Polyhedral execution**: Operations create a new `PolyMesh` for the mutated part and replace only that part's entry in the map, while unmodified parts stay shared across snapshots. Operations apply double-precision geometric transformations or BVH-localized booleans and propagate semantic face tags (`top`, `bottom`, `hole`, `bevel`, `side`).
4. **Post-evaluation invariant gate**: `MeshInvariants::compute` performs a single-pass half-edge grouping (a counting sort by vertex) and Union-Find component analysis to verify watertightness, non-manifold edge count, boundary edges, winding consistency, finite vertices, degenerate face count, signed volume, surface area, and compactness.
5. **Commit or automatic rollback**: If an operator errors or strict mode rejects any invariant, `Scene` pops the pre-evaluation snapshot and restores both geometry and unit state cleanly. Otherwise, it computes a concise delta against the previous state and returns the `~100`-token observation text alongside structured invariants.

## Localized booleans on a growing part

Agent-written parts are mostly long chains of small edits to one large mesh: 20–100 drilled holes, milled slots and pockets, bosses unioned onto a plate. Re-processing the whole part on every edit made each cut cost `O(part)`, so a chain of `n` cuts cost `O(n²)`. Two changes make the cost of a boolean scale with the edit rather than with the part:

- **Localized CSG** (`LocalPatch` in `boolean.rs`): the faces of `A` whose triangles meet a padded window around each connected component of the tool (an exact triangle/box SAT test), plus their edge neighbours, form the *patch*; everything else is kept verbatim. Only the patch runs through subdivision, classification and cleanup, with the patch boundary frozen so no cleanup pass may move or split it. The tool is classified against the patch and the kept faces in its ray corridor, and the run falls back if a ray would leave that corridor. The rebuilt patch is spliced back only after its seam is proven closed edge by edge and every seam vertex fan is a single disk. If cleanup next to that seam needed to move a frozen vertex, the boolean retries with the whole vertex one-ring of the touched faces, so no seam vertex is a corner of a split face. Otherwise it falls back to the whole-mesh path (exact, then the existing perturbation retries), so results are never less robust than before. Unchanged patch vertices are mapped back to their original vertices bit for bit.
- **Compact rebuilt faces**: a localized rebuild ends with Delaunay edge flips between coplanar triangles of one planar region (positions never move, so geometry and volume are exact). Fan triangulation otherwise leaves long slivers whose bounding boxes span the part, and every later cut, BVH query and certificate pays for them. Whole-mesh booleans keep their established triangulation.
- **Exact split step** (`split_tri_arrangement`, `cdt.rs`): each cut triangle is split by a constrained Delaunay triangulation of its exact intersection segments, and each region it bounds is classified once (including coplanar tie-break classification against overlapping coplanar faces of the other operand). Plane splitting instead carried every cut across the whole triangle to its edges, which left T-junctions in the neighbours, and repairing those dominated sequential cuts. Edge-crossing points are computed from the edge's lexicographically smaller endpoint, so neighbours and the tool get bit-identical points. Long edges near the tool are split into equal pieces by a rule that depends only on the edge, so the mesh stays graded to the tool size without new T-junctions. Anything the split cannot prove correct (planes meeting at a grazing angle, sub-weld intersection segments, dangling or crossing segments, failed constraint recovery, non-uniform coplanar coverage with no boundary cuts) falls back to the plane splitter for that triangle. If the mix of the two methods ever leaves a whole-mesh result open, the boolean reruns with the plane splitter alone before any perturbation retry, and it does the same when the incremental self-intersection check finds faces of the result passing through each other. On perturbation retries of a union, a tool nudge that detaches touching operands into an extra connected component is held only as a last-resort fallback so nudges that keep the operands merged are tried first.
- **Incremental self-intersection certificate** (`certify_from_operand`): strict mode proves every result free of self-intersections. A result now carries a certificate keyed to a fingerprint of its exact geometry. A boolean of a certified operand only tests pairs that involve its new faces, with the same predicate as the full check, and any change to the mesh invalidates the certificate.
- **Manifold certificate**: a localized splice proves its seam edges and the vertex fans it touches. Given a closed-manifold operand, the result is a closed manifold too, and it carries a second fingerprint-keyed certificate saying so. Whole-mesh results get it from the edge and fan checks that accept them. Recomputing invariants for a certified part skips the whole-mesh edge sort and vertex-fan pass; every other number is computed the same way.
- **No per-statement copies**: script values hold meshes behind a shared pointer, so `p = p | cut(...)` reads the part without copying it and stores the result without a second copy.

`bench/csg_bench.py` times eight multi-hole and sequential-cut workloads in `bench/csg/` against a baseline binary. `bench/csg_parity.py` checks that every script corpus in the repository gives the same topology, volume and bounding box as the baseline, and that `.glb` exports are deterministic. Results are in `bench/results/csg_bench_localized.json`.

## Progressive disclosure in the MCP agent loop

The MCP surface decouples everyday modeling from specialized geometry domains so coding agents do not pay prompt-token overhead for operators they rarely use:

```mermaid
flowchart LR
  AGENT["Coding Agent"] --> EVAL["eval(code, strict=true)"]
  AGENT --> INSP["inspect(topic?)"]
  AGENT --> TX["tx(checkpoint | rollback | undo | reset)"]
  INSP -. "0-tok preload" .-> TOPICS["Topic Specs (deform, curves, uv, remesh, scene)"]
  EVAL --> STATE["In-Memory Scene (Arc CoW)"]
  INSP --> STATE
  TX --> STATE
  STATE --> EXP["export(path, scene?) -> GLB / STEP / 3MF / BLEND / PNG / SVG"]
```

- The base tool catalog (`eval`, `inspect`, `tx`, `export`) carries only the compact `Sculta-Pipe` core grammar inside `eval`'s description.
- Specialized domain capabilities (deformers and solidify, Bezier/NURBS curves, LSCM UV unwrapping and QEM decimation, Surface Nets remeshing and bisect, and multi-object glTF/Blender scene graphs) remain compiled inside `sculta-lang` at zero base-prompt cost and are fetched on demand through `inspect(topic)`.
- The CLI's `sculta spec --topic` also accepts `rig` and `character` (`crates/sculta-cli/src/main.rs`, the topic error text near line 213).
- Explicit checkpoints (`tx` with `checkpoint`, `rollback`, `undo`, `reset`) complement per-evaluation auto-rollback, letting an agent branch a design safely before exporting meshes or 4-view visual renders.

## Rigging, animation, shots, and game assets

These parts sit beside the modeling path. They read the same scripts and models, and each writes its own output:

```mermaid
flowchart LR
  SRC["Sculta-Pipe or Sculta-DSL script"] --> LANG["sculta-lang: parse and evaluate"]
  LANG --> SCENE["sculta-core Scene: named parts, rigs, markers"]
  SCENE --> OUT["sculta eval: GLB, STEP, 3MF, STL, OBJ, SVG, PNG"]
  SCENE --> RIG["sculta eval --rigged: skinned GLB with clips"]
  SHOT["SHOT.json and .glb models"] --> CINE["sculta-cine: sculta shot"]
  CINE --> FRAMES["Frame PNG sequence"]
  SRC --> GAME["sculta-gamedev: compile, split, batch, lods, collider"]
  GAME --> ENG["GLB with LODs, colliders, sockets, Godot .tscn and manifest"]
  SRC --> BAKE["sculta-gamedev bake-light: room lighting atlas GLB"]
```

- **Rigging** (`sculta-core`, `rig.rs`): bones, part binding, named poses, animation clips and forward kinematics. A pose maps a bone to Euler XYZ degrees, and a child follows its parent (`crates/sculta-core/src/rig.rs:1-9`). `sculta eval --rigged` writes a skinned `.glb` with a skeleton and clips, and spring bones go to a `<out>.springs.json` sidecar (`sculta --help`).
- **Posed previews**: `sculta render --pose` draws a posed or sampled-clip PNG, and `--frame-to` fixes its camera (`sculta --help`; the `--frame-to` change is commit `93e43f7`).
- **Shots** (`sculta-cine`): `sculta shot` renders every frame of a shot file in one process. Skinned and node animation clips from `.glb` models play in the shot (commit `734a03c`). See [`docs/shot.md`](../shot.md).
- **Game assets** (`sculta-gamedev`): `compile` emits one engine asset, `batch` and `split` emit many, and `rigged` writes a skinned character with a Godot `CharacterBody3D` scene (`crates/sculta-gamedev/src/rigged.rs:1-3`).
- **Baked lighting** (`sculta-gamedev`, `light.rs`): `bake-light` bakes sun, sky, point lights and bounced light for a whole room into one texture atlas, written as a single unlit mesh. Lighting units follow Blender's Cycles (`crates/sculta-gamedev/src/light.rs:1-5`).

## Unit-agnostic core with unit-aware boundaries

Internally, `sculta-core` treats all coordinates as unitless `f64` model units in a right-handed Z-up frame. `Scene.unit` defaults to meters and travels alongside the geometry inside snapshots. Conversion happens strictly at export boundaries: `.3mf` and `.step` declare the active unit in file metadata, `.glb` scales vertices by `meters_per_unit()` and converts Z-up to glTF Y-up, and unitless formats (`.stl`, `.obj`) emit raw model coordinates.
