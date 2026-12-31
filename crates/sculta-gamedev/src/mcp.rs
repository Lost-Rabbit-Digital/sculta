//! Opt-in JSON-RPC 2.0 stdio MCP server for `sculta-gamedev`.
//!
//! Exposes 5 focused game-development tools without touching `sculta-mcp`'s core token budget:
//! - `gamedev_presets`: List engine presets (Godot, Unity, Unreal, Three.js, Bevy) & naming rules.
//! - `gamedev_check`: Run the 8-check Game-Readiness QA Gate on `.sculta`/`.glb`/`.obj`/`.stl` or inline script.
//! - `gamedev_compile`: Compile a multi-part scene or mesh into a game-ready `.glb` (non-boolean batching,
//!   world-scale UV0, lightmap UV1, MikkTSpace tangents, optional raycast AO/toon `COLOR_0`, Forsyth vertex
//!   cache optimization, LOD chain, CoACD convex colliders, `SOCKET_` nodes, `KHR_materials_unlit`).
//! - `gamedev_lods`: Generate a watertight LOD chain (`LOD0..N`) with volume-drift & ACMR metrics.
//! - `gamedev_collider`: Generate physics colliders (`box`, `sphere`, `capsule`, `convex_hull`, `convex_decomp`).

use crate::collider::{generate_colliders_capped, ColliderKind, DEFAULT_MAX_HULL_VERTS};
use crate::engine::{GameEngine, PivotMode, SocketSpec};
use crate::lod::{generate_lod_chain, LodOptions};
use crate::materials::parse_variant_spec;
use crate::pack_glb::{compile_game_mesh, compile_game_scene, CompileOptions};
use crate::qa::QaOptions;
use crate::sidecar::{
    build_asset_manifest, generate_godot_tscn, relative_resource_path, split_kit_scene,
    SplitKitOptions,
};
use crate::textures::TextureSet;
use crate::trim::TrimSheetLayout;
use crate::uvs::Uv0Mode;
use crate::vcolor::{AoMode, BakeOptions};
use crate::{audit_game_path_or_inline, load_game_path_or_inline, LoadedGameInput};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::str::FromStr;

