//! Game-ready binary glTF 2.0 (`.glb`) compiler.
//!
//! Packs multi-part Sculta scenes into a single engine-ready `.glb` with:
//! - **Non-boolean multi-material batching** (or **1 single draw call** when `--bake-maps` bakes
//!   Normal + Packed ORM `[R=AO, G=Roughness, B=Metallic]` + Albedo PNGs into the `.glb`!).
//! - **Pivot normalization** (`BottomCenter`, `Center`, `BottomCorner`, or `Keep`).
//! - **UV0 (`Box` or Hullyeah `Atlas`) shared across `LOD0..N`** via UV-preserving QEM decimation.
//! - **Attribute-complete pipeline** in optimal order (`zeux/meshoptimizer#527`):
//!   `POSITION` + `NORMAL` + `TEXCOORD_0` + optional lightmap `TEXCOORD_1` + optional Fast-SDF-AO
//!   `COLOR_0` + MikkTSpace `TANGENT` -> vertex dedup -> Forsyth vertex-cache + fetch reordering.
//! - **Automatic `u16` (`UNSIGNED_SHORT`) indices** when `V <= 65,535` + opt-in
//!   **`KHR_mesh_quantization` (`--quantize`)** (`i16` positions + TRS dequant, `i8` normals/tangents,
//!   `u16` UVs, `u8` colors -> ~2.0–2.4× smaller `.glb`).
//! - **Engine-convention scene hierarchy**: Godot 4 (`-convcolonly` on BOTH node & mesh),
//!   Unreal 5 (`UBX_`/`USP_`/`UCP_`/`UCX_`, `SOCKET_`, `_LODN`), Unity, Three.js, Bevy.

use crate::bake::{bake_pbr_maps, BakedMapsSummary, BakedPbrMaps};
use crate::collider::{
    generate_colliders_capped, ColliderKind, ColliderReport, GeneratedCollider,
    DEFAULT_MAX_HULL_VERTS,
};
use crate::engine::{GameEngine, PivotMode, SocketSpec};
use crate::equal_pieces::{find_equal_pieces, share_equal_atlas};
use crate::lod::{generate_lod_chain, generate_part_lod_chain, LodLevel, LodOptions, LodSummary};
use crate::materials::{
    build_palette_uv_atlas, MaterialVariant, PaletteAtlas, PaletteAtlasSummary,
};
use crate::normals::{compute_face_weighted_normals, DEFAULT_FWN_POWER, DEFAULT_FWN_SMOOTH_DEG};
use crate::textures::TextureSet;
use crate::trim::{project_trim_sheet_uv0, TrimSheetLayout, TrimSheetReport};
use crate::uvs::{
    compute_triangle_tangents, generate_lightmap_uv1, measure_texel_density, project_box_uv0,
    unwrap_hullyeah_atlas, LightmapUv1Report, TexelDensityReport, Uv0Mode,
};
use crate::vcache::{analyze_vertex_cache, build_vertex_fetch_remap, optimize_vertex_cache};
use crate::vcolor::{bake_vertex_colors, srgb_to_linear_f32, BakeOptions};
use crate::{GameError, Result};
use sculta_core::instancing::Trs;
use sculta_core::math::Vec3;
use sculta_core::mesh::{Texture, TextureAlpha};
use sculta_core::scene::SceneMarker;
use sculta_core::{Material, PolyMesh, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileOptions {
    pub engine: GameEngine,
    pub asset_name: String,
    pub pivot: PivotMode,
    /// Uniform scale applied to the model (and its sockets) before anything else; `1.0` keeps it.
    #[serde(default = "default_scale")]
    pub scale: f64,
    /// Scale so the model is this many units tall (Z extent), overriding `scale`. Games read glTF as metres.
    #[serde(default)]
    pub target_height: Option<f64>,
    /// UV0 strategy: `Box` (the mesh's own UVs, world-scale tiling where it has none) or `Atlas` (Hullyeah adaptive non-overlapping `[0,1]^2`).
    pub uv0_mode: Uv0Mode,
    /// Meters per UV tile for world-scale box UV0 on every face. `None` keeps the UVs faces already
    /// have and box-projects the rest at the engine's default scale.
    pub box_uv_meters: Option<f64>,
    /// Emit non-overlapping lightmap `TEXCOORD_1`.
    pub generate_uv1: bool,
    pub uv1_res: u32,
    pub uv1_gutter_px: f64,
    /// Emit MikkTSpace-compatible `TANGENT` (`VEC4`).
    pub generate_tangents: bool,
    /// Optional procedural vertex color baker (`COLOR_0`, defaults to Fast-SDF-AO).
    pub bake_vcolor: Option<BakeOptions>,
    /// Optional embedded PBR texture baker resolution (e.g. `Some(256)` or `Some(512)`).
    /// Bakes Normal + Packed ORM (`R=AO, G=Roughness, B=Metallic`) + Albedo PNGs into the `.glb`
    /// and merges visual geometry into **1 single draw call**!
    pub bake_maps_res: Option<u32>,
    /// Enable `KHR_mesh_quantization` (`i16` positions + TRS, `i8` normals/tangents, `u16` UVs, `u8` colors).
    pub quantize: bool,
    /// Run Forsyth vertex cache + vertex fetch optimization.
    pub optimize_vcache: bool,
    /// Optional LOD reduction ratios for `LOD1..N` (e.g. `[0.5, 0.25]`). Empty = LOD0 only.
    pub lod_ratios: Vec<f64>,
    /// Maximum allowed LOD volume drift (%) before stopping collapses (`Some(15.0)` default).
    pub lod_max_vol_err_pct: Option<f64>,
    /// Optional physics collider generator.
    pub collider: Option<ColliderKind>,
    pub max_hulls: usize,
    /// Maximum vertices per convex hull (default `32` for PhysX/Jolt/UE5 `UCX_` fast-path).
    pub max_hull_verts: usize,
    pub concavity_threshold: f64,
    /// PBR texture sets that replace the flat colour of the material with the same name.
    pub texture_sets: Vec<TextureSet>,
    /// Named attachment sockets (`SOCKET_<name>`).
    pub sockets: Vec<SocketSpec>,
    /// Write collider nodes into the `.glb`. Turned off when a Godot `.tscn` sidecar
    /// carries the shapes, so the imported scene does not collide twice.
    pub embed_colliders: bool,
    /// Write `SOCKET_` nodes into the `.glb`. Off when a Godot `.tscn` carries them as Marker3D.
    pub embed_sockets: bool,
    /// Emit `KHR_materials_unlit` on materials (for baked-lighting / stylized / retro assets).
    pub unlit: bool,
    /// Compute exact pre-triangulation Face-Weighted Normals (`area^p`) on Sculta `PolyMesh` n-gons
    /// (Star Citizen / Alien: Isolation mid-poly hard-surface shading).
    pub weighted_normals: bool,
    /// Exponent `p` for Face-Weighted Normals (default `2.0`).
    pub weighted_normal_power: f64,
    /// Optional trim-sheet layout used when `uv0_mode == Uv0Mode::TrimSheet` (or auto-activates
    /// trim-sheet UV projection when `Some(_)` and `uv0_mode == Uv0Mode::Box`).
    pub trim_sheet: Option<TrimSheetLayout>,
    /// Optional `KHR_materials_variants` themes (e.g. `Desert`, `Arctic`) packed into one `.glb`.
    pub variants: Vec<MaterialVariant>,
    /// Give each named part of a scene its own node, at the part's own pivot, so the game can move it.
    /// With LODs, that node holds one child per level. Not together with quantization.
    #[serde(default)]
    pub separate_parts: bool,
    /// Turn a scene's own unit (`units("cm")`) into metres. `scale` and `target_height` win over it.
    #[serde(default)]
    pub to_metres: bool,
    /// Fail if a low-poly piece of a scene hangs in the air or holds on by a corner.
    #[serde(default)]
    pub refuse_loose: bool,
    /// Small unfiltered 15-bit textures and no other maps, for games with a PS1 look.
    #[serde(default)]
    pub ps1_textures: bool,
    /// Leave out faces that nothing outside can see. With `separate_parts`, each part is looked at
    /// on its own, so what a moving part uncovers is there.
    #[serde(default)]
    pub drop_hidden: bool,
    /// Pieces of the same shape and material take one patch of the atlas, also when turned or
    /// mirrored. Needs `Uv0Mode::Atlas` and no baked maps.
    #[serde(default)]
    pub share_equal: bool,
}

fn default_scale() -> f64 {
    1.0
}

impl CompileOptions {
    #[must_use]
    pub fn for_engine(engine: GameEngine, asset_name: impl Into<String>) -> Self {
        let preset = engine.preset();
        Self {
            engine,
            asset_name: asset_name.into(),
            pivot: PivotMode::BottomCenter,
            scale: 1.0,
            target_height: None,
            uv0_mode: Uv0Mode::Box,
            box_uv_meters: None,
            generate_uv1: preset.default_lightmap_uv1,
            uv1_res: 512,
            uv1_gutter_px: 4.0,
            generate_tangents: preset.default_tangents,
            bake_vcolor: None,
            bake_maps_res: None,
            quantize: false,
            optimize_vcache: true,
            lod_ratios: Vec::new(),
            lod_max_vol_err_pct: Some(15.0),
            collider: Some(ColliderKind::ConvexDecomp),
            max_hulls: 8,
            max_hull_verts: DEFAULT_MAX_HULL_VERTS,
            concavity_threshold: 0.08,
            sockets: Vec::new(),
            embed_colliders: true,
            embed_sockets: true,
            texture_sets: Vec::new(),
            unlit: false,
            weighted_normals: false,
            weighted_normal_power: DEFAULT_FWN_POWER,
            trim_sheet: None,
            variants: Vec::new(),
            separate_parts: false,
            to_metres: false,
            refuse_loose: false,
            ps1_textures: false,
            drop_hidden: false,
            share_equal: false,
        }
    }

    /// For flat-coloured low-poly models: metres, one palette image, parts kept apart, hidden faces
    /// left out, and none of the data that only image textures and baked light need.
    #[must_use]
    pub fn lowpoly(mut self) -> Self {
        self.uv0_mode = Uv0Mode::Palette;
        self.generate_tangents = false;
        self.generate_uv1 = false;
        self.drop_hidden = true;
        self.separate_parts = true;
        self.to_metres = true;
        self
    }

    /// For games drawn like the first PlayStation: small unfiltered 15-bit textures, no normal or
    /// roughness maps, parts kept apart, metres, and no tangents or lightmap UVs.
    #[must_use]
    pub fn ps1(mut self) -> Self {
        self.ps1_textures = true;
        self.generate_tangents = false;
        self.generate_uv1 = false;
        self.separate_parts = true;
        self.to_metres = true;
        self
    }

    /// Whether every part is written as one draw call, coloured from one palette image.
    pub(crate) fn is_lowpoly(&self) -> bool {
        self.uv0_mode == Uv0Mode::Palette && self.separate_parts
    }
}

fn default_model_scale() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileReport {
    pub engine: GameEngine,
    pub asset_name: String,
    pub pivot: PivotMode,
    pub pivot_offset: [f64; 3],
    /// Uniform factor applied to the model and its sockets (`scale` or `target_height`).
    #[serde(default = "default_model_scale")]
    pub model_scale: f64,
    /// Bounding-box diagonal of LOD0 in model units, used to place LOD switch distances.
    pub lod0_extent: f64,
    pub glb_bytes: usize,
    pub quantized: bool,
    pub weighted_normals: bool,
    pub draw_calls_lod0: usize,
    pub material_count: usize,
    pub lod0_vertices: usize,
    pub lod0_triangles: usize,
    pub acmr_before: f64,
    pub acmr_after: f64,
    pub atvr_after: f64,
    pub texel_density: TexelDensityReport,
    pub lightmap_uv1: Option<LightmapUv1Report>,
    pub baked_maps: Option<BakedMapsSummary>,
    pub palette_atlas: Option<PaletteAtlasSummary>,
    pub trim_sheet: Option<TrimSheetReport>,
    pub variant_names: Vec<String>,
    pub has_tangents: bool,
    pub has_vertex_colors: bool,
    pub unlit: bool,
    pub lods: Vec<LodSummary>,
    pub collider_report: Option<ColliderReport>,
    pub socket_names: Vec<String>,
    /// Nodes made from the script's `marker(...)` points, under their own names.
    #[serde(default)]
    pub marker_names: Vec<String>,
    pub node_names: Vec<String>,
    /// The parts that have their own node, if asked for.
    #[serde(default)]
    pub parts: Vec<PartSummary>,
    /// Faces left out because nothing outside can see them.
    #[serde(default)]
    pub hidden_faces: usize,
    /// How many pieces reuse another piece's atlas patch (`None` without `share_equal`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_equal_pieces: Option<usize>,
}

/// A part with its own node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartSummary {
    pub name: String,
    /// Where it turns, in model axes (Z up), after scaling.
    pub pivot: [f64; 3],
    pub triangles: usize,
}

