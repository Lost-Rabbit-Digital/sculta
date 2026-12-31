//! Transactional multi-part modeling scene with O(1) copy-on-write snapshots,
//! automatic topological invariant checks, and a compact (~100-token) LLM observation channel.

use crate::import::GlbImportWarnings;
use crate::boolean::{
    boolean_op_certified, tool_nudge_warning, with_tool_nudge_report, BoolOp, OverlapCheck, ToolNudge,
    BOOLEAN_APPROXIMATE_CODE,
};
use crate::export_opts::{
    export_mesh_with_options, export_mesh_with_options_named, write_glb_bytes_opts_named, ExportSettings, GlbOptions,
};
use crate::features::{extract_features, MeshFeatures};
use crate::instancing::{GlbSceneOptions, SceneExportNode, Trs};
use crate::invariants::{bounded_len, DisplayVolume, MeshInvariants};
use crate::math::{Aabb, Vec3};
use crate::mesh::{Pivot, PolyMesh};
use crate::ops;
use crate::primitives;
use crate::selector::{EdgeSelector, FaceSelector};
use crate::units::Unit;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use thiserror::Error;

/// What to do about overlapping shells. Only `mirror`, `array` and `radial` take `union=`.
const OVERLAP_HINT: &str = "Split the shells into separate parts or use union=true with mirror, array or radial.";

#[derive(Debug, Error)]
pub enum SceneError {
    #[error("unknown part '{0}' (existing parts: {1})")]
    UnknownPart(String, String),
    #[error("unknown checkpoint '{0}'{1}")]
    UnknownCheckpoint(String, String),
    #[error("no checkpoints saved (save one with tx checkpoint, or use undo)")]
    NoCheckpoints,
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("scene has no parts to export")]
    EmptyScene,
    #[error("operation failed: {0}")]
    OpFailed(String),
    #[error("invariant violation on '{part}': {reason} (auto-rolled back)")]
    InvariantViolation { part: String, reason: String },
}

#[derive(Debug)]
struct CachedPart {
    mesh: Arc<PolyMesh>,
    inv: MeshInvariants,
    certs: (bool, bool),
    overlap: OnceLock<OverlapCheck>,
    self_ix: OnceLock<OverlapCheck>,
    sealed_cavities: OnceLock<usize>,
    features: OnceLock<MeshFeatures>,
    bad_edges: OnceLock<Option<String>>,
}

impl CachedPart {
    fn new(
        mesh: Arc<PolyMesh>,
        inv: MeshInvariants,
        certs: (bool, bool),
        overlap: Option<OverlapCheck>,
        self_ix: Option<OverlapCheck>,
    ) -> Self {
        let overlap_cell = OnceLock::new();
        if let Some(ov) = overlap {
            let _ = overlap_cell.set(ov);
        }
        let self_ix_cell = OnceLock::new();
        if let Some(si) = self_ix {
            let _ = self_ix_cell.set(si);
        }
        Self {
            mesh,
            inv,
            certs,
            overlap: overlap_cell,
            self_ix: self_ix_cell,
            sealed_cavities: OnceLock::new(),
            features: OnceLock::new(),
            bad_edges: OnceLock::new(),
        }
    }

    fn features(&self) -> &MeshFeatures {
        self.features.get_or_init(|| extract_features(&self.mesh))
    }

    fn overlap_check(&self) -> OverlapCheck {
        *self.overlap.get_or_init(|| {
            if self.inv.components > 1 && !crate::stylized::is_kit(&self.mesh) {
                crate::boolean::check_overlapping_components(&self.mesh)
            } else {
                OverlapCheck::Clear
            }
        })
    }

    fn sealed_cavities(&self) -> usize {
        *self.sealed_cavities.get_or_init(|| crate::boolean::count_sealed_cavities(&self.mesh))
    }

    fn self_ix_check(&self) -> OverlapCheck {
        *self.self_ix.get_or_init(|| {
            if crate::stylized::is_kit(&self.mesh) {
                return OverlapCheck::Clear;
            }
            crate::boolean::check_self_intersections(
                &self.mesh,
                crate::boolean::SELF_INTERSECTION_BUDGET,
            )
        })
    }
}

/// Lightweight scene-graph instance sharing an immutable `Arc<PolyMesh>` prototype with a TRS transform.
#[derive(Debug, Clone)]
pub struct SceneInstance {
    pub name: String,
    pub mesh: Arc<PolyMesh>,
    pub trs: Trs,
    pub group: Option<String>,
}

/// A named empty node (attach point, spawn point, socket) exported into scene `.glb` files.
/// Engines import it as a plain transform node (Godot `Node3D`, Unreal socket helper).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneMarker {
    /// World position in model units (Z-up).
    pub at: Vec3,
    /// `rot` Euler angles in degrees (same convention as the `rot` op).
    pub rot_deg: Vec3,
    /// Bone the marker follows in a rigged export. `at` and `rot_deg` stay in model space, in the
    /// rest pose. Exports without a skeleton write the marker at the same place, on its own.
    pub bone: Option<String>,
}

/// World bounds allow the contact sweep to skip most pairs without copying instance geometry.
struct ContactMesh<'a> {
    name: &'a str,
    source: &'a PolyMesh,
    transform: Option<Trs>,
    bounds: Aabb,
    transformed: std::cell::OnceCell<PolyMesh>,
}

impl ContactMesh<'_> {
    fn mesh(&self) -> &PolyMesh {
        match self.transform {
            Some(trs) => self
                .transformed
                .get_or_init(|| trs.transform_mesh(self.source)),
            None => self.source,
        }
    }
}

#[derive(Debug, Clone)]
struct SceneSnapshot {
    boolean_approximate: bool,
    parts: BTreeMap<String, Arc<CachedPart>>,
    part_groups: BTreeMap<String, String>,
    group_pivots: BTreeMap<String, Pivot>,
    group_frames: Arc<crate::import::GroupFrames>,
    markers: BTreeMap<String, SceneMarker>,
    instances: BTreeMap<String, Vec<SceneInstance>>,
    scalars: BTreeMap<String, f64>,
    consumed_operands: Arc<BTreeSet<String>>,
    part_order: Vec<String>,
    op_counter: u32,
    unit: Unit,
    export_settings: ExportSettings,
    /// Monotonic checkpoint save order (0 for undo/tx snapshots; >0 for saved checkpoints).
    saved_seq: u64,
}

#[derive(Debug, Clone, Default)]
struct SceneHistory {
    snapshots: BTreeMap<String, SceneSnapshot>,
    undo_stack: Vec<SceneSnapshot>,
}

/// Full transactional savepoint for `eval_script`, isolated from `undo_stack` and `snapshots`
/// so in-script `undo()`, `rollback()`, and `checkpoint()` cannot corrupt error recovery.
#[derive(Debug, Clone)]
pub struct SceneTransaction {
    pre_snapshot: SceneSnapshot,
    pre_revision: u64,
    pre_warnings: Vec<String>,
    pre_notes: Vec<String>,
    history: Box<SceneHistory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Observation {
    pub ok: bool,
    /// True if this session has accepted a known perturbed Boolean. False is not an exactness proof.
    #[serde(default)]
    pub boolean_approximate: bool,
    pub elapsed_ms: f64,
    pub parts: BTreeMap<String, MeshInvariants>,
    pub diff: String,
    pub warnings: Vec<String>,
    pub text: String,
}

/// Wrapper so the list sits behind a thin pointer.
#[derive(Debug, Clone)]
struct FsImportRoots(Vec<std::path::PathBuf>);

#[derive(Debug, Clone)]
pub struct Scene {
    parts: BTreeMap<String, Arc<CachedPart>>,
    part_groups: BTreeMap<String, String>,
    group_pivots: BTreeMap<String, Pivot>,
    group_frames: Arc<crate::import::GroupFrames>,
    markers: BTreeMap<String, SceneMarker>,
    instances: BTreeMap<String, Vec<SceneInstance>>,
    scalars: BTreeMap<String, f64>,
    /// Shared, so snapshots are cheap and `Scene` stays compact in enums.
    consumed_operands: Arc<BTreeSet<String>>,
    /// Live part names in assignment order, newest last.
    part_order: Vec<String>,
    history: Box<SceneHistory>,
    op_counter: u32,
    revision: u64,
    last_rendered_rev: u64,
    last_exported_rev: u64,
    /// Length unit of model coordinates (default metre); declared/converted by unit-aware exporters.
    pub unit: Unit,
    /// glTF export defaults (pivot, auto-smooth), set by `pivot(...)` / `smooth(...)` statements or CLI flags.
    pub export_settings: ExportSettings,
    /// The low-poly style set by `style(...)`; parts are linted against it.
    pub style: Option<Arc<crate::stylized::Style>>,
    /// Folder of the script being run, where its style files are looked for as well.
    /// Boxed so `Scene` stays small inside enums.
    pub script_dir: Option<Box<std::path::PathBuf>>,
    pub strict_manifold: bool,
    /// Shorten long lists of healthy items in `observe().text` for readers with a small context
    /// window (the MCP servers set it, #919). Structured fields stay complete.
    pub bounded_text: bool,
    // Conservative scene-wide provenance, restored with undo and checkpoints.
    boolean_approximate: bool,
    pub allow_fs_import: bool,
    pub fs_import_root: Option<std::path::PathBuf>,
    /// Additional allowed root directories for filesystem imports (e.g. repeatable MCP `--root`).
    /// One pointer wide to keep `Scene` compact in enums (`LoadedGeometry` / `LoadedCadInput`).
    fs_import_roots: Option<Box<FsImportRoots>>,
    pub max_faces_per_part: usize,
    pub max_statements: usize,
    /// Total macro calls one script may make; 0 means no limit.
    pub max_macro_calls: usize,
    /// Longest plain number or point list a script may build (`range()`, comprehensions, `+`,
    /// `inst(at=[...])`). Lists of meshes and boolean placements stay capped at 512.
    /// Lower it to 512 for untrusted scripts.
    pub max_list_items: usize,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub query_notes: Vec<String>,
    pub eval_warnings: Vec<String>,
    /// Bones, part bindings, poses and clips from `bone(...)`, `bind(...)`, `pose(...)` and `key(...)`.
    /// Boxed so `Scene` stays small inside enums that also carry a bare mesh.
    pub rig: Box<crate::rig::Rig>,
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

fn observed_volume_delta(previous: f64, current: f64) -> f64 {
    let delta = current - previous;
    let tolerance = previous.abs().max(current.abs()) * 1e-9;
    if delta.abs() > tolerance {
        delta
    } else {
        0.0
    }
}

/// `anchor` as it sits after `trs` places its prototype: origin moved, normal and up rotated, size
/// scaled. The normal follows the inverse transpose, so it stays outward on a mirrored copy.
/// Mirroring keeps `up` and the normal, so the derived `right` is not mirrored (a limit of the frame).
fn anchor_after_trs(anchor: &crate::mesh::DecalAnchor, trs: &Trs) -> crate::mesh::DecalAnchor {
    let s = trs.scale;
    let rot = |v: Vec3| v.mul_mat3(&trs.rotation_mat3());
    let scaled = |v: Vec3| Vec3::new(v.x * s[0], v.y * s[1], v.z * s[2]);
    let inv_scaled = |v: Vec3| Vec3::new(v.x / s[0], v.y / s[1], v.z / s[2]);
    let normal = rot(inv_scaled(anchor.normal)).normalized();
    let up_raw = rot(scaled(anchor.up));
    let up = (up_raw - normal * normal.dot(up_raw)).normalized();
    let w = rot(scaled(anchor.right())).len();
    let h = up_raw.len();
    let d = scaled(anchor.normal).len();
    crate::mesh::DecalAnchor {
        name: anchor.name.clone(),
        origin: trs.apply_point(anchor.origin),
        normal,
        up,
        size: [anchor.size[0] * w, anchor.size[1] * h, anchor.size[2] * d],
        mode: anchor.mode.clone(),
    }
}

impl Scene {
    pub fn new() -> Self {
        Self {
            parts: BTreeMap::new(),
            part_groups: BTreeMap::new(),
            group_pivots: BTreeMap::new(),
            group_frames: Arc::default(),
            markers: BTreeMap::new(),
            instances: BTreeMap::new(),
            scalars: BTreeMap::new(),
            consumed_operands: Arc::default(),
            part_order: Vec::new(),
            history: Box::new(SceneHistory::default()),
            op_counter: 0,
            revision: 0,
            last_rendered_rev: u64::MAX,
            last_exported_rev: u64::MAX,
            unit: Unit::default(),
            style: None,
            script_dir: None,
            export_settings: ExportSettings::default(),
            strict_manifold: false,
            bounded_text: false,
            boolean_approximate: false,
            allow_fs_import: true,
            fs_import_root: None,
            fs_import_roots: None,
            max_faces_per_part: 200_000,
            max_statements: 4_096,
            max_macro_calls: 2_048,
            max_list_items: 10_000,
            assets: BTreeMap::new(),
            query_notes: Vec::new(),
            eval_warnings: Vec::new(),
            rig: Box::default(),
        }
    }

    /// Monotonic revision counter bumped whenever scene geometry, units, or rollback/undo state mutates.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Change the model unit as a standalone, undoable edit.
    pub fn set_unit(&mut self, unit: Unit) {
        if self.unit != unit {
            self.push_undo();
            self.unit = unit;
            self.revision += 1;
        }
    }

    /// Record that the current scene revision has been visually rendered (e.g. PNG preview).
    pub fn mark_rendered(&mut self) {
        self.last_rendered_rev = self.revision;
    }

    /// Record that the current scene revision has been exported (e.g. GLB/STEP/3MF/STL/OBJ/SVG/BLEND).
    pub fn mark_exported(&mut self) {
        self.last_exported_rev = self.revision;
    }

    /// Revision number of the most recent recorded render, if any.
    pub fn last_rendered_revision(&self) -> Option<u64> {
        (self.last_rendered_rev != u64::MAX).then_some(self.last_rendered_rev)
    }

    /// Revision number of the most recent recorded export, if any.
    pub fn last_exported_revision(&self) -> Option<u64> {
        (self.last_exported_rev != u64::MAX).then_some(self.last_exported_rev)
    }

    /// True if a render was previously recorded and the scene has mutated since then.
    pub fn is_stale_since_render(&self) -> bool {
        self.last_rendered_revision()
            .is_some_and(|r| r < self.revision)
    }

    /// True if an export was previously recorded and the scene has mutated since then.
    pub fn is_stale_since_export(&self) -> bool {
        self.last_exported_revision()
            .is_some_and(|r| r < self.revision)
    }

    /// Configure multiple allowed root directories for filesystem imports (`load()`/`import()`).
    pub fn set_fs_import_roots(&mut self, roots: Vec<std::path::PathBuf>) {
        self.fs_import_roots = if roots.is_empty() {
            None
        } else {
            Some(Box::new(FsImportRoots(roots)))
        };
    }

    /// Additional allowed root directories for filesystem imports.
    pub fn fs_import_roots(&self) -> &[std::path::PathBuf] {
        self.fs_import_roots.as_ref().map_or(&[], |roots| roots.0.as_slice())
    }

    /// Compact verification/export freshness summary for agents and supervising Watchers.
    /// When `only_if_stale` is true, returns `None` unless the scene mutated after a prior render or export.
    pub fn sync_status(&self, only_if_stale: bool) -> Option<String> {
        let stale_r = self.is_stale_since_render();
        let stale_e = self.is_stale_since_export();
        if only_if_stale && !stale_r && !stale_e {
            return None;
        }
        let fmt_slot = |label: &str, rev: Option<u64>| match rev {
            None => format!("{label}=none"),
            Some(r) if r == self.revision => format!("{label}=r{r}(ok)"),
            Some(r) => format!("{label}=r{r}(stale)"),
        };
        Some(format!(
            "sync: rev=r{} {} {}",
            self.revision,
            fmt_slot("render", self.last_rendered_revision()),
            fmt_slot("export", self.last_exported_revision()),
        ))
    }

    /// Whether lint text should use its bounded form: asked for by `bounded_text`, and the scene
    /// has more parts and instances than are listed in full. Smaller scenes print as before.
    pub fn bounds_lint_text(&self) -> bool {
        let n = self.parts.len() + self.total_instance_count();
        self.bounded_text && bounded_len(n) < n
    }

    /// Persist a scalar variable on the scene (participates in transactional checkpoints, rollbacks, and undo).
    pub fn set_scalar(&mut self, name: impl Into<String>, val: f64) {
        self.scalars.insert(name.into(), val);
    }