#[must_use]
pub fn tools_list_json() -> Value {
    let presets = json!({
        "name": "gamedev_presets",
        "description": "List built-in target game engine presets (godot, unity, unreal, threejs, bevy), naming conventions (UBX_/UCX_/-convcolonly/SOCKET_/_LODN), and default budgets.",
        "inputSchema": {
            "type": "object",
            "properties": {}
        }
    });
    let check = json!({
        "name": "gamedev_check",
        "description": "Run the 8-check deterministic Game-Readiness QA Gate (tri budget, draw calls, watertightness, degenerate tris, UV texel density, Forsyth ACMR, scale sanity, pivot grounding) on a .sculta/.glb/.obj/.stl file or inline Sculta-Pipe script.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "input": { "type": "string", "description": "Path to .sculta/.glb/.obj/.stl or inline Sculta-Pipe script" },
                "engine": { "type": "string", "enum": ["godot", "unity", "unreal", "threejs", "bevy"] },
                "max_tris": { "type": "integer" },
                "max_draw_calls": { "type": "integer" },
                "require_grounded": { "type": "boolean" },
                "lowpoly": { "type": "boolean", "description": "Judge the script as gamedev_compile writes it with lowpoly" },
                "ps1": { "type": "boolean", "description": "Judge it for a PS1-style game: 1000 triangles unless max_tris, textures at most 256 px" }
            },
            "required": ["input"]
        }
    });
    let mut compile_props = serde_json::Map::new();
    for (k, v) in [
        (
            "input",
            json!({ "type": "string", "description": "Path to .sculta/.glb/.obj/.stl or inline Sculta-Pipe script" }),
        ),
        (
            "out",
            json!({ "type": "string", "description": "Output .glb file path" }),
        ),
        (
            "engine",
            json!({ "type": "string", "enum": ["godot", "unity", "unreal", "threejs", "bevy"] }),
        ),
        (
            "name",
            json!({ "type": "string", "description": "Asset root name used for LOD/collider naming" }),
        ),
        (
            "pivot",
            json!({ "type": "string", "enum": ["keep", "bottom_center", "center", "bottom_corner"] }),
        ),
        (
            "scale",
            json!({ "type": "number", "description": "Uniform scale before pivot (sockets scale too)" }),
        ),
        (
            "height",
            json!({ "type": "number", "description": "Fit the model's Z height to this many units (wins over scale)" }),
        ),
        (
            "uv0_mode",
            json!({ "type": "string", "enum": ["box", "atlas", "palette", "trim_sheet"] }),
        ),
        (
            "weighted_normals",
            json!({ "type": "boolean", "description": "Compute exact pre-triangulation Face-Weighted Normals on CAD n-gons" }),
        ),
        (
            "weighted_normal_power",
            json!({ "type": "number", "description": "Area exponent for Face-Weighted Normals (default: 2.0)" }),
        ),
        (
            "trim_sheet",
            json!({ "type": "string", "description": "Trim-sheet preset ('ultimate') or JSON layout string/file path" }),
        ),
        (
            "variants",
            json!({ "type": "array", "items": { "type": "string" }, "description": "KHR_materials_variants specs: 'Name=mat:r,g,b[:metal[:rough]];...'" }),
        ),
        (
            "split_parts",
            json!({ "type": "boolean", "description": "Split multi-part .sculta scene into individually grounded .glb tiles inside 'out' directory" }),
        ),
        (
            "box_uv_meters",
            json!({ "type": "number", "description": "Replace every UV0 with a box projection of this many metres per tile (default: keep the model's UVs; 1.0 for faces without)" }),
        ),
        (
            "lowpoly",
            json!({ "type": "boolean", "description": "For flat-coloured style(...) models: palette UVs, parts, drop_hidden, no tangents or UV1, metres. Refuses pieces that hang in the air" }),
        ),
        ("ps1", json!({ "type": "boolean", "description": "For PS1-style games: textures at most 256 px, 15-bit and unfiltered, no other maps, parts, no tangents or UV1, metres" })),
        ("allow_loose", json!({ "type": "boolean", "description": "With lowpoly: compile even if a piece hangs in the air" })),
        ("parts", json!({ "type": "boolean", "description": "One node per named part and inst() copy, at its pivot, so the game can move it" })),
        ("drop_hidden", json!({ "type": "boolean", "description": "Leave out faces that nothing outside can see" })),
        ("share_equal", json!({ "type": "boolean", "description": "Pieces of the same shape and material share one atlas patch (needs uv0_mode atlas)" })),
        ("generate_uv1", json!({ "type": "boolean" })),
        ("uv1_res", json!({ "type": "integer" })),
        ("generate_tangents", json!({ "type": "boolean" })),
        ("bake_vcolor", json!({ "type": "boolean" })),
        (
            "ao_mode",
            json!({ "type": "string", "enum": ["fast_sdf", "raytrace"] }),
        ),
        ("ao_rays", json!({ "type": "integer" })),
        ("toon_steps", json!({ "type": "integer" })),
        (
            "bake_maps_res",
            json!({ "type": "integer", "description": "Bake embedded Normal+ORM+Albedo PNGs at this resolution into 1 draw call" }),
        ),
        (
            "quantize",
            json!({ "type": "boolean", "description": "Enable KHR_mesh_quantization (~2x smaller GLB)" }),
        ),
        ("unlit", json!({ "type": "boolean" })),
        ("optimize_vcache", json!({ "type": "boolean" })),
        (
            "lod_ratios",
            json!({ "type": "array", "items": { "type": "number" } }),
        ),
        (
            "collider",
            json!({ "type": "string", "enum": ["none", "box", "sphere", "capsule", "convex_hull", "convex_decomp"] }),
        ),
        ("max_hulls", json!({ "type": "integer" })),
        ("max_hull_verts", json!({ "type": "integer" })),
        ("tscn_out", json!({ "type": "string" })),
        ("textures", json!({ "type": "object" })),
        ("manifest_out", json!({ "type": "string" })),
        (
            "sockets",
            json!({
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "position": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 }
                    },
                    "required": ["name", "position"]
                }
            }),
        ),
    ] {
        compile_props.insert(k.to_string(), v);
    }
    let compile = json!({
        "name": "gamedev_compile",
        "description": "Compile a Sculta script or mesh into an engine-ready binary .glb with non-boolean multi-material batching (or 1-draw-call baked PBR/ORM), pivot normalization, Box/Hullyeah Atlas UV0, lightmap UV1, MikkTSpace TANGENT, Fast-SDF-AO COLOR_0, KHR_mesh_quantization, Forsyth vcache, UV-preserving LODs, CoACD colliders (V<=32), SOCKET_ nodes, and optional .tscn/.manifest.json.",
        "inputSchema": {
            "type": "object",
            "properties": Value::Object(compile_props),
            "required": ["input", "out"]
        }
    });
    let lods = json!({
        "name": "gamedev_lods",
        "description": "Generate a watertight LOD chain (LOD0..N) with triangle counts, volume-error %, and Forsyth ACMR metrics, optionally exporting to .glb.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "input": { "type": "string" },
                "engine": { "type": "string", "enum": ["godot", "unity", "unreal", "threejs", "bevy"] },
                "name": { "type": "string" },
                "ratios": { "type": "array", "items": { "type": "number" } },
                "out": { "type": "string", "description": "Optional .glb output path containing the LOD chain" }
            },
            "required": ["input"]
        }
    });
    let collider = json!({
        "name": "gamedev_collider",
        "description": "Generate engine-named physics colliders (box, sphere, capsule, convex_hull, or CoACD-style convex_decomp) with concavity & tightness metrics, optionally exporting to .glb.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "input": { "type": "string" },
                "engine": { "type": "string", "enum": ["godot", "unity", "unreal", "threejs", "bevy"] },
                "name": { "type": "string" },
                "kind": { "type": "string", "enum": ["box", "sphere", "capsule", "convex_hull", "convex_decomp"] },
                "max_hulls": { "type": "integer" },
                "concavity_threshold": { "type": "number" },
                "out": { "type": "string", "description": "Optional .glb output path" }
            },
            "required": ["input"]
        }
    });
    let rigged = json!({
        "name": "gamedev_rigged",
        "description": "Rigged character for Godot: skinned .glb with clips, <out>.springs.json, per-bone capsule <out>.hitboxes.json, and optionally a CharacterBody3D .tscn (body capsule + hitbox Area3Ds + spring bones at _ready). Use instead of gamedev_compile when the script has bone(...); compile drops the skeleton.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "input": { "type": "string", "description": ".sculta path or inline script" },
                "out": { "type": "string" },
                "tscn": { "type": "string" },
                "name": { "type": "string" }
            },
            "required": ["input", "out"]
        }
    });
    Value::Array(vec![presets, check, compile, lods, collider, rigged])
}

