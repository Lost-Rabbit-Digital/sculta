//! `sculta-gamedev` CLI & opt-in stdio MCP server (`sculta-gamedev --mcp`).
//!
//! Exit codes:
//! - `0`: success
//! - `1`: runtime / geometry / I/O error
//! - `2`: invalid CLI usage
//! - `3`: QA gate failed (`sculta-gamedev check`)

use sculta_gamedev::TextureSet;
use sculta_gamedev::{
    audit_game_path_or_inline, batch_compile_paths, build_asset_manifest,
    compile_game_mesh, compile_game_scene, generate_colliders_capped, generate_godot_tscn,
    generate_lod_chain, load_game_path_or_inline, mcp, parse_variant_spec, relative_resource_path,
    split_kit_scene, AoMode, BakeOptions, BatchOptions, ColliderKind, CompileOptions, GameEngine,
    LoadedGameInput, LodOptions, MaterialVariant, PivotMode, QaOptions, QaStatus, SocketSpec,
    SplitKitOptions, TrimSheetLayout, Uv0Mode, DEFAULT_FWN_POWER, DEFAULT_MAX_HULL_VERTS,
    unity_metallic_smoothness,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;

fn print_help() {
    eprintln!(
        "sculta-gamedev {} — Opt-in game-asset compiler & QA gate for Sculta\n\
         \n\
         USAGE:\n\
         \x20 sculta-gamedev presets [--json]\n\
         \x20 sculta-gamedev check <input> [--engine godot|unity|unreal|threejs|bevy]\n\
         \x20                       [--max-tris N] [--max-draw-calls N] [--require-grounded] [--lowpoly] [--ps1] [--json]\n\
         \x20 sculta-gamedev compile <input> --out <file.glb> [OPTIONS]\n\
         \x20   --engine godot|unity|unreal|threejs|bevy   Target engine preset (default: godot)\n\
         \x20   --name <asset_name>                        Root name for LODs/colliders\n\
         \x20   --pivot keep|bottom_center|center|bottom_corner\n\
         \x20   --scale <factor> | --height <units>        Uniform scale, or fit the Z height (sockets scale too)\n\
         \x20   --uv0-mode box|atlas|palette|trim_sheet    UV0 strategy (world box, Hullyeah atlas, 1-draw palette, or trim sheet)\n\
         \x20   --palette-uv                               Shortcut for --uv0-mode palette (64x64 Albedo+ORM swatch -> 1 draw call)\n\
         \x20   --lowpoly                                  For flat-coloured models: --palette-uv --parts --drop-hidden, no tangents or UV1, metres\n\
         \x20   --ps1                                      For PS1-style games: textures at most 256 px, 15-bit and unfiltered, no other maps, --parts, no tangents or UV1, metres\n\
         \x20   --parts                                    One node per named part and inst() copy, at its own pivot(...), so the game can move it\n\
         \x20   --allow-loose                              With --lowpoly: compile even if a piece hangs in the air\n\
         \x20   --drop-hidden                              Leave out faces that nothing outside can see\n\
         \x20   --share-equal                              Pieces of the same shape and material share one atlas patch, also turned or mirrored (needs --uv0-mode atlas; not with --bake-maps)\n\
         \x20   --trim-sheet <ultimate|layout.json>        Snap faces by CAD tags (bevel/top/side) onto horizontal trim strips\n\
         \x20   --weighted-normals                         Exact pre-triangulation Face-Weighted Normals on CAD n-gons\n\
         \x20   --weighted-normal-power <p>                FWN area exponent (default: 2.0)\n\
         \x20   --texture <mat=folder>                     Embed basecolor/normal/orm PNGs on mat (repeatable)\n\
         \x20   --external-textures                        Save images beside the .glb, so models that share one share its file\n\
         \x20   --texture-layout <unity>                   Also write <name>_metallic_smoothness.png (R metal, G occlusion, B 0, A smoothness) for Unity's Standard shader\n\
         \x20   --variant <Name=mat:r,g,b[:m[:r]];...>     Add KHR_materials_variants finish/theme (repeatable)\n\
         \x20   --box-uv <meters>                          Replace every UV0 with a world-scale box projection (default: keep the model's UVs; 1.0 for faces without)\n\
         \x20   --uv1 / --no-uv1                           Generate lightmap TEXCOORD_1\n\
         \x20   --uv1-res <px>                             Lightmap resolution for gutter padding (default: 512)\n\
         \x20   --no-tangents                              Skip MikkTSpace TANGENT generation\n\
         \x20   --bake-ao                                  Bake Fast-SDF-AO (or BVH raytraced AO) into COLOR_0\n\
         \x20   --ao-mode fast_sdf|raytrace                AO solver (default: fast_sdf)\n\
         \x20   --ao-rays <N>                              Fibonacci AO rays when --ao-mode raytrace (default: 16)\n\
         \x20   --toon <steps>                             Quantize directional COLOR_0 ramp into N cel bands\n\
         \x20   --bake-maps <res>                          Bake embedded Normal+ORM+Albedo PNGs (1 draw call!)\n\
         \x20   --quantize                                 Enable KHR_mesh_quantization (~2x smaller GLB)\n\
         \x20   --unlit                                    Emit KHR_materials_unlit on materials\n\
         \x20   --no-vcache                                Disable Forsyth vertex cache optimization\n\
         \x20   --lods <0.5,0.25>                          Comma-separated LOD reduction ratios\n\
         \x20   --collider none|box|sphere|capsule|convex_hull|convex_decomp\n\
         \x20   --max-hulls <N>                            Max convex hulls for convex_decomp (default: 8)\n\
         \x20   --max-hull-verts <N>                       Max vertices per convex hull (default: 32)\n\
         \x20   --socket <Name=x,y,z>                      Add SOCKET_<Name> attachment node (repeatable)\n\
         \x20   --tscn <file.tscn>                         Emit Godot 4 .tscn sidecar (StaticBody3D + Marker3D)\n\
         \x20   --manifest <file.json>                     Emit cross-engine Asset Manifest JSON sidecar\n\
         \x20   --json                                     Emit machine-readable JSON report\n\
         \x20 sculta-gamedev split <kit.sculta> --out-dir <dir> [--engine ...] [--weighted-normals]\n\
         \x20                       [--palette-uv] [--lowpoly [--allow-loose]] [--ps1] [--trim-sheet ...] [--quantize] [--tscn] [--manifest] [--jobs N] [--json]\n\
         \x20 sculta-gamedev batch <inputs...> --out-dir <dir> [--jobs N] [--engine ...] [--quantize]\n\
         \x20                       [--lowpoly [--allow-loose]] [--ps1] [--bake-maps N] [--tscn] [--manifest] [--qa] [--json]\n\
         \x20 sculta-gamedev bake-maps <model.sculta|glb> --out <folder> [--high <finer model>] [--maps LIST] [--cage D]\n\
         \x20 sculta-gamedev bake-light <room.sculta|glb> --out <file.glb> [--size N] [--samples N] [--ao S]\n\
         \x20                          [--sun az,el,strength] [--sky r,g,b,strength] [--light x,y,z,power]... [--view x,y,z]...\n\
         \x20 sculta-gamedev lods <input> [--engine ...] [--ratios 0.5,0.25] [--out <file.glb>] [--json]\n\
         \x20 sculta-gamedev collider <input> [--engine ...] [--kind decomp|hull|box|sphere|capsule]\n\
         \x20                          [--max-hulls N] [--out <file.glb>] [--json]\n\
         \x20 sculta-gamedev rigged <script.sculta> --out <file.glb> [--tscn <file.tscn>] [--name N]\n\
         \x20                          (skinned GLB from bone()/bind() script; prints JSON report)\n\
         \x20 sculta-gamedev --mcp                       Run stdio JSON-RPC 2.0 MCP server\n",
        env!("CARGO_PKG_VERSION")
    );
}

fn has_images(mesh: &sculta_core::PolyMesh) -> bool {
    mesh.materials.iter().any(|m| m.images().iter().any(Option::is_some))
}

fn warn_godot_quantize(engine: GameEngine, quantize: bool) {
    if quantize && engine == GameEngine::Godot {
        eprintln!(
            "warning: Godot cannot import KHR_mesh_quantization; --quantize only packs UVs and vertex colours"
        );
    }
}

fn parse_ratios_csv(raw: &str) -> Result<Vec<f64>, String> {
    let mut out = Vec::new();
    for tok in raw.split(',') {
        let t = tok.trim();
        if t.is_empty() {
            continue;
        }
        let v: f64 = t.parse().map_err(|_| format!("invalid LOD ratio '{t}'"))?;
        out.push(v);
    }
    Ok(out)
}

fn next_arg<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn run_presets(args: &[String]) -> ExitCode {
    let json_mode = args.iter().any(|a| a == "--json");
    let presets: Vec<_> = GameEngine::ALL.iter().map(|e| e.preset()).collect();
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "presets": presets })).unwrap_or_default()
        );
    } else {
        for p in presets {
            println!(
                "{:<8} | {:<36} | tris<={:<6} | draws<={} | {}",
                p.engine.as_str(),
                p.label,
                p.default_tri_budget,
                p.default_max_draw_calls,
                p.collider_note
            );
        }
    }
    ExitCode::SUCCESS
}