/// A part's place in the merged mesh.
struct PartRange {
    name: String,
    faces: std::ops::Range<usize>,
    /// Where its node stands. The node's geometry is written relative to this.
    trs: Trs,
    /// What it is a copy of, if it came from `inst(...)`.
    proto: Option<Arc<PolyMesh>>,
    /// The earlier part whose meshes its node can use as well.
    same_as: Option<usize>,
}

/// What a scene has besides its merged mesh.
#[derive(Default)]
struct SceneExtras {
    /// Empty if the model is one node.
    parts: Vec<PartRange>,
    markers: Vec<(String, SceneMarker)>,
}

#[derive(Debug, Clone)]
pub struct CompiledGameAsset {
    pub glb: Vec<u8>,
    pub report: CompileReport,
    pub colliders: Vec<GeneratedCollider>,
    pub baked_maps: Option<BakedPbrMaps>,
}

/// Convert Sculta Z-up `(x, y, z)` to glTF 2.0 Y-up `(x, z, -y)` (determinant +1, preserves CCW).
#[inline]
fn sculta_to_gltf_pos(p: Vec3) -> [f32; 3] {
    [p.x as f32, p.z as f32, -p.y as f32]
}

#[inline]
fn sculta_to_gltf_norm(n: Vec3) -> [f32; 3] {
    let nu = if n.len_sq() > 1e-18 {
        n.normalized()
    } else {
        Vec3::Z
    };
    [nu.x as f32, nu.z as f32, -nu.y as f32]
}

/// UVs of a mesh, which run up the image, as glTF stores them: down it.
fn v_down(mut uvs: Vec<Vec<[f32; 2]>>) -> Vec<Vec<[f32; 2]>> {
    for uv in uvs.iter_mut().flatten() {
        uv[1] = 1.0 - uv[1];
    }
    uvs
}

/// Slot in `out` for `m`: one of `alike` (slots whose values equal `m`'s) with the same images, or a new one.
fn shared_material(out: &mut PolyMesh, alike: &mut Vec<u16>, m: &Material) -> u16 {
    if let Some(&id) = alike.iter().find(|&&id| out.materials[id as usize].images() == m.images()) {
        return id;
    }
    let id = out.materials.len() as u16;
    out.materials.push(m.clone());
    alike.push(id);
    id
}

/// Combine multiple scene parts non-destructively (no CSG boolean!) into one merged `PolyMesh`
/// preserving every face's material (deduplicated by material properties) and tags.
#[must_use]
pub fn merge_parts_non_boolean(parts: &[&PolyMesh]) -> PolyMesh {
    let mut out = PolyMesh::new();
    out.materials.clear();
    if !parts.is_empty() && parts.iter().all(|p| p.smooth_angle_deg.is_none()) {
        // Flat parts stay flat.
        out.smooth_angle_deg = None;
        out.weighted_normals = false;
    }

    // Materials with the same values are one only if they use the same images as well.
    let mut mat_lookup: HashMap<String, Vec<u16>> = HashMap::new();
    let mat_key = |m: &Material| -> String {
        format!(
            "{}|{:.4},{:.4},{:.4},{:.4}|{:.4}|{:.4}|{:.4},{:.4},{:.4}|{:.4}|{:.4}|{:.4}|{}",
            m.name,
            m.color[0],
            m.color[1],
            m.color[2],
            m.color[3],
            m.metallic,
            m.roughness,
            m.emissive[0],
            m.emissive[1],
            m.emissive[2],
            m.emissive_strength,
            m.transmission,
            m.ior,
            m.double_sided
        )
    };

    for &part in parts {
        let base_v = out.verts.len();
        out.verts.extend_from_slice(&part.verts);

        let mut local_to_global: Vec<u16> = Vec::with_capacity(part.materials.len().max(1));
        if part.materials.is_empty() {
            let def = Material::default();
            let k = mat_key(&def);
            local_to_global.push(shared_material(&mut out, mat_lookup.entry(k).or_default(), &def));
        } else {
            for m in &part.materials {
                let k = mat_key(m);
                local_to_global.push(shared_material(&mut out, mat_lookup.entry(k).or_default(), m));
            }
        }

        for f in &part.faces {
            let mut nf = f.clone();
            for vi in &mut nf.verts {
                *vi += base_v;
            }
            nf.mat_id = local_to_global.get(f.mat_id as usize).copied().unwrap_or(0);
            nf.surface = None;
            out.faces.push(nf);
        }
    }

    if out.materials.is_empty() {
        out.materials.push(Material::default());
    }
    out
}

/// Godot's glTF importer rejects a file that requires `KHR_mesh_quantization`.
fn uses_khr_quantization(opts: &CompileOptions) -> bool {
    opts.quantize && opts.engine != GameEngine::Godot
}

fn compute_pivot_offset(mesh: &PolyMesh, mode: PivotMode) -> Vec3 {
    let bb = mesh.aabb();
    let c = bb.center();
    match mode {
        PivotMode::Keep => Vec3::ZERO,
        PivotMode::BottomCenter => Vec3::new(-c.x, -c.y, -bb.min.z),
        PivotMode::Center => Vec3::new(-c.x, -c.y, -c.z),
        PivotMode::BottomCorner => Vec3::new(-bb.min.x, -bb.min.y, -bb.min.z),
    }
}

/// The uniform factor to apply: `target_height` (Z extent) wins over `scale`.
fn resolve_scale(mesh: &PolyMesh, opts: &CompileOptions) -> Result<f64> {
    if let Some(h) = opts.target_height {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for v in &mesh.verts {
            lo = lo.min(v.z);
            hi = hi.max(v.z);
        }
        let extent = hi - lo;
        if !(h.is_finite() && h > 0.0) || !(extent.is_finite() && extent > 1e-12) {
            return Err(GameError::InvalidGeometry(format!(
                "cannot scale to height {h}: model height is {extent}"
            )));
        }
        return Ok(h / extent);
    }
    if !(opts.scale.is_finite() && opts.scale > 0.0) {
        return Err(GameError::InvalidGeometry(format!("scale must be positive, got {}", opts.scale)));
    }
    Ok(opts.scale)
}

fn translate_mesh_in_place(mesh: &mut PolyMesh, delta: Vec3) {
    if delta.len_sq() <= 1e-24 {
        return;
    }
    for v in &mut mesh.verts {
        *v += delta;
    }
}

/// Binary glTF 2.0 buffer & descriptor builder supporting `u16`/`u32` indices,
/// `KHR_mesh_quantization`, and embedded PNG PBR textures.
struct GlbBuilder {
    bin: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
    samplers: Vec<Value>,
    materials: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    extensions_used: Vec<String>,
    extensions_required: Vec<String>,
    variant_names: Vec<String>,
    texture_sets: Vec<TextureSet>,
    /// Show the images of `texture_sets` unfiltered.
    hard_pixels: bool,
    /// glTF texture indices per texture set, filled on first use.
    set_textures: Vec<Option<[Option<usize>; 3]>>,
    /// Images that came with the model's own materials, and their glTF texture indices.
    model_textures: Vec<(Texture, usize)>,
}

impl GlbBuilder {
    fn new() -> Self {
        Self {
            bin: Vec::new(),
            buffer_views: Vec::new(),
            accessors: Vec::new(),
            images: Vec::new(),
            textures: Vec::new(),
            samplers: Vec::new(),
            materials: Vec::new(),
            meshes: Vec::new(),
            nodes: Vec::new(),
            extensions_used: Vec::new(),
            extensions_required: Vec::new(),
            variant_names: Vec::new(),
            texture_sets: Vec::new(),
            hard_pixels: false,
            set_textures: Vec::new(),
            model_textures: Vec::new(),
        }
    }

    /// Texture index of an image the model came with, written once however many materials use it.
    fn model_texture(&mut self, t: &Texture) -> usize {
        // The alpha mode belongs to the material, not to the glTF texture.
        let t = Texture { alpha: TextureAlpha::Opaque, ..t.clone() };
        if let Some((_, tex)) = self.model_textures.iter().find(|(known, _)| *known == t) {
            return *tex;
        }
        let tex = self.push_png_texture(&t.name, &t.data);
        if let Some(image) = self.images.last_mut() {
            image["mimeType"] = json!(t.mime);
        }
        let sampler: Map<String, Value> = ["magFilter", "minFilter", "wrapS", "wrapT"]
            .iter()
            .zip(t.sampler)
            .filter(|(_, v)| *v != 0)
            .map(|(k, v)| ((*k).to_string(), json!(v)))
            .collect();
        self.textures[tex]["sampler"] = json!(self.samplers.len());
        self.samplers.push(Value::Object(sampler));
        self.model_textures.push((t, tex));
        tex
    }

