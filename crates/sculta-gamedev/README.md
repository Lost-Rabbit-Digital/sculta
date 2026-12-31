# `sculta-gamedev` — Opt-In Pure-Rust Game-Asset Compiler for Sculta


`sculta-gamedev` is an opt-in companion crate, CLI, and stdio MCP server that turns parametric Sculta scripts (`.sculta`) or meshes (`.glb`/`.obj`/`.stl`/`.3mf`) into engine-ready binary `.glb` assets for **Godot 4**, **Unity**, **Unreal Engine 5**, **Three.js**, and **Bevy**.

It is excluded from `workspace.default-members` and adds **zero bytes** to core `sculta` / `sculta.wasm` and **zero tokens** to core `sculta-mcp`.

## What It Does

- **Non-boolean multi-material batching**: Merges multi-part scenes into a single LOD0 mesh with 1 primitive per distinct deduplicated material (minimum draw calls, zero CSG union artifacts) — or collapses all materials into **1 single draw call** with `--bake-maps <res>`.
- **Whole scenes**: `inst(...)` copies are compiled with the parts, and `marker(...)` points become empty nodes under their own names.
- **Style presets, for `compile`, `batch`, `split`, `check` and MCP**: `--lowpoly` for flat-coloured kits ([docs](../../docs/lowpoly.md#in-a-game)) and `--ps1` for PS1-style games ([docs](../../docs/shot.md#models-and-game-files-for-this-look)).
- **World-scale uniform box UV0, Hullyeah Atlas UV0, 1-Draw Palette UV0, or CAD Trim-Sheet UV0 (`--uv0-mode box|atlas|palette|trim_sheet`)**:
  - `box`: Z-up-aligned box projection (`1 UV = N m`) for tiling modular kits.
  - `atlas`: Hullyeah's adaptive non-overlapping `[0,1]^2` atlas for baked PBR props.
  - `palette` (`--palette-uv`): Packs all Sculta `mat(...)` slots into a tiny `64×64` Albedo + Packed ORM palette PNG (`NEAREST` clamp sampler, zero swatch bleed) for **1 single draw call** (Synty / KayKit / LowPolyCrate stylized workflow).
  - `trim_sheet` (`--trim-sheet ultimate|layout.json`): Insomniac "Ultimate Trim" style horizontal strip snapper routing faces automatically by Sculta's semantic CAD tags (`bevel`/`chamfer`/`fillet`, `top`, `side`, `bottom`) aligned to each face's longest edge.
- **Exact Pre-Triangulation Face-Weighted Normals (`--weighted-normals`)**: Computes area-weighted (`area^p`) smooth normals directly on Sculta's un-triangulated `PolyMesh` n-gons and `bevel` tags *before* triangulation — keeping large planar panels optically flat while bevels catch crisp specular highlights (Star Citizen / Alien: Isolation mid-poly hard-surface workflow).
- **`KHR_materials_variants` Multi-Skin Finishes (`--variant Name=mat:r,g,b[:m[:r]];...`)**: Packs multiple named material themes (`Default`, `Desert`, `Arctic`, `Rusted`) inside **one `.glb`** with shared geometry and UVs (works in both multi-material and `--palette-uv` 1-draw-call modes).
- **Parametric Modular Kit Splitter (`sculta-gamedev split <kit.sculta> --out-dir <dir>`)**: Authors an entire modular wall/prop kit in one `.sculta` script and splits every named part in parallel into individually `Y=0`-grounded `.glb` tiles (+ optional `.tscn` / `.manifest.json` + combined `kit_manifest.json`) for Godot `GridMap`/`MeshLibrary`, Unity Prefabs, and Unreal snap grids.
- **Hullyeah Adaptive Lightmap UV1 (`TEXCOORD_1`)**: Ported from [`wrong-nebula/hullyeah`](https://github.com/wrong-nebula/hullyeah) — compiled-in `int8` Per-Mesh UV Strategy Controller (`1,468 B`, Top-2 selection) + Per-Edge UV Seam Scorer (`748 B`), material-aware flood-fill + fold-free small-island absorption, fold-safe local-global 2D ARAP relaxation, exact 2D convex-hull OBB + recursive hollow/L-shape splitting, and MaxRects (`BSSF`/`BAF`/`BLSF`/`ContactBl`) × 4 sort orders × 90° rotation with mipmap-safe gutters (**+12 to +28 pp** UV coverage, `0` overlaps).
- **MikkTSpace-compatible tangents (`TANGENT`)**: Orthogonalized `VEC4` tangents with bitangent handedness computed *before* vertex-cache reordering.
- **59× Faster `Fast-SDF-AO` + BVH Raytrace Vertex Baker (`COLOR_0`, `--ao-mode fast_sdf|raytrace`)**: Pure-Rust CPU port of [`wrong-nebula/Fast-SDF-AO`](https://github.com/wrong-nebula/Fast-SDF-AO) (exact Felzenszwalb–Huttenlocher 3D separable EDT + 5-cone SDF marching) calibrated with Hullyeah's `844 B` `int8` Multi-Cone SDF-AO MLP (`16→24→12→1`), plus BVH-accelerated exact raycast fallback, Z-height vertical gradient, smooth or quantized N-step toon ramp, convex edge-wear highlight, and optional `KHR_materials_unlit`.
- **UV-Preserving + Error-Bounded Watertight LODs (`LOD0..N`)**: Garland–Heckbert QEM guided by Hullyeah's `796 B` `int8` Feature-Preservation MLP (`14` live 1-ring descriptors) with **LOD0 UV0 seam-protected edge interpolation** (`preserved_uvs`), **cumulative signed-volume drift guard (`<= 15%`)** so low-poly archways never collapse, material-seam lock, `25×` boundary preservation planes, link-condition manifold guards, and BVH-accelerated Hausdorff % deviation.
- **High-to-Low PBR Texture Baker (`--bake-maps <res>`)**: Multi-core pure-Rust rasterizer + BVH closest-point transfer baking **Albedo**, **glTF Packed ORM (`R=AO, G=Roughness, B=Metallic`)**, and **Tangent-Space Normal** maps with 3-pixel seam dilation and zero-dep embedded PNGs — collapsing multi-material meshes into **1 single draw call** (`draw_calls_lod0 == 1`).
- **`u16` Index Buffers + `KHR_mesh_quantization` (`--quantize`)**: Automatic `UNSIGNED_SHORT` (`u16`) indices when `V <= 65,535` plus opt-in glTF 2.0 `KHR_mesh_quantization` (`i16` positions + node TRS dequant, `i8` normals/tangents, `u16` normalized UVs, `u8` colors) for **~1.6–2.0× smaller `.glb`** files. Godot's importer does not support the extension, so `--engine godot` only packs UVs and vertex colours.
- **Tom Forsyth (2006) vertex cache & fetch optimization**: Linear-speed 32-entry LRU post-transform index reordering + first-use vertex fetch reordering with before/after ACMR & ATVR metrics.
- **Engine-Safe Physics Colliders (`box`, `sphere`, `capsule`, `convex_hull`, `convex_decomp`)**: Exact 3D incremental convex hull with `--max-hull-verts` (**default `32`** for PhysX/Jolt/UE5 `UCX_` limits) + Hullyeah's `1,248 B` `int8` split-plane scorer + PCA & XY-diagonal candidate planes for **2.5–4.7× faster** watertight CoACD convex decomposition (keeps arches, doorways, and hollow frames passable).
- **Multi-Core Batch Compiler + Native Godot 4 `.tscn` & Cross-Engine `.manifest.json`**: `sculta-gamedev batch <dir> --out-dir <out> --jobs N` compiles entire directories in parallel across CPU cores, with optional `--tscn` (`StaticBody3D` + `ConvexPolygonShape3D` + `Marker3D` sockets) and `--manifest` JSON sidecars.
- **Engine naming & socket conventions**:
  - **Godot 4**: `-convcolonly` placed on **both** the glTF node name and mesh name (required by Godot 4's glTF importer), `_LOD0..N`, `SOCKET_*`, plus optional `.tscn` scene sidecar.
  - **Unreal Engine 5**: `UBX_` / `USP_` / `UCP_` / `UCX_<name>_NN`, `<name>_LOD0..N`, `SOCKET_*`.
  - **Unity / Three.js / Bevy**: `<name>_LOD0..N`, `<name>_COL_NN`, `SOCKET_*`, `extras.sculta_role`.
- **8-check Game-Readiness QA Gate (`check`)**: Validates triangle budget, draw calls, watertightness, degenerate triangles, UV texel density, vertex-cache ACMR, metric scale sanity, and pivot grounding (exit code `3` on failure for CI pipelines).

## Quick Start

```bash
# Build opt-in binary
cargo build --release -p sculta-gamedev

# List engine presets
sculta-gamedev presets

# Run 8-check QA gate (CI exit code 3 on failure)
sculta-gamedev check prop.sculta --engine godot --require-grounded

# Compile a multi-part Sculta scene into a quantized Godot 4 .glb + native .tscn + .manifest.json
# with Fast-SDF-AO, UV-preserving LODs, V<=32 CoACD colliders, lightmap UV1, and attachment sockets
sculta-gamedev compile turret.sculta --out turret.glb \
  --engine godot \
  --pivot bottom_center \
  --box-uv 1.0 \
  --uv1 \
  --bake-ao --ao-mode fast_sdf \
  --lods 0.5,0.25 \
  --collider convex_decomp --max-hulls 8 --max-hull-verts 32 \
  --quantize \
  --tscn --manifest \
  --socket Muzzle=0,0.6,1.2

# Bake multi-material asset into 1 single draw call with embedded 512px Albedo + ORM + Normal maps
sculta-gamedev compile turret.sculta --out turret_1draw.glb \
  --engine unity --uv0-mode atlas --bake-ao --bake-maps 512 --quantize

# Batch-compile a whole folder of .sculta assets across all CPU cores with .tscn + .manifest.json
sculta-gamedev batch assets/props/ --out-dir build/godot/ \
  --engine godot --pivot bottom_center --bake-ao --lods 0.5,0.25 \
  --collider convex_decomp --quantize --tscn --manifest --jobs 8

# Mid-poly hard-surface with Face-Weighted Normals, Ultimate Trim UVs & KHR_materials_variants
sculta-gamedev compile armor_panel.sculta --out armor_panel.glb \
  --engine unreal --weighted-normals --trim-sheet ultimate \
  --variant "Desert=armor_blue:0.78,0.64,0.42:0.15:0.75" \
  --variant "Arctic=armor_blue:0.86,0.90,0.95:0.20:0.45" \
  --quantize

# 1-draw-call stylized indie prop using a tiny 64x64 color-palette swatch atlas
sculta-gamedev compile turret.sculta --out turret_palette.glb \
  --engine godot --palette-uv --bake-ao --toon 4 --quantize

# Split a multi-part parametric kit (.sculta) into individually Y=0-grounded tiles + kit_manifest.json
sculta-gamedev split dungeon_kit.sculta --out-dir build/dungeon_tiles/ \
  --engine godot --weighted-normals --palette-uv --quantize --tscn --manifest

# Compile a stylized cel-shaded / unlit prop
sculta-gamedev compile crate.sculta --out crate_toon.glb \
  --engine unity --bake-ao --toon 3 --unlit --collider box
```

## Opt-In MCP Server (`sculta-gamedev --mcp`)

Add alongside `sculta-mcp` when working on game-engine asset pipelines:

```json
{
  "mcpServers": {
    "sculta-gamedev": {
      "command": "/path/to/target/release/sculta-gamedev",
      "args": ["--mcp"]
    }
  }
}
```

Exposes 5 tools: `gamedev_presets`, `gamedev_check`, `gamedev_compile`, `gamedev_lods`, `gamedev_collider`.
