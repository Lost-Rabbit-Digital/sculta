//! sculta-core: Headless, transactional, agent-native 3D polyhedral modeling kernel.
//!
//! Designed around:
//! - Double-precision polyhedral meshes with persistent topological lineage/tags
//! - Semantic & geometric selectors (zero reliance on fragile integer indices)
//! - Tolerance-guided BVH-localized CSG booleans with coplanar tie-breaking, repair, and perturbation retry
//! - Catmull-Clark subdivision, polyhedral bevel, extrude, inset, revolve, sweep, shell, solidify, deformers
//! - Copy-on-write (Arc) transactional snapshots/rollback and automatic topological invariants
//! - Compact (~100-token) spatial/topological observation & delta channel
//! - Native binary GLB (glTF 2.0 Y-up), analytic B-Rep STEP AP214, 3MF, OBJ, and binary STL export
//! - A scene-level model length unit (default metre) that unit-aware exporters (3MF, STEP, GLB) honour

pub mod analytic;
pub mod boolean;
#[doc(hidden)]
pub mod bvh4;
mod cdt;
mod coplanar;
pub mod curves;
pub mod deform;
pub mod drawing;
pub mod export;
pub mod export_opts;
pub mod features;
pub mod fracture;
pub mod fs_roots;
pub mod hull;
pub mod import;
pub mod instancing;
pub mod invariants;
pub mod joints;
#[cfg(feature = "layers")]
mod layer_bake;
mod layer_presets;
pub mod layers;
#[cfg(feature = "lettering")]
pub mod lettering;
#[cfg(feature = "layers")]
mod mark_bake;
pub mod marks;
pub mod math;
pub mod map_files;
pub mod mesh;
pub mod motion;
pub mod ops;
pub mod ornament;
pub mod paint;
pub mod primitives;
pub mod remesh;
pub mod retopo;
pub mod retopo_clean;
pub mod render;
pub mod rig;
pub mod rig_export;
mod rig_join;
pub mod retarget;
pub mod rig_import;
pub mod rig_morph;
pub mod bone_names;
pub mod scene;
pub mod sdf;
pub mod selector;
#[cfg(feature = "layers")]
pub mod shape_mesh;
pub(crate) mod simd;
pub mod spatial;
pub mod step_brep;
pub mod stylized;
pub mod survey;
pub mod terrain;
pub mod units;
pub mod uv;
pub mod uv_place;
pub mod uv_policy;

pub use analytic::{AnalyticSurface, SurfaceRef, MIN_ANALYTIC_CURVED_SEGS};
pub use export_opts::{ExportSettings, GlbOptions};
pub use features::{CylindricalFeature, MeshFeatures, PlanarRegion, WallThicknessReport};
pub use invariants::{LintFinding, LintOptions, LintProfile, LintReport, LintSeverity, MeshInvariants};
pub use mesh::{DecalAnchor, Face, LineageId, Material, Pivot, PolyMesh, Tag, TangentMode, Texture, TextureAlpha};
pub use rig_join::{halves, overlapping_islands, GameReady, MAX_ATLAS_SIZE};
pub use scene::{Observation, Scene, SceneError, SceneMarker};
pub use selector::{EdgeSelector, FaceSelector};
pub use spatial::{ClearanceReport, ContactKind, PartContact, SectionReport};
pub use units::Unit;