    /// Point `obj` at the images `m` came with. A texture set for the material goes on top.
    fn attach_model_textures(&mut self, obj: &mut Map<String, Value>, m: &Material) {
        if let Some(t) = &m.base_color_tex {
            obj["pbrMetallicRoughness"]["baseColorTexture"] = json!({ "index": self.model_texture(t) });
            match t.alpha {
                TextureAlpha::Opaque => {}
                TextureAlpha::Blend => {
                    obj.insert("alphaMode".into(), json!("BLEND"));
                }
                TextureAlpha::Mask(cutoff) => {
                    obj.insert("alphaMode".into(), json!("MASK"));
                    obj.insert("alphaCutoff".into(), json!(f32::from_bits(cutoff)));
                }
            }
        }
        if let Some(t) = &m.metallic_roughness_tex {
            obj["pbrMetallicRoughness"]["metallicRoughnessTexture"] = json!({ "index": self.model_texture(t) });
        }
        for (key, map) in [
            ("normalTexture", &m.normal_tex),
            ("occlusionTexture", &m.occlusion_tex),
            ("emissiveTexture", &m.emissive_tex),
        ] {
            if let Some(t) = map {
                obj.insert(key.into(), json!({ "index": self.model_texture(t) }));
            }
        }
    }

    /// Texture indices `[base colour, normal, ORM]` for set `i`, with a tiling sampler.
    fn textures_for_set(&mut self, i: usize) -> [Option<usize>; 3] {
        if let Some(done) = self.set_textures[i] {
            return done;
        }
        let set = self.texture_sets[i].clone();
        // Sampler 0 is the clamped default the baked-map paths rely on.
        if self.samplers.is_empty() {
            self.samplers.push(json!({
                "magFilter": 9729, "minFilter": 9987, "wrapS": 33071, "wrapT": 33071
            }));
        }
        let repeat = self.samplers.len();
        let [mag, min, wrap_s, wrap_t] = if self.hard_pixels { crate::ps1::SAMPLER } else { [9729, 9987, 10497, 10497] };
        self.samplers.push(json!({ "magFilter": mag, "minFilter": min, "wrapS": wrap_s, "wrapT": wrap_t }));
        let maps = [
            ("basecolor", set.base_color),
            ("normal", set.normal),
            ("orm", set.orm),
        ];
        let ids = maps.map(|(kind, png)| {
            png.map(|png| {
                let tex = self.push_png_texture(&format!("{}_{kind}", set.material), &png);
                self.textures[tex]["sampler"] = json!(repeat);
                tex
            })
        });
        self.set_textures[i] = Some(ids);
        ids
    }

    fn set_variants(&mut self, names: Vec<String>) {
        if !names.is_empty() {
            self.mark_extension("KHR_materials_variants", false);
            self.variant_names = names;
        }
    }

    fn mark_extension(&mut self, ext: &str, required: bool) {
        if !self.extensions_used.iter().any(|e| e == ext) {
            self.extensions_used.push(ext.to_string());
        }
        if required && !self.extensions_required.iter().any(|e| e == ext) {
            self.extensions_required.push(ext.to_string());
        }
    }

    fn align4(&mut self) {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
    }