    /// Forget a persisted scalar variable.
    pub fn remove_scalar(&mut self, name: &str) {
        self.scalars.remove(name);
    }

    /// Look up a persisted scalar variable on the scene.
    pub fn get_scalar(&self, name: &str) -> Option<f64> {
        self.scalars.get(name).copied()
    }

    /// Borrow all persisted scalar variables on the scene.
    pub fn scalars(&self) -> &BTreeMap<String, f64> {
        &self.scalars
    }

    /// Remove all persisted scalar variables from the scene.
    pub fn clear_scalars(&mut self) {
        self.scalars.clear();
    }

    /// Attach an in-memory binary asset (e.g. `.glb`, `.obj`, `.stl`) for zero-disk `load("name")` in servers/WASM.
    pub fn insert_asset(&mut self, name: impl Into<String>, bytes: Vec<u8>) {
        let key = name.into();
        if !self.assets.contains_key(&key) && self.assets.len() >= 32 {
            if let Some(first) = self.assets.keys().next().cloned() {
                self.assets.remove(&first);
            }
        }
        self.assets.insert(key, bytes);
    }

    /// Load a mesh from attached in-memory assets or (if `allow_fs_import`) from disk,
    /// with an optional explicit `yup` override for `.glb` imports.
    pub fn load_asset_mesh_with_opts(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
    ) -> Result<PolyMesh, String> {
        self.load_asset_mesh_with_warnings(path_or_key, yup, &mut GlbImportWarnings::default())
    }

    /// Load a mesh and report discarded GLB texture features.
    pub fn load_asset_mesh_with_warnings(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
        warnings: &mut GlbImportWarnings,
    ) -> Result<PolyMesh, String> {
        let ext = Path::new(path_or_key).extension().and_then(|s| s.to_str());
        let is_glb = ext.map_or(self.assets.contains_key(path_or_key), |e| {
            e.eq_ignore_ascii_case("glb")
        });
        let mut mesh = if is_glb {
            crate::import::read_glb_with_warnings(&self.glb_source(path_or_key)?, yup, warnings)?
        } else if let Some(bytes) = self.assets.get(path_or_key) {
            crate::import::import_mesh_bytes_with_opts(bytes, ext.unwrap_or("glb"), yup)?
        } else {
            crate::import::import_mesh_with_opts(&self.resolve_import_path(path_or_key)?, yup)?
        };
        // glTF positions are always metres (and `.glb` export scales to
        // metres), so convert them back to the scene unit. `.obj`/`.stl`
        // carry no unit and are read as model units, matching their export.
        let k = self.unit.meters_per_unit();
        if is_glb && k != 1.0 {
            let s = 1.0 / k;
            mesh.scale(Vec3::new(s, s, s));
        }
        Ok(mesh)
    }

    pub(crate) fn resolve_import_path(&self, path_or_key: &str) -> Result<std::path::PathBuf, String> {
        let target = Path::new(path_or_key);
        if !self.allow_fs_import {
            if let Some(hint) = target.extension().and_then(|s| s.to_str()).and_then(crate::import::step_import_hint) {
                return Err(format!(
                    "filesystem import disabled in sandboxed mode. {hint}, then attach the GLB as an asset or load it with native sculta"
                ));
            }
            return Err(format!(
                "filesystem import disabled in sandboxed mode; upload '{path_or_key}' in request assets"
            ));
        }
        let extra_roots = self.fs_import_roots();
        if self.fs_import_root.is_none() && extra_roots.is_empty() {
            return Ok(target.to_owned());
        }
        let canon_file = std::fs::canonicalize(target)
            .map_err(|e| format!("cannot resolve import path '{path_or_key}': {e}"))?;
        if let Some(root) = &self.fs_import_root {
            let canon_root = std::fs::canonicalize(root)
                .map_err(|e| format!("invalid filesystem import root '{}': {e}", root.display()))?;
            if canon_file.starts_with(&canon_root) {
                return Ok(canon_file);
            }
            if extra_roots.is_empty() {
                return Err(format!(
                    "filesystem import path '{path_or_key}' escapes allowed directory '{}'",
                    root.display()
                ));
            }
        }
        for root in extra_roots {
            if let Ok(canon_root) = std::fs::canonicalize(root) {
                if canon_file.starts_with(&canon_root) {
                    return Ok(canon_file);
                }
            }
        }
        let list: Vec<String> = self
            .fs_import_root
            .iter()
            .chain(extra_roots.iter())
            .map(|r| r.display().to_string())
            .collect();
        Err(format!(
            "filesystem import path '{path_or_key}' is outside the allowed --root folder(s): {}",
            list.join(", ")
        ))
    }

    /// Read a GLB as named, static CAD parts. Positions use the current scene's unit.
    pub fn load_glb_parts(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
    ) -> Result<Vec<(String, PolyMesh)>, String> {
        self.load_glb_parts_with_warnings(path_or_key, yup, &mut GlbImportWarnings::default())
    }

    /// Read static parts and report discarded GLB texture features.
    pub fn load_glb_parts_with_warnings(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
        warnings: &mut GlbImportWarnings,
    ) -> Result<Vec<(String, PolyMesh)>, String> {
        Ok(self
            .read_scene_parts(path_or_key, yup, None, warnings, None)?
            .into_iter()
            .map(|(name, _, mesh)| (name, mesh))
            .collect())
    }

    /// Like [`Scene::load_glb_parts`], plus each part's group path from its ancestor nodes
    /// (see [`crate::import::read_glb_parts_with_groups`]).
    pub fn load_glb_parts_with_groups(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
    ) -> Result<Vec<(String, String, PolyMesh)>, String> {
        self.read_scene_parts(path_or_key, yup, None, &mut GlbImportWarnings::default(), None)
    }

    pub(crate) fn glb_source(&self, path: &str) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        if let Some(bytes) = self.assets.get(path) {
            return Ok(std::borrow::Cow::Borrowed(bytes));
        }
        crate::import::read_glb_file(&self.resolve_import_path(path)?).map(std::borrow::Cow::Owned)
    }

    /// The bytes of an attached asset, or of a file under the same access rules as `load(...)`,
    /// refusing more than `max` bytes.
    pub fn read_asset_bytes(&self, path: &str, max: usize) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let too_big = || format!("'{path}' is larger than the {max} byte limit");
        if let Some(bytes) = self.assets.get(path) {
            return if bytes.len() > max { Err(too_big()) } else { Ok(std::borrow::Cow::Borrowed(bytes)) };
        }
        let file = self.resolve_import_path(path)?;
        let cannot = |e: std::io::Error| format!("cannot read '{path}': {e}");
        if !std::fs::metadata(&file).map_err(cannot)?.is_file() {
            return Err(format!("cannot read '{path}': not a file"));
        }
        let mut bytes = Vec::new();
        let mut reader = std::io::Read::take(std::fs::File::open(&file).map_err(cannot)?, max as u64 + 1);
        std::io::Read::read_to_end(&mut reader, &mut bytes).map_err(cannot)?;
        if bytes.len() > max {
            return Err(too_big());
        }
        Ok(std::borrow::Cow::Owned(bytes))
    }

    /// The animation clips of a skinned humanoid `.glb`: an attached asset, or a file under the
    /// same access rules as `load(...)`.
    pub fn load_motions(&self, path_or_key: &str) -> Result<Vec<crate::motion::Motion>, String> {
        crate::motion::Motion::from_glb(&self.glb_source(path_or_key)?)
    }

    fn read_scene_parts(
        &self,
        path_or_key: &str,
        yup: Option<bool>,
        frames: Option<&mut crate::import::GroupFrames>,
        warnings: &mut GlbImportWarnings,
        skins: Option<&mut crate::rig_import::SkinReader>,
    ) -> Result<Vec<(String, String, PolyMesh)>, String> {
        let bytes = self.glb_source(path_or_key)?;
        let mut parts = crate::import::read_glb_geometry(&bytes, yup, true, frames, warnings, skins)?;
        let scale = 1.0 / self.unit.meters_per_unit();
        if scale != 1.0 {
            for (_, _, mesh) in &mut parts {
                mesh.scale(Vec3::new(scale, scale, scale));
            }
        }
        Ok(parts)
    }

    /// Place a GLB scene atomically. Optionally retain named rigid parent frames
    /// for scene export, while keeping all editable geometry in world space.
    pub fn import_glb_scene(
        &mut self,
        path: &str,
        yup: Option<bool>,
        keep_frames: bool,
    ) -> Result<Vec<String>, SceneError> {
        self.import_glb_scene_with_warnings(path, yup, keep_frames, &mut GlbImportWarnings::default())
    }

    /// Place a GLB scene and report discarded texture features.
    pub fn import_glb_scene_with_warnings(
        &mut self,
        path: &str,
        yup: Option<bool>,
        keep_frames: bool,
        warnings: &mut GlbImportWarnings,
    ) -> Result<Vec<String>, SceneError> {
        let mut frames = crate::import::GroupFrames::new();
        let parts = self.read_scene_parts(path, yup, keep_frames.then_some(&mut frames), warnings, None)
            .map_err(SceneError::OpFailed)?;
        self.place_scene_parts(parts, frames, keep_frames)
    }

    /// Load the skeleton, weights and clips of a skinned `.glb` as this scene's rig. With `parts`
    /// its meshes become parts too; without, the weights go to the parts already here that have
    /// the names of the meshes. Returns the parts the rig moves and lines about what was left out.
    pub fn import_rig(
        &mut self,
        path: &str,
        parts: bool,
        warnings: &mut GlbImportWarnings,
    ) -> Result<(Vec<String>, Vec<String>), SceneError> {
        if !self.rig.is_empty() {
            return Err(SceneError::OpFailed("load_rig must come before the first bone(...); this scene has a skeleton already".into()));
        }
        let k = self.unit.meters_per_unit();
        let (mut rig, mut reader, mut notes) = {
            let bytes = self.glb_source(path).map_err(SceneError::OpFailed)?;
            crate::rig_import::read_rig(&bytes, k).map_err(SceneError::OpFailed)?
        };
        // A file may hold a skeleton and its clips only.
        let meshes = if reader.meshes {
            self.read_scene_parts(path, Some(true), None, warnings, Some(&mut reader)).map_err(SceneError::OpFailed)?
        } else {
            Vec::new()
        };
        let mut moved = Vec::new();
        let mut missing = Vec::new();
        for ((name, _, mesh), (node, weights)) in meshes.iter().zip(reader.parts) {
            let rigid = reader.rigid.get(&node).copied();
            if weights.is_none() && rigid.is_none() {
                continue;
            }
            if !parts && self.get_part(name).is_err() {
                missing.push(name.clone());
                continue;
            }
            let bones = rig.bones.iter().map(|b| b.name.clone()).collect::<Vec<_>>();
            let bind = if let Some(weights) = weights {
                let used: BTreeSet<usize> = weights.iter().flatten().map(|w| w.0).collect();
                let bind = used.iter().map(|&i| bones[i].clone()).collect::<Vec<_>>();
                let skin = crate::rig_import::LoadedSkin { bones, mesh: Arc::new(mesh.clone()), weights };
                rig.loaded_skins.insert(name.clone(), Arc::new(skin));
                bind
            } else {
                rigid.map(|i| vec![bones[i].clone()]).unwrap_or_default()
            };
            if bind.is_empty() {
                rig.loaded_skins.remove(name);
                notes.push(format!("part '{name}' has no weights and stays unbound"));
                continue;
            }
            rig.bind.insert(name.clone(), crate::rig::Bind::Many(bind));
            moved.push(name.clone());
        }
        if !missing.is_empty() {
            notes.push(format!("no part here is called {}; their weights were left out", missing.join(", ")));
        }
        if reader.rebound {
            notes.push("the skin was bound in another pose than the file rests in; parts are taken in the resting pose, so clips may bend them slightly differently".into());
        }
        if reader.extra_influences {
            notes.push("some vertices followed more than four bones; the four strongest were kept".into());
        }
        rig.validate().map_err(SceneError::OpFailed)?;
        if parts {
            self.place_scene_parts(meshes, crate::import::GroupFrames::new(), false).map_err(|err| match err {
                SceneError::InvariantViolation { part, reason } => SceneError::InvariantViolation {
                    part,
                    reason: format!("{reason}. A character for a game need not be a closed solid: load it with --no-strict"),
                },
                other => other,
            })?;
        }
        *self.rig = rig;
        Ok((moved, notes))
    }

    /// Set the parts of a read scene, all or none.
    fn place_scene_parts(
        &mut self,
        parts: Vec<(String, String, PolyMesh)>,
        mut frames: crate::import::GroupFrames,
        keep_frames: bool,
    ) -> Result<Vec<String>, SceneError> {
        for (path, frame) in &mut frames {
            for t in &mut frame.translation {
                *t /= self.unit.meters_per_unit();
            }
            if self.group_frames.get(path).is_some_and(|old| old != frame) {
                return Err(SceneError::OpFailed(format!("conflicting group frame '{path}'")));
            }
        }
        let tx = self.begin_transaction();
        let mut names = Vec::with_capacity(parts.len());
        for (part, group, mesh) in parts {
            let placed = self.set_part(part.clone(), mesh).and_then(|_| {
                if !group.is_empty() || self.part_group(&part).is_some() {
                    self.set_part_group(&part, &group)?;
                }
                Ok(())
            });
            if let Err(err) = placed {
                self.abort_transaction(tx);
                return Err(err);
            }
            // A baked reload owns its incoming paths. Forget only imported
            // frames and their overrides, leaving plain authored groups alone.
            if !keep_frames && !self.group_frames.is_empty() {
                let mut ancestor = Some(group.as_str());
                while let Some(path) = ancestor {
                    if Arc::make_mut(&mut self.group_frames).remove(path).is_some() {
                        self.group_pivots.remove(path);
                    }
                    ancestor = path.rsplit_once('/').map(|(parent, _)| parent);
                }
            }
            names.push(part);
        }
        if !frames.is_empty() {
            Arc::make_mut(&mut self.group_frames).extend(frames);
        }
        Ok(names)
    }

    /// Load a mesh from attached in-memory assets or (if `allow_fs_import`) from disk.
    pub fn load_asset_mesh(&self, path_or_key: &str) -> Result<PolyMesh, String> {
        self.load_asset_mesh_with_opts(path_or_key, None)
    }

