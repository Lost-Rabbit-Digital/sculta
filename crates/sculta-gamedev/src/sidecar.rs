//! Engine-native sidecar exporters (Godot 4 `.tscn` + Asset Manifest JSON) and zero-dep
//! multi-core `batch` compiler (`std::thread::scope`).

use crate::collider::GeneratedCollider;
use crate::engine::{GameEngine, SocketSpec};
use crate::pack_glb::{compile_game_mesh, compile_game_scene, refuse_loose_pieces, CompileOptions, CompileReport};
use crate::qa::{audit_game_glb, GameQaReport, QaOptions};
use crate::{
    audit_loaded_input, is_glb_path, load_game_path, GameError, LoadedGameInput, Result,
};
use sculta_core::math::Vec3;
use sculta_core::Scene;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Structured cross-engine Asset Manifest JSON sidecar (for Unity / Unreal / Bevy / Godot tooling).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetManifest {
    pub schema_version: String,
    pub asset_name: String,
    pub engine: GameEngine,
    pub glb_file: String,
    pub quantized: bool,
    pub baked_pbr_maps: bool,
    pub lod_screen_sizes: Vec<f64>,
    pub sockets_yup: Vec<ManifestSocket>,
    pub compile: CompileReport,
    pub qa: Option<GameQaReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSocket {
    pub name: String,
    pub position_zup: [f64; 3],
    pub position_yup: [f64; 3],
}

/// Build an `AssetManifest` ready to serialize as `<asset>.manifest.json`.
#[must_use]
pub fn build_asset_manifest(
    glb_file: &str,
    report: &CompileReport,
    sockets: &[SocketSpec],
    qa: Option<GameQaReport>,
) -> AssetManifest {
    let pivot = Vec3::new(
        report.pivot_offset[0],
        report.pivot_offset[1],
        report.pivot_offset[2],
    );
    let sockets_yup = sockets
        .iter()
        .map(|s| {
            let p = Vec3::new(s.position[0], s.position[1], s.position[2]) * report.model_scale + pivot;
            ManifestSocket {
                name: report.engine.format_socket_name(&s.name),
                position_zup: [p.x, p.y, p.z],
                position_yup: [p.x, p.z, -p.y],
            }
        })
        .collect();

    // Standard engine LOD screen-size height thresholds (LOD0=1.0, LOD1=0.35, LOD2=0.14, ...)
    let lod_screen_sizes: Vec<f64> = (0..report.lods.len().max(1))
        .map(|i| match i {
            0 => 1.0,
            1 => 0.35,
            2 => 0.14,
            n => (0.14 * 0.5_f64.powi((n - 2) as i32)).max(0.02),
        })
        .collect();

    AssetManifest {
        schema_version: "1.0".into(),
        asset_name: report.asset_name.clone(),
        engine: report.engine,
        glb_file: glb_file.to_string(),
        quantized: report.quantized,
        baked_pbr_maps: report.baked_maps.is_some(),
        lod_screen_sizes,
        sockets_yup,
        compile: report.clone(),
        qa,
    }
}

/// Generate a ready-to-drop **Godot 4 `.tscn`** scene (`gd_scene format=3`) containing:
/// - `StaticBody3D` root
/// - Instanced visual `.glb` scene (`ExtResource`)
/// - `CollisionShape3D` + `ConvexPolygonShape3D` (`PackedVector3Array` in Godot Y-up meters) for each hull
/// - `Marker3D` attachment nodes for every `SOCKET_*`
/// - `visibility_range` overrides so only one `LOD0..N` mesh draws at a time
///
/// `glb_ref` is the `.glb` path relative to the `.tscn`, so the pair can live in any folder.
#[must_use]
pub fn generate_godot_tscn(
    asset_name: &str,
    glb_ref: &str,
    colliders: &[GeneratedCollider],
    sockets: &[SocketSpec],
    report: &CompileReport,
) -> String {
    let mut out = String::with_capacity(1024 + colliders.len() * 512);
    let load_steps = 2 + colliders.len();
    let _ = writeln!(
        out,
        "[gd_scene load_steps={load_steps} format=3]\n\n\
         [ext_resource type=\"PackedScene\" path=\"{glb_ref}\" id=\"1_visual\"]"
    );

    for (i, col) in colliders.iter().enumerate() {
        let id = i + 1;
        let _ = writeln!(
            out,
            "\n[sub_resource type=\"ConvexPolygonShape3D\" id=\"ConvexPolygonShape3D_{id}\"]"
        );
        out.push_str("points = PackedVector3Array(");
        for (vi, &v) in col.mesh.verts.iter().enumerate() {
            if vi > 0 {
                out.push_str(", ");
            }
            // Sculta Z-up (x, y, z) -> Godot Y-up (x, z, -y)
            let _ = write!(out, "{:.5}, {:.5}, {:.5}", v.x, v.z, -v.y);
        }
        out.push_str(")\n");
    }

    let root = tscn_string(&godot_node_name(asset_name));
    let _ = writeln!(out, "\n[node name=\"{root}\" type=\"StaticBody3D\"]");
    let _ = writeln!(
        out,
        "\n[node name=\"Visual\" parent=\".\" instance=ExtResource(\"1_visual\")]"
    );

    for (i, _col) in colliders.iter().enumerate() {
        let id = i + 1;
        let _ = writeln!(
            out,
            "\n[node name=\"CollisionShape_{id:02}\" type=\"CollisionShape3D\" parent=\".\"]\n\
             shape = SubResource(\"ConvexPolygonShape3D_{id}\")"
        );
    }

    let pv = report.pivot_offset;
    let pv = Vec3::new(pv[0], pv[1], pv[2]);
    for sock in sockets {
        let sname = tscn_string(&GameEngine::Godot.format_socket_name(&sock.name));
        let p = Vec3::new(sock.position[0], sock.position[1], sock.position[2]) * report.model_scale + pv;
        let _ = writeln!(
            out,
            "\n[node name=\"{sname}\" type=\"Marker3D\" parent=\".\"]\n\
             transform = Transform3D(1, 0, 0, 0, 1, 0, 0, 0, 1, {:.5}, {:.5}, {:.5})",
            p.x, p.z, -p.y
        );
    }

    write_lod_ranges(&mut out, report);
    out
}

/// The name Godot's importer gives a glTF node: it replaces the characters a node name cannot hold.
fn godot_node_name(name: &str) -> String {
    name.replace(['.', ':', '@', '/', '"', '%'], "_")
}

/// Escape `text` for a quoted `.tscn` string.
fn tscn_string(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Godot does not read `_LODn` names, so without ranges every level draws at once.
fn write_lod_ranges(out: &mut String, report: &CompileReport) {
    let levels = report.lods.len();
    if levels < 2 {
        return;
    }
    let near = report.lod0_extent.max(0.1) * 8.0;
    let switch = |level: usize| near * 2.5_f64.powi(level as i32 - 1);
    let asset = tscn_string(&godot_node_name(&report.asset_name));
    let root = format!("Visual/{asset}_root");
    // Moving parts hold their own levels. All switch at the distances of the whole model.
    let holders: Vec<(String, String)> = if report.parts.is_empty() {
        vec![(asset, root)]
    } else {
        let names = report.parts.iter().map(|p| tscn_string(&godot_node_name(&p.name)));
        names.map(|name| (name.clone(), format!("{root}/{name}"))).collect()
    };
    for (holder, parent) in holders {
        for level in 0..levels {
            let name = report.engine.format_lod_name(&holder, level);
            let _ = writeln!(out, "\n[node name=\"{name}\" parent=\"{parent}\"]");
            if level > 0 {
                let _ = writeln!(out, "visibility_range_begin = {:.2}", switch(level));
            }
            if level + 1 < levels {
                let _ = writeln!(out, "visibility_range_end = {:.2}", switch(level + 1));
            }
        }
    }
    out.push_str("\n[editable path=\"Visual\"]\n");
}

/// Path of `to_file` as written inside `from_file`, with forward slashes.
#[must_use]
pub fn relative_resource_path(from_file: &Path, to_file: &Path) -> String {
    let abs = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let (from, to) = (abs(from_file), abs(to_file));
    let from_dir: Vec<_> = from
        .parent()
        .map(|d| d.components().collect())
        .unwrap_or_default();
    let to_parts: Vec<_> = to.components().collect();
    let shared = from_dir
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts = vec!["..".to_string(); from_dir.len() - shared];
    parts.extend(
        to_parts[shared..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

#[derive(Debug, Clone)]
pub struct BatchOptions {
    pub compile_template: CompileOptions,
    pub jobs: usize,
    pub emit_tscn: bool,
    pub emit_manifest: bool,
    pub run_qa: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchItemResult {
    pub input: String,
    pub output_glb: Option<String>,
    pub tscn_file: Option<String>,
    pub manifest_file: Option<String>,
    pub ok: bool,
    pub qa_passed: Option<bool>,
    pub glb_bytes: usize,
    pub triangles: usize,
    pub elapsed_ms: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchReport {
    pub total: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub qa_failed: usize,
    pub jobs: usize,
    pub elapsed_ms: f64,
    pub meshes_per_sec: f64,
    pub items: Vec<BatchItemResult>,
}

/// Compile a list of input `.sculta`/`.glb`/`.obj`/`.stl` files in parallel across `opts.jobs`
/// worker threads using `std::thread::scope` (zero external dependencies).
pub fn batch_compile_paths(
    inputs: &[PathBuf],
    out_dir: &Path,
    opts: &BatchOptions,
) -> Result<BatchReport> {
    if inputs.is_empty() {
        return Err(GameError::InvalidOption(
            "batch requires at least one input file".into(),
        ));
    }
    std::fs::create_dir_all(out_dir)?;

    let max_threads = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let jobs = if opts.jobs == 0 {
        max_threads
    } else {
        opts.jobs
    }
    .clamp(1, inputs.len());

    let start = Instant::now();
    let next_idx = AtomicUsize::new(0);
    let mut results: Vec<Option<BatchItemResult>> = (0..inputs.len()).map(|_| None).collect();
    let results_mutex = std::sync::Mutex::new(&mut results);

    std::thread::scope(|s| {
        for _ in 0..jobs {
            let next_ref = &next_idx;
            let res_ref = &results_mutex;
            s.spawn(move || loop {
                let i = next_ref.fetch_add(1, Ordering::Relaxed);
                if i >= inputs.len() {
                    break;
                }
                let item = process_one_batch_item(&inputs[i], out_dir, opts);
                if let Ok(mut guard) = res_ref.lock() {
                    guard[i] = Some(item);
                }
            });
        }
    });

    let items: Vec<BatchItemResult> = results.into_iter().flatten().collect();
    let succeeded = items.iter().filter(|x| x.ok).count();
    let failed = items.len() - succeeded;
    let qa_failed = items.iter().filter(|x| x.qa_passed == Some(false)).count();
    let elapsed_s = start.elapsed().as_secs_f64();
    let meshes_per_sec = if elapsed_s > 1e-6 {
        items.len() as f64 / elapsed_s
    } else {
        0.0
    };

    Ok(BatchReport {
        total: items.len(),
        succeeded,
        failed,
        qa_failed,
        jobs,
        elapsed_ms: elapsed_s * 1000.0,
        meshes_per_sec,
        items,
    })
}

fn process_one_batch_item(path: &Path, out_dir: &Path, opts: &BatchOptions) -> BatchItemResult {
    let t0 = Instant::now();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset")
        .to_string();
    let input_str = path.to_string_lossy().into_owned();

    let loaded = match load_game_path(path) {
        Ok(l) => l,
        Err(e) => {
            return BatchItemResult {
                input: input_str,
                output_glb: None,
                tscn_file: None,
                manifest_file: None,
                ok: false,
                qa_passed: None,
                glb_bytes: 0,
                triangles: 0,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                error: Some(e.to_string()),
            };
        }
    };

    let qa_report = if opts.run_qa {
        let mut qopts = QaOptions::for_engine(opts.compile_template.engine);
        if opts.compile_template.ps1_textures {
            qopts = qopts.ps1();
        }
        qopts.lowpoly = opts.compile_template.is_lowpoly();
        if is_glb_path(path) {
            std::fs::read(path)
                .ok()
                .and_then(|bytes| audit_game_glb(&bytes, &qopts).ok())
        } else {
            audit_loaded_input(&loaded, &qopts).ok()
        }
    } else {
        None
    };

    let mut c_opts = opts.compile_template.clone();
    c_opts.asset_name = stem.clone();
    c_opts.embed_colliders = !(opts.emit_tscn && c_opts.engine == GameEngine::Godot);
    c_opts.embed_sockets = c_opts.embed_colliders;
    let compiled = match loaded {
        LoadedGameInput::Mesh(m) => compile_game_mesh(&m, &c_opts),
        LoadedGameInput::Scene(sc) => compile_game_scene(&sc, &c_opts),
    };

    let compiled = match compiled {
        Ok(c) => c,
        Err(e) => {
            return BatchItemResult {
                input: input_str,
                output_glb: None,
                tscn_file: None,
                manifest_file: None,
                ok: false,
                qa_passed: qa_report.as_ref().map(|q| q.passed),
                glb_bytes: 0,
                triangles: 0,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                error: Some(e.to_string()),
            };
        }
    };

    let glb_name = format!("{stem}.glb");
    let glb_path = out_dir.join(&glb_name);
    if let Err(e) = std::fs::write(&glb_path, &compiled.glb) {
        return BatchItemResult {
            input: input_str,
            output_glb: None,
            tscn_file: None,
            manifest_file: None,
            ok: false,
            qa_passed: qa_report.as_ref().map(|q| q.passed),
            glb_bytes: 0,
            triangles: 0,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            error: Some(e.to_string()),
        };
    }

    let mut tscn_file = None;
    if opts.emit_tscn {
        let tscn = generate_godot_tscn(
            &stem,
            &glb_name,
            &compiled.colliders,
            &c_opts.sockets,
            &compiled.report,
        );
        let tp = out_dir.join(format!("{stem}.tscn"));
        if std::fs::write(&tp, tscn).is_ok() {
            tscn_file = Some(tp.to_string_lossy().into_owned());
        }
    }

    let mut manifest_file = None;
    if opts.emit_manifest {
        let qa_passed_clone = qa_report.clone();
        let manifest = build_asset_manifest(
            &glb_name,
            &compiled.report,
            &c_opts.sockets,
            qa_passed_clone,
        );
        let mp = out_dir.join(format!("{stem}.manifest.json"));
        if let Ok(txt) = serde_json::to_string_pretty(&manifest) {
            if std::fs::write(&mp, txt).is_ok() {
                manifest_file = Some(mp.to_string_lossy().into_owned());
            }
        }
    }

    BatchItemResult {
        input: input_str,
        output_glb: Some(glb_path.to_string_lossy().into_owned()),
        tscn_file,
        manifest_file,
        ok: true,
        qa_passed: qa_report.map(|q| q.passed),
        glb_bytes: compiled.glb.len(),
        triangles: compiled.report.lod0_triangles,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        error: None,
    }
}

/// Configuration for splitting a multi-part parametric `.sculta` kit script into individually
/// grounded `.glb` tiles (plus optional per-tile `.tscn` / `.manifest.json` + combined `kit_manifest.json`).
#[derive(Debug, Clone)]
pub struct SplitKitOptions {
    pub compile_template: CompileOptions,
    pub jobs: usize,
    pub emit_tscn: bool,
    pub emit_manifest: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitPartResult {
    pub part_name: String,
    pub output_glb: Option<String>,
    pub tscn_file: Option<String>,
    pub manifest_file: Option<String>,
    pub ok: bool,
    pub glb_bytes: usize,
    pub triangles: usize,
    pub pivot_offset: [f64; 3],
    pub elapsed_ms: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SplitKitReport {
    pub kit_manifest: String,
    pub total_parts: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub jobs: usize,
    pub elapsed_ms: f64,
    pub parts: Vec<SplitPartResult>,
}

/// Split every named part in a Sculta `Scene` into its own individually pivot-normalized `.glb`
/// tile in `out_dir`, plus one tile per `inst(...)` set for the piece it copies (ideal for authoring modular wall/prop kits in 1 `.sculta` script for Godot
/// `GridMap`/`MeshLibrary`, Unity Prefabs, and Unreal modular snap grids).
pub fn split_kit_scene(
    scene: &Scene,
    out_dir: &Path,
    opts: &SplitKitOptions,
) -> Result<SplitKitReport> {
    let mut owned_parts: Vec<(String, sculta_core::PolyMesh)> = Vec::new();
    for name in scene.part_names() {
        let part = scene.get_part(&name)?;
        owned_parts.push((name, part.as_ref().clone()));
    }
    for (name, copies) in scene.instance_sets() {
        if let Some(copy) = copies.first() {
            // A part may have the name of a set, whose copies are called name_0, name_1, ...
            let taken = owned_parts.iter().any(|(part, _)| part == name);
            let tile = if taken { format!("{name}_copy") } else { name.to_string() };
            owned_parts.push((tile, copy.mesh.as_ref().clone()));
        }
    }
    if owned_parts.is_empty() {
        return Err(GameError::InvalidGeometry(
            "scene has no named parts to split".into(),
        ));
    }
    let mut opts = opts.clone();
    let tile = &mut opts.compile_template;
    if tile.refuse_loose {
        refuse_loose_pieces(scene)?;
    }
    if tile.to_metres && tile.scale == 1.0 && tile.target_height.is_none() {
        tile.scale = scene.unit.meters_per_unit();
    }
    let opts = &opts;
    std::fs::create_dir_all(out_dir)?;

    let max_threads = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1);
    let jobs = if opts.jobs == 0 {
        max_threads
    } else {
        opts.jobs
    }
    .clamp(1, owned_parts.len());

    let start = Instant::now();
    let next_idx = AtomicUsize::new(0);
    let mut results: Vec<Option<SplitPartResult>> = (0..owned_parts.len()).map(|_| None).collect();
    let results_mutex = std::sync::Mutex::new(&mut results);
    let parts_ref = &owned_parts;

    std::thread::scope(|s| {
        for _ in 0..jobs {
            let next_ref = &next_idx;
            let res_ref = &results_mutex;
            s.spawn(move || loop {
                let i = next_ref.fetch_add(1, Ordering::Relaxed);
                if i >= parts_ref.len() {
                    break;
                }
                let (ref part_name, ref mesh) = parts_ref[i];
                let item = compile_one_split_part(part_name, mesh, out_dir, opts);
                if let Ok(mut guard) = res_ref.lock() {
                    guard[i] = Some(item);
                }
            });
        }
    });

    let parts: Vec<SplitPartResult> = results.into_iter().flatten().collect();
    let succeeded = parts.iter().filter(|p| p.ok).count();
    let failed = parts.len() - succeeded;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;

    let kit_manifest_path = out_dir.join("kit_manifest.json");
    let report = SplitKitReport {
        kit_manifest: kit_manifest_path.to_string_lossy().into_owned(),
        total_parts: parts.len(),
        succeeded,
        failed,
        jobs,
        elapsed_ms,
        parts,
    };
    let manifest_txt = serde_json::to_string_pretty(&report)
        .map_err(|e| GameError::InvalidOption(format!("serialize kit manifest: {e}")))?;
    std::fs::write(&kit_manifest_path, manifest_txt)?;
    Ok(report)
}

fn compile_one_split_part(
    part_name: &str,
    mesh: &sculta_core::PolyMesh,
    out_dir: &Path,
    opts: &SplitKitOptions,
) -> SplitPartResult {
    let t0 = Instant::now();
    let safe_name: String = part_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut c_opts = opts.compile_template.clone();
    c_opts.asset_name = safe_name.clone();
    c_opts.embed_colliders = !(opts.emit_tscn && c_opts.engine == GameEngine::Godot);
    c_opts.embed_sockets = c_opts.embed_colliders;

    let compiled = match compile_game_mesh(mesh, &c_opts) {
        Ok(c) => c,
        Err(e) => {
            return SplitPartResult {
                part_name: part_name.to_string(),
                output_glb: None,
                tscn_file: None,
                manifest_file: None,
                ok: false,
                glb_bytes: 0,
                triangles: 0,
                pivot_offset: [0.0; 3],
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                error: Some(e.to_string()),
            };
        }
    };

    let glb_name = format!("{safe_name}.glb");
    let glb_path = out_dir.join(&glb_name);
    if let Err(e) = std::fs::write(&glb_path, &compiled.glb) {
        return SplitPartResult {
            part_name: part_name.to_string(),
            output_glb: None,
            tscn_file: None,
            manifest_file: None,
            ok: false,
            glb_bytes: 0,
            triangles: 0,
            pivot_offset: compiled.report.pivot_offset,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            error: Some(e.to_string()),
        };
    }

    let mut tscn_file = None;
    if opts.emit_tscn {
        let tscn = generate_godot_tscn(
            &safe_name,
            &glb_name,
            &compiled.colliders,
            &c_opts.sockets,
            &compiled.report,
        );
        let tp = out_dir.join(format!("{safe_name}.tscn"));
        if std::fs::write(&tp, tscn).is_ok() {
            tscn_file = Some(tp.to_string_lossy().into_owned());
        }
    }

    let mut manifest_file = None;
    if opts.emit_manifest {
        let manifest = build_asset_manifest(&glb_name, &compiled.report, &c_opts.sockets, None);
        let mp = out_dir.join(format!("{safe_name}.manifest.json"));
        if let Ok(txt) = serde_json::to_string_pretty(&manifest) {
            if std::fs::write(&mp, txt).is_ok() {
                manifest_file = Some(mp.to_string_lossy().into_owned());
            }
        }
    }

    SplitPartResult {
        part_name: part_name.to_string(),
        output_glb: Some(glb_path.to_string_lossy().into_owned()),
        tscn_file,
        manifest_file,
        ok: true,
        glb_bytes: compiled.glb.len(),
        triangles: compiled.report.lod0_triangles,
        pivot_offset: compiled.report.pivot_offset,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        error: None,
    }
}