fn run_check(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("error: `check` requires <input>");
        return ExitCode::from(2);
    }
    let input = &args[0];
    let mut engine = GameEngine::Godot;
    let mut max_tris: Option<usize> = None;
    let mut max_draw_calls: Option<usize> = None;
    let mut require_grounded = false;
    let (mut lowpoly, mut ps1) = (false, false);
    let mut json_mode = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--max-tris" => match next_arg(args, &mut i, "--max-tris").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --max-tris '{s}'"))
            }) {
                Ok(v) => max_tris = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--max-draw-calls" => match next_arg(args, &mut i, "--max-draw-calls").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --max-draw-calls '{s}'"))
            }) {
                Ok(v) => max_draw_calls = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--require-grounded" => require_grounded = true,
            "--lowpoly" => lowpoly = true,
            "--ps1" => ps1 = true,
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown option '{other}' for `check`");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let mut opts = QaOptions::for_engine(engine);
    if ps1 {
        opts = opts.ps1();
    }
    if let Some(v) = max_tris {
        opts.max_tris = v;
    }
    if let Some(v) = max_draw_calls {
        opts.max_draw_calls = v;
    }
    opts.require_grounded = require_grounded;
    opts.lowpoly = lowpoly;

    let report = match audit_game_path_or_inline(input, &opts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!(
            "QA [{}] {} (fails={}, warns={}, tris={}, draws={}, acmr={:.2}->{:.2})",
            report.engine.as_str(),
            if report.passed { "PASS" } else { "FAIL" },
            report.fail_count,
            report.warn_count,
            report.stats.triangles,
            report.stats.draw_calls,
            report.stats.acmr_raw,
            report.stats.acmr_optimized
        );
        for c in &report.checks {
            let tag = match c.status {
                QaStatus::Pass => "PASS",
                QaStatus::Warn => "WARN",
                QaStatus::Fail => "FAIL",
            };
            println!("  [{tag}] {:<20} {}", c.id, c.summary);
            if let Some(hint) = &c.hint {
                println!("         hint: {hint}");
            }
        }
    }

    if report.passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    }
}