    fn push_png_texture_with_sampler(
        &mut self,
        name: &str,
        png_bytes: &[u8],
        nearest: bool,
    ) -> usize {
        let sampler_idx = if nearest {
            let idx = self.samplers.len();
            self.samplers.push(json!({
                "magFilter": 9728, // NEAREST — zero swatch bleed on palette atlases
                "minFilter": 9728, // NEAREST
                "wrapS": 33071,    // CLAMP_TO_EDGE
                "wrapT": 33071
            }));
            idx
        } else {
            if self.samplers.is_empty() {
                self.samplers.push(json!({
                    "magFilter": 9729, // LINEAR
                    "minFilter": 9987, // LINEAR_MIPMAP_LINEAR
                    "wrapS": 33071,    // CLAMP_TO_EDGE
                    "wrapT": 33071
                }));
            }
            0
        };
        self.align4();
        let byte_offset = self.bin.len();
        self.bin.extend_from_slice(png_bytes);
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": png_bytes.len()
        }));
        let img_idx = self.images.len();
        self.images.push(json!({
            "name": name,
            "bufferView": bv_idx,
            "mimeType": "image/png"
        }));
        let tex_idx = self.textures.len();
        self.textures.push(json!({
            "sampler": sampler_idx,
            "source": img_idx
        }));
        tex_idx
    }

    fn push_png_texture(&mut self, name: &str, png_bytes: &[u8]) -> usize {
        self.push_png_texture_with_sampler(name, png_bytes, false)
    }

    fn push_vec3_accessor(
        &mut self,
        data: &[[f32; 3]],
        with_bounds: bool,
        target: Option<u32>,
    ) -> usize {
        self.align4();
        let byte_offset = self.bin.len();
        let mut min_v = [f32::INFINITY; 3];
        let mut max_v = [f32::NEG_INFINITY; 3];
        for v in data {
            for k in 0..3 {
                min_v[k] = min_v[k].min(v[k]);
                max_v[k] = max_v[k].max(v[k]);
                self.bin.extend_from_slice(&v[k].to_le_bytes());
            }
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        let mut bv = Map::new();
        bv.insert("buffer".into(), json!(0));
        bv.insert("byteOffset".into(), json!(byte_offset));
        bv.insert("byteLength".into(), json!(byte_length));
        if let Some(t) = target {
            bv.insert("target".into(), json!(t));
        }
        self.buffer_views.push(Value::Object(bv));

        let acc_idx = self.accessors.len();
        let mut acc = Map::new();
        acc.insert("bufferView".into(), json!(bv_idx));
        acc.insert("componentType".into(), json!(5126)); // FLOAT
        acc.insert("count".into(), json!(data.len()));
        acc.insert("type".into(), json!("VEC3"));
        if with_bounds && !data.is_empty() {
            acc.insert("min".into(), json!(min_v));
            acc.insert("max".into(), json!(max_v));
        }
        self.accessors.push(Value::Object(acc));
        acc_idx
    }

    /// Quantized `POSITION` (`i16` VEC3 padded to `byteStride: 8` for 4-byte alignment)
    /// scaled uniformly from `origin` + `scale` so a single node TRS dequantizes all primitives.
    fn push_quantized_pos_accessor(
        &mut self,
        data: &[[f32; 3]],
        origin: [f32; 3],
        scale: [f32; 3],
    ) -> usize {
        self.mark_extension("KHR_mesh_quantization", true);
        self.align4();
        let byte_offset = self.bin.len();
        let mut min_q = [i16::MAX; 3];
        let mut max_q = [i16::MIN; 3];
        for v in data {
            for k in 0..3 {
                let s = scale[k].max(1e-9);
                let q = ((v[k] - origin[k]) / s).round().clamp(-32767.0, 32767.0) as i16;
                min_q[k] = min_q[k].min(q);
                max_q[k] = max_q[k].max(q);
                self.bin.extend_from_slice(&q.to_le_bytes());
            }
            self.bin.extend_from_slice(&0_i16.to_le_bytes()); // 2-byte pad -> byteStride=8
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "byteStride": 8,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5122, // SHORT
            "count": data.len(),
            "type": "VEC3",
            "min": [min_q[0], min_q[1], min_q[2]],
            "max": [max_q[0], max_q[1], max_q[2]]
        }));
        acc_idx
    }

    /// Quantized `NORMAL` (`i8` normalized VEC3 padded to `byteStride: 4`).
    fn push_quantized_norm_accessor(&mut self, data: &[[f32; 3]]) -> usize {
        self.mark_extension("KHR_mesh_quantization", true);
        self.align4();
        let byte_offset = self.bin.len();
        for v in data {
            for &c in v {
                let q = (c.clamp(-1.0, 1.0) * 127.0).round().clamp(-127.0, 127.0) as i8;
                self.bin.push(q as u8);
            }
            self.bin.push(0); // 1-byte pad -> byteStride=4
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "byteStride": 4,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5120, // BYTE
            "normalized": true,
            "count": data.len(),
            "type": "VEC3"
        }));
        acc_idx
    }

    /// Quantized `TANGENT` (`i8` normalized VEC4, natural 4 bytes per element).
    fn push_quantized_tangent_accessor(&mut self, data: &[[f32; 4]]) -> usize {
        self.mark_extension("KHR_mesh_quantization", true);
        self.align4();
        let byte_offset = self.bin.len();
        for v in data {
            for &c in v {
                let q = (c.clamp(-1.0, 1.0) * 127.0).round().clamp(-127.0, 127.0) as i8;
                self.bin.push(q as u8);
            }
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5120, // BYTE
            "normalized": true,
            "count": data.len(),
            "type": "VEC4"
        }));
        acc_idx
    }

    /// Quantized `COLOR_0` (`u8` normalized VEC4, natural 4 bytes per element).
    fn push_quantized_color_accessor(&mut self, data: &[[f32; 4]]) -> usize {
        self.align4();
        let byte_offset = self.bin.len();
        for v in data {
            for &c in v {
                let q = (c.clamp(0.0, 1.0) * 255.0).round().clamp(0.0, 255.0) as u8;
                self.bin.push(q);
            }
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5121, // UNSIGNED_BYTE
            "normalized": true,
            "count": data.len(),
            "type": "VEC4"
        }));
        acc_idx
    }

    /// Quantized `TEXCOORD_*` (`u16` normalized VEC2, natural 4 bytes) when all UVs fit in `[0, 1]`.
    fn push_uv_accessor(&mut self, data: &[[f32; 2]], quantize: bool) -> usize {
        let in_unit = quantize
            && data
                .iter()
                .all(|uv| (0.0..=1.0).contains(&uv[0]) && (0.0..=1.0).contains(&uv[1]));
        // Normalized `u16` UVs are core glTF 2.0, so they need no extension.
        if in_unit {
            self.align4();
            let byte_offset = self.bin.len();
            for v in data {
                let qu = (v[0].clamp(0.0, 1.0) * 65535.0).round() as u16;
                let qv = (v[1].clamp(0.0, 1.0) * 65535.0).round() as u16;
                self.bin.extend_from_slice(&qu.to_le_bytes());
                self.bin.extend_from_slice(&qv.to_le_bytes());
            }
            let byte_length = self.bin.len() - byte_offset;
            let bv_idx = self.buffer_views.len();
            self.buffer_views.push(json!({
                "buffer": 0,
                "byteOffset": byte_offset,
                "byteLength": byte_length,
                "target": 34962
            }));
            let acc_idx = self.accessors.len();
            self.accessors.push(json!({
                "bufferView": bv_idx,
                "componentType": 5123, // UNSIGNED_SHORT
                "normalized": true,
                "count": data.len(),
                "type": "VEC2"
            }));
            acc_idx
        } else {
            self.push_vec2_accessor(data)
        }
    }

    fn push_vec2_accessor(&mut self, data: &[[f32; 2]]) -> usize {
        self.align4();
        let byte_offset = self.bin.len();
        for v in data {
            self.bin.extend_from_slice(&v[0].to_le_bytes());
            self.bin.extend_from_slice(&v[1].to_le_bytes());
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5126,
            "count": data.len(),
            "type": "VEC2"
        }));
        acc_idx
    }

    fn push_vec4_accessor(&mut self, data: &[[f32; 4]]) -> usize {
        self.align4();
        let byte_offset = self.bin.len();
        for v in data {
            for c in v {
                self.bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "target": 34962
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": 5126,
            "count": data.len(),
            "type": "VEC4"
        }));
        acc_idx
    }

    /// Automatically emits `UNSIGNED_SHORT` (`5123`, `u16`) indices when `max_vert <= 65535`!
    fn push_index_accessor(&mut self, indices: &[u32], vert_count: usize) -> usize {
        self.align4();
        let byte_offset = self.bin.len();
        let use_u16 = vert_count <= usize::from(u16::MAX);
        if use_u16 {
            for &idx in indices {
                self.bin.extend_from_slice(&(idx as u16).to_le_bytes());
            }
        } else {
            for &idx in indices {
                self.bin.extend_from_slice(&idx.to_le_bytes());
            }
        }
        let byte_length = self.bin.len() - byte_offset;
        let bv_idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": byte_offset,
            "byteLength": byte_length,
            "target": 34963
        }));
        let acc_idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv_idx,
            "componentType": if use_u16 { 5123 } else { 5125 },
            "count": indices.len(),
            "type": "SCALAR"
        }));
        acc_idx
    }

    fn add_material(&mut self, m: &Material, unlit: bool) -> usize {
        let idx = self.materials.len();
        let base_color = [
            srgb_to_linear_f32(m.color[0]),
            srgb_to_linear_f32(m.color[1]),
            srgb_to_linear_f32(m.color[2]),
            m.color[3].clamp(0.0, 1.0),
        ];

        let mut obj = Map::new();
        obj.insert("name".into(), json!(m.name));
        obj.insert(
            "pbrMetallicRoughness".into(),
            json!({
                "baseColorFactor": base_color,
                "metallicFactor": m.metallic.clamp(0.0, 1.0),
                "roughnessFactor": m.roughness.clamp(0.0, 1.0),
            }),
        );
        if m.is_alpha_blended() {
            obj.insert("alphaMode".into(), json!("BLEND"));
        }
        if m.double_sided {
            obj.insert("doubleSided".into(), json!(true));
        }
        if m.has_emissive() {
            obj.insert(
                "emissiveFactor".into(),
                json!([
                    srgb_to_linear_f32(m.emissive[0]),
                    srgb_to_linear_f32(m.emissive[1]),
                    srgb_to_linear_f32(m.emissive[2]),
                ]),
            );
        }

        let mut exts = Map::new();
        if unlit {
            exts.insert("KHR_materials_unlit".into(), json!({}));
            self.mark_extension("KHR_materials_unlit", false);
        }
        if m.has_emissive() && (m.emissive_strength - 1.0).abs() > 1e-4 {
            exts.insert(
                "KHR_materials_emissive_strength".into(),
                json!({ "emissiveStrength": m.emissive_strength.max(0.0) }),
            );
            self.mark_extension("KHR_materials_emissive_strength", false);
        }
        if m.transmission > 1e-4 {
            exts.insert(
                "KHR_materials_transmission".into(),
                json!({ "transmissionFactor": m.transmission.clamp(0.0, 1.0) }),
            );
            self.mark_extension("KHR_materials_transmission", false);
        }
        if (m.ior - 1.5).abs() > 1e-4 {
            exts.insert(
                "KHR_materials_ior".into(),
                json!({ "ior": m.ior.clamp(1.0, 3.0) }),
            );
            self.mark_extension("KHR_materials_ior", false);
        }
        if !exts.is_empty() {
            obj.insert("extensions".into(), Value::Object(exts));
        }

        self.attach_model_textures(&mut obj, m);
        if let Some(i) = self.texture_sets.iter().position(|s| s.material == m.name) {
            let [base, normal, orm] = self.textures_for_set(i);
            let pbr = &mut obj["pbrMetallicRoughness"];
            if let Some(t) = base {
                pbr["baseColorTexture"] = json!({ "index": t });
                pbr["baseColorFactor"] = json!([1.0, 1.0, 1.0, base_color[3]]);
            }
            if let Some(t) = orm {
                pbr["metallicRoughnessTexture"] = json!({ "index": t });
                pbr["metallicFactor"] = json!(1.0);
                pbr["roughnessFactor"] = json!(1.0);
                obj.insert("occlusionTexture".into(), json!({ "index": t }));
            }
            if let Some(t) = normal {
                obj.insert("normalTexture".into(), json!({ "index": t }));
            }
        }

        self.materials.push(Value::Object(obj));
        idx
    }

    fn add_baked_pbr_material(&mut self, name: &str, maps: &BakedPbrMaps, unlit: bool) -> usize {
        let alb_tex = self.push_png_texture(&format!("{name}_albedo"), &maps.albedo_png);
        let orm_tex = self.push_png_texture(&format!("{name}_orm"), &maps.orm_png);
        let norm_tex = self.push_png_texture(&format!("{name}_normal"), &maps.normal_png);

        let idx = self.materials.len();
        let mut obj = Map::new();
        obj.insert("name".into(), json!(format!("{name}_baked_pbr")));
        obj.insert(
            "pbrMetallicRoughness".into(),
            json!({
                "baseColorTexture": { "index": alb_tex },
                "metallicRoughnessTexture": { "index": orm_tex },
                "metallicFactor": 1.0,
                "roughnessFactor": 1.0
            }),
        );
        obj.insert("occlusionTexture".into(), json!({ "index": orm_tex }));
        obj.insert("normalTexture".into(), json!({ "index": norm_tex }));
        if unlit {
            obj.insert("extensions".into(), json!({ "KHR_materials_unlit": {} }));
            self.mark_extension("KHR_materials_unlit", false);
        }
        self.materials.push(Value::Object(obj));
        idx
    }

    fn add_palette_pbr_material(
        &mut self,
        name: &str,
        palette: &PaletteAtlas,
        unlit: bool,
    ) -> usize {
        let alb_tex = self.push_png_texture_with_sampler(
            &format!("{name}_palette"),
            &palette.albedo_png,
            true,
        );
        let orm_tex = self.push_png_texture_with_sampler(
            &format!("{name}_palette_orm"),
            &palette.orm_png,
            true,
        );

        // A viewer that skips the image must not take plain colours for metal.
        let metallic = if palette.metallic { 1.0 } else { 0.0 };
        let idx = self.materials.len();
        let mut obj = Map::new();
        obj.insert("name".into(), json!(format!("{name}_palette_pbr")));
        obj.insert(
            "pbrMetallicRoughness".into(),
            json!({
                "baseColorTexture": { "index": alb_tex },
                "metallicRoughnessTexture": { "index": orm_tex },
                "metallicFactor": metallic,
                "roughnessFactor": 1.0
            }),
        );
        let mut extensions = Map::new();
        if let Some(png) = &palette.emissive_png {
            let tex = self.push_png_texture_with_sampler(&format!("{name}_palette_emissive"), png, true);
            obj.insert("emissiveTexture".into(), json!({ "index": tex }));
            let strength = palette.emissive_strength;
            obj.insert("emissiveFactor".into(), { let f = strength.min(1.0); json!([f, f, f]) });
            if strength > 1.0 {
                extensions.insert("KHR_materials_emissive_strength".into(), json!({ "emissiveStrength": strength }));
                self.mark_extension("KHR_materials_emissive_strength", false);
            }
        }
        if unlit {
            extensions.insert("KHR_materials_unlit".into(), json!({}));
            self.mark_extension("KHR_materials_unlit", false);
        }
        if !extensions.is_empty() {
            obj.insert("extensions".into(), Value::Object(extensions));
        }
        self.materials.push(Value::Object(obj));
        idx
    }

    fn finish(mut self, root_nodes: Vec<usize>) -> Vec<u8> {
        self.align4();
        let mut root = Map::new();
        root.insert(
            "asset".into(),
            json!({
                "version": "2.0",
                "generator": "sculta-gamedev 0.1.0"
            }),
        );
        root.insert("scene".into(), json!(0));
        root.insert("scenes".into(), json!([{ "nodes": root_nodes }]));
        root.insert("nodes".into(), Value::Array(self.nodes));
        root.insert("meshes".into(), Value::Array(self.meshes));
        if !self.materials.is_empty() {
            root.insert("materials".into(), Value::Array(self.materials));
        }
        if !self.textures.is_empty() {
            root.insert("textures".into(), Value::Array(self.textures));
        }
        if !self.images.is_empty() {
            root.insert("images".into(), Value::Array(self.images));
        }
        if !self.samplers.is_empty() {
            root.insert("samplers".into(), Value::Array(self.samplers));
        }
        root.insert("accessors".into(), Value::Array(self.accessors));
        root.insert("bufferViews".into(), Value::Array(self.buffer_views));
        root.insert("buffers".into(), json!([{ "byteLength": self.bin.len() }]));
        if !self.extensions_used.is_empty() {
            root.insert("extensionsUsed".into(), json!(self.extensions_used));
        }
        if !self.extensions_required.is_empty() {
            root.insert("extensionsRequired".into(), json!(self.extensions_required));
        }
        if !self.variant_names.is_empty() {
            let var_objs: Vec<Value> = self
                .variant_names
                .iter()
                .map(|n| json!({ "name": n }))
                .collect();
            root.insert(
                "extensions".into(),
                json!({
                    "KHR_materials_variants": {
                        "variants": var_objs
                    }
                }),
            );
        }

        let mut json_bytes = serde_json::to_vec(&Value::Object(root)).unwrap_or_default();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + self.bin.len();
        let mut glb = Vec::with_capacity(total_len);
        glb.extend_from_slice(&0x4654_6C67_u32.to_le_bytes()); // "glTF"
        glb.extend_from_slice(&2_u32.to_le_bytes()); // version 2
        glb.extend_from_slice(&(total_len as u32).to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes()); // "JSON"
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004E_4942_u32.to_le_bytes()); // "BIN\0"
        glb.extend_from_slice(&self.bin);
        glb
    }
}

