//! `sculta-gamedev`: Opt-in pure-Rust game-asset compiler, QA gate, CLI, and stdio MCP plugin for Sculta.
//!
//! Zero impact on core `forma` binary size, `forma.wasm`, or `sculta-mcp` token budget.

pub mod bake;
pub mod bvh;
pub mod collider;
pub mod engine;
pub mod equal_pieces;
pub mod hidden;
pub mod hull_policy;
pub mod light;
pub mod maps;
pub mod lod;
pub mod materials;
pub mod mcp;
pub mod normals;
pub mod pack_glb;
pub mod ps1;
pub mod qa;
pub mod qem_policy;
pub mod rigged;
pub mod sdf_ao;
pub mod sidecar;
pub mod texture_layout;
pub mod textures;
pub mod trim;
pub mod uv_policy;
pub mod uvs;
pub mod vcache;
pub mod vcolor;

pub use bake::{bake_pbr_maps, encode_rgb_png, BakedMapsSummary, BakedPbrMaps};
pub use bvh::TriBvh;
pub use collider::{
    convex_hull_3d, convex_hull_3d_capped, generate_colliders, generate_colliders_capped,
    ColliderKind, ColliderReport, ColliderSummary, GeneratedCollider, DEFAULT_MAX_HULL_VERTS,
};
pub use equal_pieces::{find_equal_pieces, share_equal_atlas, CopiedFace, EqualPieces, PieceCopy};
pub use engine::{ColliderNamingKind, EnginePreset, GameEngine, PivotMode, SocketSpec};
pub use lod::{
    decimate_hullyeah_qem, decimate_hullyeah_qem_guarded, generate_lod_chain, LodLevel, LodOptions,
    LodSummary,
};
pub use materials::{
    build_palette_uv_atlas, parse_variant_spec, MaterialOverride, MaterialVariant, PaletteAtlas,
    PaletteAtlasSummary,
};
pub use normals::{compute_face_weighted_normals, DEFAULT_FWN_POWER, DEFAULT_FWN_SMOOTH_DEG};
pub use pack_glb::{
    compile_game_mesh, compile_game_scene, merge_parts_non_boolean, CompileOptions, CompileReport,
    CompiledGameAsset,
};
pub use qa::{
    audit_game_glb, audit_game_mesh, audit_game_scene, GameQaReport, QaCheck, QaOptions, QaStats,
    QaStatus,
};
pub use sdf_ao::{eval_fast_sdf_ao, SdfGrid};
pub use sidecar::{
    batch_compile_paths, build_asset_manifest, generate_godot_tscn, relative_resource_path,
    split_kit_scene, AssetManifest, BatchItemResult, BatchOptions, BatchReport, ManifestSocket,
    SplitKitOptions, SplitKitReport, SplitPartResult,
};
pub use texture_layout::unity_metallic_smoothness;
pub use textures::TextureSet;
pub use trim::{project_trim_sheet_uv0, TrimSheetLayout, TrimSheetReport, TrimStrip};
pub use uvs::{
    apply_box_uv0, compute_triangle_tangents, generate_lightmap_uv1, measure_texel_density,
    project_box_uv0, unwrap_hullyeah_atlas, LightmapUv1Report, TexelDensityReport, Uv0Mode,
};
pub use vcache::{
    analyze_vertex_cache, build_vertex_fetch_remap, optimize_vertex_cache, VertexCacheStats,
};
pub use vcolor::{bake_vertex_colors, AoMode, BakeOptions};