fn run_rigged(args: &[String]) -> ExitCode {
    let mut input = None;
    let mut out = None;
    let mut tscn = None;
    let mut name = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" | "-o" => out = it.next().cloned(),
            "--tscn" => tscn = it.next().cloned(),
            "--name" => name = it.next().cloned(),
            "--json" => {}
            s if input.is_none() && !s.starts_with("--") => input = Some(s.to_string()),
            other => {
                eprintln!("error: unknown rigged option '{other}'");
                return ExitCode::from(2);
            }
        }
    }
    let (Some(input), Some(out)) = (input, out) else {
        eprintln!("error: `rigged <script.sculta> --out <file.glb> [--tscn <file.tscn>] [--name N]`");
        return ExitCode::from(2);
    };
    let result = sculta_gamedev::load_game_path_or_inline(&input)
        .map_err(|e| e.to_string())
        .and_then(|(loaded, stem)| match loaded {
            sculta_gamedev::LoadedGameInput::Scene(scene) => sculta_gamedev::rigged::compile_rigged(
                &scene,
                name.as_deref().unwrap_or(&stem),
                std::path::Path::new(&out),
                tscn.as_deref().map(std::path::Path::new),
            ),
            _ => Err("rigged needs a .sculta script with bone(...) and bind(...)".into()),
        });
    match result {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn run_compile(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("error: `compile` requires <input>");
        return ExitCode::from(2);
    }
    let input = &args[0];
    let mut out_path: Option<String> = None;
    let mut engine = GameEngine::Godot;
    let mut custom_name: Option<String> = None;
    let mut pivot: Option<PivotMode> = None;
    let mut scale: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut uv0_mode = Uv0Mode::Box;
    let mut box_uv: Option<f64> = None;
    let mut uv1_override: Option<bool> = None;
    let mut uv1_res: Option<u32> = None;
    let mut no_tangents = false;
    let (mut lowpoly, mut parts, mut drop_hidden, mut allow_loose, mut ps1) = (false, false, false, false, false);
    let mut share_equal = false;
    let mut bake_ao = false;
    let mut ao_mode = AoMode::FastSdf;
    let mut ao_rays: usize = 16;
    let mut toon_steps: Option<u8> = None;
    let mut bake_maps_res: Option<u32> = None;
    let mut quantize = false;
    let mut unlit = false;
    let mut weighted_normals = false;
    let mut weighted_normal_power = DEFAULT_FWN_POWER;
    let mut trim_sheet: Option<TrimSheetLayout> = None;
    let mut variants: Vec<MaterialVariant> = Vec::new();
    let mut texture_sets: Vec<TextureSet> = Vec::new();
    let mut no_vcache = false;
    let mut external_textures = false;
    let mut texture_layout_unity = false;
    let mut lods: Vec<f64> = Vec::new();
    let mut collider_override: Option<Option<ColliderKind>> = None;
    let mut max_hulls: usize = 8;
    let mut max_hull_verts: usize = DEFAULT_MAX_HULL_VERTS;
    let mut sockets: Vec<SocketSpec> = Vec::new();
    let mut tscn_out: Option<String> = None;
    let mut manifest_out: Option<String> = None;
    let mut json_mode = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => match next_arg(args, &mut i, "--out") {
                Ok(v) => out_path = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--name" => match next_arg(args, &mut i, "--name") {
                Ok(v) => custom_name = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--scale" | "--height" => {
                let flag = args[i].clone();
                match next_arg(args, &mut i, &flag).and_then(|s| {
                    s.parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .ok_or_else(|| format!("invalid {flag} '{s}' (expected a positive number)"))
                }) {
                    Ok(v) => {
                        if flag == "--scale" {
                            scale = Some(v);
                        } else {
                            height = Some(v);
                        }
                    }
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--pivot" => match next_arg(args, &mut i, "--pivot")
                .and_then(|s| PivotMode::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(p) => pivot = Some(p),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--uv0-mode" => match next_arg(args, &mut i, "--uv0-mode")
                .and_then(|s| Uv0Mode::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(m) => uv0_mode = m,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--palette-uv" => uv0_mode = Uv0Mode::Palette,
            "--lowpoly" => lowpoly = true,
            "--ps1" => ps1 = true,
            "--parts" => parts = true,
            "--drop-hidden" => drop_hidden = true,
            "--share-equal" => share_equal = true,
            "--allow-loose" => allow_loose = true,
            "--trim-sheet" => match next_arg(args, &mut i, "--trim-sheet") {
                Ok(spec) => match load_trim_sheet_arg(spec) {
                    Ok(layout) => {
                        uv0_mode = Uv0Mode::TrimSheet;
                        trim_sheet = Some(layout);
                    }
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                },
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--weighted-normals" => weighted_normals = true,
            "--weighted-normal-power" => {
                match next_arg(args, &mut i, "--weighted-normal-power").and_then(|s| {
                    s.parse::<f64>()
                        .map_err(|_| format!("invalid --weighted-normal-power '{s}'"))
                }) {
                    Ok(v) => {
                        weighted_normals = true;
                        weighted_normal_power = v;
                    }
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--texture" => {
                match next_arg(args, &mut i, "--texture").and_then(TextureSet::parse_spec) {
                    Ok(v) => texture_sets.push(v),
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--variant" => match next_arg(args, &mut i, "--variant")
                .and_then(|s| parse_variant_spec(s).map_err(|e| e.to_string()))
            {
                Ok(v) => variants.push(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--box-uv" => match next_arg(args, &mut i, "--box-uv").and_then(|s| {
                s.parse::<f64>()
                    .map_err(|_| format!("invalid --box-uv '{s}'"))
            }) {
                Ok(v) => box_uv = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--uv1" => uv1_override = Some(true),
            "--no-uv1" => uv1_override = Some(false),
            "--uv1-res" => match next_arg(args, &mut i, "--uv1-res").and_then(|s| {
                s.parse::<u32>()
                    .map_err(|_| format!("invalid --uv1-res '{s}'"))
            }) {
                Ok(v) => uv1_res = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--no-tangents" => no_tangents = true,
            "--bake-ao" => bake_ao = true,
            "--ao-mode" => match next_arg(args, &mut i, "--ao-mode")
                .and_then(|s| AoMode::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(m) => {
                    bake_ao = true;
                    ao_mode = m;
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--ao-rays" => match next_arg(args, &mut i, "--ao-rays").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --ao-rays '{s}'"))
            }) {
                Ok(v) => {
                    bake_ao = true;
                    ao_rays = v;
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--toon" => match next_arg(args, &mut i, "--toon")
                .and_then(|s| s.parse::<u8>().map_err(|_| format!("invalid --toon '{s}'")))
            {
                Ok(v) => {
                    bake_ao = true;
                    toon_steps = Some(v.max(2));
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--bake-maps" => match next_arg(args, &mut i, "--bake-maps").and_then(|s| {
                s.parse::<u32>()
                    .map_err(|_| format!("invalid --bake-maps '{s}'"))
            }) {
                Ok(v) => bake_maps_res = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--quantize" => quantize = true,
            "--unlit" => unlit = true,
            "--no-vcache" => no_vcache = true,
            "--external-textures" => external_textures = true,
            "--texture-layout" => match next_arg(args, &mut i, "--texture-layout") {
                Ok("unity") => texture_layout_unity = true,
                Ok(v) => {
                    eprintln!("error: unknown --texture-layout '{v}' (expected unity)");
                    return ExitCode::from(2);
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--lods" => match next_arg(args, &mut i, "--lods").and_then(parse_ratios_csv) {
                Ok(v) => lods = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--collider" => match next_arg(args, &mut i, "--collider") {
                Ok(s) if s.eq_ignore_ascii_case("none") => collider_override = Some(None),
                Ok(s) => match ColliderKind::from_str(s) {
                    Ok(k) => collider_override = Some(Some(k)),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                },
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--max-hulls" => match next_arg(args, &mut i, "--max-hulls").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --max-hulls '{s}'"))
            }) {
                Ok(v) => max_hulls = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--max-hull-verts" => match next_arg(args, &mut i, "--max-hull-verts").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --max-hull-verts '{s}'"))
            }) {
                Ok(v) => max_hull_verts = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--socket" => match next_arg(args, &mut i, "--socket")
                .and_then(|s| SocketSpec::parse_cli(s).map_err(|e| e.to_string()))
            {
                Ok(sock) => sockets.push(sock),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--tscn" => match next_arg(args, &mut i, "--tscn") {
                Ok(v) => tscn_out = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--manifest" => match next_arg(args, &mut i, "--manifest") {
                Ok(v) => manifest_out = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown option '{other}' for `compile`");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let Some(out_path) = out_path else {
        eprintln!("error: `compile` requires --out <file.glb>");
        return ExitCode::from(2);
    };

    let (loaded, inferred_name) = match load_game_path_or_inline(input) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    if let LoadedGameInput::Scene(scene) = &loaded {
        if !scene.rig.is_empty() {
            eprintln!(
                "warning: this script has a rig; compile writes a static mesh without skeleton or clips. \
                 Use `sculta-gamedev rigged {input} --out x.glb --tscn x.tscn` for a skinned character."
            );
        }
    }
    let asset_name = custom_name.unwrap_or(inferred_name);
    let mut opts = CompileOptions::for_engine(engine, asset_name);
    if let Some(p) = pivot {
        opts.pivot = p;
    }
    if let Some(v) = scale {
        opts.scale = v;
    }
    opts.target_height = height;
    opts.uv0_mode = uv0_mode;
    opts.separate_parts = parts;
    opts.drop_hidden = drop_hidden;
    opts.share_equal = share_equal;
    if lowpoly {
        opts = opts.lowpoly();
        opts.refuse_loose = !allow_loose;
    }
    if ps1 {
        opts = opts.ps1();
    }
    opts.to_metres &= scale.is_none();
    if let (LoadedGameInput::Scene(scene), None, None, false) = (&loaded, scale, height, lowpoly || ps1) {
        let metres = scene.unit.meters_per_unit();
        if (metres - 1.0).abs() > 1e-9 {
            eprintln!("warning: this script is not in metres, but games read glTF as metres; add --scale {metres} (--lowpoly and --ps1 do so themselves)");
        }
    }
    if let Some(b) = box_uv {
        opts.box_uv_meters = Some(b);
    }
    if let Some(u) = uv1_override {
        opts.generate_uv1 = u;
    }
    if let Some(r) = uv1_res {
        opts.uv1_res = r;
    }
    if no_tangents {
        opts.generate_tangents = false;
    }
    if bake_ao {
        opts.bake_vcolor = Some(BakeOptions {
            ao_mode,
            ao_rays,
            toon_steps,
            ..BakeOptions::default()
        });
    }
    opts.bake_maps_res = bake_maps_res;
    opts.quantize = quantize;
    warn_godot_quantize(engine, quantize);
    opts.unlit = unlit;
    opts.weighted_normals = weighted_normals;
    opts.weighted_normal_power = weighted_normal_power;
    opts.trim_sheet = trim_sheet;
    opts.variants = variants;
    opts.optimize_vcache = !no_vcache;
    opts.lod_ratios = lods;
    if let Some(co) = collider_override {
        opts.collider = co;
    }
    opts.max_hulls = max_hulls;
    opts.max_hull_verts = max_hull_verts;
    opts.sockets = sockets;
    opts.texture_sets = texture_sets;
    if engine == GameEngine::Godot {
        opts.embed_colliders = tscn_out.is_none();
        opts.embed_sockets = opts.embed_colliders;
        if tscn_out.is_none() && !opts.lod_ratios.is_empty() {
            eprintln!(
                "warning: Godot draws every LOD mesh at once without --tscn visibility ranges"
            );
        }
    }

    let own_images = match &loaded {
        LoadedGameInput::Mesh(m) => has_images(m),
        LoadedGameInput::Scene(s) => s.placed_nodes().any(|n| has_images(n.mesh)),
    };
    if own_images {
        if opts.bake_maps_res.is_some() || opts.uv0_mode == Uv0Mode::Palette {
            eprintln!("warning: the model's own image textures are not used by --bake-maps or --palette-uv, which colour it from its material values");
        } else if opts.uv0_mode != Uv0Mode::Box || opts.box_uv_meters.is_some() {
            eprintln!("warning: the model's own image textures no longer line up, because --uv0-mode, --trim-sheet or --box-uv replaces the UVs they were made for");
        }
    }

    let compiled = match loaded {
        LoadedGameInput::Mesh(m) => compile_game_mesh(&m, &opts),
        LoadedGameInput::Scene(s) => compile_game_scene(&s, &opts),
    };
    let compiled = match compiled {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    let p = Path::new(&out_path);
    if let Some(parent) = p.parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                eprintln!("error: failed to create output directory: {e}");
                return ExitCode::from(1);
            }
        }
    }
    if let Err(e) = std::fs::write(p, &compiled.glb) {
        eprintln!("error: failed to write '{out_path}': {e}");
        return ExitCode::from(1);
    }
    if texture_layout_unity {
        match unity_metallic_smoothness(&compiled.glb) {
            Ok(files) if files.is_empty() => {
                eprintln!("warning: --texture-layout unity: the model has no metallic-roughness map to repack");
            }
            Ok(files) => {
                for (name, png) in files {
                    let file = p.with_file_name(&name);
                    if let Err(e) = std::fs::write(&file, png) {
                        eprintln!("error: failed to write '{}': {e}", file.display());
                        return ExitCode::from(1);
                    }
                    eprintln!("NOTE: wrote {}", file.display());
                }
            }
            Err(e) => {
                eprintln!("error: --texture-layout unity: {e}");
                return ExitCode::from(1);
            }
        }
    }
    if external_textures {
        match sculta_core::map_files::externalize_images(p) {
            Ok(replaced) => replaced.iter().for_each(|f| eprintln!("NOTE: replaced {f}, which had other contents")),
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        }
    }
    let glb_name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("asset.glb");
    if let Some(tp) = &tscn_out {
        let tscn = generate_godot_tscn(
            &compiled.report.asset_name,
            &relative_resource_path(Path::new(tp), p),
            &compiled.colliders,
            &opts.sockets,
            &compiled.report,
        );
        if let Err(e) = std::fs::write(tp, tscn) {
            eprintln!("error: failed to write '{tp}': {e}");
            return ExitCode::from(1);
        }
    }
    if let Some(mp) = &manifest_out {
        let mf = build_asset_manifest(glb_name, &compiled.report, &opts.sockets, None);
        if let Err(e) = std::fs::write(mp, serde_json::to_string_pretty(&mf).unwrap_or_default()) {
            eprintln!("error: failed to write '{mp}': {e}");
            return ExitCode::from(1);
        }
    }

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "out": out_path, "report": compiled.report }))
                .unwrap_or_default()
        );
    } else {
        let r = &compiled.report;
        let hidden = if opts.drop_hidden { format!(", hidden={}", r.hidden_faces) } else { String::new() };
        println!(
            "COMPILED {} -> {} ({} bytes, engine={}, tris={}, draws={}, ACMR {:.2}->{:.2}, hulls={}, sockets={}{}{})",
            r.asset_name,
            out_path,
            r.glb_bytes,
            r.engine.as_str(),
            r.lod0_triangles,
            r.draw_calls_lod0,
            r.acmr_before,
            r.acmr_after,
            r.collider_report.as_ref().map_or(0, |c| c.hull_count),
            r.socket_names.len(),
            hidden,
            r.shared_equal_pieces.map_or(String::new(), |n| format!(", shared_pieces={n}"))
        );
    }
    ExitCode::SUCCESS
}