#[derive(Default, Clone)]
struct PackedPrimStats {
    draw_calls: usize,
    vertices: usize,
    triangles: usize,
    acmr_before: f64,
    acmr_after: f64,
    atvr_after: f64,
    /// Optional TRS `(origin, scale)` to attach to the glTF node when `KHR_mesh_quantization` is active.
    quant_trs: Option<([f32; 3], [f32; 3])>,
}

impl PackedPrimStats {
    /// Take in another part; the cache figures are averages over triangles.
    fn add(&mut self, o: &Self) {
        let (a, b) = (self.triangles as f64, o.triangles as f64);
        let mean = |x: f64, y: f64| (x * a + y * b) / (a + b).max(1.0);
        self.acmr_before = mean(self.acmr_before, o.acmr_before);
        self.acmr_after = mean(self.acmr_after, o.acmr_after);
        self.atvr_after = mean(self.atvr_after, o.atvr_after);
        self.draw_calls += o.draw_calls;
        self.vertices += o.vertices;
        self.triangles += o.triangles;
    }
}

#[derive(Hash, PartialEq, Eq)]
struct VertKey {
    pos: [i32; 3],
    norm: [i32; 3],
    uv0: [i32; 2],
    uv1: [i32; 2],
    col: [u16; 4],
}

#[inline]
fn quant_f32(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

struct VisualPackSettings<'a> {
    uv0_faces: &'a [Vec<[f32; 2]>],
    uv1_faces: Option<&'a [Vec<[f32; 2]>]>,
    vcol_faces: Option<&'a [Vec<[f32; 4]>]>,
    generate_tangents: bool,
    optimize_vcache: bool,
    /// Quantize UVs and colours (core glTF 2.0).
    quantize: bool,
    /// Also quantize positions, normals and tangents (`KHR_mesh_quantization`).
    khr_quantize: bool,
    weighted_normals: bool,
    weighted_normal_power: f64,
    mat_index_map: &'a [usize],
    /// When `Some(mat_idx)`, merge ALL faces into 1 single draw call using the baked/palette PBR material.
    single_baked_material: Option<usize>,
    /// Per-primitive `KHR_materials_variants` table: indexed by `group_id` (`0` for single-material
    /// or `mat_id as usize` for multi-material) -> `Vec<(variant_idx, gltf_mat_idx)>`.
    variant_mappings: &'a [Vec<(usize, usize)>],
}

fn mesh_gltf_quant_trs(mesh: &PolyMesh) -> ([f32; 3], [f32; 3]) {
    let mut bmin = [f32::INFINITY; 3];
    let mut bmax = [f32::NEG_INFINITY; 3];
    for &v in &mesh.verts {
        let p = sculta_to_gltf_pos(v);
        for k in 0..3 {
            bmin[k] = bmin[k].min(p[k]);
            bmax[k] = bmax[k].max(p[k]);
        }
    }
    let mut origin = [0.0_f32; 3];
    let mut scale = [1.0_f32; 3];
    for k in 0..3 {
        origin[k] = 0.5 * (bmin[k] + bmax[k]);
        let half = 0.5 * (bmax[k] - bmin[k]);
        scale[k] = (half / 32767.0).max(1e-7);
    }
    (origin, scale)
}

/// Pack a `PolyMesh` into a glTF mesh (1 primitive per distinct material, or 1 primitive total
/// when `single_baked_material` is active).
fn pack_visual_mesh(
    builder: &mut GlbBuilder,
    mesh_name: &str,
    mesh: &PolyMesh,
    cfg: &VisualPackSettings<'_>,
) -> (usize, PackedPrimStats) {
    let corner_normals = if cfg.weighted_normals {
        compute_face_weighted_normals(mesh, cfg.weighted_normal_power, DEFAULT_FWN_SMOOTH_DEG)
    } else {
        mesh.compute_corner_normals()
    };
    let quant_trs = if cfg.khr_quantize {
        Some(mesh_gltf_quant_trs(mesh))
    } else {
        None
    };

    let mut mat_order: Vec<u16> = Vec::new();
    let mut by_mat: HashMap<u16, Vec<usize>> = HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let group_id = if cfg.single_baked_material.is_some() {
            0
        } else {
            f.mat_id
        };
        by_mat
            .entry(group_id)
            .or_insert_with(|| {
                mat_order.push(group_id);
                Vec::new()
            })
            .push(fi);
    }

    let mut primitives = Vec::with_capacity(mat_order.len());
    let mut total_verts = 0usize;
    let mut total_tris = 0usize;
    let mut weighted_acmr_before = 0.0_f64;
    let mut weighted_acmr_after = 0.0_f64;
    let mut weighted_atvr_after = 0.0_f64;

    for mat_id in mat_order {
        let Some(face_indices) = by_mat.get(&mat_id) else {
            continue;
        };

        let mut positions: Vec<[f32; 3]> = Vec::new();
        let mut normals: Vec<[f32; 3]> = Vec::new();
        let mut uv0s: Vec<[f32; 2]> = Vec::new();
        let mut uv1s: Vec<[f32; 2]> = Vec::new();
        let mut colors: Vec<[f32; 4]> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut dedup: HashMap<VertKey, u32> = HashMap::new();

        for &fi in face_indices {
            let f = &mesh.faces[fi];
            for [c0, c1, c2] in mesh.triangulate_face_corners(fi) {
                for ci in [c0, c1, c2] {
                    let vi = f.verts[ci];
                    let pos = sculta_to_gltf_pos(mesh.verts[vi]);
                    let norm = sculta_to_gltf_norm(
                        corner_normals
                            .get(fi)
                            .and_then(|cn| cn.get(ci))
                            .copied()
                            .unwrap_or(Vec3::Z),
                    );
                    let uv0 = cfg
                        .uv0_faces
                        .get(fi)
                        .and_then(|u| u.get(ci))
                        .copied()
                        .unwrap_or([0.0, 0.0]);
                    let uv1 = cfg
                        .uv1_faces
                        .and_then(|all| all.get(fi))
                        .and_then(|u| u.get(ci))
                        .copied()
                        .unwrap_or([0.0, 0.0]);
                    let col = cfg
                        .vcol_faces
                        .and_then(|all| all.get(fi))
                        .and_then(|c| c.get(ci))
                        .copied()
                        .unwrap_or([1.0, 1.0, 1.0, 1.0]);

                    let key = VertKey {
                        pos: [
                            quant_f32(pos[0], 1e4),
                            quant_f32(pos[1], 1e4),
                            quant_f32(pos[2], 1e4),
                        ],
                        norm: [
                            quant_f32(norm[0], 1e3),
                            quant_f32(norm[1], 1e3),
                            quant_f32(norm[2], 1e3),
                        ],
                        uv0: [quant_f32(uv0[0], 1e4), quant_f32(uv0[1], 1e4)],
                        uv1: [quant_f32(uv1[0], 1e4), quant_f32(uv1[1], 1e4)],
                        col: [
                            (col[0].clamp(0.0, 1.0) * 65535.0).round() as u16,
                            (col[1].clamp(0.0, 1.0) * 65535.0).round() as u16,
                            (col[2].clamp(0.0, 1.0) * 65535.0).round() as u16,
                            (col[3].clamp(0.0, 1.0) * 65535.0).round() as u16,
                        ],
                    };

                    let idx = *dedup.entry(key).or_insert_with(|| {
                        let new_i = positions.len() as u32;
                        positions.push(pos);
                        normals.push(norm);
                        uv0s.push(uv0);
                        if cfg.uv1_faces.is_some() {
                            uv1s.push(uv1);
                        }
                        if cfg.vcol_faces.is_some() {
                            colors.push(col);
                        }
                        new_i
                    });
                    indices.push(idx);
                }
            }
        }

        if indices.is_empty() {
            continue;
        }

        // Compute tangents BEFORE vertex-cache reordering (zeux/meshoptimizer#527 + Hullyeah PR #8)
        let mut tangents = if cfg.generate_tangents {
            Some(compute_triangle_tangents(
                &positions, &normals, &uv0s, &indices,
            ))
        } else {
            None
        };

        let stats_before = analyze_vertex_cache(&indices, positions.len(), 32);
        if cfg.optimize_vcache {
            let vcache_idx = optimize_vertex_cache(&indices, positions.len());
            let (remapped_idx, new_to_old) = build_vertex_fetch_remap(&vcache_idx, positions.len());
            positions = new_to_old.iter().map(|&o| positions[o]).collect();
            normals = new_to_old.iter().map(|&o| normals[o]).collect();
            uv0s = new_to_old.iter().map(|&o| uv0s[o]).collect();
            if !uv1s.is_empty() {
                uv1s = new_to_old.iter().map(|&o| uv1s[o]).collect();
            }
            if !colors.is_empty() {
                colors = new_to_old.iter().map(|&o| colors[o]).collect();
            }
            if let Some(tans) = tangents.as_mut() {
                *tans = new_to_old.iter().map(|&o| tans[o]).collect();
            }
            indices = remapped_idx;
        }
        let stats_after = analyze_vertex_cache(&indices, positions.len(), 32);

        let prim_tris = indices.len() / 3;
        total_verts += positions.len();
        total_tris += prim_tris;
        weighted_acmr_before += stats_before.acmr * prim_tris as f64;
        weighted_acmr_after += stats_after.acmr * prim_tris as f64;
        weighted_atvr_after += stats_after.atvr * prim_tris as f64;

        let pos_acc = match quant_trs {
            Some((orig, sc)) => builder.push_quantized_pos_accessor(&positions, orig, sc),
            None => builder.push_vec3_accessor(&positions, true, Some(34962)),
        };
        let norm_acc = if cfg.khr_quantize {
            builder.push_quantized_norm_accessor(&normals)
        } else {
            builder.push_vec3_accessor(&normals, false, Some(34962))
        };
        let uv0_acc = builder.push_uv_accessor(&uv0s, cfg.quantize);
        let idx_acc = builder.push_index_accessor(&indices, positions.len());

        let mut attrs = Map::new();
        attrs.insert("POSITION".into(), json!(pos_acc));
        attrs.insert("NORMAL".into(), json!(norm_acc));
        attrs.insert("TEXCOORD_0".into(), json!(uv0_acc));
        if !uv1s.is_empty() {
            let uv1_acc = builder.push_uv_accessor(&uv1s, cfg.quantize);
            attrs.insert("TEXCOORD_1".into(), json!(uv1_acc));
        }
        if let Some(tans) = &tangents {
            let tan_acc = if cfg.khr_quantize {
                builder.push_quantized_tangent_accessor(tans)
            } else {
                builder.push_vec4_accessor(tans)
            };
            attrs.insert("TANGENT".into(), json!(tan_acc));
        }
        if !colors.is_empty() {
            let col_acc = if cfg.quantize {
                builder.push_quantized_color_accessor(&colors)
            } else {
                builder.push_vec4_accessor(&colors)
            };
            attrs.insert("COLOR_0".into(), json!(col_acc));
        }

        let gltf_mat_idx = match cfg.single_baked_material {
            Some(m) => m,
            None => cfg.mat_index_map.get(mat_id as usize).copied().unwrap_or(0),
        };
        let mut prim = Map::new();
        prim.insert("attributes".into(), Value::Object(attrs));
        prim.insert("indices".into(), json!(idx_acc));
        prim.insert("material".into(), json!(gltf_mat_idx));
        prim.insert("mode".into(), json!(4));
        if let Some(vmap) = cfg.variant_mappings.get(mat_id as usize) {
            if !vmap.is_empty() {
                // Group variant indices sharing the same glTF material index per glTF 2.0 spec
                let mut grouped: Vec<(usize, Vec<usize>)> = Vec::new();
                for &(v_idx, m_idx) in vmap {
                    if let Some((_, list)) = grouped.iter_mut().find(|(m, _)| *m == m_idx) {
                        list.push(v_idx);
                    } else {
                        grouped.push((m_idx, vec![v_idx]));
                    }
                }
                let mappings: Vec<Value> = grouped
                    .into_iter()
                    .map(|(m_idx, v_list)| {
                        json!({
                            "material": m_idx,
                            "variants": v_list
                        })
                    })
                    .collect();
                prim.insert(
                    "extensions".into(),
                    json!({
                        "KHR_materials_variants": {
                            "mappings": mappings
                        }
                    }),
                );
            }
        }
        primitives.push(Value::Object(prim));
    }

    let mesh_idx = builder.meshes.len();
    let draw_calls = primitives.len();
    builder.meshes.push(json!({
        "name": mesh_name,
        "primitives": primitives
    }));

    let denom = total_tris.max(1) as f64;
    (
        mesh_idx,
        PackedPrimStats {
            draw_calls,
            vertices: total_verts,
            triangles: total_tris,
            acmr_before: weighted_acmr_before / denom,
            acmr_after: weighted_acmr_after / denom,
            atvr_after: weighted_atvr_after / denom,
            quant_trs,
        },
    )
}