fn parse_engine(args: &Value) -> crate::Result<GameEngine> {
    match args.get("engine").and_then(Value::as_str) {
        Some(s) => GameEngine::from_str(s),
        None => Ok(GameEngine::Godot),
    }
}

fn call_tool(name: &str, args: &Value) -> std::result::Result<Value, String> {
    let flag = |key: &str| args.get(key).and_then(Value::as_bool).unwrap_or(false);
    match name {
        "gamedev_presets" => {
            let presets: Vec<_> = GameEngine::ALL.iter().map(|e| e.preset()).collect();
            Ok(json!({ "presets": presets }))
        }
        "gamedev_check" => {
            let input = args
                .get("input")
                .and_then(Value::as_str)
                .ok_or("missing required 'input'")?;
            let engine = parse_engine(args).map_err(|e| e.to_string())?;
            let mut opts = QaOptions::for_engine(engine);
            if flag("ps1") {
                opts = opts.ps1();
            }
            opts.lowpoly = flag("lowpoly");
            if let Some(v) = args.get("max_tris").and_then(Value::as_u64) {
                opts.max_tris = v as usize;
            }
            if let Some(v) = args.get("max_draw_calls").and_then(Value::as_u64) {
                opts.max_draw_calls = v as usize;
            }
            if let Some(v) = args.get("require_grounded").and_then(Value::as_bool) {
                opts.require_grounded = v;
            }
            let report = audit_game_path_or_inline(input, &opts).map_err(|e| e.to_string())?;
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        "gamedev_compile" => {
            let input = args
                .get("input")
                .and_then(Value::as_str)
                .ok_or("missing required 'input'")?;
            let out_path = args
                .get("out")
                .and_then(Value::as_str)
                .ok_or("missing required 'out'")?;
            let engine = parse_engine(args).map_err(|e| e.to_string())?;
            let (loaded, inferred_name) =
                load_game_path_or_inline(input).map_err(|e| e.to_string())?;
            let asset_name = args
                .get("name")
                .and_then(Value::as_str)
                .map_or(inferred_name, str::to_string);

            let mut opts = CompileOptions::for_engine(engine, asset_name);
            if let Some(p) = args.get("pivot").and_then(Value::as_str) {
                opts.pivot = PivotMode::from_str(p).map_err(|e| e.to_string())?;
            }
            if let Some(v) = args.get("scale").and_then(Value::as_f64) {
                opts.scale = v;
            }
            opts.target_height = args.get("height").and_then(Value::as_f64);
            if let Some(um) = args.get("uv0_mode").and_then(Value::as_str) {
                opts.uv0_mode = Uv0Mode::from_str(um).map_err(|e| e.to_string())?;
            }
            opts.separate_parts = flag("parts");
            opts.drop_hidden = flag("drop_hidden");
            opts.share_equal = flag("share_equal");
            if flag("lowpoly") {
                opts = opts.lowpoly();
                opts.refuse_loose = !flag("allow_loose");
            }
            if flag("ps1") {
                opts = opts.ps1();
            }
            opts.to_metres &= args.get("scale").is_none();
            if let Some(s) = args.get("box_uv_meters").and_then(Value::as_f64) {
                opts.box_uv_meters = Some(s);
            }
            if let Some(b) = args.get("generate_uv1").and_then(Value::as_bool) {
                opts.generate_uv1 = b;
            }
            if let Some(r) = args.get("uv1_res").and_then(Value::as_u64) {
                opts.uv1_res = r as u32;
            }
            if let Some(b) = args.get("generate_tangents").and_then(Value::as_bool) {
                opts.generate_tangents = b;
            }
            if args
                .get("bake_vcolor")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let mut bake = BakeOptions::default();
                if let Some(m) = args.get("ao_mode").and_then(Value::as_str) {
                    bake.ao_mode = AoMode::from_str(m).map_err(|e| e.to_string())?;
                }
                if let Some(rays) = args.get("ao_rays").and_then(Value::as_u64) {
                    bake.ao_rays = rays as usize;
                }
                if let Some(steps) = args.get("toon_steps").and_then(Value::as_u64) {
                    bake.toon_steps = Some(steps.clamp(2, 16) as u8);
                }
                opts.bake_vcolor = Some(bake);
            }
            if let Some(res) = args.get("bake_maps_res").and_then(Value::as_u64) {
                opts.bake_maps_res = Some(res as u32);
            }
            if let Some(q) = args.get("quantize").and_then(Value::as_bool) {
                opts.quantize = q;
            }
            if let Some(wn) = args.get("weighted_normals").and_then(Value::as_bool) {
                opts.weighted_normals = wn;
            }
            if let Some(wnp) = args.get("weighted_normal_power").and_then(Value::as_f64) {
                opts.weighted_normals = true;
                opts.weighted_normal_power = wnp;
            }
            if let Some(ts) = args.get("trim_sheet").and_then(Value::as_str) {
                let layout =
                    if ts.eq_ignore_ascii_case("ultimate") || ts.eq_ignore_ascii_case("default") {
                        TrimSheetLayout::ultimate_preset()
                    } else if ts.trim_start().starts_with('{') {
                        TrimSheetLayout::from_json_str(ts).map_err(|e| e.to_string())?
                    } else {
                        let raw = std::fs::read_to_string(ts).map_err(|e| e.to_string())?;
                        TrimSheetLayout::from_json_str(&raw).map_err(|e| e.to_string())?
                    };
                opts.uv0_mode = Uv0Mode::TrimSheet;
                opts.trim_sheet = Some(layout);
            }
            if let Some(vars) = args.get("variants").and_then(Value::as_array) {
                for v in vars {
                    if let Some(spec) = v.as_str() {
                        opts.variants
                            .push(parse_variant_spec(spec).map_err(|e| e.to_string())?);
                    }
                }
            }
            if let Some(b) = args.get("unlit").and_then(Value::as_bool) {
                opts.unlit = b;
            }
            if let Some(b) = args.get("optimize_vcache").and_then(Value::as_bool) {
                opts.optimize_vcache = b;
            }
            if let Some(arr) = args.get("lod_ratios").and_then(Value::as_array) {
                opts.lod_ratios = arr.iter().filter_map(Value::as_f64).collect();
            }
            if let Some(c) = args.get("collider").and_then(Value::as_str) {
                if c.eq_ignore_ascii_case("none") {
                    opts.collider = None;
                } else {
                    opts.collider = Some(ColliderKind::from_str(c).map_err(|e| e.to_string())?);
                }
            }
            if let Some(mh) = args.get("max_hulls").and_then(Value::as_u64) {
                opts.max_hulls = mh as usize;
            }
            if let Some(mhv) = args.get("max_hull_verts").and_then(Value::as_u64) {
                opts.max_hull_verts = mhv as usize;
            }
            if let Some(socks) = args.get("sockets").and_then(Value::as_array) {
                for s in socks {
                    let sname = s
                        .get("name")
                        .and_then(Value::as_str)
                        .ok_or("socket missing 'name'")?;
                    let pos = s
                        .get("position")
                        .and_then(Value::as_array)
                        .ok_or("socket missing 'position'")?;
                    if pos.len() != 3 {
                        return Err(format!("socket '{sname}' position must have 3 floats"));
                    }
                    opts.sockets.push(SocketSpec {
                        name: sname.to_string(),
                        position: [
                            pos[0].as_f64().ok_or("non-numeric socket x")?,
                            pos[1].as_f64().ok_or("non-numeric socket y")?,
                            pos[2].as_f64().ok_or("non-numeric socket z")?,
                        ],
                    });
                }
            }

            if args
                .get("split_parts")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                let LoadedGameInput::Scene(scene) = loaded else {
                    return Err("split_parts requires a multi-part .sculta scene script".into());
                };
                let emit_tscn = args.get("tscn_out").is_some();
                let emit_manifest = args.get("manifest_out").is_some();
                let rep = split_kit_scene(
                    &scene,
                    Path::new(out_path),
                    &SplitKitOptions {
                        compile_template: opts,
                        jobs: 0,
                        emit_tscn,
                        emit_manifest,
                    },
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "out_dir": out_path,
                    "split_report": rep
                }));
            }

            if let Some(map) = args.get("textures").and_then(Value::as_object) {
                for (material, dir) in map {
                    let dir = dir
                        .as_str()
                        .ok_or("textures: each value is a folder path")?;
                    opts.texture_sets
                        .push(TextureSet::from_dir(material, Path::new(dir))?);
                }
            }
            if engine == GameEngine::Godot && args.get("tscn_out").is_some() {
                opts.embed_colliders = false;
                opts.embed_sockets = opts.embed_colliders;
            }
            let compiled = match loaded {
                LoadedGameInput::Mesh(m) => compile_game_mesh(&m, &opts),
                LoadedGameInput::Scene(s) => compile_game_scene(&s, &opts),
            }
            .map_err(|e| e.to_string())?;

            let p = Path::new(out_path);
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
            }
            std::fs::write(p, &compiled.glb).map_err(|e| e.to_string())?;
            let glb_name = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("asset.glb");
            if let Some(tscn_path) = args.get("tscn_out").and_then(Value::as_str) {
                let tscn = generate_godot_tscn(
                    &compiled.report.asset_name,
                    &relative_resource_path(Path::new(tscn_path), p),
                    &compiled.colliders,
                    &opts.sockets,
                    &compiled.report,
                );
                std::fs::write(tscn_path, tscn).map_err(|e| e.to_string())?;
            }
            if let Some(mf_path) = args.get("manifest_out").and_then(Value::as_str) {
                let mf = build_asset_manifest(glb_name, &compiled.report, &opts.sockets, None);
                let txt = serde_json::to_string_pretty(&mf).map_err(|e| e.to_string())?;
                std::fs::write(mf_path, txt).map_err(|e| e.to_string())?;
            }
            Ok(json!({
                "out": out_path,
                "report": compiled.report
            }))
        }
        "gamedev_lods" => {
            let input = args
                .get("input")
                .and_then(Value::as_str)
                .ok_or("missing required 'input'")?;
            let engine = parse_engine(args).map_err(|e| e.to_string())?;
            let (loaded, inferred_name) =
                load_game_path_or_inline(input).map_err(|e| e.to_string())?;
            let asset_name = args
                .get("name")
                .and_then(Value::as_str)
                .map_or(inferred_name, str::to_string);
            let ratios: Vec<f64> = args
                .get("ratios")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_f64).collect())
                .filter(|v: &Vec<f64>| !v.is_empty())
                .unwrap_or_else(|| vec![0.5, 0.25]);
            let mesh = loaded.into_merged_mesh().map_err(|e| e.to_string())?;
            let levels = generate_lod_chain(
                &asset_name,
                &mesh,
                &LodOptions {
                    ratios: ratios.clone(),
                    engine,
                    max_vol_err_pct: Some(15.0),
                },
            )
            .map_err(|e| e.to_string())?;

            let mut out_written = None;
            if let Some(out_path) = args.get("out").and_then(Value::as_str) {
                let mut opts = CompileOptions::for_engine(engine, &asset_name);
                opts.lod_ratios = ratios;
                opts.collider = None;
                let compiled = compile_game_mesh(&mesh, &opts).map_err(|e| e.to_string())?;
                std::fs::write(out_path, &compiled.glb).map_err(|e| e.to_string())?;
                out_written = Some(out_path.to_string());
            }

            let summaries: Vec<_> = levels.into_iter().map(|l| l.summary).collect();
            Ok(json!({
                "engine": engine.as_str(),
                "asset_name": asset_name,
                "out": out_written,
                "lods": summaries
            }))
        }
        "gamedev_rigged" => {
            let input = args.get("input").and_then(Value::as_str).ok_or("missing required 'input'")?;
            let out = args.get("out").and_then(Value::as_str).ok_or("missing required 'out'")?;
            let (loaded, stem) = load_game_path_or_inline(input).map_err(|e| e.to_string())?;
            let LoadedGameInput::Scene(scene) = loaded else {
                return Err("gamedev_rigged needs a .sculta script with bone(...)".into());
            };
            let name = args.get("name").and_then(Value::as_str).unwrap_or(&stem);
            crate::rigged::compile_rigged(
                &scene,
                name,
                std::path::Path::new(out),
                args.get("tscn").and_then(Value::as_str).map(std::path::Path::new),
            )
        }
        "gamedev_collider" => {
            let input = args
                .get("input")
                .and_then(Value::as_str)
                .ok_or("missing required 'input'")?;
            let engine = parse_engine(args).map_err(|e| e.to_string())?;
            let (loaded, inferred_name) =
                load_game_path_or_inline(input).map_err(|e| e.to_string())?;
            let asset_name = args
                .get("name")
                .and_then(Value::as_str)
                .map_or(inferred_name, str::to_string);
            let kind = match args.get("kind").and_then(Value::as_str) {
                Some(k) => ColliderKind::from_str(k).map_err(|e| e.to_string())?,
                None => ColliderKind::ConvexDecomp,
            };
            let max_hulls = args.get("max_hulls").and_then(Value::as_u64).unwrap_or(8) as usize;
            let concavity_threshold = args
                .get("concavity_threshold")
                .and_then(Value::as_f64)
                .unwrap_or(0.08);
            let mesh = loaded.into_merged_mesh().map_err(|e| e.to_string())?;
            let (_, report) = generate_colliders_capped(
                &asset_name,
                &mesh,
                kind,
                engine,
                max_hulls,
                concavity_threshold,
                DEFAULT_MAX_HULL_VERTS,
            )
            .map_err(|e| e.to_string())?;

            let mut out_written = None;
            if let Some(out_path) = args.get("out").and_then(Value::as_str) {
                let mut opts = CompileOptions::for_engine(engine, &asset_name);
                opts.collider = Some(kind);
                opts.max_hulls = max_hulls;
                opts.concavity_threshold = concavity_threshold;
                let compiled = compile_game_mesh(&mesh, &opts).map_err(|e| e.to_string())?;
                std::fs::write(out_path, &compiled.glb).map_err(|e| e.to_string())?;
                out_written = Some(out_path.to_string());
            }

            Ok(json!({
                "out": out_written,
                "report": report
            }))
        }
        other => Err(format!("unknown sculta-gamedev MCP tool '{other}'")),
    }
}