const BAKE_MAPS_USAGE: &str = "usage: sculta-gamedev bake-maps <model.sculta|glb> --out <folder>
  [--high <finer.sculta|glb>] [--maps ao,curvature,thickness,position,normal_world,normal,height]
  [--part name]... [--size 1024] [--samples 1|2|4|8] [--cage distance] [--padding 16] [--name file_name_start]";

fn bake_maps_command(args: &[String]) -> Result<(), String> {
    let input = Path::new(args.first().ok_or(BAKE_MAPS_USAGE)?);
    let mut opts = sculta_gamedev::maps::MapOptions::default();
    let (mut out, mut high, mut name) = (None, None, None);
    for pair in args[1..].chunks(2) {
        let [flag, value] = pair else { return Err(format!("{} needs a value", pair[0])) };
        let whole = || value.parse::<u32>().map_err(|_| format!("{flag} needs a whole number, got '{value}'"));
        match flag.as_str() {
            "--out" | "-o" => out = Some(PathBuf::from(value)),
            "--high" => high = Some(PathBuf::from(value)),
            "--name" => name = Some(value.clone()),
            "--maps" => opts.maps = value.split(',').map(|m| m.trim().to_string()).collect(),
            "--part" => opts.parts.push(value.clone()),
            "--size" => opts.size = whole()?,
            "--samples" => opts.samples = whole()?,
            "--padding" => opts.padding = whole()?,
            "--cage" => opts.cage = Some(value.parse().map_err(|_| format!("--cage needs a number, got '{value}'"))?),
            other => return Err(format!("unknown option '{other}'\n{BAKE_MAPS_USAGE}")),
        }
    }
    let out = out.ok_or("bake-maps needs --out <folder>")?;
    let name = name.unwrap_or_else(|| input.file_stem().unwrap_or_default().to_string_lossy().into_owned());
    let load = |path: &Path| sculta_gamedev::load_game_path(path).map_err(|e| format!("{}: {e}", path.display()));
    let started = std::time::Instant::now();
    let (low, high) = (load(input)?, high.as_deref().map(load).transpose()?);
    let baked = sculta_gamedev::maps::bake_maps(&low, high.as_ref(), &opts).map_err(|e| e.to_string())?;
    for note in &baked.notes {
        eprintln!("NOTE: {note}");
    }
    sculta_gamedev::maps::write_maps(&baked, &out, &name).map_err(|e| e.to_string())?;
    let list: Vec<&str> = baked.maps.iter().map(|m| m.0).collect();
    println!("BAKED {name} {0}x{0} -> {1} ({2}) in {3:.1}s", opts.size, out.display(), list.join(", "), started.elapsed().as_secs_f64());
    Ok(())
}