/// Pack a lightweight collider mesh (positions + `u16`/`u32` indices only).
fn pack_collider_mesh(builder: &mut GlbBuilder, name: &str, mesh: &PolyMesh) -> usize {
    let positions: Vec<[f32; 3]> = mesh.verts.iter().map(|&v| sculta_to_gltf_pos(v)).collect();
    let mut indices: Vec<u32> = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        for [c0, c1, c2] in mesh.triangulate_face_corners(fi) {
            indices.push(f.verts[c0] as u32);
            indices.push(f.verts[c1] as u32);
            indices.push(f.verts[c2] as u32);
        }
    }
    let pos_acc = builder.push_vec3_accessor(&positions, true, Some(34962));
    let idx_acc = builder.push_index_accessor(&indices, positions.len());
    let mesh_idx = builder.meshes.len();
    builder.meshes.push(json!({
        "name": name,
        "primitives": [{
            "attributes": { "POSITION": pos_acc },
            "indices": idx_acc,
            "mode": 4
        }]
    }));
    mesh_idx
}

fn push_visual_node(
    builder: &mut GlbBuilder,
    name: &str,
    mesh_idx: usize,
    lod_index: usize,
    quant_trs: Option<([f32; 3], [f32; 3])>,
) -> usize {
    let mut node = Map::new();
    node.insert("name".into(), json!(name));
    node.insert("mesh".into(), json!(mesh_idx));
    if let Some((orig, sc)) = quant_trs {
        node.insert("translation".into(), json!(orig));
        node.insert("scale".into(), json!(sc));
    }
    node.insert(
        "extras".into(),
        json!({ "sculta_role": "visual", "lod": lod_index }),
    );
    let idx = builder.nodes.len();
    builder.nodes.push(Value::Object(node));
    idx
}

/// Set where a node stands, in model axes (Z up).
fn place_node(node: &mut Value, trs: &Trs) {
    let t = trs.to_gltf_space(true, 1.0);
    node["translation"] = json!(sculta_to_gltf_pos(Vec3::new(trs.translation[0], trs.translation[1], trs.translation[2])));
    if trs.has_rotation() {
        node["rotation"] = json!(t.rotation.map(|v| v as f32));
    }
    if trs.has_scale() {
        node["scale"] = json!(t.scale.map(|v| v as f32));
    }
}

/// Undo `trs` on every vertex.
pub(crate) fn make_local(mesh: &mut PolyMesh, trs: &Trs) {
    let r = trs.rotation_mat3();
    let inverse: [[f64; 3]; 3] = std::array::from_fn(|i| std::array::from_fn(|j| r[j][i]));
    let [x, y, z] = trs.translation;
    let [sx, sy, sz] = trs.scale;
    for v in &mut mesh.verts {
        let p = (*v - Vec3::new(x, y, z)).mul_mat3(&inverse);
        *v = Vec3::new(p.x / sx, p.y / sy, p.z / sz);
    }
}

/// Pack some of a mesh's faces, relative to `trs`, without those that nothing outside can see.
#[expect(clippy::too_many_arguments, reason = "the packing settings plus which faces, for the two callers above")]
fn pack_seen_faces(
    builder: &mut GlbBuilder,
    name: &str,
    mesh: &PolyMesh,
    faces: std::ops::Range<usize>,
    trs: &Trs,
    cfg: &VisualPackSettings<'_>,
    drop_hidden: bool,
    hidden: &mut usize,
) -> (usize, PackedPrimStats) {
    let whole = faces.len() == mesh.faces.len() && *trs == Trs::IDENTITY;
    if whole && !drop_hidden {
        return pack_visual_mesh(builder, name, mesh, cfg);
    }
    let mut part = mesh.clone();
    part.faces = mesh.faces[faces.clone()].to_vec();
    let mut kept: Vec<usize> = faces.collect();
    if drop_hidden {
        let seen = crate::hidden::seen_faces(&part);
        *hidden += seen.iter().filter(|s| !**s).count();
        let mut next = seen.iter();
        part.faces.retain(|_| next.next() == Some(&true));
        let mut next = seen.iter();
        kept.retain(|_| next.next() == Some(&true));
    }
    part.compact_unused_verts();
    make_local(&mut part, trs);
    let uv0: Vec<_> = kept.iter().map(|&f| cfg.uv0_faces[f].clone()).collect();
    let uv1: Option<Vec<_>> = cfg.uv1_faces.map(|all| kept.iter().map(|&f| all[f].clone()).collect());
    let colors: Option<Vec<_>> = cfg.vcol_faces.map(|all| kept.iter().map(|&f| all[f].clone()).collect());
    pack_visual_mesh(builder, name, &part, &VisualPackSettings { uv0_faces: &uv0, uv1_faces: uv1.as_deref(), vcol_faces: colors.as_deref(), ..*cfg })
}

/// The mesh's own vertex colours (from `vcolor()` or `kit()`), times the baked ones if asked for.
fn vertex_colors(mesh: &PolyMesh, bake: Option<&BakeOptions>) -> Option<Vec<Vec<[f32; 4]>>> {
    let has_own = mesh.faces.iter().any(|f| f.colors.len() == f.verts.len());
    let mut out = match bake {
        Some(bake) => bake_vertex_colors(mesh, bake),
        None if has_own => mesh.faces.iter().map(|f| vec![[1.0; 4]; f.verts.len()]).collect(),
        None => return None,
    };
    for (corners, f) in out.iter_mut().zip(&mesh.faces) {
        if f.colors.len() == corners.len() {
            for (c, own) in corners.iter_mut().zip(&f.colors) {
                *c = std::array::from_fn(|k| c[k] * own[k]);
            }
        }
    }
    Some(out)
}

/// Compile a single `PolyMesh` into a game-ready `.glb` + structured report + colliders + optional baked maps.
pub fn compile_game_mesh(mesh: &PolyMesh, opts: &CompileOptions) -> Result<CompiledGameAsset> {
    compile_parts(mesh, opts, SceneExtras::default())
}