use sculta_core::import::import_mesh_bytes;
use sculta_core::{PolyMesh, Scene};
use sculta_lang::{eval_script, Dialect};
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum GameError {
    #[error("invalid option: {0}")]
    InvalidOption(String),
    #[error("invalid or empty geometry: {0}")]
    InvalidGeometry(String),
    #[error("import error: {0}")]
    Import(String),
    #[error("scene error: {0}")]
    Scene(#[from] sculta_core::SceneError),
    #[error("sculta-lang evaluation error: {0}")]
    Lang(String),
    /// One line per low-poly piece that nothing holds.
    #[error("{0}\nnothing written; fix these, or allow them (--allow-loose, or allow_loose over MCP)")]
    LoosePieces(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, GameError>;

#[derive(Debug, Clone)]
pub enum LoadedGameInput {
    Mesh(Box<PolyMesh>),
    Scene(Box<Scene>),
}

impl LoadedGameInput {
    /// Merge into a single `PolyMesh`, `inst(...)` copies included (non-boolean multi-material batch for multi-part scenes).
    pub fn into_merged_mesh(self) -> Result<PolyMesh> {
        match self {
            Self::Mesh(m) => Ok(*m),
            Self::Scene(scene) => {
                let meshes = pack_glb::placed_meshes(&scene);
                if meshes.is_empty() {
                    return Err(GameError::InvalidGeometry("scene has no parts".into()));
                }
                let refs: Vec<&PolyMesh> = meshes.iter().map(AsRef::as_ref).collect();
                Ok(merge_parts_non_boolean(&refs))
            }
        }
    }

    /// Infer a clean default asset name from a loaded scene or fallback.
    #[must_use]
    pub fn default_asset_name(&self) -> String {
        match self {
            Self::Scene(s) => {
                let names = s.part_names();
                if names.len() == 1 {
                    names[0].clone()
                } else {
                    "asset".into()
                }
            }
            Self::Mesh(_) => "asset".into(),
        }
    }
}

/// Load a `.sculta`, `.glb`, `.gltf`, `.obj`, `.stl`, or `.3mf` file from disk.
pub fn load_game_path(path: &Path) -> Result<LoadedGameInput> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = std::fs::read(path)?;
    load_bytes(&bytes, &ext, path.parent())
}

/// Load geometry from raw bytes given a file extension (`forma`, `glb`, `obj`, `stl`, `3mf`).
pub fn load_game_bytes(bytes: &[u8], ext: &str) -> Result<LoadedGameInput> {
    load_bytes(bytes, ext, None)
}

fn load_bytes(bytes: &[u8], ext: &str, dir: Option<&Path>) -> Result<LoadedGameInput> {
    match ext.to_ascii_lowercase().as_str() {
        "sculta" | "fp" | "" => {
            let src = std::str::from_utf8(bytes)
                .map_err(|e| GameError::Lang(format!("script is not valid UTF-8: {e}")))?;
            let mut scene = Scene::new();
            scene.script_dir = dir.map(|d| Box::new(d.to_path_buf()));
            eval_script(&mut scene, Dialect::Pipe, src).map_err(GameError::Lang)?;
            if scene.placed_nodes().next().is_none() {
                return Err(GameError::InvalidGeometry(
                    "Sculta script produced no named parts".into(),
                ));
            }
            Ok(LoadedGameInput::Scene(Box::new(scene)))
        }
        other => {
            let mesh = import_mesh_bytes(bytes, other).map_err(GameError::Import)?;
            if mesh.faces.is_empty() {
                return Err(GameError::InvalidGeometry(format!(
                    "imported '{other}' file contains no faces"
                )));
            }
            Ok(LoadedGameInput::Mesh(Box::new(mesh)))
        }
    }
}

/// Load either a file path on disk (when it exists) or an inline Sculta-Pipe script string.
pub fn load_game_path_or_inline(input: &str) -> Result<(LoadedGameInput, String)> {
    let path = Path::new(input);
    if path.exists() && path.is_file() {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("asset")
            .to_string();
        let loaded = load_game_path(path)?;
        return Ok((loaded, stem));
    }
    let loaded = load_game_bytes(input.as_bytes(), "sculta")?;
    let name = loaded.default_asset_name();
    Ok((loaded, name))
}

/// True when `path` has a `.glb` extension (binary glTF).
#[must_use]
pub fn is_glb_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
}

/// Run the QA gate on an already-loaded input (mesh or scene).
///
/// Use this for non-GLB inputs. GLB files should go through [`audit_game_glb`] instead, which
/// drops collider and LOD>0 nodes by name; `load_game_bytes` has already merged those away.
pub fn audit_loaded_input(loaded: &LoadedGameInput, opts: &QaOptions) -> Result<GameQaReport> {
    match loaded {
        LoadedGameInput::Mesh(m) => audit_game_mesh(m, opts),
        LoadedGameInput::Scene(s) => audit_game_scene(s, opts),
    }
}

/// Run the QA gate on a file path or inline Sculta-Pipe script (the `check` input).
///
/// An existing `.glb` file is audited per node part via [`audit_game_glb`]; every other input is
/// loaded with [`load_game_path_or_inline`] and audited as before.
pub fn audit_game_path_or_inline(input: &str, opts: &QaOptions) -> Result<GameQaReport> {
    let path = Path::new(input);
    if path.exists() && path.is_file() && is_glb_path(path) {
        let bytes = std::fs::read(path)?;
        return audit_game_glb(&bytes, opts);
    }
    let (loaded, _) = load_game_path_or_inline(input)?;
    audit_loaded_input(&loaded, opts)
}