const BAKE_LIGHT_USAGE: &str = "usage: sculta-gamedev bake-light <room.sculta|glb> --out <file.glb>
  [--size 1024] [--samples 64] [--bounces 4] [--ao 0.5] [--ao-distance 1]
  [--sun azimuth,elevation,strength] [--sun-color r,g,b] [--sky r,g,b,strength]
  [--light x,y,z,power[,r,g,b]]... [--view x,y,z]... [--texel-scale part=N]... [--png atlas.png]
  [--texture material=folder]... [--box-uv metres] [--no-denoise]";

fn numbers(text: &str, flag: &str) -> Result<Vec<f64>, String> {
    text.split(',')
        .map(|v| v.trim().parse::<f64>().ok().filter(|n| n.is_finite()))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| format!("{flag} needs comma separated numbers, got '{text}'"))
}

fn bake_light_command(args: &[String]) -> Result<(), String> {
    let input = args.first().ok_or(BAKE_LIGHT_USAGE)?;
    let mut opts = sculta_gamedev::light::LightBakeOptions::default();
    let (mut out, mut png) = (None, None);
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag == "--no-denoise" {
            opts.denoise = false;
            i += 1;
            continue;
        }
        let value = args.get(i + 1).ok_or_else(|| format!("{flag} needs a value"))?;
        i += 2;
        let one = || numbers(value, flag).and_then(|v| v.first().copied().filter(|_| v.len() == 1).ok_or_else(|| format!("{flag} needs one number")));
        match flag {
            "--out" | "-o" => out = Some(value.clone()),
            "--png" => png = Some(value.clone()),
            "--texture" => opts.textures.push(TextureSet::parse_spec(value)?),
            "--box-uv" => opts.box_uv_meters = one()?,
            "--size" => opts.size = one()? as u32,
            "--samples" => opts.samples = one()? as u32,
            "--bounces" => opts.bounces = one()? as u32,
            "--ao" => opts.ao = one()?,
            "--ao-distance" => opts.ao_distance = one()?,
            "--sun" => {
                let [az, el, strength] = numbers(value, flag)?[..] else {
                    return Err("--sun needs azimuth,elevation,strength".into());
                };
                (opts.sun_azimuth, opts.sun_elevation, opts.sun_strength) = (az, el, strength);
            }
            "--sun-color" => {
                let [r, g, b] = numbers(value, flag)?[..] else {
                    return Err("--sun-color needs r,g,b".into());
                };
                opts.sun_color = [r, g, b];
            }
            "--sky" => {
                let [r, g, b, strength] = numbers(value, flag)?[..] else {
                    return Err("--sky needs r,g,b,strength".into());
                };
                (opts.sky_color, opts.sky_strength) = ([r, g, b], strength);
            }
            "--light" => {
                let v = numbers(value, flag)?;
                let color = match v.len() {
                    4 => [1.0; 3],
                    7 => [v[4], v[5], v[6]],
                    _ => return Err("--light needs x,y,z,power[,r,g,b]".into()),
                };
                opts.lights.push(sculta_gamedev::light::PointLight { position: [v[0], v[1], v[2]], color, power: v[3] });
            }
            "--texel-scale" => {
                let (part, scale) = value.split_once('=').ok_or("--texel-scale needs part=N")?;
                let scale = scale.trim().parse::<f64>().map_err(|_| format!("--texel-scale needs a number, got '{scale}'"))?;
                opts.texel_scales.push((part.trim().to_string(), scale));
            }
            "--view" => {
                let [x, y, z] = numbers(value, flag)?[..] else {
                    return Err("--view needs x,y,z".into());
                };
                opts.views.push([x, y, z]);
            }
            other => return Err(format!("unknown option '{other}'\n{BAKE_LIGHT_USAGE}")),
        }
    }
    let out = out.ok_or("bake-light needs --out <file.glb>")?;
    let started = std::time::Instant::now();
    let baked = match sculta_gamedev::load_game_path(std::path::Path::new(input)).map_err(|e| e.to_string())? {
        sculta_gamedev::LoadedGameInput::Scene(scene) => sculta_gamedev::light::bake_light_scene(&scene, &opts),
        sculta_gamedev::LoadedGameInput::Mesh(mesh) => {
            sculta_gamedev::light::bake_light(&mesh, &[], sculta_core::Unit::Meter, &opts)
        }
    }
    .map_err(|e| e.to_string())?;
    std::fs::write(&out, &baked.glb).map_err(|e| format!("write {out}: {e}"))?;
    if let Some(png) = png {
        std::fs::write(&png, &baked.png).map_err(|e| format!("write {png}: {e}"))?;
    }
    println!(
        "BAKED {out}: {size}px atlas, {} texels, {} triangles, {} charts, {} unseen faces left out, {} colliders [{:.1}s]",
        baked.texels,
        baked.triangles,
        baked.charts,
        baked.unseen_faces,
        baked.colliders.len(),
        started.elapsed().as_secs_f64(),
        size = baked.size,
    );
    Ok(())
}