    pub fn push_note(&mut self, note: impl Into<String>) {
        self.query_notes.push(note.into());
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.query_notes)
    }

    pub fn push_warning(&mut self, warn: impl Into<String>) {
        self.eval_warnings.push(warn.into());
    }

    pub fn take_warnings(&mut self) -> Vec<String> {
        std::mem::take(&mut self.eval_warnings)
    }

    /// Undo and rollback restore this flag with the corresponding geometry.
    pub fn require_unperturbed_session(&self) -> Result<(), SceneError> {
        if self.strict_manifold && self.boolean_approximate {
            return Err(SceneError::InvariantViolation {
                part: "scene".into(),
                reason: format!(
                    "{BOOLEAN_APPROXIMATE_CODE}: scene history contains a shifted Boolean. Undo it, restore a clean checkpoint or reset the scene."
                ),
            });
        }
        Ok(())
    }

    // A suppressed sliver leaves no shifted geometry. Keep the normal empty-result checks.
    fn check_boolean_nudges(&self, part: &str, events: &[ToolNudge]) -> Result<(), SceneError> {
        if self.strict_manifold && events.iter().any(|e| e.kind.perturbs_result()) {
            if let Some(reason) = tool_nudge_warning(events) {
                return Err(SceneError::InvariantViolation {
                    part: part.into(),
                    reason,
                });
            }
        }
        Ok(())
    }

    /// Called within the language transaction. The caller rolls back on error.
    #[doc(hidden)]
    pub fn accept_boolean_nudges(
        &mut self,
        context: &str,
        part: &str,
        events: &[ToolNudge],
    ) -> Result<(), SceneError> {
        self.check_boolean_nudges(part, events)?;
        self.publish_boolean_nudges(context, events);
        Ok(())
    }

    fn publish_boolean_nudges(&mut self, context: &str, events: &[ToolNudge]) {
        if events.is_empty() {
            return;
        }
        if events.iter().any(|e| e.kind.perturbs_result()) {
            self.boolean_approximate = true;
            if let Some(message) = tool_nudge_warning(events) {
                self.push_warning(format!("{context}: {message}"));
            }
        } else {
            self.push_warning(format!(
                "{context}: Boolean retry discarded a thin sliver and returned an empty result (thin-result suppressions={})",
                events.len()
            ));
        }
    }

    fn set_reported_part(
        &mut self,
        target: &str,
        mesh: PolyMesh,
        certs: Option<(bool, bool)>,
        events: &[ToolNudge],
    ) -> Result<MeshInvariants, SceneError> {
        // Direct Scene calls may have no surrounding transaction.
        self.check_boolean_nudges(target, events)?;
        let inv = self.set_part_certified(target, mesh, certs)?;
        self.publish_boolean_nudges(target, events);
        Ok(inv)
    }

    pub fn clearance(
        &self,
        a: &str,
        b: &str,
    ) -> Result<crate::spatial::ClearanceReport, SceneError> {
        let ma = self.get_part(a)?;
        let mb = self.get_part(b)?;
        Ok(crate::spatial::clearance(ma, mb))
    }

    pub fn section_z(
        &self,
        part: &str,
        z: f64,
    ) -> Result<crate::spatial::SectionReport, SceneError> {
        let m = self.get_part(part)?;
        Ok(crate::spatial::section_z(m, z))
    }

    /// Return lazily compiled, cached geometric features for a named part (or the latest part if `None`).
    pub fn features(&self, part: Option<&str>) -> Result<(&str, &MeshFeatures), SceneError> {
        let target = match part {
            Some(name) if !name.is_empty() => name,
            _ => self.last_part_name().ok_or(SceneError::EmptyScene)?,
        };
        let (key, entry) = self
            .parts
            .get_key_value(target)
            .ok_or_else(|| SceneError::UnknownPart(target.to_string(), self.part_list_str()))?;
        Ok((key.as_str(), entry.features()))
    }

    pub fn render_preview(
        &self,
        path: &Path,
        part_opt: Option<&str>,
        size: usize,
    ) -> Result<(), SceneError> {
        let mesh = self.merged_mesh(part_opt)?;
        crate::render::render_quad_png(&mesh, path, size).map_err(SceneError::OpFailed)
    }

    pub fn render_preview_view(
        &self,
        path: &Path,
        part_opt: Option<&str>,
        size: usize,
        view: &str,
    ) -> Result<(), SceneError> {
        let mesh = self.merged_mesh(part_opt)?;
        crate::render::render_view_png(&mesh, path, size, view).map_err(SceneError::OpFailed)
    }

    /// Render a 2x2 studio quad preview PNG of ALL named parts in the scene combined.
    pub fn render_preview_scene(&self, path: &Path, size: usize) -> Result<(), SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::render_quad_png(&mesh, path, size).map_err(SceneError::OpFailed)
    }

    /// Render a named view (`quad|front|back|right|left|top|iso`) of ALL named parts in the scene combined.
    pub fn render_preview_scene_view(
        &self,
        path: &Path,
        size: usize,
        view: &str,
    ) -> Result<(), SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::render_view_png(&mesh, path, size, view).map_err(SceneError::OpFailed)
    }

    /// Render a named view (`quad|front|back|right|left|top|iso`) of a single part (or last modified part) to PNG bytes.
    pub fn render_preview_view_bytes(
        &self,
        part_opt: Option<&str>,
        size: usize,
        view: &str,
    ) -> Result<Vec<u8>, SceneError> {
        let mesh = self.merged_mesh(part_opt)?;
        crate::render::render_view_png_bytes(&mesh, size, view).map_err(SceneError::OpFailed)
    }

    /// Render a 2x2 studio quad preview PNG of ALL named parts in the scene directly to in-memory bytes.
    pub fn render_preview_scene_bytes(&self, size: usize) -> Result<Vec<u8>, SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::render_quad_png_bytes(&mesh, size).map_err(SceneError::OpFailed)
    }

    /// Render a named view (`quad|front|back|right|left|top|iso`) of ALL named parts in the scene to PNG bytes.
    pub fn render_preview_scene_view_bytes(
        &self,
        size: usize,
        view: &str,
    ) -> Result<Vec<u8>, SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::render_view_png_bytes(&mesh, size, view).map_err(SceneError::OpFailed)
    }

    pub fn export_blueprint_svg(
        &self,
        path: &Path,
        part_opt: Option<&str>,
    ) -> Result<(), SceneError> {
        let mesh = self.merged_mesh(part_opt)?;
        let title = part_opt
            .or_else(|| self.last_part_name())
            .unwrap_or("sculta_part");
        crate::render::write_blueprint_svg_with_unit(&mesh, title, path, self.unit)
            .map_err(SceneError::OpFailed)
    }

    /// Write a 1:1 DXF drawing of `part_opt`, or of every part. `cut` is an axis (0 to 2) and a place
    /// on it, and gives that cross-section in place of the views.
    pub fn export_dxf(&self, path: &Path, part_opt: Option<&str>, all: bool, views: &str, cut: Option<(usize, f64)>) -> Result<(), SceneError> {
        let mesh = if all { self.merged_scene_mesh()? } else { self.merged_mesh(part_opt)? };
        let drawing = match cut {
            Some((axis, at)) => crate::drawing::cut_outline(&mesh, axis, at),
            None => crate::drawing::draw_views(&mesh, views, self.unit),
        }
        .map_err(SceneError::OpFailed)?;
        std::fs::write(path, crate::drawing::to_dxf(&drawing, self.unit)).map_err(|e| SceneError::OpFailed(format!("write {}: {e}", path.display())))
    }

    /// Export a 1200x900 engineering SVG blueprint of ALL named parts in the scene combined.
    pub fn export_blueprint_svg_scene(&self, path: &Path) -> Result<(), SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::write_blueprint_svg_with_unit(&mesh, "sculta_scene", path, self.unit)
            .map_err(SceneError::OpFailed)
    }

    /// Render a 1200x900 engineering SVG blueprint of ALL named parts in the scene as a String.
    pub fn export_blueprint_svg_scene_string(&self) -> Result<String, SceneError> {
        let mesh = self.merged_scene_mesh()?;
        crate::render::render_blueprint_svg_string_with_unit(&mesh, "sculta_scene", self.unit)
            .map_err(SceneError::OpFailed)
    }

    /// Export `mesh` (typically from [`Scene::merged_mesh`]) to in-memory bytes by extension,
    /// using this scene's model unit.
    pub fn export_mesh_bytes(&self, mesh: &PolyMesh, ext: &str) -> Result<Vec<u8>, String> {
        self.require_unperturbed_session().map_err(|e| e.to_string())?;
        let bytes = crate::export_opts::export_mesh_bytes_opts(mesh, ext, &self.glb_options(true))?;
        if ext.trim_start_matches('.').eq_ignore_ascii_case("glb") {
            self.mark_approximate_glb(bytes)
        } else {
            Ok(bytes)
        }
    }

    // The flag belongs to the scene history. Attaching it to a node would
    // wrongly imply that we know which individual parts were affected.
    pub(crate) fn mark_approximate_glb(&self, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
        if !self.boolean_approximate {
            return Ok(bytes);
        }
        crate::export_opts::patch_glb_json(&bytes, |root| {
            root["asset"]["extras"]["boolean_approximate"] = serde_json::Value::Bool(true);
        })
    }

    /// Per-node glTF `extras`: the part's validity and size (in model units), its export pivot, and any
    /// attached local OBB `decal_anchors`, so downstream renderers and QA steps can consume them directly.
    pub(crate) fn node_extras(
        &self,
        local_mesh: &PolyMesh,
        inv: &MeshInvariants,
        yup: bool,
    ) -> serde_json::Value {
        let mut sculta_meta = serde_json::json!({
            "watertight": inv.watertight,
            "non_manifold_edges": inv.non_manifold_edges,
            "components": inv.components,
            "tris": inv.tris,
            "size": inv.size,
            "pivot": local_mesh.pivot.unwrap_or(self.export_settings.pivot).label(),
        });
        if !local_mesh.decal_anchors().is_empty() {
            let mpu = self.unit.meters_per_unit();
            let list: Vec<serde_json::Value> = local_mesh
                .decal_anchors()
                .iter()
                .map(|a| a.to_gltf_json(yup, mpu, None))
                .collect();
            sculta_meta["decal_anchors"] = serde_json::Value::Array(list);
        }
        serde_json::json!({ "sculta": sculta_meta })
    }

    /// glTF writer options for this scene: model unit plus the scene's export settings.
    pub fn glb_options(&self, yup: bool) -> GlbOptions {
        GlbOptions::new(yup, self.unit).with_settings(self.export_settings)
    }

    /// Export the selected or last modified part as GLB, preserving its name.
    /// A scene with only instances is exported as a merged mesh.
    pub fn export_part_glb_bytes(&self, part: Option<&str>) -> Result<Vec<u8>, SceneError> {
        self.require_unperturbed_session()?;
        if let Some(name) = part.or_else(|| self.last_part_name()) {
            let mesh = self.get_part(name)?;
            return write_glb_bytes_opts_named(mesh, &self.glb_options(true), name)
                .and_then(|bytes| self.mark_approximate_glb(bytes))
                .map_err(SceneError::OpFailed);
        }
        let mesh = self.merged_scene_mesh()?;
        self.export_mesh_bytes(&mesh, "glb")
            .map_err(SceneError::OpFailed)
    }

    /// Export ALL named scene parts and lightweight instances as a hierarchical glTF 2.0 `.glb`
    /// with automatic O(V) structural/geometric deduplication.
    pub fn export_scene_glb_bytes(&self, yup: bool) -> Result<Vec<u8>, SceneError> {
        let opts = GlbSceneOptions {
            yup,
            ..Default::default()
        };
        self.export_scene_glb_bytes_with_options(opts)
    }

    /// Export ALL named scene parts and lightweight instances with explicit `GlbSceneOptions`
    /// (including opt-in `EXT_mesh_gpu_instancing` via the quantized `int4` packaging policy).
    pub fn export_scene_glb_bytes_with_options(
        &self,
        opts: GlbSceneOptions,
    ) -> Result<Vec<u8>, SceneError> {
        self.require_unperturbed_session()?;
        // Each part is written relative to its pivot (its own, else the scene default) and its node
        // is moved there, so world placement is unchanged. Instances keep their prototype's origin.
        let prepared: Vec<(Arc<PolyMesh>, crate::math::Vec3)> = self
            .parts
            .values()
            .map(|entry| crate::export_opts::prepare_part(&entry.mesh, &self.export_settings))
            .collect();
        // Instances are copies of a part, so they take the scene default smoothing too. Their
        // origin stays the prototype's: only the shading changes here.
        let mut inst_protos: std::collections::HashMap<*const PolyMesh, Arc<PolyMesh>> =
            std::collections::HashMap::new();
        let inst_meshes: Vec<Arc<PolyMesh>> = self
            .instances
            .values()
            .flatten()
            .map(|inst| {
                Arc::clone(inst_protos.entry(Arc::as_ptr(&inst.mesh)).or_insert_with(|| {
                    crate::export_opts::smoothed_for_export(&inst.mesh, &self.export_settings)
                }))
            })
            .collect();
        let mut nodes: Vec<SceneExportNode<'_>> = Vec::with_capacity(
            self.parts.len() + self.instances.values().map(Vec::len).sum::<usize>(),
        );
        for (name, (mesh, pivot)) in self.parts.keys().zip(&prepared) {
            nodes.push(SceneExportNode {
                name: name.as_str(),
                group: self.part_groups.get(name).map(String::as_str),
                mesh,
                trs: Trs::from_translation(*pivot),
            });
        }
        for (inst, mesh) in self.instances.values().flatten().zip(&inst_meshes) {
            nodes.push(SceneExportNode {
                name: inst.name.as_str(),
                group: inst.group.as_deref(),
                mesh,
                trs: inst.trs,
            });
        }
        // Deduplication re-derives each node's transform from a shared prototype, which would move
        // the node origin off the pivot that was asked for, so a scene that uses pivots keeps one
        // mesh per part. Explicit `inst(...)` instances still share their prototype.
        let mut opts = opts;
        if self.export_settings.pivot != crate::mesh::Pivot::Origin
            || self
                .parts
                .values()
                .any(|e| e.mesh.pivot.is_some() || !e.mesh.decal_anchors().is_empty())
        {
            opts.deduplicate = false;
        }
        let glb = crate::export::write_grouped_scene_glb(&nodes, self.unit, opts, &self.group_transforms(), &Default::default())
            .map_err(SceneError::OpFailed)?;
        let extras: Vec<(&str, serde_json::Value)> = self
            .parts
            .iter()
            .zip(&prepared)
            .map(|((name, entry), (prep_mesh, _))| {
                (
                    name.as_str(),
                    self.node_extras(prep_mesh, &entry.inv, opts.yup),
                )
            })
            .collect();
        let mpu = self.unit.meters_per_unit();
        let asset_decals: Vec<serde_json::Value> = self
            .parts
            .iter()
            .flat_map(|(name, entry)| {
                entry
                    .mesh
                    .decal_anchors()
                    .iter()
                    .map(move |a| a.to_gltf_json(opts.yup, mpu, Some(name.as_str())))
            })
            .collect();
        // Instance copies share their prototype's decal anchors, so each copy carries them too.
        let instance_extras: Vec<(&str, serde_json::Value)> = self
            .instances
            .values()
            .flatten()
            .filter(|inst| !inst.mesh.decal_anchors().is_empty())
            .map(|inst| {
                let list: Vec<serde_json::Value> = inst
                    .mesh
                    .decal_anchors()
                    .iter()
                    .map(|a| a.to_gltf_json(opts.yup, mpu, None))
                    .collect();
                (
                    inst.name.as_str(),
                    serde_json::json!({ "sculta": { "decal_anchors": list } }),
                )
            })
            .collect();
        let mut asset_decals = asset_decals;
        asset_decals.extend(
            self.instances
                .values()
                .flatten()
                .flat_map(|inst| {
                    inst.mesh
                        .decal_anchors()
                        .iter()
                        .map(move |a| {
                            anchor_after_trs(a, &inst.trs).to_gltf_json(opts.yup, mpu, Some(inst.name.as_str()))
                        })
                        .collect::<Vec<_>>()
                }),
        );
        let mut all_extras = extras;
        all_extras.extend(instance_extras);
        crate::export_opts::add_glb_provenance_with_decals(&glb, self.unit, &all_extras, &asset_decals)
            .and_then(|bytes| self.add_markers_glb(bytes, opts.yup))
            .and_then(|bytes| self.mark_approximate_glb(bytes))
            .map_err(SceneError::OpFailed)
    }

    /// Iterate named parts followed by lightweight instances, including each world placement.
    pub fn placed_nodes(&self) -> impl Iterator<Item = SceneExportNode<'_>> {
        let parts = self.parts.iter().map(|(name, entry)| SceneExportNode {
            name,
            group: self.part_group(name),
            mesh: &entry.mesh,
            trs: Trs::IDENTITY,
        });
        let instances = self
            .instances
            .values()
            .flatten()
            .map(|inst| SceneExportNode {
                name: &inst.name,
                group: inst.group.as_deref(),
                mesh: &inst.mesh,
                trs: inst.trs,
            });
        parts.chain(instances)
    }

    /// Build a new scene of named meshes by mapping every placed vertex in world space.
    /// Instances become independent parts. Groups and the selected named part are preserved.
    pub fn map_world_vertices(&self, map: impl Fn(Vec3) -> Vec3) -> Self {
        let mut out = Self::new();
        // Coordinate changes preserve face counts. Open meshes must remain available for diagnostics.
        out.strict_manifold = false;
        out.max_faces_per_part = 0;
        out.allow_fs_import = self.allow_fs_import;
        out.fs_import_root = self.fs_import_root.clone();
        out.fs_import_roots = self.fs_import_roots.clone();
        out.max_statements = self.max_statements;
        out.max_macro_calls = self.max_macro_calls;
        out.max_list_items = self.max_list_items;
        out.assets = self.assets.clone();
        out.query_notes = self.query_notes.clone();
        out.eval_warnings = self.eval_warnings.clone();
        out.boolean_approximate = self.boolean_approximate;
        out.unit = self.unit;
        // As for part pivots, keep explicit world points and resolve bounds on the mapped geometry.
        out.group_pivots = self.group_pivots.clone();
        out.group_frames = Arc::clone(&self.group_frames);

        for node in self.placed_nodes() {
            let mut mesh = node.world_mesh().into_owned();
            for point in &mut mesh.verts {
                *point = map(*point);
            }
            // An instance's generated name can coincide with an existing named part.
            let mut name = node.name.to_owned();
            let mut suffix = 2;
            while out.parts.contains_key(&name) {
                name = format!("{}_{suffix}", node.name);
                suffix += 1;
            }
            if let Some(group) = node.group {
                out.part_groups.insert(name.clone(), group.to_owned());
            }
            out.set_part(name, mesh)
                .expect("face budget and strict manifold checks are disabled");
        }
        // Keep converted instances as fallbacks behind the original named parts.
        out.part_order.retain(|name| !self.parts.contains_key(name));
        out.part_order.extend_from_slice(&self.part_order);
        out.strict_manifold = self.strict_manifold;
        out.max_faces_per_part = self.max_faces_per_part;
        out
    }

    /// Collect every named scene part and transformed lightweight instance for multi-object export.
    fn collect_scene_meshes(
        &self,
    ) -> Result<Vec<(String, std::borrow::Cow<'_, PolyMesh>)>, SceneError> {
        if self.parts.is_empty() && self.instances.is_empty() {
            return Err(SceneError::EmptyScene);
        }
        Ok(self
            .placed_nodes()
            .map(|node| (node.name.to_owned(), node.world_mesh()))
            .collect())
    }

    /// Export ALL named scene parts and lightweight instances to in-memory bytes by extension
    /// (`glb`, `obj`, `stl`, `3mf`, `step`, `stp`, `png`, `svg`).
    pub fn export_scene_bytes(&self, ext: &str) -> Result<Vec<u8>, SceneError> {
        self.require_unperturbed_session()?;
        match ext.trim_start_matches('.').to_lowercase().as_str() {
            "glb" => self.export_scene_glb_bytes(true),
            "obj" => {
                let smoothed: Vec<(String, std::borrow::Cow<'_, PolyMesh>)> = self
                    .collect_scene_meshes()?
                    .into_iter()
                    .map(|(n, m)| {
                        let (angle, weighted) =
                            crate::export_opts::effective_smoothing(&m, &self.export_settings);
                        let own = (
                            m.smooth_angle_deg.filter(|a| *a > 0.0),
                            m.weighted_normals,
                        );
                        if own == (angle, weighted) {
                            (n, m)
                        } else {
                            let mut cloned = m.into_owned();
                            cloned.smooth_angle_deg = angle;
                            cloned.weighted_normals = weighted;
                            (n, std::borrow::Cow::Owned(cloned))
                        }
                    })
                    .collect();
                let refs: Vec<(&str, &PolyMesh)> = smoothed
                    .iter()
                    .map(|(n, m)| (n.as_str(), m.as_ref()))
                    .collect();
                crate::export::write_scene_obj_bytes(&refs).map_err(SceneError::OpFailed)
            }
            "3mf" => {
                let meshes = self.collect_scene_meshes()?;
                let refs: Vec<(&str, &PolyMesh)> = meshes
                    .iter()
                    .map(|(n, m)| (n.as_str(), m.as_ref()))
                    .collect();
                crate::export::write_scene_3mf_bytes_with_unit(&refs, self.unit)
                    .map_err(SceneError::OpFailed)
            }
            "stl" => {
                let merged = self.merged_scene_mesh()?;
                crate::export::write_stl_binary_bytes(&merged).map_err(SceneError::OpFailed)
            }
            "step" | "stp" => {
                let meshes = self.collect_scene_meshes()?;
                let refs: Vec<(&str, &PolyMesh)> = meshes
                    .iter()
                    .map(|(n, m)| (n.as_str(), m.as_ref()))
                    .collect();
                crate::export::write_scene_step_bytes_with_unit(&refs, self.unit)
                    .map_err(SceneError::OpFailed)
            }
            "png" => self.render_preview_scene_bytes(512),
            "svg" => self
                .export_blueprint_svg_scene_string()
                .map(String::into_bytes),
            other => Err(SceneError::OpFailed(
                crate::export::unsupported_export_extension(
                    "scene export",
                    other,
                    &["glb", "obj", "stl", "3mf", "step", "stp", "png", "svg"],
                ),
            )),
        }
    }

    /// Export all named scene parts as a multi-part scene file
    /// (`.glb`, `.blend`, `.obj`, `.3mf`, `.stl`, `.step`, `.stp`, `.png`, `.svg`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn export_scene_path(&self, path: &Path) -> Result<usize, SceneError> {
        self.require_unperturbed_session()?;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "blend" => {
                let bytes = self.export_scene_glb_bytes(true)?;
                crate::export::write_blend_from_glb_bytes(&bytes, path)
                    .map_err(SceneError::OpFailed)?;
                let len = std::fs::metadata(path).map(|m| m.len() as usize).unwrap_or(0);
                Ok(len)
            }
            "glb" | "obj" | "3mf" | "stl" | "step" | "stp" | "png" | "svg" => {
                let bytes = self.export_scene_bytes(&ext)?;
                std::fs::write(path, &bytes).map_err(|e| SceneError::OpFailed(e.to_string()))?;
                Ok(bytes.len())
            }
            _ => Err(SceneError::OpFailed(
                crate::export::unsupported_export_extension(
                    "scene export",
                    &ext,
                    crate::export::SCENE_FILE_FORMATS,
                ),
            )),
        }
    }

    pub fn part_names(&self) -> Vec<String> {
        self.parts.keys().cloned().collect()
    }

    fn part_list_str(&self) -> String {
        if self.parts.is_empty() {
            "none".into()
        } else {
            self.part_names().join(", ")
        }
    }

    pub fn get_part(&self, name: &str) -> Result<&Arc<PolyMesh>, SceneError> {
        self.parts
            .get(name)
            .map(|entry| &entry.mesh)
            .ok_or_else(|| SceneError::UnknownPart(name.to_string(), self.part_list_str()))
    }

    /// Return cached `MeshInvariants` for a named part without recomputing.
    pub fn get_invariants(&self, name: &str) -> Result<&MeshInvariants, SceneError> {
        self.parts
            .get(name)
            .map(|entry| &entry.inv)
            .ok_or_else(|| SceneError::UnknownPart(name.to_string(), self.part_list_str()))
    }

    /// Snapshot cached `MeshInvariants` for all named parts without recomputing.
    pub fn invariants_map(&self) -> BTreeMap<String, MeshInvariants> {
        self.parts
            .iter()
            .map(|(name, entry)| (name.clone(), entry.inv.clone()))
            .collect()
    }

    fn capture_snapshot(&self) -> SceneSnapshot {
        SceneSnapshot {
            boolean_approximate: self.boolean_approximate,
            parts: self.parts.clone(),
            part_groups: self.part_groups.clone(),
            group_pivots: self.group_pivots.clone(),
            group_frames: Arc::clone(&self.group_frames),
            markers: self.markers.clone(),
            instances: self.instances.clone(),
            scalars: self.scalars.clone(),
            consumed_operands: Arc::clone(&self.consumed_operands),
            part_order: self.part_order.clone(),
            op_counter: self.op_counter,
            unit: self.unit,
            export_settings: self.export_settings,
            saved_seq: 0,
        }
    }

    fn restore_snapshot(&mut self, snap: SceneSnapshot) {
        self.boolean_approximate = snap.boolean_approximate;
        self.parts = snap.parts;
        self.part_groups = snap.part_groups;
        self.group_pivots = snap.group_pivots;
        self.group_frames = snap.group_frames;
        self.markers = snap.markers;
        self.instances = snap.instances;
        self.scalars = snap.scalars;
        self.consumed_operands = snap.consumed_operands;
        self.part_order = snap.part_order;
        self.op_counter = snap.op_counter;
        self.unit = snap.unit;
        self.export_settings = snap.export_settings;
    }

    /// Execute `f` inside an isolated transaction: commits on `Ok`, rolls back completely on `Err`.
    pub fn with_transaction<T, E>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let tx = self.begin_transaction();
        match f(self) {
            Ok(val) => {
                self.commit_transaction(tx);
                Ok(val)
            }
            Err(err) => {
                self.abort_transaction(tx);
                Err(err)
            }
        }
    }

    pub fn begin_transaction(&self) -> SceneTransaction {
        SceneTransaction {
            pre_snapshot: self.capture_snapshot(),
            pre_revision: self.revision,
            pre_warnings: self.eval_warnings.clone(),
            pre_notes: self.query_notes.clone(),
            history: self.history.clone(),
        }
    }

    pub fn commit_transaction(&mut self, tx: SceneTransaction) {
        // Each undo pops a snapshot and advances the revision. Compare with
        // the last state restored by undo, or the starting state for a plain eval.
        let remaining = self.history.undo_stack.len();
        let popped = tx.history.undo_stack.len().saturating_sub(remaining);
        let baseline = tx.history.undo_stack.get(remaining).unwrap_or(&tx.pre_snapshot);
        let settings_changed = self.unit != baseline.unit || self.export_settings != baseline.export_settings;
        let edits = self.revision - tx.pre_revision > popped as u64
            || settings_changed
            || self.scalars != baseline.scalars;

        if self.revision > tx.pre_revision || settings_changed {
            self.revision = tx.pre_revision + 1;
        }
        // Queries and standalone undo calls leave no new frame. An edit
        // following an undo must still be reversible as a single eval.
        if edits {
            // A scripted rollback may already have pushed one or more frames.
            // Commit the whole eval as one edit, even when history was at capacity.
            self.history.undo_stack = tx.history.undo_stack;
            self.history.undo_stack.push(tx.pre_snapshot);
            if self.history.undo_stack.len() > 64 {
                self.history.undo_stack.remove(0);
            }
        }
    }

    pub fn abort_transaction(&mut self, tx: SceneTransaction) {
        self.restore_snapshot(tx.pre_snapshot);
        self.revision = tx.pre_revision;
        self.history = tx.history;
        self.query_notes = tx.pre_notes;
        self.eval_warnings = tx.pre_warnings;
    }

    pub fn push_undo(&mut self) {
        let snap = self.capture_snapshot();
        self.history.undo_stack.push(snap);
        if self.history.undo_stack.len() > 64 {
            self.history.undo_stack.remove(0);
        }
    }

    pub fn checkpoint(&mut self, name: &str) {
        if !self.history.snapshots.contains_key(name) && self.history.snapshots.len() >= 64 {
            if let Some(oldest) = self
                .history
                .snapshots
                .iter()
                .min_by_key(|(k, s)| (s.saved_seq, k.as_str()))
                .map(|(k, _)| k.clone())
            {
                self.history.snapshots.remove(&oldest);
            }
        }
        let next_seq = self
            .history
            .snapshots
            .values()
            .map(|s| s.saved_seq)
            .max()
            .unwrap_or(0)
            + 1;
        let mut snap = self.capture_snapshot();
        snap.saved_seq = next_seq;
        self.history.snapshots.insert(name.to_string(), snap);
    }

    /// Tag of the most recently saved checkpoint, if any.
    pub fn latest_checkpoint_tag(&self) -> Option<&str> {
        self.history
            .snapshots
            .iter()
            .max_by_key(|(k, s)| (s.saved_seq, k.as_str()))
            .map(|(k, _)| k.as_str())
    }

    /// Roll back to the most recently saved checkpoint and return its tag name.
    pub fn rollback_latest(&mut self) -> Result<String, SceneError> {
        let tag = self
            .latest_checkpoint_tag()
            .map(str::to_owned)
            .ok_or(SceneError::NoCheckpoints)?;
        self.rollback(&tag)?;
        Ok(tag)
    }

    pub fn rollback(&mut self, name: &str) -> Result<(), SceneError> {
        let snap = self.history.snapshots.get(name).cloned().ok_or_else(|| {
            let avail = if self.history.snapshots.is_empty() {
                String::new()
            } else {
                let names: Vec<&str> = self.history.snapshots.keys().map(String::as_str).collect();
                format!(" (existing checkpoints: {})", names.join(", "))
            };
            SceneError::UnknownCheckpoint(name.to_string(), avail)
        })?;
        self.push_undo();
        self.restore_snapshot(snap);
        self.revision += 1;
        self.query_notes.clear();
        self.eval_warnings.clear();
        Ok(())
    }

    pub fn undo(&mut self) -> Result<(), SceneError> {
        let snap = self
            .history
            .undo_stack
            .pop()
            .ok_or(SceneError::NothingToUndo)?;
        self.restore_snapshot(snap);
        self.revision += 1;
        self.query_notes.clear();
        self.eval_warnings.clear();
        Ok(())
    }

    pub fn next_op(&mut self) -> u32 {
        self.op_counter += 1;
        self.op_counter
    }

    fn validate_strict_solid(
        name: &str,
        kind_label: &str,
        mesh: &PolyMesh,
        inv: &MeshInvariants,
        si_certified: bool,
    ) -> Result<(Option<OverlapCheck>, Option<OverlapCheck>), SceneError> {
        if mesh.faces.is_empty() {
            let reason = if kind_label == "result" {
                "empty result: no geometry is left (for cut/intersect the tool contains the part, the operands do not overlap, or what remains is thinner than the boolean tolerance)".to_string()
            } else {
                format!("empty {kind_label}")
            };
            return Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason,
            });
        }
        if !inv.watertight
            || !inv.consistent_winding
            || inv.non_manifold_edges > 0
            || inv.non_manifold_verts > 0
            || inv.nan_verts > 0
        {
            let diag = crate::boolean::diagnose_bad_edges(mesh)
                .map(|d| format!("; {d}"))
                .unwrap_or_default();
            return Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason: format!(
                    "non-manifold {kind_label} (WT={}, CW={}, NM={}, NMV={}, B={}, NaN={}){diag}",
                    inv.watertight,
                    inv.consistent_winding,
                    inv.non_manifold_edges,
                    inv.non_manifold_verts,
                    inv.boundary_edges,
                    inv.nan_verts
                ),
            });
        }
        if inv.has_negligible_volume() {
            // Huge or non-finite sizes overflow the volume measure, so say so and show the size.
            let max_extent = inv.size.iter().fold(0.0_f64, |m, &v| m.max(v.abs()));
            let size_hint = if max_extent > 1e12 || !max_extent.is_finite() {
                format!(
                    "; size=[{:.3e}, {:.3e}, {:.3e}] is too large or not finite for the volume check, so check the dimensions",
                    inv.size[0], inv.size[1], inv.size[2]
                )
            } else {
                String::new()
            };
            return Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason: format!(
                    "zero or negligible volume {kind_label} (vol={:.3e}, vol/area^1.5={:.1e}, minimum {:.0e}){size_hint}",
                    inv.signed_volume,
                    inv.compactness(),
                    crate::invariants::MIN_COMPACTNESS
                ),
            });
        }
        if crate::stylized::is_kit(mesh) {
            // Loose pieces that pass through each other on purpose.
            return Ok((Some(OverlapCheck::Clear), Some(OverlapCheck::Clear)));
        }
        let overlap = if inv.components > 1 {
            crate::boolean::check_overlapping_components(mesh)
        } else {
            OverlapCheck::Clear
        };
        if overlap == OverlapCheck::Overlap {
            return Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason: format!(
                    "overlapping/self-intersecting multi-shell {kind_label} ({} components overlap). {OVERLAP_HINT}",
                    inv.components
                ),
            });
        }
        if overlap == OverlapCheck::Unverified {
            return Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason: format!(
                    "shell overlap check exceeded its work budget ({} shells too densely interleaved to verify; union or split the part, or run without --strict)",
                    inv.components
                ),
            });
        }
        if si_certified {
            return Ok((Some(overlap), Some(OverlapCheck::Clear)));
        }
        match crate::boolean::check_self_intersections_with_witness(
            mesh,
            crate::boolean::SELF_INTERSECTION_BUDGET,
        ) {
            (OverlapCheck::Clear, _) => Ok((Some(overlap), Some(OverlapCheck::Clear))),
            (OverlapCheck::Overlap, witness) => {
                // shell() with an open top leaves uneven triangles, and subsurf moves the two
                // walls differently over them, so a thinner wall does not help there.
                let shelled = mesh.faces.iter().any(|f| f.tags.iter().any(|t| t.ends_with("cavity")));
                let remedy = if shelled {
                    "; if subsurf() follows shell(), swap them: subsurf(2, crease=true) | shell(t)"
                } else {
                    ""
                };
                let loc = witness
                    .filter(|p| p.is_finite())
                    .map(|p| {
                        format!(
                            " near ({:.3}, {:.3}, {:.3}); reduce bevel/shell/solidify thickness or widen overlap/clearance",
                            p.x, p.y, p.z
                        )
                    })
                    .unwrap_or_default();
                Err(SceneError::InvariantViolation {
                    part: name.to_string(),
                    reason: format!(
                        "self-intersecting surface on {kind_label} (faces of one shell pass through each other){loc}{remedy}"
                    ),
                })
            }
            (OverlapCheck::Unverified, _) => Err(SceneError::InvariantViolation {
                part: name.to_string(),
                reason: "self-intersection check exceeded its work budget (mesh too dense to verify; simplify or run without --strict)".into(),
            }),
        }
    }

    /// O(1) lookup of `(self_intersection_certified, manifold_certified)` when `arc` is the exact
    /// immutable `Arc<PolyMesh>` currently stored under `name`. Avoids re-hashing unchanged parts.
    #[doc(hidden)]
    pub fn part_certificates_for_arc(&self, name: &str, arc: &Arc<PolyMesh>) -> Option<(bool, bool)> {
        let cp = self.parts.get(name)?;
        Arc::ptr_eq(&cp.mesh, arc).then_some(cp.certs)
    }

    /// The instance set that already exports a node called `name`: a one-member set is
    /// named `set`, a larger one `set_0`, `set_1`, ...
    fn instance_set_with_node<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        if self.instances.get(name).is_some_and(|members| members.len() == 1) {
            return Some(name);
        }
        let (set, index) = name.rsplit_once('_')?;
        let index: usize = index.parse().ok()?;
        let (set, members) = self.instances.get_key_value(set)?;
        // Parsing the suffix narrows the search, but peg_00 is distinct from peg_0.
        (members.get(index)?.name == name).then_some(set.as_str())
    }

    pub fn set_part(&mut self, name: impl Into<String>, mesh: PolyMesh) -> Result<MeshInvariants, SceneError> {
        self.set_part_certified(name, mesh, None)
    }

    /// Insert or replace `name` when the caller just produced `mesh` with known `(si_ok, manifold_ok)`
    /// certificates and has not mutated `mesh` since, avoiding an entry `geometry_fingerprint()` pass.
    #[doc(hidden)]
    pub fn set_part_certified(
        &mut self,
        name: impl Into<String>,
        mut mesh: PolyMesh,
        known_certs: Option<(bool, bool)>,
    ) -> Result<MeshInvariants, SceneError> {
        self.require_unperturbed_session()?;
        let name = name.into();
        if let Some(set) = self.instance_set_with_node(&name) {
            return Err(SceneError::OpFailed(format!(
                "part '{name}' has the name of a node of instance set '{set}'. \
                 Pick another part name or another inst(..., name=)"
            )));
        }
        if self.max_faces_per_part > 0 && mesh.faces.len() > self.max_faces_per_part {
            return Err(SceneError::OpFailed(format!(
                "part '{name}' has {} faces, exceeding safety budget ({}); simplify it or raise the limit (sculta eval --max-faces N)",
                mesh.faces.len(),
                self.max_faces_per_part
            )));
        }
        let mut certs_stamped = known_certs.is_none();
        crate::uv_place::fill_tiled_uvs(&mut mesh);
        // One fingerprint pass (or zero when `known_certs` is supplied) answers both certificates.
        let (mut si_ok, mut manifold_ok) = known_certs.unwrap_or_else(|| mesh.certificates());
        let mut inv = MeshInvariants::compute_known(&mesh, manifold_ok);
        if inv.boundary_edges == 0 && inv.signed_volume < 0.0 {
            mesh.flip_winding();
            certs_stamped = false;
            (si_ok, manifold_ok) = if known_certs.is_some() {
                (si_ok, manifold_ok)
            } else {
                mesh.certificates()
            };
            inv = MeshInvariants::compute_known(&mesh, manifold_ok);
        }
        let (final_certs, (cached_overlap, cached_self_ix)) = if self.strict_manifold {
            let checks = Self::validate_strict_solid(&name, "result", &mesh, &inv, si_ok)?;
            // Later booleans on this part then only re-check the faces they create, and later
            // invariant passes skip the edge and vertex-fan checks just made.
            let newly_mf = !manifold_ok
                && inv.watertight
                && inv.boundary_edges == 0
                && inv.non_manifold_edges == 0
                && mesh.faces_have_distinct_verts(0);
            let final_si = si_ok || checks.1 == Some(OverlapCheck::Clear);
            let final_mf = manifold_ok || newly_mf;
            let stamp_si = final_si && (!certs_stamped || !si_ok);
            let stamp_mf = final_mf && (!certs_stamped || newly_mf);
            mesh.add_certificates(stamp_si, stamp_mf);
            ((final_si, final_mf), checks)
        } else {
            if !certs_stamped {
                mesh.add_certificates(si_ok, manifold_ok);
            }
            let ov = if inv.components <= 1 {
                Some(OverlapCheck::Clear)
            } else {
                None
            };
            ((si_ok, manifold_ok), (ov, None))
        };
        if self.parts.contains_key(&name) {
            self.part_order.retain(|part| part != &name);
        }
        self.part_order.push(name.clone());
        self.scalars.remove(&name);
        Arc::make_mut(&mut self.consumed_operands).remove(&name);
        let entry = Arc::new(CachedPart::new(
            Arc::new(mesh),
            inv.clone(),
            final_certs,
            cached_overlap,
            cached_self_ix,
        ));
        self.parts.insert(name, entry);
        self.revision += 1;
        Ok(inv)
    }

    /// Record that `name` was consumed as a boolean or in-place refinement operand of another part.
    /// Consumed helper parts are skipped by default in `Scene::lint` unless `include_consumed_helpers` is set.
    pub fn mark_consumed_operand(&mut self, name: &str) {
        if self.parts.contains_key(name) {
            Arc::make_mut(&mut self.consumed_operands).insert(name.to_string());
        }
    }

    /// Promote a previously consumed helper back to an active scene part.
    pub fn unmark_consumed_operand(&mut self, name: &str) {
        Arc::make_mut(&mut self.consumed_operands).remove(name);
    }

    /// True if `name` has been consumed as a boolean/refinement operand of a downstream part.
    pub fn is_consumed_operand(&self, name: &str) -> bool {
        self.consumed_operands.contains(name)
    }

    /// Sorted names of parts currently in the scene that were consumed as intermediate helpers.
    pub fn consumed_helper_names(&self) -> Vec<&str> {
        self.consumed_operands
            .iter()
            .filter(|n| self.parts.contains_key(n.as_str()))
            .map(String::as_str)
            .collect()
    }

    pub fn last_part_name(&self) -> Option<&str> {
        self.part_order.last().map(String::as_str)
    }

    pub fn remove_part(&mut self, name: &str) -> Result<(), SceneError> {
        let removed_part = self.parts.remove(name).is_some();
        let removed_inst = self.instances.remove(name).is_some();
        self.part_groups.remove(name);
        Arc::make_mut(&mut self.consumed_operands).remove(name);
        if removed_part || removed_inst {
            if removed_part {
                self.part_order.retain(|part| part != name);
            }
            self.revision += 1;
            Ok(())
        } else {
            Err(SceneError::UnknownPart(
                name.to_string(),
                self.part_list_str(),
            ))
        }
    }

    /// Add or replace a named marker (empty transform node) exported by `--scene` `.glb`.
    pub fn set_marker(&mut self, name: &str, marker: SceneMarker) -> Result<(), SceneError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(SceneError::OpFailed("marker: name must not be empty".into()));
        }
        let finite = [marker.at.x, marker.at.y, marker.at.z, marker.rot_deg.x, marker.rot_deg.y, marker.rot_deg.z]
            .iter()
            .all(|v| v.is_finite());
        if !finite {
            return Err(SceneError::OpFailed(format!("marker '{name}': at/rot must be finite")));
        }
        if self.parts.contains_key(name) {
            return Err(SceneError::OpFailed(format!(
                "marker '{name}': a part with that name already exists"
            )));
        }
        self.markers.insert(name.to_string(), marker);
        self.revision += 1;
        Ok(())
    }

    /// Give the bone every marker follows the name `new` returns for it.
    pub(crate) fn rename_marker_bones(&mut self, new: impl Fn(&str) -> String) {
        for bone in self.markers.values_mut().filter_map(|m| m.bone.as_mut()) {
            *bone = new(bone);
        }
    }

    /// Named markers in name order.
    pub fn markers(&self) -> &BTreeMap<String, SceneMarker> {
        &self.markers
    }

    /// Append marker nodes to a scene `.glb` (positions follow the exporter's unit and Y-up rules).
    pub(crate) fn add_markers_glb(&self, glb: Vec<u8>, yup: bool) -> Result<Vec<u8>, String> {
        if self.markers.is_empty() {
            return Ok(glb);
        }
        let mpu = self.unit.meters_per_unit();
        let conv = |v: [f64; 3]| if yup { [v[0], v[2], -v[1]] } else { v };
        crate::export_opts::patch_glb_json(&glb, |root| {
            let mut new_ids = Vec::new();
            let nodes = root["nodes"].as_array_mut().expect("scene glb has nodes");
            for (name, m) in &self.markers {
                let t = conv([m.at.x * mpu, m.at.y * mpu, m.at.z * mpu]);
                let mut node = serde_json::json!({
                    "name": name,
                    "translation": t.map(|c| c as f32),
                    "extras": {"sculta_marker": true},
                });
                if m.rot_deg != Vec3::ZERO {
                    let r = Vec3::euler_xyz_deg_matrix(m.rot_deg.x, m.rot_deg.y, m.rot_deg.z);
                    let r = if yup {
                        // R' = C R C^T with C: (x, y, z) -> (x, z, -y)
                        let c = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
                        let mut cr = [[0.0; 3]; 3];
                        let mut out = [[0.0; 3]; 3];
                        for i in 0..3 {
                            for j in 0..3 {
                                cr[i][j] = (0..3).map(|k| c[i][k] * r[k][j]).sum();
                            }
                        }
                        for i in 0..3 {
                            for j in 0..3 {
                                out[i][j] = (0..3).map(|k| cr[i][k] * c[j][k]).sum();
                            }
                        }
                        out
                    } else {
                        r
                    };
                    if let Some(trs) = Trs::from_mat3_translation(r, Vec3::ZERO) {
                        node["rotation"] = serde_json::json!(trs.rotation.map(|c| c as f32));
                    }
                }
                new_ids.push(nodes.len());
                nodes.push(node);
            }
            if let Some(list) = root["scenes"][0]["nodes"].as_array_mut() {
                list.extend(new_ids.into_iter().map(|i| serde_json::json!(i)));
            }
        })
    }

    /// Attach or replace a named OBB [`crate::mesh::DecalAnchor`] on `part` (or the last modified part
    /// when `part` is `None`) with O(1) invariant preservation and undo support.
    pub fn add_part_decal_anchor(
        &mut self,
        part: Option<&str>,
        anchor: crate::mesh::DecalAnchor,
    ) -> Result<(), SceneError> {
        let target = match part {
            Some(p) => p.to_string(),
            None => self
                .last_part_name()
                .ok_or(SceneError::EmptyScene)?
                .to_string(),
        };
        let entry = Arc::clone(
            self.parts
                .get(&target)
                .ok_or_else(|| SceneError::UnknownPart(target.clone(), self.part_list_str()))?,
        );
        let mut updated = (*entry.mesh).clone();
        updated.add_decal_anchor(anchor);
        let next = CachedPart::new(
            Arc::new(updated),
            entry.inv.clone(),
            entry.certs,
            entry.overlap.get().copied(),
            entry.self_ix.get().copied(),
        );
        self.parts.insert(target, Arc::new(next));
        self.revision += 1;
        Ok(())
    }

    /// Put `new`, which has the same shape, where `old` is used.
    #[cfg(feature = "layers")]
    pub(crate) fn replace_mesh(&mut self, old: &Arc<PolyMesh>, new: PolyMesh) {
        let new = Arc::new(new);
        for entry in self.parts.values_mut().filter(|e| Arc::ptr_eq(&e.mesh, old)) {
            *entry = Arc::new(CachedPart::new(
                Arc::clone(&new),
                entry.inv.clone(),
                entry.certs,
                entry.overlap.get().copied(),
                entry.self_ix.get().copied(),
            ));
        }
        for node in self.instances.values_mut().flatten().filter(|n| Arc::ptr_eq(&n.mesh, old)) {
            node.mesh = Arc::clone(&new);
        }
        self.revision += 1;
    }

    fn group_path(group: &str) -> String {
        group.split('/').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/")
    }

    /// Set the export origin of a whole group path, including future descendants.
    pub fn set_group_pivot(&mut self, group: &str, pivot: Pivot) -> Result<(), SceneError> {
        let path = Self::group_path(group);
        if path.is_empty() {
            return Err(SceneError::OpFailed("group pivot requires a non-empty path".into()));
        }
        if let Pivot::Point(p) = pivot {
            if p.iter().any(|v| !(*v as f32).is_finite()) {
                return Err(SceneError::OpFailed("group pivot exceeds glTF coordinate range".into()));
            }
        }
        if pivot == Pivot::Origin {
            self.group_pivots.remove(&path);
        } else {
            self.group_pivots.insert(path, pivot);
        }
        self.revision += 1;
        Ok(())
    }

    // A rotated instance can have a tighter box than its transformed prototype AABB.
    // Visit its vertices once and share the result across all interested ancestors.
    fn group_transforms(&self) -> BTreeMap<&str, Trs> {
        let mut frames: BTreeMap<_, _> = self.group_frames.iter()
            .map(|(path, frame)| (path.as_str(), *frame)).collect();
        if self.group_pivots.is_empty() {
            return frames;
        }
        let mut bounds = BTreeMap::new();
        for node in self.placed_nodes() {
            let mut group = node.group;
            let mut placed = None;
            while let Some(path) = group {
                if matches!(self.group_pivots.get(path), Some(Pivot::Base | Pivot::Center)) {
                    let bb = placed.get_or_insert_with(|| {
                        let mut bb = Aabb::empty();
                        for &v in &node.mesh.verts {
                            bb.include(node.trs.apply_point(v));
                        }
                        bb
                    });
                    if bb.is_valid() {
                        let total = bounds.entry(path).or_insert_with(Aabb::empty);
                        total.include(bb.min);
                        total.include(bb.max);
                    }
                }
                group = path.rsplit_once('/').map(|(parent, _)| parent);
            }
        }
        for (path, pivot) in &self.group_pivots {
            let origin = pivot.resolve_bounds(|| bounds.get(path.as_str()).copied().unwrap_or_else(Aabb::empty));
            frames.entry(path.as_str()).or_insert(Trs::IDENTITY).translation = [origin.x, origin.y, origin.z];
        }
        frames
    }

    /// Assign a hierarchical slash-separated group path (e.g. `"pavilion/drum"`) to an existing part
    /// or instance set. Used by glTF scene export to build clean parent/child node hierarchies.
    pub fn set_part_group(&mut self, name: &str, group: impl AsRef<str>) -> Result<(), SceneError> {
        let clean = Self::group_path(group.as_ref());
        let mut found = false;
        if self.parts.contains_key(name) {
            Arc::make_mut(&mut self.consumed_operands).remove(name);
            if clean.is_empty() {
                self.part_groups.remove(name);
            } else {
                self.part_groups.insert(name.to_string(), clean.clone());
            }
            found = true;
        }
        if let Some(list) = self.instances.get_mut(name) {
            let grp_opt = if clean.is_empty() { None } else { Some(clean) };
            for inst in list.iter_mut() {
                inst.group = grp_opt.clone();
            }
            found = true;
        }
        if !found {
            return Err(SceneError::UnknownPart(
                name.to_string(),
                self.part_list_str(),
            ));
        }
        self.revision += 1;
        Ok(())
    }

    /// Look up the hierarchical group path assigned to a named part, if any.
    pub fn part_group(&self, name: &str) -> Option<&str> {
        self.part_groups.get(name).map(String::as_str)
    }

    /// Register a lightweight instanced set sharing ONE `Arc<PolyMesh>` prototype across `transforms`.
    /// Under `strict_manifold`, validates the prototype ONCE (O(1) per instance!).
    pub fn add_instances(
        &mut self,
        name: impl Into<String>,
        mut proto: PolyMesh,
        transforms: Vec<Trs>,
        group: Option<String>,
    ) -> Result<usize, SceneError> {
        self.require_unperturbed_session()?;
        let name = name.into();
        if transforms.is_empty() {
            return Err(SceneError::OpFailed(format!(
                "inst '{name}' requires at least 1 transform"
            )));
        }
        if self.max_faces_per_part > 0 && proto.faces.len() > self.max_faces_per_part {
            return Err(SceneError::OpFailed(format!(
                "instance prototype '{name}' has {} faces, exceeding safety budget ({}); simplify it or raise the limit (sculta eval --max-faces N)",
                proto.faces.len(),
                self.max_faces_per_part
            )));
        }
        crate::uv_place::fill_tiled_uvs(&mut proto);
        let mut inv = MeshInvariants::compute(&proto);
        if inv.boundary_edges == 0 && inv.signed_volume < 0.0 {
            proto.flip_winding();
            inv = MeshInvariants::compute(&proto);
        }
        if self.strict_manifold {
            let _ = Self::validate_strict_solid(&name, "instance prototype", &proto, &inv, false)?;
        }
        let clean_group = group.and_then(|g| {
            let s = Self::group_path(&g);
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        });
        let arc_proto = Arc::new(proto);
        let count = transforms.len();
        let entries: Vec<SceneInstance> = transforms
            .into_iter()
            .enumerate()
            .map(|(i, trs)| SceneInstance {
                name: if count == 1 {
                    name.clone()
                } else {
                    format!("{name}_{i}")
                },
                mesh: Arc::clone(&arc_proto),
                trs,
                group: clean_group.clone(),
            })
            .collect();
        // Check the actual generated names before replacing any existing set.
        for member in &entries {
            let node = &member.name;
            if self.parts.contains_key(node) {
                return Err(SceneError::OpFailed(format!(
                    "inst '{name}' would export a node '{node}', which is already a part. \
                     Pick another name= or rename the part"
                )));
            }
            if let Some(owner) = self.instance_set_with_node(node).filter(|&owner| owner != name) {
                return Err(SceneError::OpFailed(format!(
                    "inst '{name}' would export a node '{node}' already in instance set '{owner}'"
                )));
            }
        }
        self.instances.insert(name, entries);
        self.revision += 1;
        Ok(count)
    }

    /// Every `inst(...)` set by name, with its copies in order.
    pub fn instance_sets(&self) -> impl Iterator<Item = (&str, &[SceneInstance])> {
        self.instances.iter().map(|(name, copies)| (name.as_str(), copies.as_slice()))
    }

    /// Total number of lightweight scene instances currently registered across all instance sets.
    pub fn total_instance_count(&self) -> usize {
        self.instances.values().map(Vec::len).sum()
    }

    // --- High-level modeling commands ---

    pub fn add_box(
        &mut self,
        name: &str,
        sx: f64,
        sy: f64,
        sz: f64,
        at: Vec3,
    ) -> Result<MeshInvariants, SceneError> {
        if !sx.is_finite()
            || !sy.is_finite()
            || !sz.is_finite()
            || sx <= 1e-9
            || sy <= 1e-9
            || sz <= 1e-9
        {
            return Err(SceneError::OpFailed(format!(
                "box requires finite dimensions > 1e-9 (sx={sx}, sy={sy}, sz={sz})"
            )));
        }
        let op = self.next_op();
        let mut m = primitives::make_box(sx, sy, sz, op);
        m.translate(at);
        self.set_part(name, m)
    }

    pub fn add_cyl(
        &mut self,
        name: &str,
        r: f64,
        h: f64,
        segs: usize,
        at: Vec3,
        axis: char,
    ) -> Result<MeshInvariants, SceneError> {
        if !r.is_finite() || !h.is_finite() || r <= 1e-9 || h <= 1e-9 {
            return Err(SceneError::OpFailed(format!(
                "cyl requires positive radius and height (r={r}, h={h})"
            )));
        }
        let op = self.next_op();
        let mut m = primitives::make_cylinder(r, h, segs, op);
        match axis.to_ascii_lowercase() {
            'x' => m.rotate_deg(0.0, 90.0, 0.0),
            'y' => m.rotate_deg(90.0, 0.0, 0.0),
            _ => {}
        }
        m.translate(at);
        self.set_part(name, m)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "public Scene primitive constructor API"
    )]
    pub fn add_cone(
        &mut self,
        name: &str,
        r_bot: f64,
        r_top: f64,
        h: f64,
        segs: usize,
        at: Vec3,
        axis: char,
    ) -> Result<MeshInvariants, SceneError> {
        if !h.is_finite()
            || h <= 1e-9
            || !r_bot.is_finite()
            || !r_top.is_finite()
            || r_bot < 0.0
            || r_top < 0.0
            || r_bot.max(r_top) <= 1e-9
        {
            return Err(SceneError::OpFailed(format!(
                "cone requires positive height and at least one positive radius (r0={r_bot}, r1={r_top}, h={h})"
            )));
        }
        let op = self.next_op();
        let mut m = primitives::make_cone(r_bot, r_top, h, segs, op);
        match axis.to_ascii_lowercase() {
            'x' => m.rotate_deg(0.0, 90.0, 0.0),
            'y' => m.rotate_deg(90.0, 0.0, 0.0),
            _ => {}
        }
        m.translate(at);
        self.set_part(name, m)
    }

    pub fn add_sphere(
        &mut self,
        name: &str,
        r: f64,
        u: usize,
        v: usize,
        at: Vec3,
    ) -> Result<MeshInvariants, SceneError> {
        if !r.is_finite() || r <= 1e-9 {
            return Err(SceneError::OpFailed(format!(
                "sphere requires positive radius (r={r})"
            )));
        }
        let op = self.next_op();
        let mut m = primitives::make_sphere(r, u, v, op);
        m.translate(at);
        self.set_part(name, m)
    }

    pub fn add_torus(
        &mut self,
        name: &str,
        major: f64,
        minor: f64,
        maj_s: usize,
        min_s: usize,
        at: Vec3,
    ) -> Result<MeshInvariants, SceneError> {
        primitives::validate_torus_radii(major, minor).map_err(SceneError::OpFailed)?;
        let op = self.next_op();
        let mut m = primitives::make_torus(major, minor, maj_s, min_s, op);
        m.translate(at);
        self.set_part(name, m)
    }

    pub fn add_revolve(
        &mut self,
        name: &str,
        profile: &[(f64, f64)],
        segs: usize,
        at: Vec3,
    ) -> Result<MeshInvariants, SceneError> {
        let op = self.next_op();
        let (mut m, warning) = primitives::make_revolve_with_warning(profile, segs, op)
            .map_err(SceneError::OpFailed)?;
        m.translate(at);
        let inv = self.set_part(name, m)?;
        if let Some(msg) = warning {
            self.push_warning(msg);
        }
        Ok(inv)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "public Scene primitive constructor API"
    )]
    pub fn add_arc_tube(
        &mut self,
        name: &str,
        center: Vec3,
        rx: f64,
        rz: f64,
        start_deg: f64,
        end_deg: f64,
        tube_r: f64,
        arc_segs: usize,
        ring_segs: usize,
    ) -> Result<MeshInvariants, SceneError> {
        let op = self.next_op();
        let m = primitives::make_arc_tube(
            center, rx, rz, start_deg, end_deg, tube_r, arc_segs, ring_segs, op,
        )
        .map_err(SceneError::OpFailed)?;
        self.set_part(name, m)
    }

    pub fn add_tube(
        &mut self,
        name: &str,
        pts: &[Vec3],
        r: f64,
        ring_segs: usize,
        closed: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let op = self.next_op();
        let m =
            primitives::make_tube(pts, r, ring_segs, closed, op).map_err(SceneError::OpFailed)?;
        self.set_part(name, m)
    }

    pub fn add_extrude_2d(
        &mut self,
        name: &str,
        pts: &[(f64, f64)],
        z0: f64,
        z1: f64,
    ) -> Result<MeshInvariants, SceneError> {
        let op = self.next_op();
        let m = primitives::make_extrude_2d(pts, z0, z1, op).map_err(SceneError::OpFailed)?;
        self.set_part(name, m)
    }

    pub fn boolean_parts(
        &mut self,
        target: &str,
        other: &str,
        op_kind: BoolOp,
        keep_other: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let a = Arc::clone(self.get_part(target)?);
        let a_certs = self.part_certificates_for_arc(target, &a);
        let b = Arc::clone(self.get_part(other)?);
        let op = self.next_op();
        let ((res, certs), events) =
            with_tool_nudge_report(|| boolean_op_certified(&a, a_certs, &b, op_kind, Some(other), op))
                .map_err(SceneError::OpFailed)?;
        let inv = self.set_reported_part(target, res, Some(certs), &events)?;
        if !keep_other && target != other {
            self.parts.remove(other);
            self.part_order.retain(|name| name != other);
        }
        Ok(inv)
    }

    pub fn extrude(
        &mut self,
        target: &str,
        sel: &FaceSelector,
        dist: f64,
        dir: Option<Vec3>,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let (res, events) =
            with_tool_nudge_report(|| ops::extrude_faces(&m, sel, dist, dir, op)).map_err(SceneError::OpFailed)?;
        self.set_reported_part(target, res, None, &events)
    }

    pub fn inset(
        &mut self,
        target: &str,
        sel: &FaceSelector,
        amount: f64,
        depth: f64,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let res = ops::inset_faces(&m, sel, amount, depth, op).map_err(SceneError::OpFailed)?;
        self.set_part(target, res)
    }

    pub fn bevel(
        &mut self,
        target: &str,
        sel: &EdgeSelector,
        width: f64,
        segments: usize,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let ((res, warn), events) =
            with_tool_nudge_report(|| ops::bevel_edges_with_warning(&m, sel, width, segments, op))
                .map_err(SceneError::OpFailed)?;
        let inv = self.set_reported_part(target, res, None, &events)?;
        if let Some(msg) = warn {
            self.push_warning(msg);
        }
        Ok(inv)
    }

    pub fn subsurf(&mut self, target: &str, levels: usize) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        if levels > 4 {
            self.push_warning(format!(
                "subsurf: levels={levels} clamped to 4 (supported range 0..=4)"
            ));
        }
        let res = ops::subsurf_catmull_clark(&m, levels, op);
        self.set_part(target, res)
    }

    pub fn shell(
        &mut self,
        target: &str,
        thickness: f64,
        open_top: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let (res, events) =
            with_tool_nudge_report(|| ops::shell_solid(&m, thickness, open_top, op)).map_err(SceneError::OpFailed)?;
        self.set_reported_part(target, res, None, &events)
    }

    pub fn transform(
        &mut self,
        target: &str,
        translate: Vec3,
        rotate_deg: Vec3,
        scale: Vec3,
    ) -> Result<MeshInvariants, SceneError> {
        if !scale.x.is_finite()
            || !scale.y.is_finite()
            || !scale.z.is_finite()
            || scale.x.abs() <= 1e-9
            || scale.y.abs() <= 1e-9
            || scale.z.abs() <= 1e-9
        {
            return Err(SceneError::OpFailed(format!(
                "scale requires non-zero finite axes (sx={}, sy={}, sz={})",
                scale.x, scale.y, scale.z
            )));
        }
        let mut m = (**self.get_part(target)?).clone();
        if (scale.x - 1.0).abs() > 1e-12
            || (scale.y - 1.0).abs() > 1e-12
            || (scale.z - 1.0).abs() > 1e-12
        {
            m.scale(scale);
        }
        if rotate_deg.len_sq() > 1e-12 {
            m.rotate_deg(rotate_deg.x, rotate_deg.y, rotate_deg.z);
        }
        if translate.len_sq() > 1e-12 {
            m.translate(translate);
        }
        self.set_part(target, m)
    }

    /// Relational placement: place `target` resting on `z = z_val` (min_z aligned).
    pub fn align_bottom_z(
        &mut self,
        target: &str,
        z_val: f64,
    ) -> Result<MeshInvariants, SceneError> {
        let mut m = (**self.get_part(target)?).clone();
        let bb = m.aabb();
        if bb.is_valid() {
            m.translate(Vec3::new(0.0, 0.0, z_val - bb.min.z));
        }
        self.set_part(target, m)
    }

    /// Relational placement: place `target` directly on top of `base` (flush in Z).
    pub fn place_on(&mut self, target: &str, base: &str) -> Result<MeshInvariants, SceneError> {
        let base_bb = self.get_part(base)?.aabb();
        self.align_bottom_z(target, base_bb.max.z)
    }

    pub fn mirror(
        &mut self,
        target: &str,
        axis: char,
        union_with_orig: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let (res, events) =
            with_tool_nudge_report(|| ops::mirror_mesh(&m, axis, union_with_orig, op)).map_err(SceneError::OpFailed)?;
        self.set_reported_part(target, res, None, &events)
    }

    pub fn array_linear(
        &mut self,
        target: &str,
        count: usize,
        step: Vec3,
        union_all: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let (res, events) = with_tool_nudge_report(|| {
            ops::array_linear_bounded(&m, count, step, union_all, self.max_faces_per_part, op)
        })
        .map_err(SceneError::OpFailed)?;
        self.set_reported_part(target, res, None, &events)
    }

    pub fn array_radial(
        &mut self,
        target: &str,
        count: usize,
        union_all: bool,
    ) -> Result<MeshInvariants, SceneError> {
        let m = Arc::clone(self.get_part(target)?);
        let op = self.next_op();
        let (res, events) = with_tool_nudge_report(|| {
            ops::array_radial_ex_bounded(&m, count, 0.0, 'z', union_all, self.max_faces_per_part, op)
        })
        .map_err(SceneError::OpFailed)?;
        self.set_reported_part(target, res, None, &events)
    }

    /// Combine ALL named scene parts into a single `PolyMesh`, preserving every part's materials and colors.
    pub fn merged_scene_mesh(&self) -> Result<PolyMesh, SceneError> {
        self.require_unperturbed_session()?;
        if self.parts.is_empty() && self.instances.is_empty() {
            return Err(SceneError::EmptyScene);
        }
        let mut out: Option<PolyMesh> = None;
        for p in self.parts.values() {
            match &mut out {
                None => out = Some((*p.mesh).clone()),
                Some(acc) => acc.append_mesh(&p.mesh),
            }
        }
        for inst_list in self.instances.values() {
            for inst in inst_list {
                let transformed = inst.trs.transform_mesh(&inst.mesh);
                match &mut out {
                    None => out = Some(transformed),
                    Some(acc) => acc.append_mesh(&transformed),
                }
            }
        }
        out.ok_or(SceneError::EmptyScene)
    }

    /// Return the requested part, or the last modified part (avoiding exporting leaked temp operands).
    pub fn merged_mesh(&self, part_opt: Option<&str>) -> Result<PolyMesh, SceneError> {
        self.require_unperturbed_session()?;
        if let Some(p) = part_opt {
            return Ok((**self.get_part(p)?).clone());
        }
        if let Some(entry) = self.last_part_name().and_then(|last| self.parts.get(last)) {
            return Ok((*entry.mesh).clone());
        }
        self.merged_scene_mesh()
    }

    pub fn export(
        &self,
        path: &Path,
        part_opt: Option<&str>,
    ) -> Result<MeshInvariants, SceneError> {
        self.require_unperturbed_session()?;
        if let Some(p) = part_opt.or_else(|| self.last_part_name()) {
            let entry = self
                .parts
                .get(p)
                .ok_or_else(|| SceneError::UnknownPart(p.to_string(), self.part_list_str()))?;
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("glb")) {
                let bytes = self.export_part_glb_bytes(Some(p))?;
                std::fs::write(path, bytes)
                    .map_err(|e| SceneError::OpFailed(format!("create {}: {e}", path.display())))?;
            } else {
                export_mesh_with_options_named(&entry.mesh, path, &self.glb_options(true), p)
                    .map_err(SceneError::OpFailed)?;
            }
            return Ok(entry.inv.clone());
        }
        let mesh = self.merged_scene_mesh()?;
        export_mesh_with_options(&mesh, path, &self.glb_options(true))
            .map_err(SceneError::OpFailed)?;
        Ok(MeshInvariants::compute(&mesh))
    }

    /// Pieces of low-poly kits that hang in the air or hold on by a corner.
    pub fn loose_pieces(&self) -> Vec<crate::stylized::Loose> {
        let parts: Vec<(&str, &PolyMesh)> = self.parts.iter().map(|(n, p)| (n.as_str(), p.mesh.as_ref())).collect();
        match &self.style {
            Some(style) => crate::stylized::loose_pieces(style, &parts),
            None => crate::stylized::Style::named("village").map(|s| crate::stylized::loose_pieces(&s, &parts)).unwrap_or_default(),
        }
    }

    /// Build a compact (~80-150 token) spatial & topological observation of the scene.
    pub fn observe(
        &self,
        elapsed_ms: f64,
        prev: Option<&BTreeMap<String, MeshInvariants>>,
    ) -> Observation {
        let mut invs = BTreeMap::new();
        let mut warnings = self.eval_warnings.clone();
        if self.boolean_approximate && !warnings.iter().any(|w| w.contains(BOOLEAN_APPROXIMATE_CODE)) {
            warnings.push(format!("{BOOLEAN_APPROXIMATE_CODE}: scene history includes a Boolean with a shifted tool. Individual affected parts are unknown."));
        }
        let mut lines = vec![String::new()];

        let loose = self.loose_pieces();
        warnings.extend(loose.iter().take(8).map(|l| format!("part '{}': {l}", l.part)));
        if loose.len() > 8 {
            warnings.push(format!("... and {} more loose pieces; lint lists them all", loose.len() - 8));
        }
        let mut all_manifold = true;
        let collapse_unchanged = prev.is_some() && self.parts.len() > 2;
        let mut unchanged_names: Vec<&str> = Vec::new();
        // Positions in `lines` of parts with nothing wrong.
        let mut healthy_lines: Vec<usize> = Vec::new();
        for (name, entry) in &self.parts {
            let inv = &entry.inv;
            let mut part_has_issue = false;
            if entry.mesh.faces.is_empty() {
                // Same explanation strict mode gives when it rolls an empty result back (#242).
                all_manifold = false;
                part_has_issue = true;
                warnings.push(format!(
                    "part '{name}' is empty: no geometry is left (for cut/intersect the tool contains the part, \
                     the operands do not overlap, or what remains is thinner than the boolean tolerance)"
                ));
            } else if !inv.watertight
                || !inv.consistent_winding
                || inv.non_manifold_edges > 0
                || inv.nan_verts > 0
                || inv.has_negligible_volume()
            {
                all_manifold = false;
                part_has_issue = true;
                // Repeated observations of an unchanged part should not sort all its edges again.
                let diag = entry.bad_edges.get_or_init(|| {
                    if inv.watertight {
                        None // A negligible volume alone is not an edge defect.
                    } else {
                        crate::boolean::diagnose_bad_edges(&entry.mesh)
                    }
                });
                let mut warning = format!(
                    "part '{name}' invalid solid (WT={} CW={} NM={} B={} vol={:.3e})",
                    inv.watertight,
                    inv.consistent_winding,
                    inv.non_manifold_edges,
                    inv.boundary_edges,
                    inv.volume
                );
                if let Some(diag) = diag {
                    warning.push(' ');
                    warning.push_str(diag);
                }
                warnings.push(warning);
            }
            if inv.components > 1 && inv.components <= 4096 && !crate::stylized::is_kit(&entry.mesh) {
                let ext = entry.mesh.aabb().size();
                let gap = 1e-3 * ext.x.max(ext.y).max(ext.z);
                let groups = crate::boolean::floating_shell_groups(&entry.mesh, gap);
                if groups.len() > 1 {
                    warnings.push(format!(
                        "part '{name}' has {} groups of shells with gaps between them (largest group: {} shells). Floating pieces are intended for scattered props; otherwise join them.",
                        groups.len(),
                        groups[0]
                    ));
                }
            }
            let overlap = entry.overlap_check();
            if overlap == OverlapCheck::Overlap {
                all_manifold = false;
                part_has_issue = true;
                warnings.push(format!(
                    "part '{name}' has overlapping/self-intersecting shells ({} components). {OVERLAP_HINT}",
                    inv.components
                ));
            }
            if overlap == OverlapCheck::Unverified {
                part_has_issue = true;
                warnings.push(format!(
                    "part '{name}': shell overlap check unverified (work budget exceeded; {} shells too densely interleaved to verify)",
                    inv.components
                ));
            }
            if overlap != OverlapCheck::Overlap {
                match entry.self_ix_check() {
                    OverlapCheck::Clear => {}
                    OverlapCheck::Overlap => {
                        all_manifold = false;
                        part_has_issue = true;
                        warnings.push(format!("part '{name}' has a self-intersecting surface (faces pass through each other)"));
                    }
                    OverlapCheck::Unverified => {
                        part_has_issue = true;
                        warnings.push(format!("part '{name}': self-intersection check unverified (work budget exceeded)"));
                    }
                }
            }
            if inv.degenerate_faces > 0 {
                part_has_issue = true;
                warnings.push(format!(
                    "part '{name}' has {} micro-sliver faces",
                    inv.degenerate_faces
                ));
            }
            let part_changed = match prev.and_then(|pm| pm.get(name)) {
                None => true,
                Some(old) => {
                    observed_volume_delta(old.volume, inv.volume) != 0.0
                        || inv.faces != old.faces
                        || inv.verts != old.verts
                        || inv.components != old.components
                        || (0..3).any(|k| {
                            (inv.bbox_min[k] - old.bbox_min[k]).abs() > 1e-5
                                || (inv.bbox_max[k] - old.bbox_max[k]).abs() > 1e-5
                        })
                }
            };
            if collapse_unchanged && !part_changed && !part_has_issue {
                unchanged_names.push(name.as_str());
            } else {
                if !part_has_issue {
                    healthy_lines.push(lines.len());
                }
                lines.push(inv.summary_line(name));
            }
            invs.insert(name.clone(), inv.clone());
        }
        let healthy = healthy_lines.len();
        if self.bounded_text && bounded_len(healthy) < healthy {
            let hidden: BTreeSet<usize> = healthy_lines.split_off(bounded_len(healthy)).into_iter().collect();
            let mut at = 0;
            lines.retain(|_| {
                at += 1;
                !hidden.contains(&(at - 1))
            });
            lines.push(format!(
                "+{} more parts (all WT=ok); inspect(part=\"<name>\") shows one",
                hidden.len()
            ));
        }
        if !unchanged_names.is_empty() {
            const MAX_LISTED: usize = 12;
            let preview = if unchanged_names.len() <= MAX_LISTED {
                unchanged_names.join(", ")
            } else {
                format!(
                    "{}, +{} more",
                    unchanged_names[..MAX_LISTED].join(", "),
                    unchanged_names.len() - MAX_LISTED
                )
            };
            lines.push(format!(
                "unchanged({}): {} (all WT=ok)",
                unchanged_names.len(),
                preview
            ));
        }

        if !self.instances.is_empty() {
            let total_inst = self.total_instance_count();
            let protos = self.instances.len();
            let shown = if self.bounded_text { bounded_len(protos) } else { protos };
            let mut summary: Vec<String> = self
                .instances
                .iter()
                .take(shown)
                .map(|(k, v)| {
                    if let Some(g) = v.first().and_then(|e| e.group.as_deref()) {
                        format!("{k} x{} [{g}]", v.len())
                    } else {
                        format!("{k} x{}", v.len())
                    }
                })
                .collect();
            if shown < protos {
                summary.push(format!("+{} more protos", protos - shown));
            }
            lines.push(format!(
                "instances: {} ({} proto{}: {})",
                total_inst,
                self.instances.len(),
                if self.instances.len() == 1 { "" } else { "s" },
                summary.join(", ")
            ));
        }

        let status = if all_manifold { "OK" } else { "ERR" };
        let inst_suffix = if self.instances.is_empty() {
            String::new()
        } else {
            format!(" insts={}", self.total_instance_count())
        };
        lines[0] = if self.unit == Unit::default() {
            format!(
                "{status} [{elapsed_ms:.2}ms] parts={}{inst_suffix}",
                self.parts.len()
            )
        } else {
            format!(
                "{status} [{elapsed_ms:.2}ms] parts={}{inst_suffix} unit={}",
                self.parts.len(),
                self.unit
            )
        };

        let mut diff_parts = Vec::new();
        if let Some(prev_map) = prev {
            for (name, cur) in &invs {
                if let Some(old) = prev_map.get(name) {
                    let dv = observed_volume_delta(old.volume, cur.volume);
                    let df = cur.faces as i64 - old.faces as i64;
                    if dv != 0.0 || df != 0 {
                        diff_parts.push(format!(
                            "{name}: vol {:+} -> {} | F {df:+}",
                            DisplayVolume(dv),
                            DisplayVolume(cur.volume)
                        ));
                    } else if (0..3).any(|k| {
                        (cur.bbox_min[k] - old.bbox_min[k]).abs() > 1e-5
                            || (cur.bbox_max[k] - old.bbox_max[k]).abs() > 1e-5
                    }) {
                        diff_parts.push(format!(
                            "{name}: bbox=[{:.2},{:.2},{:.2}]..[{:.2},{:.2},{:.2}]",
                            cur.bbox_min[0],
                            cur.bbox_min[1],
                            cur.bbox_min[2],
                            cur.bbox_max[0],
                            cur.bbox_max[1],
                            cur.bbox_max[2],
                        ));
                    }
                } else {
                    diff_parts.push(format!("+{name} (vol={})", DisplayVolume(cur.volume)));
                }
            }
            for old_name in prev_map.keys() {
                if !invs.contains_key(old_name) {
                    diff_parts.push(format!("-{old_name}"));
                }
            }
        }
        let diff = diff_parts.join("; ");
        if !diff.is_empty() {
            let changes = diff_parts.len();
            let shown = if self.bounded_text { bounded_len(changes) } else { changes };
            if shown < changes {
                let first = diff_parts[..shown].join("; ");
                lines.push(format!("diff: {first}; +{} more changes", changes - shown));
            } else {
                lines.push(format!("diff: {diff}"));
            }
        }
        if !warnings.is_empty() {
            lines.push(format!("WARN: {}", warnings.join(" | ")));
        }
        for note in &self.query_notes {
            lines.push(format!("query: {note}"));
        }
        if let Some(sync) = self.sync_status(true) {
            lines.push(sync);
        }

        Observation {
            ok: all_manifold,
            boolean_approximate: self.boolean_approximate,
            elapsed_ms,
            parts: invs,
            diff,
            warnings,
            text: lines.join("\n"),
        }
    }

    /// Return a compact invariant & tag report for a single named part (on-demand drill-down).
    pub fn observe_part(&self, name: &str) -> Result<String, SceneError> {
        let entry = self
            .parts
            .get(name)
            .ok_or_else(|| SceneError::UnknownPart(name.to_string(), self.part_list_str()))?;
        let mut lines = vec![entry.inv.summary_line(name)];
        if self.unit != Unit::default() {
            lines.push(format!("unit={}", self.unit));
        }
        if let Some(sync) = self.sync_status(false) {
            lines.push(sync);
        }
        Ok(lines.join("\n"))
    }

    /// `COPLANAR_FACES` for touching pairs, largest shared area first, at most `MAX_LISTED`.
    fn coplanar_findings(
        &self,
        entries: &[ContactMesh<'_>],
        pairs: &[(usize, usize)],
        contacts: &[Option<(crate::spatial::ContactKind, f64)>],
        findings: &mut Vec<crate::invariants::LintFinding>,
    ) {
        const MAX_LISTED: usize = 5;
        const TRIANGLE_PAIR_BUDGET: usize = 20_000_000;
        let tris: Vec<crate::coplanar::PartTris> =
            entries.iter().map(|_| Default::default()).collect();
        let mut budget = TRIANGLE_PAIR_BUDGET;
        let mut shared = Vec::new();
        for (&(ia, ib), res) in pairs.iter().zip(contacts) {
            let (a, b) = (&entries[ia], &entries[ib]);
            // Disjoint parts share nothing, and instances of one prototype share their colours.
            if matches!(res, Some((crate::spatial::ContactKind::Disjoint, _)))
                || std::ptr::eq(a.source, b.source)
            {
                continue;
            }
            if let Some(found) = crate::coplanar::shared_faces(
                (a.mesh(), a.bounds, &tris[ia]),
                (b.mesh(), b.bounds, &tris[ib]),
                &mut budget,
            ) {
                shared.push((ia, ib, found));
            }
        }
        shared.sort_by(|x, y| y.2.total.total_cmp(&x.2.total));
        let more = shared.len().saturating_sub(MAX_LISTED);
        let listed = shared.len() - more;
        for (n, (ia, ib, s)) in shared.into_iter().take(MAX_LISTED).enumerate() {
            let unit = self.unit;
            let area = if s.total >= 0.01 {
                format!("{:.2}", s.total)
            } else {
                format!("{:.1e}", s.total)
            };
            let dir = s.normal.to_array();
            let facing = match (0..3).find(|&i| dir[i].abs() > 0.9999) {
                Some(i) => format!(
                    "{}{}",
                    if dir[i] > 0.0 { '+' } else { '-' },
                    ['x', 'y', 'z'][i]
                ),
                None => format!("({:.2}, {:.2}, {:.2})", dir[0], dir[1], dir[2]),
            };
            let planes = if s.planes > 1 {
                format!(" on {} planes, largest", s.planes)
            } else {
                " in a plane".to_string()
            };
            // Keep rounding noise from printing as "-0.000".
            let at = s.at.to_array().map(|v| if v.abs() < 5e-4 { 0.0 } else { v });
            let mut message = format!(
                "{area} {unit}2 shared{planes} facing {facing} near ({:.3}, {:.3}, {:.3}); may flicker in real-time renderers (offset one part)",
                at[0], at[1], at[2]
            );
            if more > 0 && n + 1 == listed {
                message.push_str(&format!("; {more} more part pairs not listed"));
            }
            findings.push(crate::invariants::LintFinding {
                severity: crate::invariants::LintSeverity::Warn,
                code: "COPLANAR_FACES".into(),
                part: format!("{}<->{}", entries[ia].name, entries[ib].name),
                message,
            });
        }
        if budget == 0 {
            findings.push(crate::invariants::LintFinding {
                severity: crate::invariants::LintSeverity::Info,
                code: "COPLANAR_FACES".into(),
                part: "scene".into(),
                message: "coplanar check stopped at its triangle-pair budget".into(),
            });
        }
    }

    /// Run deterministic Layer A geometric craftsmanship lint & pairwise assembly contact graph.
    pub fn lint(&self, opts: crate::invariants::LintOptions) -> crate::invariants::LintReport {
        use crate::invariants::{lint_part, LintFinding, LintReport, LintSeverity};
        use crate::spatial::{classify_contact, ContactKind, PartContact};

        let mut findings: Vec<LintFinding> = Vec::new();
        if self.boolean_approximate {
            findings.push(LintFinding {
                severity: LintSeverity::Warn,
                code: BOOLEAN_APPROXIMATE_CODE.into(),
                part: "scene".into(),
                message: "A Boolean used a shifted tool. Its displacement does not bound the output error.".into(),
            });
        }
        let active_parts: Vec<(&String, &Arc<CachedPart>)> = self
            .parts
            .iter()
            .filter(|(name, _)| {
                opts.include_consumed_helpers || !self.consumed_operands.contains(name.as_str())
            })
            .collect();
        let total_parts = active_parts.len();
        let total_objs = total_parts + self.instances.len();
        if total_objs == 0 {
            findings.push(LintFinding {
                severity: LintSeverity::Warn,
                code: "EMPTY_SCENE".into(),
                part: "scene".into(),
                message: "no parts or instances to check".into(),
            });
        }
        for &(name, entry) in &active_parts {
            lint_part(
                name,
                &entry.inv,
                entry.mesh.placement_count,
                || entry.sealed_cavities(),
                total_objs,
                opts,
                &mut findings,
            );
            if crate::stylized::is_kit(&entry.mesh) {
                // A kit is loose shells by design.
                findings.retain(|f| f.part != *name || f.code != "FLOATING_SHELL");
            }
            if let Some(style) = &self.style {
                findings.extend(style.check(&entry.mesh).into_iter().map(|(code, message)| LintFinding {
                    severity: LintSeverity::Warn,
                    code: code.into(),
                    part: name.clone(),
                    message,
                }));
            }
            if entry.inv.is_valid_solid() {
                if entry.overlap_check() == OverlapCheck::Overlap {
                    findings.push(LintFinding {
                        severity: LintSeverity::Warn,
                        code: "OVERLAPPING_SHELLS".into(),
                        part: name.clone(),
                        message: format!(
                            "overlapping multi-shell mesh ({} components overlap; boolean-union or split)",
                            entry.inv.components
                        ),
                    });
                } else if entry.self_ix_check() == OverlapCheck::Overlap {
                    findings.push(LintFinding {
                        severity: LintSeverity::Warn,
                        code: "SELF_INTERSECTION".into(),
                        part: name.clone(),
                        message:
                            "self-intersecting surface (faces of one shell pass through each other)"
                                .into(),
                    });
                }
            }
        }
        findings.extend(self.loose_pieces().into_iter().map(|l| LintFinding {
            severity: LintSeverity::Warn,
            code: l.code().into(),
            message: l.to_string(),
            part: l.part,
        }));
        for (inst_name, list) in &self.instances {
            if let Some(first) = list.first() {
                let inv = MeshInvariants::compute(&first.mesh);
                let cavities = || crate::boolean::count_sealed_cavities(&first.mesh);
                lint_part(
                    inst_name,
                    &inv,
                    first.mesh.placement_count,
                    cavities,
                    total_objs,
                    opts,
                    &mut findings,
                );
                if inv.is_valid_solid() {
                    let overlap = if inv.components > 1 {
                        crate::boolean::check_overlapping_components(&first.mesh)
                    } else {
                        OverlapCheck::Clear
                    };
                    if overlap == OverlapCheck::Overlap {
                        findings.push(LintFinding {
                            severity: LintSeverity::Warn,
                            code: "OVERLAPPING_SHELLS".into(),
                            part: inst_name.clone(),
                            message: format!(
                                "instance prototype has overlapping shells ({} components)",
                                inv.components
                            ),
                        });
                    } else if crate::boolean::check_self_intersections(
                        &first.mesh,
                        crate::boolean::SELF_INTERSECTION_BUDGET,
                    ) == OverlapCheck::Overlap
                    {
                        findings.push(LintFinding {
                            severity: LintSeverity::Warn,
                            code: "SELF_INTERSECTION".into(),
                            part: inst_name.clone(),
                            message: "self-intersecting instance prototype".into(),
                        });
                    }
                }
            }
        }

        let mut entries = Vec::with_capacity(total_parts + self.total_instance_count());
        for &(name, part) in &active_parts {
            entries.push(ContactMesh {
                name,
                source: &part.mesh,
                transform: None,
                bounds: Aabb {
                    min: Vec3::from_array(part.inv.bbox_min),
                    max: Vec3::from_array(part.inv.bbox_max),
                },
                transformed: Default::default(),
            });
        }
        for instances in self.instances.values() {
            let Some(first) = instances.first() else {
                continue;
            };
            let local = first.mesh.aabb();
            for inst in instances {
                entries.push(ContactMesh {
                    name: &inst.name,
                    source: &inst.mesh,
                    transform: (!inst.trs.is_identity()).then_some(inst.trs),
                    bounds: inst.trs.transform_aabb(local),
                    transformed: Default::default(),
                });
            }
        }
        entries.sort_by(|a, b| {
            a.bounds
                .min
                .x
                .total_cmp(&b.bounds.min.x)
                .then_with(|| a.name.cmp(b.name))
        });
        let mut scene_bounds = Aabb::empty();
        for entry in &entries {
            scene_bounds.include(entry.bounds.min);
            scene_bounds.include(entry.bounds.max);
        }
        // `DISJOINT` reporting has to look at every pair the budget allows, so it disables the
        // near-window prune instead of silently listing only the pairs that happened to fall in it.
        let margin = if opts.report_disjoint {
            f64::INFINITY
        } else {
            opts.contact_tolerance.map_or(
                opts.grazing_ratio * scene_bounds.size().len().max(1e-9),
                |t| t.max(1e-12),
            )
        };
        const PAIR_BUDGET: usize = 4096;
        const COUNT_PROBE_LIMIT: usize = 65_536;
        let mut candidate_pairs: Vec<(usize, usize)> = Vec::new();
        let mut skipped = 0u64;
        let mut count_probes = 0;
        let mut truncated = false;
        'pairs: for (i, a) in entries.iter().enumerate() {
            for (offset, b) in entries[i + 1..].iter().enumerate() {
                // After the first skipped candidate, bound the work spent on the
                // diagnostic, including comparisons that reject a pair.
                if skipped > 0 {
                    if count_probes == COUNT_PROBE_LIMIT {
                        truncated = true;
                        break 'pairs;
                    }
                    count_probes += 1;
                }
                if b.bounds.min.x > a.bounds.max.x + margin {
                    break;
                }
                if !opts.report_disjoint && !a.bounds.overlaps(&b.bounds, margin) {
                    continue;
                }
                if candidate_pairs.len() == PAIR_BUDGET {
                    if opts.report_disjoint {
                        // Every unordered pair qualifies, even outside the near window.
                        let n = entries.len() as u64;
                        skipped = n * (n - 1) / 2 - PAIR_BUDGET as u64;
                        break 'pairs;
                    }
                    skipped += 1;
                    continue;
                }
                let j = i + 1 + offset;
                if a.name <= b.name {
                    candidate_pairs.push((i, j));
                } else {
                    candidate_pairs.push((j, i));
                }
            }
        }
        candidate_pairs.sort_by(|&(i1, j1), &(i2, j2)| {
            entries[i1]
                .name
                .cmp(entries[i2].name)
                .then_with(|| entries[j1].name.cmp(entries[j2].name))
        });

        let mut contacts = Vec::new();
        let mut pair_results = Vec::with_capacity(candidate_pairs.len());
        for &(ia, ib) in &candidate_pairs {
            let a = &entries[ia];
            let b = &entries[ib];
            let (kind, dist) = classify_contact(
                a.mesh(),
                b.mesh(),
                opts.grazing_ratio,
                opts.contact_tolerance,
            );
            pair_results.push(Some((kind, dist)));
            if kind != ContactKind::Disjoint || opts.report_disjoint {
                contacts.push(PartContact {
                    a: a.name.into(),
                    b: b.name.into(),
                    kind,
                    min_distance: dist,
                });
            }
            if crate::stylized::is_kit(a.source) && crate::stylized::is_kit(b.source) {
                // Kits stand in each other as their own pieces do: a magazine in its well.
                continue;
            }
            match kind {
                ContactKind::Intersecting => findings.push(LintFinding {
                    severity: LintSeverity::Warn,
                    code: "PART_INTERSECTION".into(),
                    part: format!("{}<->{}", a.name, b.name),
                    message: "parts volumetrically interpenetrate (add clearance or boolean-union)".into(),
                }),
                ContactKind::NearGap => findings.push(LintFinding {
                    severity: LintSeverity::Warn,
                    code: "GRAZING_GAP".into(),
                    part: format!("{}<->{}", a.name, b.name),
                    message: format!(
                        "unintended micro-gap (min_dist={dist:.5}); seat flush with on()/align() or widen clearance"
                    ),
                }),
                ContactKind::FlushContact | ContactKind::Disjoint => {}
            }
        }
        self.coplanar_findings(&entries, &candidate_pairs, &pair_results, &mut findings);
        if skipped > 0 {
            let counts = if truncated {
                format!("{PAIR_BUDGET} candidate pairs checked, at least {skipped} skipped")
            } else {
                let total = PAIR_BUDGET as u64 + skipped;
                format!("{PAIR_BUDGET} of {total} candidate pairs checked, {skipped} skipped")
            };
            findings.push(LintFinding {
                severity: LintSeverity::Warn,
                code: "CONTACT_CHECK_INCOMPLETE".into(),
                part: "scene".into(),
                message: format!("contact check reached its pair budget ({counts})"),
            });
        }

        LintReport {
            clean: findings.is_empty(),
            findings,
            contacts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glb_instance_of_a_part_takes_the_scene_default_smoothing() {
        // `flat()` for the scene: the part and its `inst()` copy must share one flat mesh.
        let mut s = Scene::new();
        s.export_settings.smooth_deg = Some(0.0);
        s.set_part("body", crate::primitives::make_cylinder(5.0, 10.0, 12, 0))
            .unwrap();
        let proto = crate::primitives::make_cylinder(5.0, 10.0, 12, 0);
        s.add_instances("copy", proto, vec![Trs::from_translation(Vec3::new(30.0, 0.0, 0.0))], None)
            .unwrap();
        let glb = s.export_scene_glb_bytes(true).unwrap();
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
        // Before the fix the copy kept the default (smooth) shading, so it needed a second mesh.
        assert_eq!(json["meshes"].as_array().unwrap().len(), 1, "{json}");
    }

    #[test]
    fn lint_tells_a_sealed_void_from_an_inside_out_shell_outside_the_body() {
        let body = crate::primitives::make_box(2.0, 2.0, 2.0, 0);
        let mut void = crate::primitives::make_box(1.0, 1.0, 1.0, 0);
        void.flip_winding();
        let mut hollow = body.clone();
        hollow.append_mesh(&void);
        // Same inward-facing shell, but outside the body: no material around it, so not a void.
        let mut stray = body;
        void.translate(Vec3::new(5.0, 0.0, 0.0));
        stray.append_mesh(&void);
        for (mesh, floating) in [(hollow, false), (stray, true)] {
            let mut s = Scene::new();
            s.set_part("p", mesh).unwrap();
            let report = s.lint(crate::invariants::LintOptions::default());
            assert_eq!(
                report.findings.iter().any(|f| f.code == "FLOATING_SHELL"),
                floating,
                "{:?}",
                report.findings
            );
        }
    }

    #[test]
    fn cached_part_persists_across_snapshots_and_unverified_still_checks_self_ix() {
        let mut s = Scene::new();
        s.strict_manifold = true;
        s.add_box("a", 2.0, 2.0, 2.0, Vec3::ZERO).unwrap();
        let entry_ptr = Arc::clone(s.parts.get("a").unwrap());
        assert_eq!(entry_ptr.overlap.get(), Some(&OverlapCheck::Clear));
        assert_eq!(entry_ptr.self_ix.get(), Some(&OverlapCheck::Clear));

        s.checkpoint("v1");
        s.add_box("a", 4.0, 4.0, 4.0, Vec3::ZERO).unwrap();
        assert!(!Arc::ptr_eq(&entry_ptr, s.parts.get("a").unwrap()));
        s.rollback("v1").unwrap();
        assert!(Arc::ptr_eq(&entry_ptr, s.parts.get("a").unwrap()));

        // Simulate an Unverified multi-shell overlap alongside a self-intersecting single shell:
        // observe() must NOT skip self_ix_check() when overlap is Unverified.
        let mut m = primitives::make_box(2.0, 2.0, 2.0, 1);
        let corner = m
            .verts
            .iter()
            .position(|v| v.x > 0.0 && v.y > 0.0 && v.z > 0.0)
            .unwrap();
        m.verts[corner] = Vec3::new(-3.0, -3.0, -0.2);
        let inv = MeshInvariants::compute(&m);
        let entry = Arc::new(CachedPart::new(
            Arc::new(m),
            inv,
            (false, false),
            Some(OverlapCheck::Unverified),
            None,
        ));
        let mut s2 = Scene::new();
        s2.parts.insert("bad".into(), entry);
        let obs = s2.observe(1.0, None);
        assert!(
            !obs.ok,
            "self-intersection must mark ok=false even when overlap is Unverified"
        );
        assert!(
            obs.text.starts_with("ERR [1.00ms]"),
            "obs.text={}",
            obs.text
        );
        assert!(
            obs.warnings.iter().any(|w| w.contains("unverified")),
            "{:?}",
            obs.warnings
        );
        assert!(
            obs.warnings.iter().any(|w| w.contains("self-intersecting")),
            "{:?}",
            obs.warnings
        );
        assert_eq!(
            s2.parts.get("bad").unwrap().self_ix.get(),
            Some(&OverlapCheck::Overlap),
            "self_ix result should be cached after observe()"
        );
    }

    #[test]
    fn linear_operator_invariance_and_scene_lint_hardening() {
        // 1. Negative-determinant Trs::transform_mesh preserves outward winding & positive signed volume
        let base = primitives::make_box(2.0, 3.0, 4.0, 1);
        let refl = Trs {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [-1.0, 1.0, 1.0],
        };
        let reflected = refl.transform_mesh(&base);
        let inv_refl = MeshInvariants::compute(&reflected);
        assert!(inv_refl.watertight && inv_refl.consistent_winding);
        assert!((reflected.signed_volume() - 24.0).abs() < 1e-9);

        // 2. Axis-aligned box wall-thickness extraction (zero-direction ray_hits_aabb NaN safety)
        //    and ULP-safe interpolated wall_p01 on <100-face meshes
        let feats = extract_features(&base);
        let wt = feats
            .wall_thickness
            .expect("box should report wall thickness");
        assert!(
            wt.min.is_finite() && (wt.min - 2.0).abs() < 1e-4,
            "wt={wt:?}"
        );
        assert!(wt.p01 >= wt.min && wt.p01 <= wt.median && (wt.median - 3.0).abs() < 1e-4);

        // 3. Micrometer-scale GLB/STL/OBJ import round-trip without weld collapse
        let um_box = primitives::make_box(50.0, 40.0, 30.0, 1);
        let glb =
            crate::export::write_glb_bytes_with_unit(&um_box, true, Unit::Micrometer).unwrap();
        let re_glb = crate::import::read_glb_bytes(&glb).unwrap();
        let inv_glb = MeshInvariants::compute(&re_glb);
        let expected_m3 = 50e-6 * 40e-6 * 30e-6;
        assert!(inv_glb.watertight && ((inv_glb.volume - expected_m3) / expected_m3).abs() < 1e-3);

        let tiny_m = primitives::make_box(5e-5, 4e-5, 3e-5, 1);
        let stl = crate::export::write_stl_binary_bytes(&tiny_m).unwrap();
        let re_stl = crate::import::read_stl_bytes(&stl).unwrap();
        let inv_stl = MeshInvariants::compute(&re_stl);
        assert!(inv_stl.watertight && ((inv_stl.volume - expected_m3) / expected_m3).abs() < 1e-3);

        // 4. Rigid move emits bbox delta in observe().diff
        let mut s = Scene::new();
        s.add_box("b", 2.0, 2.0, 2.0, Vec3::ZERO).unwrap();
        let prev = s.invariants_map();
        s.transform("b", Vec3::new(5.0, 0.0, 0.0), Vec3::ZERO, Vec3::splat(1.0))
            .unwrap();
        let obs = s.observe(0.1, Some(&prev));
        assert!(obs.diff.contains("b: bbox="), "diff={}", obs.diff);

        // 5. Scene::lint catches non-strict SELF_INTERSECTION
        let mut s_self = Scene::new();
        let mut bad_m = primitives::make_box(2.0, 2.0, 2.0, 1);
        let c = bad_m
            .verts
            .iter()
            .position(|v| v.x > 0.0 && v.y > 0.0 && v.z > 0.0)
            .unwrap();
        bad_m.verts[c] = Vec3::new(-3.0, -3.0, -0.2);
        s_self.set_part("self_ix", bad_m).unwrap();
        let rep_self = s_self.lint(crate::invariants::LintOptions::default());
        assert!(rep_self
            .findings
            .iter()
            .any(|f| f.code == "SELF_INTERSECTION"));
    }

    #[test]
    fn checkpoint_rollback_latest_and_fifo_eviction() {
        let mut s = Scene::new();
        assert!(matches!(
            s.rollback_latest(),
            Err(SceneError::NoCheckpoints)
        ));

        s.add_box("p", 1.0, 1.0, 1.0, Vec3::ZERO).unwrap();
        s.checkpoint("before");
        s.add_box("q", 2.0, 2.0, 2.0, Vec3::ZERO).unwrap();
        s.checkpoint("middle");
        s.add_box("r", 3.0, 3.0, 3.0, Vec3::ZERO).unwrap();

        assert_eq!(s.latest_checkpoint_tag(), Some("middle"));
        let tag = s.rollback_latest().unwrap();
        assert_eq!(tag, "middle");
        assert_eq!(s.part_names(), vec!["p".to_string(), "q".to_string()]);

        // Re-saving an existing tag moves it to the most-recent position.
        s.checkpoint("before");
        assert_eq!(s.latest_checkpoint_tag(), Some("before"));

        // Aborted transactions restore checkpoint recency order too.
        let tx = s.begin_transaction();
        s.checkpoint("transient");
        assert_eq!(s.latest_checkpoint_tag(), Some("transient"));
        s.abort_transaction(tx);
        assert_eq!(s.latest_checkpoint_tag(), Some("before"));

        // Eviction drops the oldest saved checkpoint (not alphabetically first).
        let mut s_evict = Scene::new();
        s_evict.add_box("p", 1.0, 1.0, 1.0, Vec3::ZERO).unwrap();
        s_evict.checkpoint("zzz_oldest");
        for i in 0..64 {
            s_evict.checkpoint(&format!("ckpt_{i:02}"));
        }
        assert!(matches!(
            s_evict.rollback("zzz_oldest"),
            Err(SceneError::UnknownCheckpoint(_, _))
        ));
        assert!(s_evict.rollback("ckpt_00").is_ok());
        assert_eq!(s_evict.latest_checkpoint_tag(), Some("ckpt_63"));
    }
}