fn compile_parts(mesh: &PolyMesh, opts: &CompileOptions, extras: SceneExtras) -> Result<CompiledGameAsset> {
    let SceneExtras { mut parts, markers } = extras;
    if !parts.is_empty() && opts.quantize {
        return Err(GameError::InvalidOption("separate parts do not go with quantization".into()));
    }
    if mesh.faces.is_empty() || mesh.verts.is_empty() {
        return Err(GameError::InvalidGeometry(
            "cannot compile an empty mesh".into(),
        ));
    }
    if opts.share_equal {
        if opts.bake_maps_res.is_some() {
            return Err(GameError::InvalidOption("--share-equal cannot be combined with --bake-maps: baked maps need their own patch per piece".into()));
        }
        if opts.uv0_mode != Uv0Mode::Atlas {
            return Err(GameError::InvalidOption(
                "--share-equal needs --uv0-mode atlas: only the atlas packs pieces into patches".into(),
            ));
        }
    }

    let mut working = mesh.clone();
    if working.materials.is_empty() {
        working.materials.push(Material::default());
    }
    let mut texture_sets = Cow::Borrowed(&opts.texture_sets);
    if opts.ps1_textures {
        if opts.bake_maps_res.is_some() {
            return Err(GameError::InvalidOption("--ps1 cannot be combined with --bake-maps: the console had no normal or roughness maps".into()));
        }
        crate::ps1::coarsen_materials(&mut working)?;
        texture_sets = Cow::Owned(opts.texture_sets.iter().map(crate::ps1::coarsen_set).collect::<Result<_>>()?);
    }

    // 0. Scale to game units (metres), sockets included, before the pivot is worked out.
    let model_scale = resolve_scale(&working, opts)?;
    if (model_scale - 1.0).abs() > 1e-12 {
        for v in &mut working.verts {
            *v = *v * model_scale;
        }
    }

    // 1. Apply pivot normalization uniformly to geometry and sockets
    let pivot_delta = compute_pivot_offset(&working, opts.pivot);
    translate_mesh_in_place(&mut working, pivot_delta);
    for p in &mut parts {
        let [x, y, z] = p.trs.translation;
        p.trs.translation = (Vec3::new(x, y, z) * model_scale + pivot_delta).to_array();
    }

    // 2. Compute LOD0 UV0 BEFORE LOD decimation so `LOD1..N` inherit exact interpolated LOD0 UVs!
    let effective_uv0_mode = if opts.bake_maps_res.is_some() {
        Uv0Mode::Atlas
    } else if opts.trim_sheet.is_some() && opts.uv0_mode == Uv0Mode::Box {
        Uv0Mode::TrimSheet
    } else {
        opts.uv0_mode
    };
    let mut palette_atlas: Option<PaletteAtlas> = None;
    let equal = if opts.share_equal { Some(find_equal_pieces(&working)) } else { None };
    let mut trim_sheet_report: Option<TrimSheetReport> = None;
    let (lod0_uv0, uv0_atlas_rep): (Vec<Vec<[f32; 2]>>, Option<LightmapUv1Report>) =
        match effective_uv0_mode {
            Uv0Mode::Atlas => {
                let (uvs, rep) = match &equal {
                    Some(eq) => share_equal_atlas(&working, eq, opts.uv1_res, opts.uv1_gutter_px),
                    None => unwrap_hullyeah_atlas(&working, 45.0, opts.uv1_res, opts.uv1_gutter_px),
                };
                (uvs, Some(rep))
            }
            Uv0Mode::Palette => {
                let pal = build_palette_uv_atlas(&working);
                let uvs = pal.face_uv0.clone();
                palette_atlas = Some(pal);
                (uvs, None)
            }
            Uv0Mode::TrimSheet => {
                let layout = match &opts.trim_sheet {
                    Some(l) => {
                        l.validate()?;
                        l.clone()
                    }
                    None => TrimSheetLayout::ultimate_preset(),
                };
                let (uvs, rep) = project_trim_sheet_uv0(&working, &layout);
                trim_sheet_report = Some(rep);
                (uvs, None)
            }
            Uv0Mode::Box => {
                let uvs = match opts.box_uv_meters {
                    Some(scale) => project_box_uv0(&working, scale),
                    None => {
                        let mut uvs = project_box_uv0(&working, opts.engine.preset().default_box_uv_meters);
                        for (uv, f) in uvs.iter_mut().zip(&working.faces) {
                            if f.uvs.len() == f.verts.len() {
                                uv.clone_from(&f.uvs);
                            }
                        }
                        uvs
                    }
                };
                (v_down(uvs), None)
            }
        };
    for (f, uv) in working.faces.iter_mut().zip(lod0_uv0.iter()) {
        f.uvs = uv.clone();
    }
    let texel_density = measure_texel_density(&working, &lod0_uv0, 1024);

    // 3. Build UV-preserving, error-guarded LOD chain (`LOD0` + `LOD1..N`)
    // Copies can use one mesh only if nothing in it depends on where the copy stands.
    if opts.bake_vcolor.is_none() && !opts.generate_uv1 {
        for i in 0..parts.len() {
            let Some(proto) = &parts[i].proto else { continue };
            parts[i].same_as = (0..i).find(|&j| {
                parts[j].proto.as_ref().is_some_and(|p| Arc::ptr_eq(p, proto)) && lod0_uv0[parts[j].faces.clone()] == lod0_uv0[parts[i].faces.clone()]
            });
        }
    }
    let lod_options = LodOptions {
        ratios: opts.lod_ratios.clone(),
        engine: opts.engine,
        max_vol_err_pct: opts.lod_max_vol_err_pct,
    };
    let lod_levels: Vec<(LodLevel, Vec<std::ops::Range<usize>>)> = if parts.is_empty() || opts.lod_ratios.is_empty() {
        let levels = generate_lod_chain(&opts.asset_name, &working, &lod_options)?;
        levels.into_iter().map(|level| (level, Vec::new())).collect()
    } else {
        let pieces: Vec<_> = parts.iter().map(|p| (p.faces.clone(), p.trs, p.same_as)).collect();
        generate_part_lod_chain(&opts.asset_name, &working, &pieces, &lod_options)?
    };

    // 4. Optional embedded PBR texture baking (Normal + Packed ORM + Albedo -> 1 single draw call!)
    let baked_maps = match opts.bake_maps_res {
        Some(res) => Some(bake_pbr_maps(&working, &lod0_uv0, &working, res)?),
        None => None,
    };

    // 5. Build physics colliders (with Hullyeah `hull_policy` + `max_hull_verts` cap!)
    let (colliders, collider_report) = match opts.collider {
        Some(kind) => {
            let (cols, rep) = generate_colliders_capped(
                &opts.asset_name,
                &working,
                kind,
                opts.engine,
                opts.max_hulls,
                opts.concavity_threshold,
                opts.max_hull_verts,
            )?;
            (cols, Some(rep))
        }
        None => (Vec::new(), None),
    };

    // 6. Pack binary glTF 2.0
    if !opts.texture_sets.is_empty() {
        if baked_maps.is_some() || palette_atlas.is_some() {
            return Err(GameError::InvalidGeometry(
                "texture sets cannot be combined with --bake-maps or palette UVs".into(),
            ));
        }
        let have: Vec<&str> = working.materials.iter().map(|m| m.name.as_str()).collect();
        if let Some(missing) = opts
            .texture_sets
            .iter()
            .find(|s| !have.contains(&s.material.as_str()))
        {
            return Err(GameError::InvalidGeometry(format!(
                "texture set names material '{}', but the model has: {}",
                missing.material,
                have.join(", ")
            )));
        }
    }

    let mut builder = GlbBuilder::new();
    builder.set_textures = vec![None; texture_sets.len()];
    builder.texture_sets = texture_sets.into_owned();
    builder.hard_pixels = opts.ps1_textures;
    let mut mat_index_map = Vec::with_capacity(working.materials.len());
    let mut variant_mappings: Vec<Vec<(usize, usize)>> = Vec::new();
    let mut variant_names_out: Vec<String> = Vec::new();

    let single_baked_material = if let Some(maps) = &baked_maps {
        Some(builder.add_baked_pbr_material(&opts.asset_name, maps, opts.unlit))
    } else if let Some(pal) = &palette_atlas {
        let base_idx = builder.add_palette_pbr_material(&opts.asset_name, pal, opts.unlit);
        if !opts.variants.is_empty() {
            variant_names_out.push("Default".into());
            let mut vmap = vec![(0_usize, base_idx)];
            for (vi, var) in opts.variants.iter().enumerate() {
                variant_names_out.push(var.name.clone());
                let mut var_mesh = working.clone();
                for m in &mut var_mesh.materials {
                    if let Some(ov) = var.override_for(&m.name) {
                        *m = ov.apply_to(m, &var.name);
                    }
                }
                let var_pal = build_palette_uv_atlas(&var_mesh);
                let var_mat_idx = builder.add_palette_pbr_material(
                    &format!("{}_{}", opts.asset_name, var.name),
                    &var_pal,
                    opts.unlit,
                );
                vmap.push((vi + 1, var_mat_idx));
            }
            builder.set_variants(variant_names_out.clone());
            variant_mappings.push(vmap);
        }
        Some(base_idx)
    } else {
        for m in &working.materials {
            mat_index_map.push(builder.add_material(m, opts.unlit));
        }
        if !opts.variants.is_empty() {
            variant_names_out.push("Default".into());
            for var in &opts.variants {
                variant_names_out.push(var.name.clone());
            }
            builder.set_variants(variant_names_out.clone());
            variant_mappings.resize(working.materials.len(), Vec::new());
            for (mi, base_mat) in working.materials.iter().enumerate() {
                let base_gltf_idx = mat_index_map[mi];
                variant_mappings[mi].push((0, base_gltf_idx));
                for (vi, var) in opts.variants.iter().enumerate() {
                    let gltf_idx = if let Some(ov) = var.override_for(&base_mat.name) {
                        let themed = ov.apply_to(base_mat, &var.name);
                        builder.add_material(&themed, opts.unlit)
                    } else {
                        base_gltf_idx
                    };
                    variant_mappings[mi].push((vi + 1, gltf_idx));
                }
            }
        }
        None
    };

    let mut child_node_indices: Vec<usize> = Vec::new();
    let mut node_names: Vec<String> = Vec::new();

    let (lod0_uv1, lightmap_report) = if opts.generate_uv1 {
        if let Some(atlas_rep) = uv0_atlas_rep {
            (Some(lod0_uv0.clone()), Some(atlas_rep))
        } else {
            let (uv1, rep) = generate_lightmap_uv1(&working, opts.uv1_res, opts.uv1_gutter_px);
            (Some(uv1), Some(rep))
        }
    } else {
        (None, None)
    };

    let lod0_vcol = vertex_colors(&working, opts.bake_vcolor.as_ref());

    let lod0_name = if opts.lod_ratios.is_empty() {
        opts.asset_name.clone()
    } else {
        opts.engine.format_lod_name(&opts.asset_name, 0)
    };

    let pack = VisualPackSettings {
        uv0_faces: &lod0_uv0,
        uv1_faces: lod0_uv1.as_deref(),
        vcol_faces: lod0_vcol.as_deref(),
        generate_tangents: opts.generate_tangents,
        optimize_vcache: opts.optimize_vcache,
        quantize: opts.quantize,
        khr_quantize: uses_khr_quantization(opts),
        weighted_normals: opts.weighted_normals,
        weighted_normal_power: opts.weighted_normal_power,
        mat_index_map: &mat_index_map,
        single_baked_material,
        variant_mappings: &variant_mappings,
    };
    let mut hidden_faces = 0;
    let mut part_summaries = Vec::with_capacity(parts.len());
    // The mesh of each level of each part.
    let mut part_meshes: Vec<Vec<usize>> = Vec::with_capacity(parts.len());
    let lod0_stats = if parts.is_empty() {
        let (idx, stats) = pack_seen_faces(&mut builder, &lod0_name, &working, 0..working.faces.len(), &Trs::IDENTITY, &pack, opts.drop_hidden, &mut hidden_faces);
        let node = push_visual_node(&mut builder, &lod0_name, idx, 0, stats.quant_trs);
        child_node_indices.push(node);
        node_names.push(lod0_name);
        stats
    } else {
        let mut all = PackedPrimStats::default();
        let mut packed: Vec<(PackedPrimStats, usize)> = Vec::with_capacity(parts.len());
        for p in &parts {
            let (idx, stats, hidden) = if let Some(first) = p.same_as {
                let (stats, hidden) = packed[first].clone();
                (part_meshes[first][0], stats, hidden)
            } else {
                let name = if opts.lod_ratios.is_empty() { p.name.clone() } else { opts.engine.format_lod_name(&p.name, 0) };
                let mut hidden = 0;
                let (idx, stats) = pack_seen_faces(&mut builder, &name, &working, p.faces.clone(), &p.trs, &pack, opts.drop_hidden, &mut hidden);
                (idx, stats, hidden)
            };
            hidden_faces += hidden;
            part_meshes.push(vec![idx]);
            part_summaries.push(PartSummary { name: p.name.clone(), pivot: p.trs.translation, triangles: stats.triangles });
            all.add(&stats);
            packed.push((stats, hidden));
        }
        all
    };

    // Pack LOD1..N reusing their preserved LOD0 UVs!
    let mut lod_summaries: Vec<LodSummary> = Vec::with_capacity(lod_levels.len());
    for (i, (lvl, ranges)) in lod_levels.iter().enumerate() {
        lod_summaries.push(lvl.summary.clone());
        if i == 0 {
            continue;
        }
        let lod_uv0: Vec<Vec<[f32; 2]>> = if lvl.summary.preserved_uvs {
            lvl.mesh.faces.iter().map(|f| f.uvs.clone()).collect()
        } else {
            let scale = opts
                .box_uv_meters
                .unwrap_or_else(|| opts.engine.preset().default_box_uv_meters);
            v_down(project_box_uv0(&lvl.mesh, scale))
        };
        let lod_vcol = vertex_colors(&lvl.mesh, opts.bake_vcolor.as_ref());
        let lod_pack = VisualPackSettings { uv0_faces: &lod_uv0, uv1_faces: None, vcol_faces: lod_vcol.as_deref(), ..pack };
        if !parts.is_empty() {
            for (k, (p, faces)) in parts.iter().zip(ranges).enumerate() {
                let idx = if let Some(first) = p.same_as {
                    part_meshes[first][i]
                } else {
                    let name = opts.engine.format_lod_name(&p.name, i);
                    pack_seen_faces(&mut builder, &name, &lvl.mesh, faces.clone(), &p.trs, &lod_pack, false, &mut 0).0
                };
                part_meshes[k].push(idx);
            }
            continue;
        }
        let (lod_mesh_idx, lod_stats) = pack_visual_mesh(&mut builder, &lvl.summary.name, &lvl.mesh, &lod_pack);
        let n_idx = push_visual_node(&mut builder, &lvl.summary.name, lod_mesh_idx, i, lod_stats.quant_trs);
        child_node_indices.push(n_idx);
        node_names.push(lvl.summary.name.clone());
    }

    // One node per part. With LODs it only holds the levels, so the game moves them together.
    for (p, meshes) in parts.iter().zip(&part_meshes) {
        let node = if let [only] = meshes[..] {
            push_visual_node(&mut builder, &p.name, only, 0, None)
        } else {
            let mut children = Vec::with_capacity(meshes.len());
            for (level, &mesh_idx) in meshes.iter().enumerate() {
                let name = opts.engine.format_lod_name(&p.name, level);
                children.push(push_visual_node(&mut builder, &name, mesh_idx, level, None));
                node_names.push(name);
            }
            builder.nodes.push(json!({ "name": p.name, "children": children, "extras": { "sculta_role": "part" } }));
            builder.nodes.len() - 1
        };
        place_node(&mut builder.nodes[node], &p.trs);
        child_node_indices.push(node);
        node_names.push(p.name.clone());
    }

    // Pack collider nodes (Godot suffix on BOTH node name and mesh name!)
    for col in colliders.iter().filter(|_| opts.embed_colliders) {
        let col_mesh_idx = pack_collider_mesh(&mut builder, &col.name, &col.mesh);
        let n_idx = builder.nodes.len();
        builder.nodes.push(json!({
            "name": col.name,
            "mesh": col_mesh_idx,
            "extras": {
                "sculta_role": "collider",
                "collider_kind": col.kind,
                "engine": opts.engine.as_str()
            }
        }));
        child_node_indices.push(n_idx);
        node_names.push(col.name.clone());
    }

    // Pack SOCKET_ attachment nodes
    let mut socket_names = Vec::with_capacity(opts.sockets.len());
    for sock in &opts.sockets {
        let sname = opts.engine.format_socket_name(&sock.name);
        socket_names.push(sname.clone());
        if !opts.embed_sockets {
            continue;
        }
        let p = Vec3::new(sock.position[0], sock.position[1], sock.position[2]) * model_scale + pivot_delta;
        let t = sculta_to_gltf_pos(p);
        let n_idx = builder.nodes.len();
        builder.nodes.push(json!({
            "name": sname,
            "translation": t,
            "extras": { "sculta_role": "socket" }
        }));
        child_node_indices.push(n_idx);
        node_names.push(sname);
    }

    // The script's marker(...) points keep their names, as in `sculta eval --scene`.
    let mut marker_names = Vec::with_capacity(markers.len());
    for (name, marker) in markers {
        let mut trs = Trs::from_translation_rot_deg_scale(marker.at * model_scale + pivot_delta, marker.rot_deg, Vec3::new(1.0, 1.0, 1.0));
        if marker.rot_deg == Vec3::ZERO {
            trs.rotation = Trs::IDENTITY.rotation;
        }
        let mut node = json!({ "name": name, "extras": { "sculta_role": "marker" } });
        place_node(&mut node, &trs);
        child_node_indices.push(builder.nodes.len());
        builder.nodes.push(node);
        node_names.push(name.clone());
        marker_names.push(name);
    }

    let root_nodes = if child_node_indices.len() == 1 {
        child_node_indices
    } else {
        let root_idx = builder.nodes.len();
        let root_name = format!("{}_root", opts.asset_name);
        builder.nodes.push(json!({
            "name": root_name,
            "children": child_node_indices,
            "extras": {
                "sculta_engine": opts.engine.as_str(),
                "sculta_asset": opts.asset_name
            }
        }));
        node_names.insert(0, root_name);
        vec![root_idx]
    };

    let material_count = builder.materials.len();
    let glb = builder.finish(root_nodes);

    let report = CompileReport {
        engine: opts.engine,
        asset_name: opts.asset_name.clone(),
        pivot: opts.pivot,
        pivot_offset: [pivot_delta.x, pivot_delta.y, pivot_delta.z],
        model_scale,
        lod0_extent: bbox_diagonal(&working),
        glb_bytes: glb.len(),
        quantized: uses_khr_quantization(opts),
        weighted_normals: opts.weighted_normals,
        draw_calls_lod0: lod0_stats.draw_calls,
        material_count,
        lod0_vertices: lod0_stats.vertices,
        lod0_triangles: lod0_stats.triangles,
        acmr_before: lod0_stats.acmr_before,
        acmr_after: lod0_stats.acmr_after,
        atvr_after: lod0_stats.atvr_after,
        texel_density,
        lightmap_uv1: lightmap_report,
        baked_maps: baked_maps.as_ref().map(BakedPbrMaps::summary),
        palette_atlas: palette_atlas.as_ref().map(PaletteAtlas::summary),
        trim_sheet: trim_sheet_report,
        variant_names: variant_names_out,
        has_tangents: opts.generate_tangents,
        has_vertex_colors: lod0_vcol.is_some(),
        unlit: opts.unlit,
        lods: lod_summaries,
        collider_report,
        socket_names,
        marker_names,
        node_names,
        parts: part_summaries,
        hidden_faces,
        shared_equal_pieces: equal.as_ref().map(|eq| eq.copies.len()),
    };

    Ok(CompiledGameAsset {
        glb,
        report,
        colliders,
        baked_maps,
    })
}