fn run_bake_light(args: &[String]) -> ExitCode {
    match bake_light_command(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::from(2)
        }
    }
}

fn run_lods(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("error: `lods` requires <input>");
        return ExitCode::from(2);
    }
    let input = &args[0];
    let mut engine = GameEngine::Godot;
    let mut ratios = vec![0.5, 0.25];
    let mut out_path: Option<String> = None;
    let mut json_mode = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--ratios" => match next_arg(args, &mut i, "--ratios").and_then(parse_ratios_csv) {
                Ok(v) if !v.is_empty() => ratios = v,
                Ok(_) => {
                    eprintln!("error: --ratios cannot be empty");
                    return ExitCode::from(2);
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--out" | "-o" => match next_arg(args, &mut i, "--out") {
                Ok(v) => out_path = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown option '{other}' for `lods`");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let (loaded, asset_name) = match load_game_path_or_inline(input) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    let mesh = match loaded.into_merged_mesh() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    let levels = match generate_lod_chain(
        &asset_name,
        &mesh,
        &LodOptions {
            ratios: ratios.clone(),
            engine,
            max_vol_err_pct: Some(15.0),
        },
    ) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    if let Some(out) = &out_path {
        let mut opts = CompileOptions::for_engine(engine, &asset_name);
        opts.lod_ratios = ratios;
        opts.collider = None;
        match compile_game_mesh(&mesh, &opts).and_then(|c| Ok(std::fs::write(out, &c.glb)?)) {
            Ok(()) => {}
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        }
    }

    let summaries: Vec<_> = levels.into_iter().map(|l| l.summary).collect();
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "out": out_path, "lods": summaries }))
                .unwrap_or_default()
        );
    } else {
        for s in summaries {
            println!(
                "{:<20} | tris={:<6} | WT={} | vol_err={:.2}% | haus={:.2}% | ACMR {:.2}->{:.2}",
                s.name,
                s.triangle_count,
                if s.watertight { "ok" } else { "NO" },
                s.volume_error_pct,
                s.hausdorff_pct,
                s.acmr_before,
                s.acmr_after
            );
        }
    }
    ExitCode::SUCCESS
}

