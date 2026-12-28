# Why Sculta exists

Sculta exists because desktop 3D suites and AI coding agents optimize for opposite constraints. Traditional CAD and DCC tools like Blender (`bpy`) assume a human is looking at a live GPU viewport, clicking faces with a mouse, and tolerating multi-hundred-megabyte installations. An autonomous agent operates headless, pays for every token in its context window, and has no visual feedback unless the engine hands back structured geometric truth.

## Why headless desktop 3D engines struggle under AI agents

When an agent drives a desktop engine through an imperative Python API like `bpy`, four structural failure modes appear repeatedly (documented empirically in the repository's [Phase 1 architecture audit](../PHASE1_ARCHITECTURE_AUDIT.md) and [Phase 1 baseline report](../PHASE1_BASELINE_REPORT.md)):

1. **Fragile integer topology indices**: Imperative mesh scripts select vertices, edges, and faces by numeric index (`faces[14]`). Any upstream boolean or subdivision renumbers every index, turning small edits into silent geometric corruption.
2. **Verbose imperative boilerplate**: Modeling a single flanged bracket in raw Python requires dozens of object-mode switches, modifier stack calls, bmesh updates, and transform cleanups. More tokens mean higher latency, higher cost, and more opportunities for syntax or state errors.
3. **Silent non-manifold failures**: A boolean operation can leave open boundary edges, inverted winding, zero-area faces, or non-manifold seams without raising an exception. Downstream slicers or game engines only discover the damage after the script finishes.
4. **Heavyweight deployment footprint**: Shipping a full desktop runtime (`>1 GB` installed) inside CI runners, edge workers, air-gapped sandboxes, or container microservices makes fast, deterministic 3D verification impractical.

## Four core design decisions in Sculta

Sculta addresses those failure modes at the kernel level rather than wrapping a desktop program in a thin adapter.

### Semantic selectors instead of integer indices

Every primitive and operation in `sculta-core` preserves topological lineage and tags faces semantically (`top`, `bottom`, `front`, `back`, `left`, `right`, `hole`, `bevel`, `side`). Edge selectors such as `vertical`, `top_rim`, `outer_rim`, and `sharp` resolve dynamically against current geometry rather than hard-coded vertex numbers. An agent can bevel every vertical corner after five boolean cuts without knowing how many vertices the booleans created.

### Watertightness as a default invariant, not an afterthought

Sculta represents solids as double-precision (`f64`) polyhedral meshes and runs a single-pass, sort-based topological check (`MeshInvariants`) after evaluation. By default, strict mode enforces closed watertightness (`boundary_edges == 0`), zero non-manifold edges, consistent half-edge winding, finite vertex coordinates, and non-degenerate volume compactness. When an edit breaks manifoldness, the kernel rejects it immediately instead of exporting broken geometry.

### Copy-on-write transactions for safe exploration

Exploratory modeling naturally involves failed booleans or overly aggressive bevels. Because `Scene` stores each named part behind a shared pointer (`Arc`), taking a snapshot before an evaluation or on an explicit checkpoint clones only smart pointers in `O(1)` time. If a script errors or fails strict verification, `Scene` restores both the previous mesh pointers and the previous length unit automatically, leaving prior valid work untouched.

### Compact textual observations over blind execution

Instead of returning silent success or forcing an agent to render and decode images on every intermediate step, Sculta emits a compact observation channel (roughly `100` tokens) summarizing vertex/face counts, watertightness, non-manifold edge count, genus, volume, bounding box, semantic tag distribution, and the delta from the previous state. Visual PNG and SVG renders remain available when the caller wants spatial verification, while routine geometric checks stay cheap and deterministic.

## Why Sculta enforces strict contributor budgets

Sculta's [`CONTRIBUTING.md`](../../CONTRIBUTING.md) treats these constraints as architectural invariants rather than cosmetic targets:

- **Small core binary**: `CONTRIBUTING.md` (line 41) sets the budget at about `1.7–1.8 MB` native and `0.8 MB` WASM. A release build of `sculta.exe` from current `main` on Windows measured `7,538,176` bytes on 2026-12-21 (`ls -l`), which is above the native budget. The WASM size was not measured for this document.
- **Compact MCP surface**: Every tool schema attached to an MCP session consumes context on every turn of a conversation. The core MCP interface has four tools (`eval`, `inspect`, `tx`, `export`), and `CONTRIBUTING.md` sets its token budget below `800` `o200k` tokens. Niche operators sit behind on-demand `inspect(topic)` queries, which keeps context headroom for actual user tasks.
- **Strict manifoldness by default**: Opting out of watertightness requires an explicit choice rather than happening silently.
- **Opt-in crates for specialized surfaces**: The HTTP microservice (`sculta-server`), WebAssembly bindings (`sculta-wasm`), and the domain addons (`sculta-cine`, `sculta-gamedev`, `sculta-print`, `sculta-cad`) stay outside Cargo's `default-members`, so users who only need the core CLI or MCP server do not pay their compile-time or dependency cost. One exception: `sculta-cli` depends on `sculta-cine`, so the default `sculta` binary includes `sculta shot` (`crates/sculta-cli/Cargo.toml`).

## What the LRD fork adds

This repository is Lost Rabbit Digital's fork of `wrong-nebula/sculta`. The upstream credit and the GPL licence text are unchanged. The fork stays under `GPL-3.0-or-later`, which is set once for the whole workspace in the root `Cargo.toml` (`[workspace.package]`); upstream itself moved to MIT with v0.6.0. Remotes, commit counts, licence notes, syncing and test results are in [`docs/lrd-fork.md`](../lrd-fork.md).

Main additions that `upstream/main` does not have:

- **Animated shot renderer** (`crates/sculta-cine`, `sculta shot`): camera tracks, keyed part transforms, lights and post effects. See [`docs/shot.md`](../shot.md).
- **Game-asset compiler** (`crates/sculta-gamedev`): LOD, collider, socket, Godot sidecar and baked-lighting commands (`src/main.rs` dispatch).
- **Rigging in the core** (`crates/sculta-core/src/rig.rs`, `rig_export.rs`): bones, poses, clips and skinned GLB export (`sculta eval --rigged`).

## Further reading

- [Architecture](architecture.md) for how the ten workspace crates, transactional kernel, and runtime surfaces fit together.
- [Extended Benchmark Report](../EXTENDED_BENCHMARK_REPORT.md) and [Independent Automated Verification Report](../VERIFICATION_REPORT.md) for empirical measurements comparing Sculta against headless `bpy`.