/// Handle a single JSON-RPC 2.0 request value and return an optional response.
#[must_use]
pub fn handle_request(req: &Value) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or(Value::Null);

    match method {
        "initialize" => id.map(|id_val| {
            json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "sculta-gamedev",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            })
        }),
        "notifications/initialized" | "initialized" => None,
        "ping" => id.map(|id_val| json!({ "jsonrpc": "2.0", "id": id_val, "result": {} })),
        "tools/list" => id.map(|id_val| {
            json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "result": { "tools": tools_list_json() }
            })
        }),
        "tools/call" => {
            let tool_name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let content = match call_tool(tool_name, &args) {
                Ok(val) => {
                    let txt = serde_json::to_string_pretty(&val).unwrap_or_default();
                    json!({
                        "content": [{ "type": "text", "text": txt }],
                        "isError": false
                    })
                }
                Err(msg) => json!({
                    "content": [{ "type": "text", "text": msg }],
                    "isError": true
                }),
            };
            id.map(|id_val| {
                json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "result": content
                })
            })
        }
        other => id.map(|id_val| {
            json!({
                "jsonrpc": "2.0",
                "id": id_val,
                "error": {
                    "code": -32601,
                    "message": format!("method not found: {other}")
                }
            })
        }),
    }
}

/// Run the JSON-RPC 2.0 stdio server loop until EOF.
pub fn serve_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    // Split on bytes: `lines()` fails on a non-UTF-8 request and would end the session.
    for line in stdin.lock().split(b'\n') {
        let Ok(line) = String::from_utf8(line?) else {
            let err = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "parse error: request is not valid UTF-8" }
            });
            writeln!(out, "{err}")?;
            out.flush()?;
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => handle_request(&req),
            Err(e) => Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("parse error: {e}") }
            })),
        };
        if let Some(r) = resp {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}