fn run_collider(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("error: `collider` requires <input>");
        return ExitCode::from(2);
    }
    let input = &args[0];
    let mut engine = GameEngine::Godot;
    let mut kind = ColliderKind::ConvexDecomp;
    let mut max_hulls = 8usize;
    let mut out_path: Option<String> = None;
    let mut json_mode = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--kind" => match next_arg(args, &mut i, "--kind")
                .and_then(|s| ColliderKind::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(k) => kind = k,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--max-hulls" => match next_arg(args, &mut i, "--max-hulls").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --max-hulls '{s}'"))
            }) {
                Ok(v) => max_hulls = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--out" | "-o" => match next_arg(args, &mut i, "--out") {
                Ok(v) => out_path = Some(v.to_string()),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown option '{other}' for `collider`");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let (loaded, asset_name) = match load_game_path_or_inline(input) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    let mesh = match loaded.into_merged_mesh() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    let (_, report) = match generate_colliders_capped(
        &asset_name,
        &mesh,
        kind,
        engine,
        max_hulls,
        0.08,
        DEFAULT_MAX_HULL_VERTS,
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    if let Some(out) = &out_path {
        let mut opts = CompileOptions::for_engine(engine, &asset_name);
        opts.collider = Some(kind);
        opts.max_hulls = max_hulls;
        match compile_game_mesh(&mesh, &opts).and_then(|c| Ok(std::fs::write(out, &c.glb)?)) {
            Ok(()) => {}
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(1);
            }
        }
    }

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({ "out": out_path, "report": report }))
                .unwrap_or_default()
        );
    } else {
        println!(
            "COLLIDER [{}] hulls={} visual_vol={:.4} col_vol={:.4} tightness={:.2}x concavity={:.2}",
            report.engine.as_str(),
            report.hull_count,
            report.visual_volume,
            report.collider_volume,
            report.tightness_ratio,
            report.concavity
        );
        for c in &report.colliders {
            println!(
                "  - {:<32} V={:<4} T={:<4} WT={} vol={:.4}",
                c.name,
                c.vertex_count,
                c.triangle_count,
                if c.watertight { "ok" } else { "NO" },
                c.volume
            );
        }
    }
    ExitCode::SUCCESS
}

fn run_batch(args: &[String]) -> ExitCode {
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut out_dir: Option<PathBuf> = None;
    let mut engine = GameEngine::Godot;
    let mut jobs = 0usize;
    let mut quantize = false;
    let mut bake_maps_res: Option<u32> = None;
    let mut emit_tscn = false;
    let mut emit_manifest = false;
    let mut run_qa = false;
    let (mut lowpoly, mut allow_loose, mut ps1) = (false, false, false);
    let mut json_mode = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" => match next_arg(args, &mut i, "--out-dir") {
                Ok(v) => out_dir = Some(PathBuf::from(v)),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--jobs" | "-j" => match next_arg(args, &mut i, "--jobs").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --jobs '{s}'"))
            }) {
                Ok(v) => jobs = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--quantize" => quantize = true,
            "--bake-maps" => match next_arg(args, &mut i, "--bake-maps").and_then(|s| {
                s.parse::<u32>()
                    .map_err(|_| format!("invalid --bake-maps '{s}'"))
            }) {
                Ok(v) => bake_maps_res = Some(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--tscn" => emit_tscn = true,
            "--manifest" => emit_manifest = true,
            "--qa" => run_qa = true,
            "--lowpoly" => lowpoly = true,
            "--ps1" => ps1 = true,
            "--allow-loose" => allow_loose = true,
            "--json" => json_mode = true,
            other if other.starts_with('-') => {
                eprintln!("error: unknown option '{other}' for `batch`");
                return ExitCode::from(2);
            }
            path_arg => {
                let p = PathBuf::from(path_arg);
                if p.is_dir() {
                    if let Ok(entries) = std::fs::read_dir(&p) {
                        for entry in entries.flatten() {
                            let ep = entry.path();
                            if ep.is_file() {
                                if let Some(ext) = ep.extension().and_then(|e| e.to_str()) {
                                    if matches!(
                                        ext.to_ascii_lowercase().as_str(),
                                        "sculta" | "glb" | "obj" | "stl" | "3mf"
                                    ) {
                                        inputs.push(ep);
                                    }
                                }
                            }
                        }
                    }
                } else {
                    inputs.push(p);
                }
            }
        }
        i += 1;
    }

    let Some(out_dir) = out_dir else {
        eprintln!("error: `batch` requires --out-dir <dir>");
        return ExitCode::from(2);
    };
    inputs.sort();
    let mut tpl = CompileOptions::for_engine(engine, "asset");
    if lowpoly {
        tpl = tpl.lowpoly();
        tpl.refuse_loose = !allow_loose;
    }
    if ps1 {
        tpl = tpl.ps1();
    }
    tpl.quantize = quantize;
    warn_godot_quantize(engine, quantize);
    tpl.bake_maps_res = bake_maps_res;

    let report = match batch_compile_paths(
        &inputs,
        &out_dir,
        &BatchOptions {
            compile_template: tpl,
            jobs,
            emit_tscn,
            emit_manifest,
            run_qa,
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!(
            "BATCH {}/{} ok (failed={}, qa_failed={}, jobs={}, {:.1} ms, {:.1} meshes/s)",
            report.succeeded,
            report.total,
            report.failed,
            report.qa_failed,
            report.jobs,
            report.elapsed_ms,
            report.meshes_per_sec
        );
        for item in &report.items {
            if let Some(e) = &item.error {
                eprintln!("error: {}: {e}", item.input);
            }
        }
    }
    if report.failed > 0 {
        ExitCode::from(1)
    } else if report.qa_failed > 0 {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_help();
        return ExitCode::SUCCESS;
    }
    match args[0].as_str() {
        "-V" | "--version" => {
            println!("sculta-gamedev {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "--mcp" => match mcp::serve_stdio() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("mcp error: {e}");
                ExitCode::from(1)
            }
        },
        "presets" => run_presets(&args[1..]),
        "check" => run_check(&args[1..]),
        "compile" => run_compile(&args[1..]),
        "lods" => run_lods(&args[1..]),
        "collider" => run_collider(&args[1..]),
        "rigged" => run_rigged(&args[1..]),
        "bake-maps" => match bake_maps_command(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(1)
            }
        },
        "bake-light" => run_bake_light(&args[1..]),
        "batch" => run_batch(&args[1..]),
        "split" => run_split(&args[1..]),
        other => {
            eprintln!("error: unknown subcommand '{other}' (run `sculta-gamedev --help`)");
            ExitCode::from(2)
        }
    }
}