fn bbox_diagonal(mesh: &PolyMesh) -> f64 {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for v in &mesh.verts {
        for (i, c) in [v.x, v.y, v.z].into_iter().enumerate() {
            lo[i] = lo[i].min(c);
            hi[i] = hi[i].max(c);
        }
    }
    (0..3)
        .map(|i| (hi[i] - lo[i]).max(0.0).powi(2))
        .sum::<f64>()
        .sqrt()
}

/// Every part of a scene and every `inst(...)` copy, at its place in the world.
pub(crate) fn placed_meshes(scene: &Scene) -> Vec<Cow<'_, PolyMesh>> {
    scene.placed_nodes().map(|node| node.world_mesh()).collect()
}

/// An error that names every loose low-poly piece of the scene.
pub(crate) fn refuse_loose_pieces(scene: &Scene) -> Result<()> {
    let loose = scene.loose_pieces();
    if loose.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = loose.iter().map(|l| format!("part '{}': {l}", l.part)).collect();
    Err(GameError::LoosePieces(lines.join("\n")))
}

/// Compile all named parts and `inst(...)` copies of a Sculta `Scene` into one engine-ready `.glb`
/// via non-boolean multi-material batching (or 1-draw-call baked PBR when `bake_maps_res` is set).
/// Its `marker(...)` points become empty nodes.
pub fn compile_game_scene(scene: &Scene, opts: &CompileOptions) -> Result<CompiledGameAsset> {
    let meshes = placed_meshes(scene);
    if meshes.is_empty() {
        return Err(GameError::InvalidGeometry(
            "scene has no parts to compile".into(),
        ));
    }
    if opts.refuse_loose {
        refuse_loose_pieces(scene)?;
    }
    let mut opts = Cow::Borrowed(opts);
    if opts.to_metres && opts.scale == 1.0 && opts.target_height.is_none() {
        opts.to_mut().scale = scene.unit.meters_per_unit();
    }
    let refs: Vec<&PolyMesh> = meshes.iter().map(AsRef::as_ref).collect();
    let merged = merge_parts_non_boolean(&refs);
    let mut parts = Vec::new();
    if opts.separate_parts && meshes.len() > 1 {
        let named = scene.part_names().len();
        let mut first = 0;
        for (i, (node, mesh)) in scene.placed_nodes().zip(&refs).enumerate() {
            let faces = first..first + mesh.faces.len();
            first = faces.end;
            if faces.is_empty() {
                continue;
            }
            let (mut trs, mut proto) = (node.trs, None);
            if i < named {
                trs = Trs::from_translation(mesh.pivot.unwrap_or(scene.export_settings.pivot).resolve(mesh));
            } else if trs.scale.iter().all(|s| *s > 0.0) {
                proto = Some(Arc::clone(node.mesh));
            } else {
                // A mirrored copy is wound the other way, so it needs a mesh of its own.
                (trs.rotation, trs.scale) = (Trs::IDENTITY.rotation, Trs::IDENTITY.scale);
            }
            parts.push(PartRange { name: node.name.to_string(), faces, trs, proto, same_as: None });
        }
        if first != merged.faces.len() {
            return Err(GameError::InvalidGeometry("the parts do not add up to the merged model".into()));
        }
    }
    let markers = scene.markers().iter().map(|(name, m)| (name.clone(), m.clone())).collect();
    compile_parts(&merged, &opts, SceneExtras { parts, markers })
}