fn load_trim_sheet_arg(spec: &str) -> Result<TrimSheetLayout, String> {
    if spec.eq_ignore_ascii_case("ultimate") || spec.eq_ignore_ascii_case("default") {
        return Ok(TrimSheetLayout::ultimate_preset());
    }
    let raw = if spec.trim_start().starts_with('{') {
        spec.to_string()
    } else {
        std::fs::read_to_string(spec)
            .map_err(|e| format!("failed to read trim sheet '{spec}': {e}"))?
    };
    TrimSheetLayout::from_json_str(&raw).map_err(|e| e.to_string())
}

fn run_split(args: &[String]) -> ExitCode {
    if args.is_empty() {
        eprintln!("error: `split` requires <kit.sculta>");
        return ExitCode::from(2);
    }
    let input = &args[0];
    let mut out_dir: Option<PathBuf> = None;
    let mut engine = GameEngine::Godot;
    let mut pivot: Option<PivotMode> = None;
    let mut uv0_mode = Uv0Mode::Box;
    let mut trim_sheet: Option<TrimSheetLayout> = None;
    let mut weighted_normals = false;
    let mut quantize = false;
    let mut lods: Vec<f64> = Vec::new();
    let mut collider_override: Option<Option<ColliderKind>> = None;
    let mut variants: Vec<MaterialVariant> = Vec::new();
    let mut jobs: usize = 0;
    let mut emit_tscn = false;
    let mut emit_manifest = false;
    let mut json_mode = false;
    let (mut lowpoly, mut allow_loose, mut ps1) = (false, false, false);

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" | "-o" => match next_arg(args, &mut i, "--out-dir") {
                Ok(v) => out_dir = Some(PathBuf::from(v)),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--engine" => match next_arg(args, &mut i, "--engine")
                .and_then(|s| GameEngine::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(e) => engine = e,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--pivot" => match next_arg(args, &mut i, "--pivot")
                .and_then(|s| PivotMode::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(p) => pivot = Some(p),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--uv0-mode" => match next_arg(args, &mut i, "--uv0-mode")
                .and_then(|s| Uv0Mode::from_str(s).map_err(|e| e.to_string()))
            {
                Ok(m) => uv0_mode = m,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--palette-uv" => uv0_mode = Uv0Mode::Palette,
            "--trim-sheet" => {
                match next_arg(args, &mut i, "--trim-sheet").and_then(load_trim_sheet_arg) {
                    Ok(l) => {
                        uv0_mode = Uv0Mode::TrimSheet;
                        trim_sheet = Some(l);
                    }
                    Err(msg) => {
                        eprintln!("error: {msg}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--weighted-normals" => weighted_normals = true,
            "--quantize" => quantize = true,
            "--lods" => match next_arg(args, &mut i, "--lods").and_then(parse_ratios_csv) {
                Ok(v) => lods = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--collider" => match next_arg(args, &mut i, "--collider") {
                Ok(s) if s.eq_ignore_ascii_case("none") => collider_override = Some(None),
                Ok(s) => match ColliderKind::from_str(s) {
                    Ok(k) => collider_override = Some(Some(k)),
                    Err(e) => {
                        eprintln!("error: {e}");
                        return ExitCode::from(2);
                    }
                },
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--variant" => match next_arg(args, &mut i, "--variant")
                .and_then(|s| parse_variant_spec(s).map_err(|e| e.to_string()))
            {
                Ok(v) => variants.push(v),
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--jobs" | "-j" => match next_arg(args, &mut i, "--jobs").and_then(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("invalid --jobs '{s}'"))
            }) {
                Ok(v) => jobs = v,
                Err(msg) => {
                    eprintln!("error: {msg}");
                    return ExitCode::from(2);
                }
            },
            "--tscn" => emit_tscn = true,
            "--manifest" => emit_manifest = true,
            "--json" => json_mode = true,
            "--lowpoly" => lowpoly = true,
            "--ps1" => ps1 = true,
            "--allow-loose" => allow_loose = true,
            other => {
                eprintln!("error: unknown option '{other}' for `split`");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let Some(out_dir) = out_dir else {
        eprintln!("error: `split` requires --out-dir <dir>");
        return ExitCode::from(2);
    };

    let (loaded, _) = match load_game_path_or_inline(input) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };
    let LoadedGameInput::Scene(scene) = loaded else {
        eprintln!("error: `split` requires a multi-part .sculta scene script");
        return ExitCode::from(1);
    };

    let mut tpl = CompileOptions::for_engine(engine, "part");
    if let Some(p) = pivot {
        tpl.pivot = p;
    }
    tpl.uv0_mode = uv0_mode;
    if lowpoly {
        tpl = tpl.lowpoly();
        tpl.refuse_loose = !allow_loose;
    }
    if ps1 {
        tpl = tpl.ps1();
    }
    if !scene.markers().is_empty() {
        eprintln!("warning: marker(...) points belong to the whole scene, so the tiles do not have them");
    }
    tpl.trim_sheet = trim_sheet;
    tpl.weighted_normals = weighted_normals;
    tpl.quantize = quantize;
    warn_godot_quantize(engine, quantize);
    tpl.lod_ratios = lods;
    if let Some(co) = collider_override {
        tpl.collider = co;
    }
    tpl.variants = variants;

    let report = match split_kit_scene(
        &scene,
        &out_dir,
        &SplitKitOptions {
            compile_template: tpl,
            jobs,
            emit_tscn,
            emit_manifest,
        },
    ) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(1);
        }
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
    } else {
        println!(
            "SPLIT {}/{} parts -> {} (jobs={}, {:.1} ms, manifest={})",
            report.succeeded,
            report.total_parts,
            out_dir.display(),
            report.jobs,
            report.elapsed_ms,
            report.kit_manifest
        );
    }
    if report.failed > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
