//! Render animated shots from Sculta models: load once, then render every frame
//! of a camera track (with keyed part transforms) in one process.
//!
//! The renderer is a CPU visibility-buffer rasteriser: each frame first records,
//! per pixel, the nearest triangle and its barycentrics, then shades what is
//! visible, sharing colours between sub-frames (`reuse`). Frames render in
//! parallel; with more threads than frames, each frame is split into bands.
//! The photoreal style path traces the same scene instead (`path`).

pub mod atmos;
mod decal;
mod cache;
#[cfg(feature = "cook")]
pub mod cook;
mod denoise;
pub mod eye;
mod fibre;
pub mod fight;
pub mod flesh;
pub mod fuzz;
pub mod human;
pub mod light;
pub mod lineup;
pub mod lowpoly;
pub mod keys;
pub mod math;
pub mod particles;
mod path;
mod pit;
pub mod overlay;
pub mod photoreal;
pub mod post;
pub mod ps1;
mod reuse;
mod smear;
mod swing;
pub mod sheet;
pub mod shot;
pub mod sprite;
pub mod skin;
pub mod speech;
pub mod strands;
pub mod sky;
pub mod tex;
pub mod timing;
mod trace;

use math::{add, cross, dot, norm, scale, sub, Xform, V3};
use sculta_core::mesh::PolyMesh;
use shot::Shot;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use timing::{Stage, Timings};

/// One shaded material, in linear RGB.
#[derive(Clone, Debug)]
pub struct Mat {
    pub name: String,
    pub base: V3,
    pub alpha: f32,
    pub metallic: f32,
    pub roughness: f32,
    pub emissive: V3,
    /// The glTF's emissive strength, already part of `emissive`; scales an emissive map from a `textures` folder.
    pub emissive_strength: f32,
    /// An emissive image (from the glTF or a `textures` folder) multiplied into `emissive`, with its bytes' hash.
    pub emissive_map: Option<std::sync::Arc<(tex::Mipped, u64)>>,
    pub double_sided: bool,
    pub maps: Option<std::sync::Arc<tex::PbrMaps>>,
    pub procedural: Option<shot::Procedural>,
    /// The model's own normal and metallic-roughness images (photoreal style).
    pub relief: Option<std::sync::Arc<tex::PbrMaps>>,
    /// Photo textures tiled over the surface, bottom one first.
    pub tiles: Vec<(shot::Tile, std::sync::Arc<tex::PbrMaps>)>,
    pub fade: Option<shot::Fade>,
    pub wear: Option<shot::Wear>,
    pub contours: Option<shot::Contours>,
    pub alpha_mode: AlphaMode,
    /// Share of light that goes through rather than being scattered back: glass (photoreal style).
    pub transmission: f32,
    /// Index of refraction (photoreal style).
    pub ior: f32,
    /// Skin that light wanders through (photoreal style).
    pub flesh: Option<std::sync::Arc<flesh::Flesh>>,
    /// Short fibres standing on it (default style).
    pub fuzz: Option<fuzz::Fuzz>,
}

/// How a material uses its base colour image's alpha (glTF `alphaMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum AlphaMode {
    #[default]
    Opaque,
    /// Holes where the image's alpha is below this; solid elsewhere.
    Mask(f32),
    /// Blended by the image's alpha.
    Blend,
}

impl Mat {
    /// The base colour image's alpha, where the material uses it.
    pub(crate) fn alpha_map(&self) -> Option<&tex::Mipped> {
        match self.alpha_mode {
            AlphaMode::Opaque => None,
            _ => self.maps.as_ref()?.alpha.as_ref(),
        }
    }

    /// Drawn in the sorted, blended pass rather than the opaque one.
    pub fn is_translucent(&self) -> bool {
        self.alpha < 0.995 || self.fade.is_some() || (self.alpha_mode == AlphaMode::Blend && self.alpha_map().is_some())
    }
}

/// An image embedded in a glTF, as its bytes, base colour maps and emissive map, each decoded on first use.
type Embedded = (std::sync::Arc<[u8]>, Option<std::sync::Arc<tex::PbrMaps>>, Option<std::sync::Arc<(tex::Mipped, u64)>>);

/// A part ready to draw: unwelded corners (3 per triangle) in model space.
#[derive(Clone, Default)]
pub struct Part {
    pub name: String,
    pub group: Option<String>,
    pub pos: Vec<V3>,
    pub nrm: Vec<V3>,
    pub uv: Vec<[f32; 2]>,
    /// Per corner: linear vertex colour (glTF `COLOR_0`), multiplied into the base
    /// colour. Empty when the mesh has none.
    pub col: Vec<V3>,
    /// Per triangle: unit tangent along +U, with the bitangent's handedness in the sign of `tan_w`.
    pub tan: Vec<V3>,
    pub tan_w: Vec<f32>,
    /// Per triangle: UV units per metre (for picking a mip level).
    pub uv_density: Vec<f32>,
    /// Material index per triangle, into `Scene::mats`.
    pub tri_mat: Vec<u32>,
    pub center: V3,
    pub radius: f32,
    /// Model-space bounds.
    pub lo: V3,
    pub hi: V3,
    /// Where the corners are when the part is not posed, for skin that stretches (photoreal style) and for `fuzz`.
    pub rest: Option<std::sync::Arc<Vec<V3>>>,
    /// Per triangle of a part with skin: whether it lines a hollow, see [`flesh`].
    pub hollow: Option<std::sync::Arc<Vec<bool>>>,
}

#[derive(Clone)]
pub struct Scene {
    /// Shared, so a copy of the scene shares every part it does not change.
    pub parts: Vec<std::sync::Arc<Part>>,
    pub mats: Vec<Mat>,
    pub sky: sky::Sky,
    /// The sky image file's contents, hashed (0 without one).
    pub sky_hash: u64,
    /// Parts that an animation clip re-poses every frame.
    pub posed: Vec<skin::Posed>,
    /// Strands of hair and eyes (photoreal style).
    pub grooms: Vec<std::sync::Arc<strands::Groom>>,
    pub eyes: Vec<eye::Eye>,
    /// Per particle emitter: the pictures its puffs are drawn with.
    pub sheets: Vec<Option<std::sync::Arc<particles::Sheet>>>,
    /// The contents of the files those came from, hashed (0 without any).
    pub sheet_hash: u64,
}

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Images a glTF carries, decoded once however many materials share them.
#[derive(Default)]
pub(crate) struct Embeds {
    decoded: Vec<Embedded>,
}

impl Embeds {
    fn slot(&mut self, data: &std::sync::Arc<[u8]>) -> &mut Embedded {
        let i = match self.decoded.iter().position(|d| std::sync::Arc::ptr_eq(&d.0, data)) {
            Some(i) => i,
            None => {
                self.decoded.push((std::sync::Arc::clone(data), None, None));
                self.decoded.len() - 1
            }
        };
        &mut self.decoded[i]
    }

    /// A base colour map; `owner` and `label` name it in a warning if it cannot be decoded.
    pub(crate) fn base(&mut self, owner: &str, label: &str, data: &std::sync::Arc<[u8]>) -> Option<std::sync::Arc<tex::PbrMaps>> {
        let d = self.slot(data);
        if d.1.is_none() {
            match tex::PbrMaps::embedded(data) {
                Ok(mut m) => {
                    m.source = Some(std::sync::Arc::clone(data));
                    d.1 = Some(std::sync::Arc::new(m));
                }
                Err(e) => eprintln!("WARN: {owner}: embedded image `{label}` skipped: {e}"),
            }
        }
        d.1.clone()
    }

    /// An emissive map, with a hash of its bytes for frame keys.
    pub(crate) fn emissive(&mut self, owner: &str, label: &str, data: &std::sync::Arc<[u8]>) -> Option<std::sync::Arc<(tex::Mipped, u64)>> {
        let d = self.slot(data);
        if d.2.is_none() {
            match sky::decode_image(data, false) {
                Ok(img) => {
                    let mut h = keys::Fnv::default();
                    h.bytes(data);
                    d.2 = Some(std::sync::Arc::new((tex::Mipped::new(img), h.finish())));
                }
                Err(e) => eprintln!("WARN: {owner}: embedded image `{label}` skipped: {e}"),
            }
        }
        d.2.clone()
    }
}

fn to_v3(p: sculta_core::math::Vec3) -> V3 {
    [p.x as f32, p.y as f32, p.z as f32]
}

impl Scene {
    pub fn new() -> Self {
        Scene { parts: Vec::new(), mats: Vec::new(), sky: sky::Sky::flat([0.0; 3]), sky_hash: 0, posed: Vec::new(), grooms: Vec::new(), eyes: Vec::new(), sheets: Vec::new(), sheet_hash: 0 }
    }

    /// Add a mesh as a part. Smooth corner normals follow the mesh's `smooth_angle_deg`.
    pub fn add_mesh(&mut self, name: &str, group: Option<String>, mesh: &PolyMesh) {
        let mat_base = self.mats.len() as u32;
        let mut images = Embeds::default();
        for m in &mesh.materials {
            let em = m.emissive_strength.max(0.0);
            let maps = m.base_color_tex.as_ref().and_then(|t| images.base(name, &t.name, &t.data));
            let emissive_map = m.emissive_tex.as_ref().and_then(|t| images.emissive(name, &t.name, &t.data));
            self.mats.push(Mat {
                name: m.name.clone(),
                base: [m.color[0], m.color[1], m.color[2]].map(srgb_to_linear),
                alpha: m.color[3].clamp(0.0, 1.0),
                metallic: m.metallic,
                roughness: m.roughness,
                emissive: m.emissive.map(|c| srgb_to_linear(c) * em),
                emissive_strength: em,
                emissive_map,
                double_sided: m.double_sided,
                maps,
                procedural: None,
                tiles: Vec::new(),
                relief: None,
                fade: None,
                wear: None,
                contours: None,
                alpha_mode: AlphaMode::Opaque,
                transmission: m.transmission.clamp(0.0, 1.0),
                ior: m.ior.max(1.0),
                flesh: None,
                fuzz: None,
            });
        }
        if mesh.materials.is_empty() {
            self.mats.push(Mat {
                name: "default".into(),
                base: [0.6, 0.62, 0.66],
                alpha: 1.0,
                metallic: 0.0,
                roughness: 0.6,
                emissive: [0.0; 3],
                emissive_strength: 1.0,
                emissive_map: None,
                double_sided: false,
                maps: None,
                procedural: None,
                tiles: Vec::new(),
                relief: None,
                fade: None,
                wear: None,
                contours: None,
                alpha_mode: AlphaMode::Opaque,
                transmission: 0.0,
                ior: 1.5,
                flesh: None,
                fuzz: None,
            });
        }
        let nmat = mesh.materials.len().max(1) as u32;
        let corner = mesh.smooth_angle_deg.map(|_| mesh.compute_corner_normals_flat());
        let painted = mesh.faces.iter().any(|f| !f.colors.is_empty());
        let mut part = Part {
            name: name.to_string(),
            group,
            pos: Vec::new(),
            nrm: Vec::new(),
            uv: Vec::new(),
            col: Vec::new(),
            tan: Vec::new(),
            tan_w: Vec::new(),
            uv_density: Vec::new(),
            tri_mat: Vec::new(),
            center: [0.0; 3],
            radius: 0.0,
            lo: [0.0; 3],
            hi: [0.0; 3],
            rest: None,
            hollow: None,
        };
        for (fi, f) in mesh.faces.iter().enumerate() {
            let fnrm = to_v3(mesh.face_normal(fi));
            if dot(fnrm, fnrm) < 1e-20 {
                continue;
            }
            let has_uv = f.uvs.len() == f.verts.len();
            for c in mesh.triangulate_face_corners(fi) {
                for &ci in &c {
                    part.pos.push(to_v3(mesh.verts[f.verts[ci]]));
                    let n = corner.as_ref().map_or(fnrm, |(all, off)| to_v3(all[off[fi] + ci]));
                    part.nrm.push(n);
                    part.uv.push(if has_uv { f.uvs[ci] } else { [0.0; 2] });
                    if painted {
                        // Faces keep display sRGB; shading wants linear. Unpainted faces stay white.
                        let c = f.colors.get(ci).map_or([1.0; 3], |c| [c[0], c[1], c[2]].map(srgb_to_linear));
                        part.col.push(c);
                    }
                }
                part.tri_mat.push(mat_base + (f.mat_id as u32).min(nmat - 1));
                let k = part.pos.len() - 3;
                let (t, w, d) = tri_tangent(&part.pos[k..k + 3], &part.uv[k..k + 3], fnrm);
                part.tan.push(t);
                part.tan_w.push(w);
                part.uv_density.push(d);
            }
        }
        if part.pos.is_empty() {
            return;
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for p in &part.pos {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        part.center = scale(add(lo, hi), 0.5);
        part.lo = lo;
        part.hi = hi;
        part.radius = math::len(sub(hi, part.center));
        self.parts.push(std::sync::Arc::new(part));
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

/// Work out a part's tangents and bounds again after its corners moved.
pub(crate) fn refresh(part: &mut Part) {
    for (t, c) in part.pos.chunks_exact(3).enumerate() {
        let n = norm(cross(sub(c[1], c[0]), sub(c[2], c[0])));
        let (tan, w, d) = tri_tangent(c, &part.uv[3 * t..3 * t + 3], n);
        part.tan[t] = tan;
        part.tan_w[t] = w;
        part.uv_density[t] = d;
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in &part.pos {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    part.center = scale(add(lo, hi), 0.5);
    part.lo = lo;
    part.hi = hi;
    part.radius = math::len(sub(hi, part.center));
}

/// Tangent along +U, bitangent handedness and UV density of one triangle.
fn tri_tangent(p: &[V3], uv: &[[f32; 2]], n: V3) -> (V3, f32, f32) {
    let (e1, e2) = (sub(p[1], p[0]), sub(p[2], p[0]));
    let (du1, dv1) = (uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]);
    let (du2, dv2) = (uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]);
    let det = du1 * dv2 - du2 * dv1;
    let area = math::len(cross(e1, e2));
    let density = if area > 1e-12 { (det.abs() / area).sqrt() } else { 0.0 };
    if det.abs() < 1e-12 {
        let helper = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
        return (norm(cross(helper, n)), 1.0, density);
    }
    let r = 1.0 / det;
    let t = scale(sub(scale(e1, dv2), scale(e2, dv1)), r);
    let b = scale(sub(scale(e2, du1), scale(e1, du2)), r);
    // Gram-Schmidt against the face normal.
    let t = norm(sub(t, scale(n, dot(n, t))));
    let w = if dot(cross(n, t), b) < 0.0 { -1.0 } else { 1.0 };
    (t, w, density)
}

fn seg_dist(p: V3, a: V3, b: V3) -> f32 {
    let ab = sub(b, a);
    let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-12)).clamp(0.0, 1.0);
    math::len(sub(p, add(a, scale(ab, t))))
}

/// Each material's alpha mode: the model's glTF `alphaMode` and `alphaCutoff`,
/// unless the shot's `materials` say otherwise.
fn set_alpha_modes(mats: &mut [Mat], shot: &Shot, path: &Path) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let gltf = skin::materials(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    for mat in mats {
        // The two loaders' names for a material without one.
        let own = gltf.iter().find(|g| g["name"].as_str().map_or(matches!(&*mat.name, "default" | "imported_mat"), |n| n == mat.name));
        let o = shot.materials.get(&mat.name);
        let mode = o.and_then(|o| o.alpha_mode.as_deref()).map(str::to_ascii_uppercase);
        mat.alpha_mode = match mode.as_deref().or_else(|| own.and_then(|g| g["alphaMode"].as_str())) {
            Some("MASK") => {
                let cutoff = o.and_then(|o| o.alpha_cutoff).unwrap_or_else(|| own.and_then(|g| g["alphaCutoff"].as_f64()).map_or(0.5, |c| c as f32));
                // The image's alpha is multiplied by the factor's before the cut.
                let factor = own.and_then(|g| g["pbrMetallicRoughness"]["baseColorFactor"][3].as_f64()).map_or(1.0, |a| a as f32);
                AlphaMode::Mask(cutoff / factor.max(1e-6))
            }
            Some("BLEND") => AlphaMode::Blend,
            _ => AlphaMode::Opaque,
        };
    }
    Ok(())
}

/// Give the `MASK` and `BLEND` materials their embedded images' alpha.
fn keep_embedded_alpha(mats: &mut [Mat]) -> Result<(), String> {
    let mut done = std::collections::HashMap::new();
    for mat in mats.iter_mut().filter(|m| m.alpha_mode != AlphaMode::Opaque) {
        let Some(maps) = mat.maps.clone() else { continue };
        let Some(source) = &maps.source else { continue };
        let kept = match done.entry(std::sync::Arc::as_ptr(source)) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(maps.cut_out().map_err(|e| format!("material {}: {e}", mat.name))?.map(std::sync::Arc::new))
            }
        };
        if let Some(kept) = kept {
            mat.maps = Some(std::sync::Arc::clone(kept));
        }
    }
    Ok(())
}

/// Load every model the shot names (relative to `root`) and apply its cull rules.
pub fn load_scene(shot: &Shot, root: &Path) -> Result<Scene, String> {
    load_scene_as(shot, root, false)
}

/// As [`load_scene`]. Or, `at_rest`, only the models: each whole, as its file has it rather than
/// as a clip poses it, with its own normals and all its images.
fn load_scene_as(shot: &Shot, root: &Path, at_rest: bool) -> Result<Scene, String> {
    let mut scene = Scene::new();
    let bg = shot.background.map(srgb_to_linear);
    scene.sky = match &shot.world {
        Some(w) => sky::Sky::build(w, bg, root, shot.frames[0] as f32)?,
        None => sky::Sky::flat(bg),
    };
    if let Some(img) = shot.world.as_ref().and_then(|w| w.image.as_ref()) {
        scene.sky_hash = keys::file_hash(&root.join(img));
    }
    let mut read: Vec<(&shot::PuffSheet, std::sync::Arc<particles::Sheet>)> = Vec::new();
    for (i, e) in shot.particles.iter().enumerate() {
        let sheet = match &e.sheet {
            None => None,
            Some(s) => Some(match read.iter().find(|r| r.0.image == s.image && r.0.grid == s.grid) {
                Some(r) => std::sync::Arc::clone(&r.1),
                None => {
                    let path = root.join(&s.image);
                    let sheet = std::sync::Arc::new(particles::Sheet::load(&path, s.grid).map_err(|e| format!("particles {i}: {e}"))?);
                    scene.sheet_hash = scene.sheet_hash.rotate_left(7) ^ keys::file_hash(&path);
                    read.push((s, std::sync::Arc::clone(&sheet)));
                    sheet
                }
            }),
        };
        scene.sheets.push(sheet);
    }
    // Texture sets to read, by directory, pattern, material, AO and alpha flags, and the materials that use each.
    type TexKey = (PathBuf, String, String, bool, bool);
    let mut wanted: Vec<(TexKey, Vec<usize>)> = Vec::new();
    // Emissive images to read, by path, and the materials that glow with each.
    let mut glows: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for m in &shot.models {
        let path = root.join(&m.glb);
        let first_mat = scene.mats.len();
        // A model with a clip, or with a mouth or face shapes that talk, is posed again every frame.
        // So is one that default morph weights shape, which the plain importer does not read.
        let (talking, shapes) = (speech::prefixes(shot, m.group.as_deref()), speech::shapes(shot, m.group.as_deref()));
        let bytes = if at_rest || !m.plays().is_empty() || !talking.is_empty() { Some(std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?) } else { None };
        let talks = |b: &[u8]| skin::has_node(b, &talking).and_then(|part| Ok(part || skin::has_shape(b, &shapes)?)).map_err(|e| format!("{}: {e}", path.display()));
        let posed = match bytes {
            Some(b) if at_rest || !m.plays().is_empty() || talks(&b)? || skin::has_default_weights(&b) => Some(b),
            _ => std::fs::read(&path).ok().filter(|b| skin::has_default_weights(b)),
        };
        if let Some(bytes) = posed {
            let first = shot.frames[0] as f32;
            let clips = if at_rest { &[] } else { m.plays() };
            // `sculta eval --rigged` writes the spring bones beside the model.
            let springs = if clips.iter().any(|c| c.springs.is_some()) {
                let side = root.join(format!("{}.springs.json", m.glb));
                Some(std::fs::read(&side).map_err(|e| format!("{}: {e}", side.display()))?)
            } else {
                None
            };
            skin::load(&mut scene, &bytes, clips, springs.as_deref(), first, m.group.clone(), shot.fps, first)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        } else {
            let parts = sculta_core::import::read_glb_parts_file(&path, None)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            for (name, mut mesh) in parts {
                if shot.stylized {
                    // Facets are the point of low-poly models, and a file does not say how flat they are.
                    mesh.smooth_angle_deg = None;
                }
                scene.add_mesh(&name, m.group.clone(), &mesh);
            }
        }
        set_alpha_modes(&mut scene.mats[first_mat..], shot, &path)?;
        if at_rest || shot.model_maps || shot.real.is_some() {
            let fail = |e: String| format!("{}: {e}", path.display());
            let bytes = std::fs::read(&path).map_err(|e| fail(e.to_string()))?;
            for (name, maps) in skin::relief(&bytes).map_err(fail)? {
                let maps = std::sync::Arc::new(maps);
                for mat in scene.mats[first_mat..].iter_mut().filter(|m| m.name == name) {
                    mat.relief = Some(std::sync::Arc::clone(&maps));
                }
            }
        }
        if let Some(t) = &m.textures {
            let dir = root.join(&t.dir);
            for (mi, mat) in scene.mats.iter().enumerate().skip(first_mat) {
                if t.skip.contains(&mat.name) {
                    continue;
                }
                let key = (dir.clone(), t.pattern.clone(), mat.name.clone(), t.ao, mat.alpha_mode != AlphaMode::Opaque);
                match wanted.iter_mut().find(|w| w.0 == key) {
                    Some(w) => w.1.push(mi),
                    None => wanted.push((key, vec![mi])),
                }
                if !t.emissive {
                    continue;
                }
                let path = dir.join(t.pattern.replace("{mat}", &mat.name).replace("{channel}", "emissive"));
                match glows.iter_mut().find(|g| g.0 == path) {
                    Some(g) => g.1.push(mi),
                    None if path.exists() => glows.push((path, vec![mi])),
                    None => {}
                }
            }
        }
    }
    let mut people = Vec::new();
    for who in shot.real.iter().flat_map(|r| &r.humans).filter(|_| !at_rest) {
        people.push((who, human::load(&mut scene, who, root).map_err(|e| format!("photoreal.humans {}: {e}", who.name))?));
    }
    if !at_rest && !shot.speech.is_empty() {
        speech::attach(&mut scene, shot, root)?;
        skin::pose(&mut scene, shot.fps, shot.frames[0] as f32);
    }
    // Decoding and mip-mapping the images is most of the load: spread it over the cores.
    let loaded = par_map(&wanted, |((dir, pattern, mat, ao, alpha), _)| tex::PbrMaps::load(dir, pattern, mat, *ao, *alpha));
    for ((_, users), maps) in wanted.iter().zip(loaded) {
        let maps = maps?.map(std::sync::Arc::new);
        // Folder maps win over images inside the glTF; without any, those stay.
        if maps.is_some() {
            for &mi in users {
                scene.mats[mi].relief = None;
                scene.mats[mi].maps = maps.clone();
            }
        }
    }
    // The image gives the colour and the glTF's strength scales it, with or without a base colour map.
    let loaded = par_map(&glows, |(path, _)| {
        sky::read_png(path, false).map(|img| std::sync::Arc::new((tex::Mipped::new(img), keys::file_hash(path))))
    });
    let mut from_folder = std::collections::HashSet::new();
    for ((_, users), map) in glows.iter().zip(loaded) {
        let map = map?;
        for &mi in users {
            let mat = &mut scene.mats[mi];
            mat.emissive = [mat.emissive_strength; 3];
            mat.emissive_map = Some(std::sync::Arc::clone(&map));
            from_folder.insert(mi);
        }
    }
    keep_embedded_alpha(&mut scene.mats)?;
    let mut wanted: Vec<&shot::Tile> = Vec::new();
    for t in shot.materials.values().flat_map(|m| &m.tiles) {
        if !wanted.iter().any(|w| w.same_images(t)) {
            wanted.push(t);
        }
    }
    let sets = par_map(&wanted, |t| tex::PbrMaps::tile(t, root));
    let sets = wanted.into_iter().zip(sets).map(|(t, s)| Ok((t, s?))).collect::<Result<Vec<_>, String>>()?;
    // A tile with what the shot left open filled in, and its images.
    let laid = |t: &shot::Tile| {
        let (_, set) = sets.iter().find(|(s, _)| s.same_images(t))?;
        let tint = t.color.filter(|_| !set.colored).map_or(t.tint, |c| math::mul(t.tint, c.map(srgb_to_linear)));
        Some((shot::Tile { size: Some(t.size.unwrap_or(set.meters)), tint, ..t.clone() }, std::sync::Arc::clone(&set.maps)))
    };
    for (mi, mat) in scene.mats.iter_mut().enumerate() {
        // Without an image to cut, a mask keeps or drops the whole material.
        if let AlphaMode::Mask(cutoff) = mat.alpha_mode {
            mat.alpha = if mat.alpha_map().is_none() && cutoff > 1.0 { 0.0 } else { 1.0 };
        }
        if let Some(o) = shot.materials.get(&mat.name) {
            if let Some(c) = &o.color {
                mat.base = c.at(shot.frames[0] as f32).map(srgb_to_linear);
            }
            if let Some(r) = o.roughness {
                mat.roughness = r;
            }
            if let Some(v) = o.metallic {
                mat.metallic = v;
            }
            mat.procedural = o.procedural.clone();
            mat.tiles = o.tiles.iter().filter_map(laid).collect();
            mat.fade = o.fade.clone();
            mat.wear = o.wear.clone();
            // They are drawn for a picture, not part of the model.
            mat.contours = o.contours.clone().filter(|_| !at_rest);
            mat.fuzz = o.fuzz.clone();
            if let Some(a) = o.alpha {
                mat.alpha = a;
            }
            mat.transmission = o.transmission.unwrap_or(mat.transmission);
            mat.ior = o.ior.unwrap_or(mat.ior);
            // Of a keyed strength this is the most; `Look::glow` has the share of it at each frame.
            let strength = o.emissive_strength.as_ref().map(shot::Scalar::peak);
            if let Some(e) = o.emissive {
                mat.emissive = scale(e, strength.unwrap_or(1.0));
                mat.emissive_map = None;
            } else if mat.emissive == [0.0; 3] && mat.tiles.iter().any(|t| t.1.glow.is_some()) {
                // An image of glowing spots shows without a colour being set for it.
                mat.emissive = [strength.unwrap_or(1.0); 3];
            } else if let Some(s) = strength {
                let own = mat.emissive_strength;
                mat.emissive = if from_folder.contains(&mi) { [s; 3] } else { scale(mat.emissive, if own > 0.0 { s / own } else { 0.0 }) };
            }
        }
    }
    let posed: std::collections::HashSet<usize> = scene.posed.iter().map(|p| p.part).collect();
    let mats = &scene.mats;
    let displaced = |part: &Part| match part.tri_mat.first().and_then(|&m| mats[m as usize].procedural.as_ref()) {
        Some(pr) if pr.displace > 0.0 => Some(pr),
        _ => None,
    };
    // A clip re-poses its parts from their rest corners, so they keep their own mesh.
    let jobs: Vec<usize> =
        (0..scene.parts.len()).filter(|&i| (at_rest || !posed.contains(&i)) && displaced(&scene.parts[i]).is_some()).collect();
    let done = par_map(&jobs, |&i| {
        let mut part = Part::clone(&scene.parts[i]);
        if let Some(pr) = displaced(&part) {
            displace(&mut part, pr);
        }
        part
    });
    for (&i, part) in jobs.iter().zip(done) {
        scene.parts[i] = std::sync::Arc::new(part);
    }
    let keep: Vec<bool> = scene
        .parts
        .iter()
        .enumerate()
        .map(|(pi, p)| {
            posed.contains(&pi)
                || !shot.cull.iter().any(|c| {
                    p.name.starts_with(&c.prefix) && c.segments.iter().any(|s| seg_dist(p.center, s[0], s[1]) < c.radius)
                })
        })
        .collect();
    // Animated parts are never culled, but those before them may be: renumber.
    let mut new_index = Vec::with_capacity(keep.len());
    let mut n = 0;
    for &k in &keep {
        new_index.push(n);
        n += usize::from(k);
    }
    for p in &mut scene.posed {
        p.part = new_index[p.part];
    }
    let mut k = keep.iter();
    scene.parts.retain(|_| *k.next().unwrap_or(&true));
    for p in &scene.posed {
        let part = &scene.parts[p.part];
        if part.tri_mat.iter().any(|&m| scene.mats[m as usize].fuzz.is_some()) {
            let rest = skin::resting(p, part);
            std::sync::Arc::make_mut(&mut scene.parts[p.part]).rest = Some(std::sync::Arc::new(rest));
        }
    }
    if let Some(real) = shot.real.as_ref().filter(|_| !at_rest) {
        flesh::attach(&mut scene, &real.skin)?;
        for (who, made) in &people {
            human::finish(&mut scene, who, made);
        }
        eye::attach(&mut scene, &real.eyes)?;
        strands::grow_all(&mut scene, &real.hair)?;
    }
    overlay::check_parts(shot, &scene)?;
    Ok(scene)
}

/// UV at barycentric weights `b` of a triangle's three corners.
fn mix_uv(uv: [[f32; 2]; 3], b: [f32; 3]) -> [f32; 2] {
    [0, 1].map(|c| uv[0][c] * b[0] + uv[1][c] * b[1] + uv[2][c] * b[2])
}

/// `f` over `items` on all cores, results in order.
fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut out: Vec<(usize, R)> = std::thread::scope(|s| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut got = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(item) = items.get(i) else { break };
                        got.push((i, f(item)));
                    }
                    got
                })
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().expect("load worker panicked")).collect()
    });
    out.sort_by_key(|(i, _)| *i);
    out.into_iter().map(|(_, r)| r).collect()
}

/// A camera resolved for one frame.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub eye: V3,
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
    /// Focal length in pixels.
    pub focal: f32,
    pub near: f32,
    pub far: f32,
    /// Principal point in pixels (the image centre, plus any sub-pixel jitter).
    pub cx: f32,
    pub cy: f32,
}

pub fn view_at(shot: &Shot, f: i32) -> View {
    view_at_time(shot, f, f as f32, [0.0; 2])
}

/// `v` turned by `angle` radians about the unit `axis` (Rodrigues).
fn rotate(v: V3, axis: V3, angle: f32) -> V3 {
    let (s, c) = angle.sin_cos();
    add(add(scale(v, c), scale(cross(axis, v), s)), scale(axis, dot(axis, v) * (1.0 - c)))
}

/// The camera of cut `f` at (possibly fractional) time `ff`, with a sub-pixel `jitter`.
pub fn view_at_time(shot: &Shot, f: i32, ff: f32, jitter: [f32; 2]) -> View {
    let cam = shot.camera_at(f);
    let parent = cam.parent.as_ref().map(|g| shot.group_xform(g, ff));
    let place = |p: V3| parent.as_ref().map_or(p, |x| x.point(p));
    let eye = place(cam.eye.at(ff));
    let target = match (&cam.target, &cam.target_group) {
        (Some(t), _) => place(t.at(ff)),
        (None, Some(g)) => shot.group_xform(g, ff).t,
        (None, None) => add(eye, [1.0, 0.0, 0.0]),
    };
    let fwd = norm(sub(target, eye));
    let mut right = cross(fwd, cam.up);
    if dot(right, right) < 1e-12 {
        right = cross(fwd, [0.0, 1.0, 0.0]);
    }
    let right = norm(right);
    let up = cross(right, fwd);
    let (eye, right, up, fwd) = match &cam.shake {
        Some(s) => {
            let ([yaw, pitch, roll], o) = s.at(ff, shot.fps);
            let eye = add(eye, add(add(scale(right, o[0]), scale(up, o[1])), scale(fwd, o[2])));
            // Yaw about up, then pitch about the turned right, then roll about the turned forward.
            let (fwd, right) = (rotate(fwd, up, yaw), rotate(right, up, yaw));
            let (fwd, up) = (rotate(fwd, right, pitch), rotate(up, right, pitch));
            let (right, up) = (rotate(right, fwd, roll), rotate(up, fwd, roll));
            (eye, right, up, fwd)
        }
        None => (eye, right, up, fwd),
    };
    let (w, h) = (shot.width as f32, shot.height as f32);
    let focal = match (&cam.lens, &cam.fov_y) {
        (Some(lens), _) => lens.at(ff) / 36.0 * w.max(h),
        (None, Some(a)) => 0.5 * h / (a.at(ff).to_radians() * 0.5).tan(),
        _ => h,
    };
    let (right, up) = match &cam.roll {
        // Turn about the view direction: the camera's top tips towards -right.
        Some(r) => {
            let (s, c) = r.at(ff).to_radians().sin_cos();
            (add(scale(right, c), scale(up, s)), sub(scale(up, c), scale(right, s)))
        }
        None => (right, up),
    };
    View { eye, right, up, fwd, focal, near: cam.clip[0], far: cam.clip[1], cx: 0.5 * w + jitter[0], cy: 0.5 * h + jitter[1] }
}

/// The buffers one thread draws into: a band of rows of the frame, with a margin
/// above and below that is rasterised (occlusion reads it) but not shaded.
#[derive(Default)]
struct Target {
    w: usize,
    /// Rows held, margins included.
    h: usize,
    /// Frame row of the first row held.
    top: usize,
    /// Rows to shade, counted from `top`.
    rows: std::ops::Range<usize>,
    /// Reciprocal view depth; 0 is empty.
    inv_z: Vec<f32>,
    /// The nearest that any sub-frame has had there, for the focus blur.
    near: Vec<f32>,
    /// Global triangle index + 1; 0 is background.
    id: Vec<u32>,
    bary: Vec<[f32; 2]>,
    /// The copy of a fuzzy surface shown (0: the surface itself), and the one being drawn.
    layer: Vec<u8>,
    drawing: u8,
    /// With the PS1 look: the barycentrics that textures are read with.
    uv_bary: Vec<[f32; 2]>,
    /// Scratch: view-space corners of the part being drawn, and the same projected to `[x, y, 1/z]`.
    vs: Vec<V3>,
    ps: Vec<V3>,
    /// Per vertex: the `pass` that last put it in `vs` and `ps` (clustered drawing).
    stamp: Vec<u32>,
    pass: u32,
    /// Linear HDR colour.
    hdr: Vec<V3>,
    /// Ambient visibility per pixel.
    ao: Vec<f32>,
    accum: Vec<V3>,
    smear: smear::Smear,
    /// Translucent triangles of the current sample: view depth, part, triangle.
    translucent: Vec<(f32, u32, u32)>,
    cache: reuse::Cache,
    /// PS1 per-vertex or per-face lighting: the light of each triangle seen in this sample.
    lit: std::collections::HashMap<u32, [light::Direct; 3]>,
    time: Timings,
}

impl Target {
    /// Size the buffers for frame rows `rows`, with `margin` rows around them.
    fn fit(&mut self, w: usize, frame_h: usize, rows: std::ops::Range<usize>, margin: usize) {
        self.w = w;
        self.top = rows.start.saturating_sub(margin);
        self.h = (rows.end + margin).min(frame_h) - self.top;
        self.rows = rows.start - self.top..rows.end - self.top;
        let n = w * self.h;
        self.inv_z.resize(n, 0.0);
        self.id.resize(n, 0);
        self.bary.resize(n, [0.0; 2]);
        self.layer.resize(n, 0);
        self.uv_bary.resize(n, [0.0; 2]);
        self.hdr.resize(n, [0.0; 3]);
        self.accum.clear();
        self.accum.resize(n, [0.0; 3]);
        self.near.clear();
        self.near.resize(n, 0.0);
    }

    /// Buffer indices of the rows to shade.
    fn span(&self) -> std::ops::Range<usize> {
        self.rows.start * self.w..self.rows.end * self.w
    }
}

/// One worker's whole-frame buffers, and the bands its frame is drawn in.
struct Canvas {
    w: usize,
    h: usize,
    bands: Vec<Target>,
    hdr: Vec<V3>,
    inv_z: Vec<f32>,
    near: Vec<f32>,
    rgb: Vec<u8>,
    bloom: Vec<Vec<V3>>,
    dof: Vec<V3>,
    flare: Vec<Vec<V3>>,
    smear: smear::Layer,
    time: Timings,
}

impl Canvas {
    /// `threads` threads share each frame.
    fn new(w: usize, h: usize, threads: usize) -> Self {
        // More bands than threads, as some rows cost far more than others; each a whole number of strips.
        let bands = if threads > 1 { (2 * threads).min(h.div_ceil(reuse::STRIP)) } else { 1 };
        Canvas {
            w,
            h,
            bands: (0..bands).map(|_| Target::default()).collect(),
            hdr: vec![[0.0; 3]; w * h],
            inv_z: vec![0.0; w * h],
            near: vec![0.0; w * h],
            rgb: vec![0; w * h * 3],
            bloom: Vec::new(),
            dof: Vec::new(),
            flare: Vec::new(),
            smear: smear::Layer::default(),
            time: Timings::default(),
        }
    }
}

/// A clip-space corner: view position plus barycentrics in the source triangle.
#[derive(Clone, Copy)]
#[doc(hidden)]
pub struct Cv {
    p: V3,
    b: V3,
}

/// What changes over a shot besides geometry, resolved for one frame.
pub struct Look {
    /// Per part: its group's opacity (`visible` x `alpha`).
    pub alpha: Vec<f32>,
    /// Per material: linear base colour.
    pub base: Vec<V3>,
    /// Per material: how much of its emissive colour is on, below 1 only with a keyed strength.
    pub glow: Vec<f32>,
    /// Multiplies the sky.
    pub tint: V3,
    pub ambient: V3,
    pub exposure: f32,
    /// The time, in the shot's frames.
    pub now: f32,
    pub(crate) fog: Option<atmos::FrameFog>,
}

/// One sub-frame: the camera and parts at its time, and which parts are in view.
pub(crate) struct Sub {
    pub view: View,
    pub xf: Vec<Xform>,
    pub seen: Vec<bool>,
    /// Particles alive at this sub-frame's time.
    pub puffs: Vec<particles::Puff>,
    /// With a clip playing and the sub-frame off the frame's own time: every part,
    /// the clip's ones posed at this sub-frame's time.
    pub bent: Option<Vec<std::sync::Arc<Part>>>,
    /// Per part (with `bent`): the farthest a corner moved from the frame's pose, model space.
    pub bend: Vec<f32>,
}

impl Sub {
    /// Part `pi` as this sub-frame has it.
    pub(crate) fn part<'s>(&'s self, scene: &'s Scene, pi: usize) -> &'s Part {
        match &self.bent {
            Some(parts) => &parts[pi],
            None => &scene.parts[pi],
        }
    }
}

/// How far a part is, in a sub-frame, from where the frame's middle view has it.
enum Shift {
    /// Within a fraction of a pixel.
    None,
    /// The transform from this sub-frame's view space to the middle one's.
    Slides([(V3, f32); 3]),
    /// So far that light crosses its surface within the shutter: nothing is shared.
    Far,
    /// A clip bends it: each spot is found again in the frame's pose by its
    /// triangle and barycentrics, and shares only if it moved at most `FAST` pixels.
    Bends,
}

/// Below this cosine between normal and view, a spot is side-on and never shares its colour.
const GRAZING: f32 = 0.35;

/// Pixels a part may slide within half a shutter and still share shading.
const FAST: f32 = 8.0;

/// Everything about one frame that its bands share.
struct Frame {
    /// The camera and parts at the frame's own time, without jitter.
    mid: Sub,
    subs: Vec<Sub>,
    /// The order to draw `subs` in.
    order: Vec<usize>,
    look: Look,
    lights: Vec<light::FrameLight>,
    /// Stars that any sub-frame can see.
    stars: Vec<(V3, f32)>,
    /// With smooth motion blur and one sub-frame: the scene when the shutter closes.
    after: Option<Sub>,
    /// Frames between sub-frames.
    gap: f32,
}

/// A part's corners welded by position, so each is transformed once.
pub(crate) struct Welded {
    pub verts: Vec<V3>,
    pub tris: Vec<[u32; 3]>,
    /// Runs of `CLUSTER` triangles in order, each with a bounding sphere, so a band
    /// of rows can skip the runs that cannot reach it.
    pub clusters: Vec<Cluster>,
    /// Per vertex: the first corner (index into `Part::pos`) welded into it.
    pub src: Vec<u32>,
}

/// Triangles `first..first + CLUSTER` (fewer in the last) of a part, inside a sphere.
pub(crate) struct Cluster {
    pub first: u32,
    pub center: V3,
    pub radius: f32,
}

/// Triangles per cluster.
const CLUSTER: usize = 64;

impl Welded {
    fn new(pos: &[V3]) -> Self {
        let mut seen: std::collections::HashMap<[u32; 3], u32> = std::collections::HashMap::with_capacity(pos.len() / 4);
        let (mut verts, mut src) = (Vec::new(), Vec::new());
        let mut at = |k: usize| {
            let p = pos[k];
            *seen.entry(p.map(f32::to_bits)).or_insert_with(|| {
                verts.push(p);
                src.push(k as u32);
                verts.len() as u32 - 1
            })
        };
        let tris: Vec<[u32; 3]> = (0..pos.len() / 3).map(|t| [at(3 * t), at(3 * t + 1), at(3 * t + 2)]).collect();
        let clusters = if tris.len() > CLUSTER {
            pos.chunks(3 * CLUSTER)
                .enumerate()
                .map(|(k, c)| {
                    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                    for p in c {
                        for a in 0..3 {
                            lo[a] = lo[a].min(p[a]);
                            hi[a] = hi[a].max(p[a]);
                        }
                    }
                    let center = scale(add(lo, hi), 0.5);
                    let radius = c.iter().map(|&p| math::len(sub(p, center))).fold(0.0, f32::max);
                    Cluster { first: (k * CLUSTER) as u32, center, radius }
                })
                .collect()
        } else {
            Vec::new()
        };
        Welded { verts, tris, clusters, src }
    }

    /// The triangles in runs `first..last`, with the ball round each where it is known.
    fn runs(&self) -> impl Iterator<Item = (usize, usize, Option<(V3, f32)>)> + '_ {
        let whole = self.clusters.is_empty().then_some((0, self.tris.len(), None));
        let some = self.clusters.iter().map(|c| (c.first as usize, (c.first as usize + CLUSTER).min(self.tris.len()), Some((c.center, c.radius))));
        whole.into_iter().chain(some)
    }

    /// Weld every part, on all cores.
    fn all(parts: &[std::sync::Arc<Part>]) -> Vec<Welded> {
        let next = AtomicUsize::new(0);
        let work = || {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(p) = parts.get(i) else { return out };
                out.push((i, Welded::new(&p.pos)));
            }
        };
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(parts.len());
        let mut all: Vec<(usize, Welded)> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..workers).map(|_| s.spawn(work)).collect();
            handles.into_iter().flat_map(|h| h.join().expect("welding does not panic")).collect()
        });
        all.sort_unstable_by_key(|w| w.0);
        all.into_iter().map(|w| w.1).collect()
    }
}

pub struct Renderer<'a> {
    pub shot: &'a Shot,
    pub scene: &'a Scene,
    /// First global triangle index of each part.
    tri_base: Vec<u32>,
    welded: Vec<std::sync::Arc<Welded>>,
    /// Unit face normal of every triangle, in its part's space.
    face_n: Vec<V3>,
    /// Content hashes for `--changed`.
    part_hash: Vec<u64>,
    mat_hash: Vec<u64>,
    decals: decal::Layers,
    /// Per part: whether any of its triangles is translucent.
    see_through: Vec<bool>,
    wires: overlay::Wires,
}

impl<'a> Renderer<'a> {
    pub fn new(shot: &'a Shot, scene: &'a Scene) -> Self {
        let face = |c: &[V3]| norm(cross(sub(c[1], c[0]), sub(c[2], c[0])));
        let mut r = Renderer::bare(shot, scene);
        r.welded = Welded::all(&scene.parts).into_iter().map(std::sync::Arc::new).collect();
        r.face_n = scene.parts.iter().flat_map(|p| p.pos.chunks_exact(3).map(face)).collect();
        r.wires = overlay::wires(shot, scene);
        r
    }

    /// A renderer for `scene`, a copy of this renderer's scene with its
    /// animated parts posed again: only those are welded anew.
    pub(crate) fn reposed<'b>(&self, scene: &'b Scene) -> Renderer<'b>
    where
        'a: 'b,
    {
        let face = |c: &[V3]| norm(cross(sub(c[1], c[0]), sub(c[2], c[0])));
        let (mut welded, mut face_n, mut part_hash) = (self.welded.clone(), self.face_n.clone(), self.part_hash.clone());
        for p in &scene.posed {
            let part = &scene.parts[p.part];
            welded[p.part] = std::sync::Arc::new(Welded::new(&part.pos));
            let base = self.tri_base[p.part] as usize;
            for (t, c) in part.pos.chunks_exact(3).enumerate() {
                face_n[base + t] = face(c);
            }
            part_hash[p.part] = keys::part_hash(part);
        }
        Renderer {
            shot: self.shot,
            scene,
            tri_base: self.tri_base.clone(),
            welded,
            face_n,
            part_hash,
            mat_hash: self.mat_hash.clone(),
            decals: self.decals.clone(),
            see_through: self.see_through.clone(),
            wires: overlay::rewire(&self.wires, self.shot, scene),
        }
    }

    /// A renderer that can work out frame keys but not draw.
    pub fn bare(shot: &'a Shot, scene: &'a Scene) -> Self {
        let mut tri_base = Vec::with_capacity(scene.parts.len());
        let mut n = 0u32;
        for p in &scene.parts {
            tri_base.push(n);
            n += p.tri_mat.len() as u32;
        }
        let part_hash = scene.parts.iter().map(|p| keys::part_hash(p)).collect();
        let mat_hash = scene.mats.iter().map(keys::mat_hash).collect();
        let decals = decal::Layers::new(&shot.decals);
        let see_through = scene.parts.iter().map(|p| p.tri_mat.iter().any(|&m| scene.mats[m as usize].is_translucent())).collect();
        Renderer { shot, scene, tri_base, welded: Vec::new(), face_n: Vec::new(), part_hash, mat_hash, decals, see_through, wires: Vec::new() }
    }

    /// Keyed group opacity, material colours, sky tint, ambient and exposure at frame `f`.
    pub fn look_at(&self, f: f32) -> Look {
        let shot = self.shot;
        let mut cache: std::collections::BTreeMap<&str, f32> = Default::default();
        let alpha = self
            .scene
            .parts
            .iter()
            .map(|p| match &p.group {
                None => 1.0,
                Some(g) => *cache.entry(g.as_str()).or_insert_with(|| shot.group_alpha(g, f)),
            })
            .collect();
        let base = self
            .scene
            .mats
            .iter()
            .map(|m| match shot.materials.get(&m.name).and_then(|o| o.color.as_ref()) {
                Some(c) if c.is_keyed() => c.at(f).map(srgb_to_linear),
                _ => m.base,
            })
            .collect();
        let glow = self
            .scene
            .mats
            .iter()
            .map(|m| match shot.materials.get(&m.name).and_then(|o| o.emissive_strength.as_ref()) {
                Some(s) if s.is_keyed() && s.peak() > 0.0 => s.at(f) / s.peak(),
                _ => 1.0,
            })
            .collect();
        let f0 = shot.frames[0] as f32;
        let world = shot.world.as_ref();
        let tint = match world.and_then(|w| w.color.as_ref()) {
            Some(c) if c.is_keyed() => {
                let (a, b) = (c.at(f0).map(srgb_to_linear), c.at(f).map(srgb_to_linear));
                [0, 1, 2].map(|k| if a[k] > 1e-6 { b[k] / a[k] } else { 1.0 })
            }
            _ => [1.0; 3],
        };
        let ambient = match world.and_then(|w| w.ambient.as_ref()) {
            Some(a) => a.at(f),
            None => math::mul(self.scene.sky.ambient, tint),
        };
        let fog = shot.fog.as_ref().map(|g| atmos::FrameFog::new(g, f));
        Look { alpha, base, glow, tint, ambient, exposure: shot.post.exposure.at(f), now: f, fog }
    }

    fn part_xforms(&self, f: f32) -> Vec<Xform> {
        let mut cache: std::collections::BTreeMap<&str, Xform> = Default::default();
        self.scene
            .parts
            .iter()
            .map(|p| match &p.group {
                None => Xform::IDENTITY,
                Some(g) => *cache.entry(g.as_str()).or_insert_with(|| self.shot.group_xform(g, f)),
            })
            .collect()
    }

    /// Which parts the camera can see: opaque enough, and their bounding sphere touches the view.
    fn seen(&self, view: &View, xf: &[Xform], look: &Look, bent: Option<&[std::sync::Arc<Part>]>) -> Vec<bool> {
        let tan_x = 0.5 * self.shot.width as f32 / view.focal;
        let tan_y = 0.5 * self.shot.height as f32 / view.focal;
        let sx = (1.0 + tan_x * tan_x).sqrt();
        let sy = (1.0 + tan_y * tan_y).sqrt();
        self.scene
            .parts
            .iter()
            .enumerate()
            .map(|(pi, part)| {
                let part = bent.map_or(&**part, |b| &*b[pi]);
                let x = &xf[pi];
                if look.alpha[pi] <= 1e-4 || x.scale <= 0.0 {
                    return false;
                }
                let c = sub(x.point(part.center), view.eye);
                let r = part.radius * x.scale;
                let (vx, vy, vz) = (dot(c, view.right), dot(c, view.up), dot(c, view.fwd));
                vz + r >= view.near && vz - r <= view.far && vx.abs() - tan_x * vz <= r * sx && vy.abs() - tan_y * vz <= r * sy
            })
            .collect()
    }

    /// The sub-frame at `time` of a frame whose own time is `now`, seen by the camera of frame `cut`.
    pub(crate) fn sub_frame(&self, cut: i32, now: f32, time: f32, jitter: [f32; 2], look: &Look) -> Sub {
        let view = view_at_time(self.shot, cut, time, jitter);
        let xf = self.part_xforms(time);
        let (bent, bend) = self.bend(time - now, time);
        let seen = self.seen(&view, &xf, look, bent.as_deref());
        let puffs = if self.shot.particles.is_empty() { Vec::new() } else { particles::at(self.shot, time) };
        Sub { view, xf, seen, puffs, bent, bend }
    }

    /// The scene's clip parts posed `dt` frames off the frame (at frame time `time`),
    /// and how far each part's corners moved; nothing when no clip plays or `dt` is 0.
    fn bend(&self, dt: f32, time: f32) -> (Option<Vec<std::sync::Arc<Part>>>, Vec<f32>) {
        if self.scene.posed.is_empty() || dt == 0.0 {
            return (None, Vec::new());
        }
        let mut parts = self.scene.parts.clone();
        skin::pose_parts(&self.scene.posed, &mut parts, self.shot.fps, time);
        let mut bend = vec![0.0f32; parts.len()];
        for p in &self.scene.posed {
            let (a, b) = (&self.scene.parts[p.part].pos, &parts[p.part].pos);
            bend[p.part] = a.iter().zip(b).map(|(&a, &b)| math::len(sub(a, b))).fold(0.0, f32::max);
        }
        (Some(parts), bend)
    }

    /// Everything the bands of frame `f` share. Lights and shadow maps are
    /// resolved once, at the frame's own time.
    fn prepare(&self, f: i32, threads: usize, t: &mut Canvas) -> Result<Frame, String> {
        let mut clock = Instant::now();
        let shot = self.shot;
        let n = shot.samples.max(1);
        let shot::Moment { cut, at: now, speed } = shot.moment(f);
        let shutter = shot.shutter * speed;
        let look = self.look_at(now);
        let mid = self.sub_frame(cut, now, now, [0.0; 2], &look);
        let jitter: Vec<[f32; 2]> = match n {
            1 => vec![[0.0; 2]],
            _ => (0..n).map(|k| [halton(k + 1, 2) - 0.5, halton(k + 1, 3) - 0.5]).collect(),
        };
        let subs: Vec<Sub> = jitter
            .iter()
            .enumerate()
            .map(|(k, &j)| {
                let time = if n == 1 { now } else { now + shutter * ((k as f32 + 0.5) / n as f32 - 0.5) };
                self.sub_frame(cut, now, time, j, &look)
            })
            .collect();
        let after = (n == 1 && shutter > 0.0 && self.smooth()).then(|| self.sub_frame(cut, now, now + shutter, [0.0; 2], &look));
        let order = reuse::spread_order(&jitter);
        // Stars inside the cone around the image corners, widened by how far the camera turns.
        let tan = [0.5 * t.w as f32 / mid.view.focal, 0.5 * t.h as f32 / mid.view.focal];
        let corner = (tan[0].hypot(tan[1]) * 1.01 + 2.0 / mid.view.focal).atan();
        let turn = subs.iter().map(|s| math::len(sub(s.view.fwd, mid.view.fwd))).fold(0.0, f32::max);
        let least = (corner + 1.1 * turn).min(3.1).cos();
        let stars = self.scene.sky.stars.iter().copied().filter(|&(d, _)| dot(d, mid.view.fwd) >= least).collect();
        t.time.lap(Stage::Setup, &mut clock);
        let receivers: Vec<(&[Xform], &[bool])> = subs.iter().map(|s| (&s.xf[..], &s.seen[..])).collect();
        let casters = light::Casters {
            scene: self.scene,
            welded: &self.welded,
            view: &mid.view,
            tan,
            xf: &mid.xf,
            alpha: &look.alpha,
            nearest: self.nearest(),
            receivers: &receivers,
        };
        let lights = light::frame_lights(shot, &casters, now, threads)?;
        t.time.lap(Stage::Shadows, &mut clock);
        Ok(Frame { mid, subs, order, look, lights, stars, after, gap: shutter / n as f32 })
    }

    /// Render frame `f` into `t.rgb` (8-bit sRGB) on `threads` threads: `samples`
    /// jittered sub-frames spread over the shutter, averaged in HDR.
    fn render_into(&self, f: i32, threads: usize, t: &mut Canvas) -> Result<(), String> {
        if let Some(real) = &self.shot.real {
            self.trace_into(real, f, threads, t);
            let look = self.look_at(f as f32);
            return self.overlay(t, &self.sub_frame(f, look.now, look.now, [0.0; 2], &look), &look);
        }
        let frame = self.prepare(f, threads, t)?;
        let (w, h) = (t.w, t.h);
        let margin = if self.shot.ao.is_some() { atmos::reach_px(h).ceil() as usize + 2 } else { 0 };
        let smooth = self.smooth();
        // Streaks look at what is in front of them past the band.
        let margin = if smooth { margin.max(smear::reach(frame.subs.len())) } else { margin };
        let spilled = std::sync::Mutex::new(Vec::new());
        t.smear.fit(if smooth { w * h } else { 0 });
        let count = t.bands.len();
        // Each band draws itself, then hands its rows to the frame.
        let mut jobs = Vec::with_capacity(count);
        let (mut hdr, mut inv_z, mut near) = (&mut t.hdr[..], &mut t.inv_z[..], &mut t.near[..]);
        let mut layer = &mut t.smear.cells[..];
        for (i, band) in t.bands.iter_mut().enumerate() {
            // Edges fall between strips, so no strip's shared shading is split.
            let strips = h.div_ceil(reuse::STRIP);
            let edge = |i: usize| (strips * i / count * reuse::STRIP).min(h);
            let rows = edge(i)..edge(i + 1);
            let (a, rest) = hdr.split_at_mut(rows.len() * w);
            let (b, rest_z) = inv_z.split_at_mut(rows.len() * w);
            let (n, rest_near) = near.split_at_mut(rows.len() * w);
            (hdr, inv_z, near) = (rest, rest_z, rest_near);
            let (c, rest_l) = layer.split_at_mut(if smooth { rows.len() * w } else { 0 });
            layer = rest_l;
            jobs.push((band, rows, a, (b, n), c));
        }
        let jobs = std::sync::Mutex::new(jobs);
        let work = || loop {
            let job = jobs.lock().ok().and_then(|mut j| j.pop());
            let Some((band, rows, hdr, (inv_z, near), layer)) = job else { return };
            band.fit(w, h, rows, margin);
            self.render_band(&frame, band, layer);
            let span = band.span();
            let inv = 1.0 / frame.subs.len() as f32;
            for (c, a) in hdr.iter_mut().zip(&band.accum[span.clone()]) {
                *c = scale(*a, inv);
            }
            inv_z.copy_from_slice(&band.inv_z[span.clone()]);
            near.copy_from_slice(&band.near[span]);
            if smooth {
                if let Ok(mut all) = spilled.lock() {
                    all.append(&mut band.smear.spill);
                }
            }
        };
        if count == 1 {
            work();
        } else {
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(work);
                }
            });
        }
        drop(jobs);
        for b in &mut t.bands {
            t.time.merge(&std::mem::take(&mut b.time));
        }
        let mut clock = Instant::now();
        if smooth {
            t.smear.finish(&mut t.hdr, spilled.into_inner().unwrap_or_default(), frame.subs.len());
        }
        t.time.shadow_bytes = frame.lights.iter().filter_map(|l| l.shadow.as_ref()).map(light::Shadow::bytes).sum();
        drop(frame.lights);
        let moment = self.shot.moment(f);
        let (cam, now) = (self.shot.camera_at(moment.cut), moment.at);
        if let (Some(focus), Some(aperture)) = (&cam.focus, &cam.aperture) {
            // Depth is the last sub-frame's, within a pixel of the average unless things move fast.
            atmos::depth_of_field(&mut t.hdr, &t.inv_z, &t.near, w, h, frame.mid.view.focal, focus.at(now), aperture.at(now), &mut t.dof, threads);
        }
        t.rgb.resize(3 * w * h, 0);
        self.resolve(t, f, now, frame.look.exposure, threads);
        self.overlay(t, &frame.mid, &frame.look)?;
        if let Some(retro) = &self.shot.retro {
            retro.finish(&mut t.rgb, w, h);
        }
        t.time.lap(Stage::Post, &mut clock);
        Ok(())
    }

    /// Sum every sub-frame of `t`'s rows into `t.accum`, or with smooth motion blur into `cells`.
    fn render_band(&self, frame: &Frame, t: &mut Target, cells: &mut [smear::Cell]) {
        // Row 0 of the band's buffers is frame row `top`.
        let top = t.top as f32;
        let shift = |v: &View| View { cy: v.cy - top, ..*v };
        let mid = shift(&frame.mid.view);
        let views: Vec<View> = frame.subs.iter().map(|s| shift(&s.view)).collect();
        t.cache.reset(if self.reuses(frame) { t.w * reuse::rows_held(t.rows.len()) } else { 0 }, self.shot.shading == "quick");
        let smooth = self.smooth();
        t.smear.reset();
        for &k in &frame.order {
            let (view, s) = (&views[k], &frame.subs[k]);
            let mut clock = Instant::now();
            self.raster_parts(view, s, &frame.look, t);
            t.time.lap(Stage::Raster, &mut clock);
            if let Some(ao) = &self.shot.ao {
                let seed = (view.cx - mid.cx) * 0.37 + (view.cy - mid.cy) * 0.71;
                let rows = atmos::Rows { shade: t.rows.clone(), top: t.top, frame_h: self.shot.height };
                atmos::occlusion(ao, &t.inv_z, t.w, t.h, rows, view, seed, &mut t.ao);
                t.time.lap(Stage::Occlusion, &mut clock);
            }
            self.shade(view, s, frame, t);
            t.time.lap(Stage::Shade, &mut clock);
            self.splat_stars(view, &frame.stars, &frame.look, t);
            t.time.lap(Stage::Stars, &mut clock);
            self.translucent_pass(view, s, &frame.lights, &frame.look, t);
            particle_pass(view, &s.puffs, &self.scene.sheets, &frame.lights, &frame.look, if smooth { frame.gap } else { 0.0 }, t);
            t.time.lap(Stage::Translucent, &mut clock);
            let span = t.span();
            if smooth {
                self.smear(frame, k, view, cells, t);
            } else {
                for (a, c) in t.accum[span.clone()].iter_mut().zip(&t.hdr[span.clone()]) {
                    *a = add(*a, *c);
                }
            }
            for (a, z) in t.near[span.clone()].iter_mut().zip(&t.inv_z[span]) {
                *a = a.max(*z);
            }
            t.time.lap(Stage::Post, &mut clock);
        }
    }

    /// Whether fast things are drawn along their way.
    fn smooth(&self) -> bool {
        self.shot.motion_blur == "smooth" && self.shot.shutter > 0.0 && self.shot.retro.is_none()
    }

    /// Whether sub-frames share shading.
    fn reuses(&self, frame: &Frame) -> bool {
        self.shot.shading != "full" && frame.subs.len() > 4 && self.per_triangle().is_none()
    }

    /// The shot's lighting where it is per vertex or per face, not per pixel.
    fn per_triangle(&self) -> Option<ps1::Lighting> {
        self.shot.retro.as_ref().map(|r| r.lighting).filter(|&l| l != ps1::Lighting::Pixel)
    }

    /// The direct light on triangle `ti` of part `pi`, one value per corner: worked out
    /// at the corners with their own normals, so hard edges stay hard, or once for all
    /// three at the centre with the face's normal. Bumps and roughness maps play no part.
    fn corner_light(&self, how: ps1::Lighting, view: &View, s: &Sub, lights: &[light::FrameLight], pi: usize, ti: usize) -> [light::Direct; 3] {
        let (part, xp) = (s.part(self.scene, pi), &s.xf[pi]);
        let k = 3 * ti;
        let roughness = self.scene.mats[part.tri_mat[ti] as usize].roughness;
        let pos = [0, 1, 2].map(|c| xp.point(part.pos[k + c]));
        // The side of the triangle the camera is on.
        let face = norm(cross(sub(pos[1], pos[0]), sub(pos[2], pos[0])));
        let towards = if dot(face, sub(view.eye, pos[0])) < 0.0 { -1.0 } else { 1.0 };
        let at = |p: V3, n: V3| light::Direct::at(p, scale(n, towards), norm(sub(view.eye, p)), roughness, lights);
        if how == ps1::Lighting::Face {
            [at(scale(add(add(pos[0], pos[1]), pos[2]), 1.0 / 3.0), face); 3]
        } else {
            [0, 1, 2].map(|c| at(pos[c], norm(xp.dir(part.nrm[k + c]))))
        }
    }

    /// Fill the visibility buffer, and list the translucent triangles.
    fn raster_parts(&self, view: &View, s: &Sub, look: &Look, t: &mut Target) {
        t.inv_z.fill(0.0);
        t.id.fill(0);
        t.translucent.clear();
        // Frame rows, not the band's: rounding then matches a whole-frame render.
        let (cx, cy) = (view.cx, view.cy + t.top as f32);
        let proj = |p: V3| {
            let iz = 1.0 / p[2];
            ps1::snap(self.shot, cx, cy, [cx + p[0] * view.focal * iz, cy - p[1] * view.focal * iz, iz])
        };
        // Snapping moves triangles off their spheres, so then no part or cluster is skipped.
        let snaps = self.shot.retro.as_ref().is_some_and(|r| r.snap > 0.0);
        let banded = t.h < self.shot.height && !snaps;
        for pi in 0..self.scene.parts.len() {
            let part = s.part(self.scene, pi);
            if !s.seen[pi] || (banded && !reaches_rows(view, &s.xf[pi], part, t.h)) {
                continue;
            }
            let x = &s.xf[pi];
            let faded = look.alpha[pi] < 0.995;
            let geo = &self.welded[pi];
            // Model space straight to view space.
            let off = sub(x.t, view.eye);
            let axes = [view.right, view.up, view.fwd].map(|a| {
                let col = |j: usize| (x.rot[0][j] * a[0] + x.rot[1][j] * a[1] + x.rot[2][j] * a[2]) * x.scale;
                ([col(0), col(1), col(2)], dot(off, a))
            });
            let mut vs = std::mem::take(&mut t.vs);
            let mut ps = std::mem::take(&mut t.ps);
            let base = self.tri_base[pi];
            let to_view = |p: V3| axes.map(|(a, d)| dot(a, p) + d);
            // A clip bent within the shutter has moved off the clusters' spheres.
            let bent = s.bent.is_some() && s.bend[pi] > 0.0;
            if banded && !bent && !faded && !self.see_through[pi] && !geo.clusters.is_empty() {
                // Only the clusters that can reach this band's rows, and their corners.
                let n = geo.verts.len();
                if vs.len() < n {
                    vs.resize(n, [0.0; 3]);
                    ps.resize(n, [0.0; 3]);
                }
                // On its own: a part drawn whole grows `vs` and `ps` but not this.
                if t.stamp.len() < n {
                    t.stamp.resize(n, 0);
                }
                t.pass = t.pass.wrapping_add(1);
                if t.pass == 0 {
                    t.stamp.fill(0);
                    t.pass = 1;
                }
                let pass = t.pass;
                let mut stamp = std::mem::take(&mut t.stamp);
                for cl in &geo.clusters {
                    if !ball_reaches_rows(view, x, cl.center, cl.radius, t.h) {
                        continue;
                    }
                    let first = cl.first as usize;
                    for (ti, tri) in geo.tris.iter().enumerate().skip(first).take(CLUSTER) {
                        for &v in tri {
                            let v = v as usize;
                            if stamp[v] != pass {
                                stamp[v] = pass;
                                vs[v] = to_view(geo.verts[v]);
                                ps[v] = proj(vs[v]);
                            }
                        }
                        self.draw_tri(t, view, part, pi, base, ti, tri, &vs, &ps, faded);
                    }
                }
                t.stamp = stamp;
            } else {
                vs.clear();
                if bent {
                    // Welded by the frame's pose; each vertex follows its first corner.
                    vs.extend(geo.src.iter().map(|&k| to_view(part.pos[k as usize])));
                } else {
                    vs.extend(geo.verts.iter().map(|&p| to_view(p)));
                }
                ps.clear();
                ps.extend(vs.iter().map(|&p| proj(p)));
                for (ti, tri) in geo.tris.iter().enumerate() {
                    self.draw_tri(t, view, part, pi, base, ti, tri, &vs, &ps, faded);
                }
            }
            t.vs = vs;
            t.ps = ps;
            if !faded && self.shot.retro.is_none() && part.tri_mat.iter().any(|&m| self.scene.mats[m as usize].fuzz.is_some()) {
                self.draw_fuzz(view, s, pi, to_view, t);
            }
        }
    }

    /// Draw the fibres on part `pi`: copies of its fuzzy triangles further and further out,
    /// each only where a fibre reaches it. `to_view` takes model space to view space.
    fn draw_fuzz(&self, view: &View, s: &Sub, pi: usize, to_view: impl Fn(V3) -> V3, t: &mut Target) {
        let (part, x) = (s.part(self.scene, pi), &s.xf[pi]);
        let rest = part.rest.as_deref().unwrap_or(&part.pos);
        let geo = &self.welded[pi];
        let (cx, cy) = (view.cx, view.cy + t.top as f32);
        let proj = |p: V3| {
            let iz = 1.0 / p[2];
            [cx + p[0] * view.focal * iz, cy - p[1] * view.focal * iz, iz]
        };
        let moved = s.bend.get(pi).copied().unwrap_or(0.0);
        for (first, last, ball) in geo.runs() {
            let longest = (first..last).filter_map(|ti| self.scene.mats[part.tri_mat[ti] as usize].fuzz.as_ref()).map(|f| f.length).fold(0.0, f32::max);
            if longest == 0.0 || ball.is_some_and(|(c, r)| !ball_reaches_rows(view, x, c, r + moved + longest, t.h)) {
                continue;
            }
            for ti in first..last {
                let mat = &self.scene.mats[part.tri_mat[ti] as usize];
                let Some(fuzz) = mat.fuzz.as_ref().filter(|_| !mat.is_translucent()) else { continue };
                let k = 3 * ti;
                // All corners at one spot go the same way, so the copies stay closed.
                let at = geo.tris[ti].map(|v| {
                    let c = geo.src[v as usize] as usize;
                    let foot = to_view(part.pos[c]);
                    (foot, scale(sub(to_view(add(part.pos[c], part.nrm[c])), foot), fuzz.length))
                });
                let near = at.iter().map(|a| a.0[2]).fold(f32::MAX, f32::min) - fuzz.length * x.scale;
                // Shorter than a third of a pixel, they would only cost time.
                if near < view.near || at[0].0[2] > view.far || fuzz.length * x.scale * view.focal < 0.33 * near {
                    continue;
                }
                let id = self.tri_base[pi] + ti as u32 + 1;
                let one = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
                // From the tips down: what they hide need not be worked out.
                for layer in (1..=fuzz.layers).rev() {
                    let up = layer as f32 / fuzz.layers as f32;
                    t.drawing = layer as u8;
                    raster(t, at.map(|(foot, out)| proj(add(foot, scale(out, up)))), one, id, mat.double_sided, |w| {
                        fuzz.stands(add(add(scale(rest[k], w[0]), scale(rest[k + 1], w[1])), scale(rest[k + 2], w[2])), up)
                    });
                }
            }
        }
        t.drawing = 0;
    }

    /// Draw triangle `ti` (corners `tri`, already in view space `vs` and on
    /// screen `ps`) of part `pi`, or list it for the translucent pass.
    #[expect(clippy::too_many_arguments, reason = "the inner loop of raster_parts, split out so both of its paths share it")]
    #[inline]
    fn draw_tri(&self, t: &mut Target, view: &View, part: &Part, pi: usize, base: u32, ti: usize, &[a, b, c]: &[u32; 3], vs: &[V3], ps: &[V3], faded: bool) {
        let (a, b, c) = (a as usize, b as usize, c as usize);
        let (za, zb, zc) = (vs[a][2], vs[b][2], vs[c][2]);
        let nearest = za.min(zb).min(zc);
        if za.max(zb).max(zc) < view.near || nearest > view.far {
            return;
        }
        let mat = &self.scene.mats[part.tri_mat[ti] as usize];
        if faded || mat.is_translucent() {
            t.translucent.push(((za + zb + zc) / 3.0, pi as u32, ti as u32));
            return;
        }
        let ds = mat.double_sided;
        let id = base + ti as u32 + 1;
        let mask = match (mat.alpha_mode, mat.alpha_map()) {
            (AlphaMode::Mask(cutoff), Some(map)) => Some((map, cutoff)),
            _ => None,
        };
        // Whether the triangle is solid at these weights of its corners.
        let keep = |w: V3| {
            mask.is_none_or(|(map, cutoff)| {
                let uv = mix_uv([part.uv[3 * ti], part.uv[3 * ti + 1], part.uv[3 * ti + 2]], w);
                self.texel(map, uv, 0.0)[0] >= cutoff
            })
        };
        if nearest >= view.near {
            self.fill(t, [ps[a], ps[b], ps[c]], [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], id, ds, keep);
            return;
        }
        // Frame rows, as in raster_parts.
        let cy = view.cy + t.top as f32;
        let proj = |p: V3| {
            let iz = 1.0 / p[2];
            ps1::snap(self.shot, view.cx, cy, [view.cx + p[0] * view.focal * iz, cy - p[1] * view.focal * iz, iz])
        };
        let cv = [
            Cv { p: vs[a], b: [1.0, 0.0, 0.0] },
            Cv { p: vs[b], b: [0.0, 1.0, 0.0] },
            Cv { p: vs[c], b: [0.0, 0.0, 1.0] },
        ];
        // Sutherland-Hodgman against the near plane.
        let mut poly: smallpoly::Poly = smallpoly::Poly::new();
        for i in 0..3 {
            let (a, b) = (cv[i], cv[(i + 1) % 3]);
            let (ina, inb) = (a.p[2] >= view.near, b.p[2] >= view.near);
            if ina {
                poly.push(a);
            }
            if ina != inb {
                let s = (view.near - a.p[2]) / (b.p[2] - a.p[2]);
                poly.push(Cv { p: math::lerp(a.p, b.p, s), b: math::lerp(a.b, b.b, s) });
            }
        }
        let p0 = proj(poly[0].p);
        for k in 1..poly.len().saturating_sub(1) {
            self.fill(t, [p0, proj(poly[k].p), proj(poly[k + 1].p)], [poly[0].b, poly[k].b, poly[k + 1].b], id, ds, keep);
        }
    }

    /// One screen triangle into the visibility buffer, as the shot's style draws it.
    #[inline]
    fn fill(&self, t: &mut Target, p: [[f32; 3]; 3], b: [V3; 3], id: u32, double_sided: bool, keep: impl Fn(V3) -> bool) {
        match &self.shot.retro {
            Some(r) => ps1::raster(t, p, b, id, double_sided, r.affine, keep),
            None => raster(t, p, b, id, double_sided, keep),
        }
    }

    /// Blend translucent triangles back to front over the shaded opaque image.
    fn translucent_pass(&self, view: &View, s: &Sub, lights: &[light::FrameLight], look: &Look, t: &mut Target) {
        if t.translucent.is_empty() {
            return;
        }
        let mut list = std::mem::take(&mut t.translucent);
        // Ties go by part and triangle: bands list different triangles, so an unstable order would not match.
        list.sort_unstable_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        for &(_, pi, ti) in &list {
            let (pi, ti) = (pi as usize, ti as usize);
            let part = s.part(self.scene, pi);
            let x = &s.xf[pi];
            let mi = part.tri_mat[ti] as usize;
            let m = &self.scene.mats[mi];
            let (base, group_a) = (look.base[mi], look.alpha[pi]);
            let k = 3 * ti;
            let to_view = |p: V3| {
                let d = sub(x.point(p), view.eye);
                [dot(d, view.right), dot(d, view.up), dot(d, view.fwd)]
            };
            let tri = [to_view(part.pos[k]), to_view(part.pos[k + 1]), to_view(part.pos[k + 2])];
            if tri.iter().any(|p| p[2] < view.near) {
                continue;
            }
            let cy = view.cy + t.top as f32;
            let proj = |c: V3| {
                let iz = 1.0 / c[2];
                ps1::snap(self.shot, view.cx, cy, [view.cx + c[0] * view.focal * iz, cy - c[1] * view.focal * iz, iz])
            };
            let sp = [proj(tri[0]), proj(tri[1]), proj(tri[2])];
            let wn = [norm(x.dir(part.nrm[k])), norm(x.dir(part.nrm[k + 1])), norm(x.dir(part.nrm[k + 2]))];
            let wp = [x.point(part.pos[k]), x.point(part.pos[k + 1]), x.point(part.pos[k + 2])];
            let lp = [part.pos[k], part.pos[k + 1], part.pos[k + 2]];
            let uvs = [part.uv[k], part.uv[k + 1], part.uv[k + 2]];
            let vcol = (!part.col.is_empty()).then(|| [part.col[k], part.col[k + 1], part.col[k + 2]]);
            let (w, inv_z) = (t.w, &t.inv_z);
            let hdr = &mut t.hdr;
            let sky_ambient = look.ambient;
            let affine = self.shot.retro.as_ref().map_or(0.0, |r| r.affine);
            let corners = self.per_triangle().map(|how| self.corner_light(how, view, s, lights, pi, ti));
            let mut blend = |i: usize, b: [f32; 4]| {
                if b[3] <= inv_z[i] {
                    return;
                }
                let mix = |v: [V3; 3]| add(add(scale(v[0], b[0]), scale(v[1], b[1])), scale(v[2], b[2]));
                let a = group_a * m.alpha * m.fade.as_ref().map_or(1.0, |fd| fd.at(mix(lp), part));
                if a <= 1e-4 {
                    return;
                }
                let p = mix(wp);
                let v = norm(sub(view.eye, p));
                let mut n = norm(mix(wn));
                if dot(n, v) < 0.0 {
                    n = scale(n, -1.0);
                }
                // Towards the screen-space weights for affine mapping.
                let tb = [0, 1, 2].map(|k| b[k] + affine * (b[k] * b[3] / sp[k][2] - b[k]));
                let mut base = base;
                let mut a = a;
                // Of the blended surfaces, only those using their image's alpha are textured.
                if let (Some(map), Some(maps)) = (m.alpha_map(), &m.maps) {
                    let uv = mix_uv(uvs, tb);
                    let texels = part.uv_density[ti] * maps.width() as f32 * math::len(sub(p, view.eye)) / view.focal / dot(n, v).max(0.25);
                    let lod = texels.max(1e-6).log2();
                    if let AlphaMode::Mask(cutoff) = m.alpha_mode {
                        if self.texel(map, uv, 0.0)[0] < cutoff {
                            return;
                        }
                    }
                    let cover = self.texel(map, uv, lod)[0];
                    if let AlphaMode::Blend = m.alpha_mode {
                        a *= cover;
                        if a <= 1e-4 {
                            return;
                        }
                    }
                    let got = if self.nearest() { maps.nearest(uv) } else { maps.sample(uv, lod) };
                    if let Some(c) = got.base {
                        let c = scale(c, 1.0 / cover.max(1e-5));
                        base = if maps.tinted { math::mul(c, base) } else { c };
                    }
                }
                if let Some(c) = vcol {
                    base = math::mul(base, mix(c));
                }
                let surf = light::Surface { base, metallic: m.metallic, roughness: m.roughness, ao: 1.0 };
                let (amb, direct) = match &corners {
                    Some(c) => (light::ambient_on(&surf, sky_ambient), light::Direct::mix(c, [b[0], b[1], b[2]]).on(&surf)),
                    None => light::shade(&surf, p, n, v, lights, sky_ambient),
                };
                let own = scale(m.emissive, look.glow[mi]);
                let glow = match &m.emissive_map {
                    Some(em) => math::mul(own, self.texel(&em.0, mix_uv(uvs, tb), 0.0)),
                    None => own,
                };
                let mut col = add(add(amb, direct), glow);
                if let Some(fog) = &look.fog {
                    let d = sub(p, view.eye);
                    col = fog.apply(col, view.eye, norm(d), math::len(d));
                }
                hdr[i] = add(scale(hdr[i], 1.0 - a), scale(col, a));
            };
            if self.shot.retro.is_some() {
                ps1::each(w, t.top, t.h, sp, true, true, |i, q, _, iz| blend(i, [q[0], q[1], q[2], iz]));
            } else {
                raster_each(w, t.top, t.h, sp, blend);
            }
        }
        t.translucent = list;
    }

    fn locate(&self, id: u32) -> (usize, usize) {
        let g = id - 1;
        let pi = self.tri_base.partition_point(|&b| b <= g) - 1;
        (pi, (g - self.tri_base[pi]) as usize)
    }

    /// How each part gets from sub-frame `s` to the frame's middle view.
    fn to_middle(&self, view: &View, s: &Sub, frame: &Frame) -> Vec<Shift> {
        let mid = &frame.mid;
        (0..self.scene.parts.len())
            .map(|pi| {
                let (x, y) = (&s.xf[pi], &mid.xf[pi]);
                if !s.seen[pi] || x.scale <= 0.0 {
                    return Shift::Far;
                }
                // World space now to world space at the middle: y after the inverse of x.
                let ratio = y.scale / x.scale;
                let col = |m: &Xform, j: usize| [m.rot[0][j], m.rot[1][j], m.rot[2][j]];
                let turn = |v: V3| {
                    let model = [dot(col(x, 0), v), dot(col(x, 1), v), dot(col(x, 2), v)];
                    scale(y.dir(model), ratio)
                };
                let axes = [turn(view.right), turn(view.up), turn(view.fwd)];
                // Where this sub-frame's eye lands, seen from the middle eye.
                let off = sub(add(turn(sub(view.eye, x.t)), y.t), mid.view.eye);
                let m = [mid.view.right, mid.view.up, mid.view.fwd].map(|a| ([dot(a, axes[0]), dot(a, axes[1]), dot(a, axes[2])], dot(a, off)));
                // A bound on the shift on screen over the part's bounding sphere.
                let part = s.part(self.scene, pi);
                let c = sub(x.point(part.center), view.eye);
                let c = [dot(c, view.right), dot(c, view.up), dot(c, view.fwd)];
                let r = part.radius * x.scale;
                let moved = math::len(sub(m.map(|(a, d)| dot(a, c) + d), c));
                let mut spin = 0.0f32;
                for (i, (a, _)) in m.iter().enumerate() {
                    for (j, v) in a.iter().enumerate() {
                        spin += (v - if i == j { 1.0 } else { 0.0 }).powi(2);
                    }
                }
                let corner = 0.5 * (self.shot.width as f32).hypot(self.shot.height as f32) / view.focal;
                let px = (1.0 + corner) * view.focal / (c[2] - r).max(view.near);
                // A clip bends the part itself, which no one transform follows.
                if s.bend.get(pi).is_some_and(|&b| b * x.scale * px > 0.25) {
                    return Shift::Bends;
                }
                let shift = (moved + spin.sqrt() * r) * px;
                if shift <= 0.25 {
                    Shift::None
                } else if shift <= FAST {
                    Shift::Slides(m)
                } else {
                    Shift::Far
                }
            })
            .collect()
    }

    /// Ambient and direct light at a point of triangle `ti` of part `pi`, emission left out,
    /// and whether the surface is seen side-on there (where Fresnel swings fastest).
    #[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
    fn surface(&self, view: &View, s: &Sub, frame: &Frame, pi: usize, ti: usize, bary: [f32; 2], textured_at: [f32; 2], ray: V3, layer: u8) -> (V3, V3, bool) {
        let (p, n, surf) = self.spot(view, s, &frame.look, pi, ti, bary, textured_at, ray);
        let v = scale(ray, -1.0);
        let part = s.part(self.scene, pi);
        let (mut a, d, surf) = match &self.scene.mats[part.tri_mat[ti] as usize].fuzz {
            Some(fuzz) => {
                let (r, k) = (&part.rest.as_deref().unwrap_or(&part.pos)[3 * ti..][..3], bary);
                let rest = add(add(scale(r[0], 1.0 - k[0] - k[1]), scale(r[1], k[0])), scale(r[2], k[1]));
                let tuft = fuzz.tuft(rest, layer);
                let (a, d) = fuzz.shade(&surf, &tuft, p, n, v, fuzz.length * s.xf[pi].scale, &frame.lights, frame.look.ambient);
                (a, d, light::Surface { base: scale(surf.base, fuzz.tone(&tuft, n, v)), roughness: 1.0, ..surf })
            }
            None => {
                let (a, d) = light::shade(&surf, p, n, v, &frame.lights, frame.look.ambient);
                (a, d, surf)
            }
        };
        if let (Some(sky), Some(w)) = (&self.scene.sky.light, &self.shot.world) {
            let look = &frame.look;
            let soft = sky.on(&surf, n, v, look.ambient, |c, r| match &look.fog {
                Some(fog) => fog.apply(math::mul(c, look.tint), p, r, fog.sky_distance),
                None => math::mul(c, look.tint),
            });
            a = math::lerp(a, soft, w.sky_light);
        }
        (a, d, dot(n, v) < GRAZING)
    }

    /// The normal of triangle `ti` of part `pi` at a point, smoothed but without any bumps.
    fn unbumped(&self, s: &Sub, pi: usize, ti: usize, [b1, b2]: [f32; 2]) -> V3 {
        let (n, k) = (&s.part(self.scene, pi).nrm, 3 * ti);
        norm(s.xf[pi].dir(add(add(scale(n[k], 1.0 - b1 - b2), scale(n[k + 1], b1)), scale(n[k + 2], b2))))
    }

    /// The depth of the material's textures where such a ray meets triangle `ti` of part `pi`,
    /// if they have any.
    fn pit(&self, view: &View, s: &Sub, pi: usize, ti: usize, [b1, b2]: [f32; 2], ray: V3) -> Option<(pit::Pit<'_>, Xform)> {
        let (part, xp) = (s.part(self.scene, pi), s.xf[pi]);
        let tiles = &self.scene.mats[part.tri_mat[ti] as usize].tiles;
        if tiles.iter().all(|t| t.0.depth <= 0.0) {
            return None;
        }
        let k = 3 * ti;
        let mix = |v: &[V3]| add(add(scale(v[k], 1.0 - b1 - b2), scale(v[k + 1], b1)), scale(v[k + 2], b2));
        let (lp, ln) = (mix(&part.pos), mix(&part.nrm));
        let spread = math::len(sub(xp.point(lp), view.eye)) / view.focal / dot(norm(xp.dir(ln)), ray).abs().max(0.25);
        Some((pit::Pit::new(tiles, scale(lp, xp.scale), ln, xp.undo_dir(ray), spread)?, xp))
    }

    /// What a ray (unit direction `ray`, from `view`'s eye) finds on triangle `ti` of part
    /// `pi`: the point, its normal on the ray's side, and the material there with its
    /// textures, vertex colours, procedural pattern, wear and decals.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    fn spot(&self, view: &View, s: &Sub, look: &Look, pi: usize, ti: usize, [b1, b2]: [f32; 2], [t1, t2]: [f32; 2], ray: V3) -> (V3, V3, light::Surface) {
        let inv_f = 1.0 / view.focal;
        let (part, xp) = (s.part(self.scene, pi), &s.xf[pi]);
        let b0 = 1.0 - b1 - b2;
        let k = 3 * ti;
        let lerp3 = |a: V3, b: V3, c: V3| add(add(scale(a, b0), scale(b, b1)), scale(c, b2));
        let ln = lerp3(part.nrm[k], part.nrm[k + 1], part.nrm[k + 2]);
        let mut n = norm(xp.dir(ln));
        let lp = lerp3(part.pos[k], part.pos[k + 1], part.pos[k + 2]);
        let p = xp.point(lp);
        let v = scale(ray, -1.0);
        if dot(n, v) < 0.0 {
            n = scale(n, -1.0);
        }
        let mi = part.tri_mat[ti] as usize;
        let m = &self.scene.mats[mi];
        let mut surf = light::Surface { base: look.base[mi], metallic: m.metallic, roughness: m.roughness, ao: 1.0 };
        for maps in [&m.maps, &m.relief].into_iter().flatten() {
            let uv0 = part.uv[k];
            let (u1, u2) = (part.uv[k + 1], part.uv[k + 2]);
            let t0 = 1.0 - t1 - t2;
            let uv = [
                uv0[0] * t0 + u1[0] * t1 + u2[0] * t2,
                uv0[1] * t0 + u1[1] * t1 + u2[1] * t2,
            ];
            let dist = math::len(sub(p, view.eye));
            let texels = part.uv_density[ti] * maps.width() as f32 * dist * inv_f / dot(n, v).max(0.25);
            let lod = texels.max(1e-6).log2();
            let got = if self.nearest() { maps.nearest(uv) } else { maps.sample(uv, lod) };
            if let Some(mut b) = got.base {
                if let Some(a) = &maps.alpha {
                    b = scale(b, 1.0 / self.texel(a, uv, lod)[0].max(1e-5));
                }
                surf.base = if maps.tinted { math::mul(b, surf.base) } else { b };
            }
            surf.roughness = got.roughness.unwrap_or(surf.roughness);
            surf.metallic = got.metallic.unwrap_or(surf.metallic);
            surf.ao = got.ao.unwrap_or(surf.ao);
            if let Some(c) = got.normal {
                let tn = [2.0 * c[0] - 1.0, 2.0 * c[1] - 1.0, 2.0 * c[2] - 1.0];
                let tt = norm(xp.dir(part.tan[ti]));
                let tt = norm(sub(tt, scale(n, dot(n, tt))));
                let bt = scale(cross(n, tt), part.tan_w[ti]);
                n = norm(add(add(scale(tt, tn[0]), scale(bt, tn[1])), scale(n, tn[2].max(0.05))));
            }
        }
        if !m.tiles.is_empty() {
            let spread = math::len(sub(p, view.eye)) * inv_f / dot(n, v).max(0.25);
            let mut at = scale(lp, xp.scale);
            if let Some(pit) = pit::Pit::new(&m.tiles, at, ln, xp.undo_dir(ray), spread) {
                at = pit.at;
            }
            n = self.tile(&m.tiles, at, ln, xp, spread, n, &mut surf);
        }
        if !part.col.is_empty() {
            surf.base = math::mul(surf.base, lerp3(part.col[k], part.col[k + 1], part.col[k + 2]));
        }
        if let Some(pr) = &m.procedural {
            let (base, nn) = procedural(pr, lp, n, xp, part);
            if let Some(b) = base {
                surf.base = b;
            }
            n = nn;
        }
        if let Some(w) = &m.wear {
            let c = wear_cover(w, part, lp, p, n);
            if c > 0.0 {
                surf.base = math::lerp(surf.base, w.color, c);
                surf.roughness += (w.roughness.unwrap_or(surf.roughness) - surf.roughness) * c;
                surf.metallic *= 1.0 - c;
            }
        }
        if let Some(c) = &m.contours {
            let face = norm(xp.dir(cross(sub(part.pos[k + 1], part.pos[k]), sub(part.pos[k + 2], part.pos[k]))));
            let c = (contour_cover(c, xp, lp, face, ray, math::len(sub(p, view.eye)) * inv_f) * c.strength.at(look.now).clamp(0.0, 1.0), c.color.map(srgb_to_linear));
            surf.base = math::lerp(surf.base, c.1, c.0);
            surf.metallic *= 1.0 - c.0;
        }
        if !self.decals.is_empty() {
            n = self.decals.apply(&self.shot.decals, look.now, p, n, &mut surf);
        }
        (p, n, surf)
    }

    /// Lay `tiles` over `surf` at `lp` (metres, along the part's axes) where the surface
    /// faces `ln`, a pixel `spread` metres wide there. Returns the normal `n`, bumped.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    fn tile(&self, tiles: &[(shot::Tile, std::sync::Arc<tex::PbrMaps>)], lp: V3, ln: V3, xp: &Xform, spread: f32, n: V3, surf: &mut light::Surface) -> V3 {
        let face = sides(ln);
        let mut tilt = [0.0; 3];
        let (mut roughness, mut metallic) = (None, None);
        for (t, maps) in tiles {
            let lod = (spread * maps.width() as f32 / t.across()).max(1e-6).log2();
            let (mut base, mut rough, mut metal, mut ao) = ([0.0; 3], None, None, 0.0);
            for (axis, w) in face.into_iter().enumerate().filter(|f| f.1 > 0.0) {
                let (across, up) = t.frame(axis, ln[axis]);
                let uv = [dot(lp, across) / t.across(), dot(lp, up) / t.across()];
                let got = if self.nearest() { maps.nearest(uv) } else { maps.sample(uv, lod) };
                base = add(base, scale(got.base.unwrap_or([1.0; 3]), w));
                rough = got.roughness.map(|r| rough.unwrap_or(0.0) + w * r);
                metal = got.metallic.map(|m| metal.unwrap_or(0.0) + w * m);
                ao += w * got.ao.unwrap_or(1.0);
                if let Some(c) = got.normal {
                    let steep = w * t.bump / (2.0 * c[2] - 1.0).max(0.1);
                    tilt = add(tilt, add(scale(across, steep * (2.0 * c[0] - 1.0)), scale(up, steep * (2.0 * c[1] - 1.0))));
                }
            }
            let grey = [dot(base, [0.2126, 0.7152, 0.0722]); 3];
            let base = math::lerp(grey, base, t.saturation);
            surf.base = math::mul(surf.base, math::mul(base, t.tint));
            // Paths find for themselves what a depth image keeps out.
            if t.depth <= 0.0 || maps.height.is_none() || self.shot.real.is_none() {
                surf.ao *= ao;
            }
            (roughness, metallic) = (roughness.or(rough), metallic.or(metal));
        }
        (surf.roughness, surf.metallic) = (roughness.unwrap_or(surf.roughness), metallic.unwrap_or(surf.metallic));
        let tilt = xp.dir(tilt);
        norm(add(n, sub(tilt, scale(n, dot(n, tilt)))))
    }

    /// What the images of glowing spots among `tiles` show there, as [`Renderer::tile`] lays them.
    fn tile_glow(&self, tiles: &[(shot::Tile, std::sync::Arc<tex::PbrMaps>)], lp: V3, ln: V3, spread: f32) -> V3 {
        let mut all = [1.0; 3];
        for (t, map) in tiles.iter().filter_map(|(t, maps)| Some((t, maps.glow.as_ref()?))) {
            let lod = (spread * map.width() as f32 / t.across()).max(1e-6).log2();
            let mut glow = [0.0; 3];
            for (axis, w) in sides(ln).into_iter().enumerate().filter(|f| f.1 > 0.0) {
                let (across, up) = t.frame(axis, ln[axis]);
                glow = add(glow, scale(self.texel(map, [dot(lp, across) / t.across(), dot(lp, up) / t.across()], lod), w));
            }
            all = math::mul(all, glow);
        }
        all
    }

    /// Whether textures show hard-edged texels (`texture_filter`).
    fn nearest(&self) -> bool {
        self.shot.texture_filter == "nearest"
    }

    /// One colour map at `uv`, filtered as the shot asks.
    fn texel(&self, map: &tex::Mipped, uv: [f32; 2], lod: f32) -> V3 {
        if self.nearest() { map.nearest(uv) } else { map.sample(uv, lod) }
    }

    /// Light a spot gives off itself: the material's emissive colour, times its
    /// emissive image where it has one.
    fn emission(&self, view: &View, s: &Sub, look: &Look, pi: usize, ti: usize, [b1, b2]: [f32; 2]) -> V3 {
        let (part, xp) = (s.part(self.scene, pi), &s.xf[pi]);
        let mi = part.tri_mat[ti] as usize;
        let m = &self.scene.mats[mi];
        let k = 3 * ti;
        let mut glow = scale(m.emissive, look.glow[mi]);
        if glow != [0.0; 3] && m.tiles.iter().any(|t| t.1.glow.is_some()) {
            let w = [1.0 - b1 - b2, b1, b2];
            let mix = |v: &[V3]| add(add(scale(v[k], w[0]), scale(v[k + 1], w[1])), scale(v[k + 2], w[2]));
            let (lp, ln) = (mix(&part.pos), mix(&part.nrm));
            let to = sub(xp.point(lp), view.eye);
            let spread = math::len(to) / view.focal / dot(norm(xp.dir(ln)), norm(to)).abs().max(0.25);
            let at = scale(lp, xp.scale);
            let at = pit::Pit::new(&m.tiles, at, ln, xp.undo_dir(norm(to)), spread).map_or(at, |pit| pit.at);
            glow = math::mul(glow, self.tile_glow(&m.tiles, at, ln, spread));
        }
        let Some(em) = &m.emissive_map else { return glow };
        let uv = mix_uv([part.uv[k], part.uv[k + 1], part.uv[k + 2]], [1.0 - b1 - b2, b1, b2]);
        let p = xp.point(add(add(scale(part.pos[k], 1.0 - b1 - b2), scale(part.pos[k + 1], b1)), scale(part.pos[k + 2], b2)));
        let texels = part.uv_density[ti] * em.0.width() as f32 * math::len(sub(p, view.eye)) / view.focal;
        math::mul(glow, self.texel(&em.0, uv, texels.max(1e-6).log2()))
    }

    /// Colour `t`'s rows: the sky, or each pixel's surface, reused from earlier
    /// sub-frames where its colour has settled.
    fn shade(&self, view: &View, s: &Sub, frame: &Frame, t: &mut Target) {
        let (sky, look) = (&self.scene.sky, &frame.look);
        // Frame rows, not the band's: a spot then rounds to the same cell in any band.
        let (mid, first) = (&frame.mid.view, t.top + t.rows.start);
        let last = (t.w as f32, self.shot.height as f32);
        let (cx, cy) = (view.cx, view.cy);
        let inv_f = 1.0 / view.focal;
        let moves = if self.reuses(frame) { self.to_middle(view, s, frame) } else { Vec::new() };
        let mut cache = std::mem::take(&mut t.cache);
        let per_triangle = self.per_triangle();
        // Moved parts and jittered views differ between samples.
        t.lit.clear();
        // The part the last pixel showed, and the triangle ids it owns.
        let (mut pi, mut ids) = (0usize, 0u32..0u32);
        for i in t.span() {
            let id = t.id[i];
            let (x, y) = ((i % t.w) as f32 + 0.5, (i / t.w) as f32 + 0.5);
            let (dx, dy) = ((x - cx) * inv_f, (cy - y) * inv_f);
            let ray = || norm(add(add(scale(view.right, dx), scale(view.up, dy)), view.fwd));
            if id == 0 {
                let ray = ray();
                let col = math::mul(sky.sample(ray), look.tint);
                t.hdr[i] = match &look.fog {
                    Some(fog) => add(fog.apply(col, view.eye, ray, fog.sky_distance), fog.halo(view.eye, ray, fog.sky_distance, &frame.lights)),
                    None => col,
                };
                continue;
            }
            if !ids.contains(&id) {
                pi = self.locate(id).0;
                let first = self.tri_base[pi] + 1;
                ids = first..first + self.scene.parts[pi].tri_mat.len() as u32;
            }
            let ti = (id - ids.start) as usize;
            t.time.samples += 1;
            let inv_z = t.inv_z[i];
            // The cell of the middle view this spot sits in, and its depth there.
            let cell = match moves.get(pi) {
                // Every fibre is its own colour.
                _ if self.scene.mats[self.scene.parts[pi].tri_mat[ti] as usize].fuzz.is_some() => None,
                None | Some(Shift::Far) => None,
                Some(Shift::None) => reuse::cell(t.w, i % t.w, i / t.w - t.rows.start, i / t.w + t.top, first).map(|c| (c, inv_z)),
                Some(Shift::Slides(m)) => {
                    let z = 1.0 / inv_z;
                    let q = m.map(|(a, d)| dot(a, [dx * z, dy * z, z]) + d);
                    let iz = 1.0 / q[2];
                    let (qx, qy) = (mid.cx + q[0] * mid.focal * iz, mid.cy - q[1] * mid.focal * iz);
                    let inside = q[2] >= mid.near && qx >= 0.0 && qy >= 0.0 && qx < last.0 && qy < last.1;
                    inside.then(|| reuse::cell(t.w, qx as usize, i / t.w - t.rows.start, qy as usize, first)).flatten().map(|c| (c, iz))
                }
                Some(Shift::Bends) => {
                    let (part, [b1, b2]) = (&self.scene.parts[pi], t.bary[i]);
                    let k = 3 * ti;
                    let lp = add(add(scale(part.pos[k], 1.0 - b1 - b2), scale(part.pos[k + 1], b1)), scale(part.pos[k + 2], b2));
                    let d = sub(frame.mid.xf[pi].point(lp), mid.eye);
                    let q = [dot(d, mid.right), dot(d, mid.up), dot(d, mid.fwd)];
                    let iz = 1.0 / q[2];
                    let (qx, qy) = (mid.cx + q[0] * mid.focal * iz, mid.cy - q[1] * mid.focal * iz);
                    let inside = q[2] >= mid.near && qx >= 0.0 && qy >= 0.0 && qx < last.0 && qy < last.1;
                    let near = (qx - x).hypot(qy - (y + t.top as f32)) <= FAST;
                    (inside && near).then(|| reuse::cell(t.w, qx as usize, i / t.w - t.rows.start, qy as usize, first)).flatten().map(|c| (c, iz))
                }
            };
            let mats = &self.scene.parts[pi].tri_mat;
            let found = cell.map(|(c, iz)| {
                cache.find(c, id, iz, |o| {
                    ids.contains(&o)
                        && mats[(o - ids.start) as usize] == mats[ti]
                        && dot(self.face_n[o as usize - 1], self.face_n[id as usize - 1]) > 0.95
                })
            });
            let textured_at = if self.shot.retro.is_some() { t.uv_bary[i] } else { t.bary[i] };
            let (ambient, direct) = match found {
                Some(reuse::Found::Colour(a, d)) => (a, d),
                other => {
                    t.time.shaded += 1;
                    let (a, d, side_on) = match per_triangle {
                        None => self.surface(view, s, frame, pi, ti, t.bary[i], textured_at, ray(), t.layer[i]),
                        Some(how) => {
                            let corners = t.lit.entry(id).or_insert_with(|| self.corner_light(how, view, s, &frame.lights, pi, ti));
                            let [b1, b2] = t.bary[i];
                            let surf = self.spot(view, s, look, pi, ti, t.bary[i], textured_at, ray()).2;
                            let d = light::Direct::mix(corners, [1.0 - b1 - b2, b1, b2]).on(&surf);
                            (light::ambient_on(&surf, look.ambient), d, false)
                        }
                    };
                    if let Some(reuse::Found::Shade(at)) = other {
                        cache.put(at, a, d, frame.subs.len(), side_on);
                    }
                    (a, d)
                }
            };
            let lit = match &self.shot.ao {
                Some(ao) => {
                    let a = t.ao[i];
                    scale(add(scale(ambient, a), direct), 1.0 - ao.direct.clamp(0.0, 1.0) * (1.0 - a))
                }
                None => add(ambient, direct),
            };
            let col = add(lit, self.emission(view, s, look, pi, ti, textured_at));
            t.hdr[i] = match &look.fog {
                Some(fog) => {
                    // Distance along the ray to the surface.
                    let reach = (1.0 + dx * dx + dy * dy).sqrt() / inv_z;
                    let ray = ray();
                    add(fog.apply(col, view.eye, ray, reach), fog.halo(view.eye, ray, reach, &frame.lights))
                }
                None => col,
            };
        }
        t.cache = cache;
    }

    /// Splat each star as a point, over the background only.
    fn splat_stars(&self, view: &View, stars: &[(V3, f32)], look: &Look, t: &mut Target) {
        // `t` may be a band: a star on its edge still gives it the rows it covers.
        // Frame rows, so rounding matches a whole-frame render.
        let (cx, cy, top) = (view.cx, view.cy + t.top as f32, t.top as isize);
        let last_row = (self.shot.height - 1) as f32;
        for &(d, b) in stars {
            let z = dot(d, view.fwd);
            if z <= 0.0 {
                continue;
            }
            let sx = cx + dot(d, view.right) / z * view.focal - 0.5;
            let sy = cy - dot(d, view.up) / z * view.focal - 0.5;
            if sx < 0.0 || sy < 0.0 || sx >= (t.w - 1) as f32 || sy >= last_row {
                continue;
            }
            let (x0, y0) = (sx as usize, sy.floor() as isize);
            let (fx, fy) = (sx - x0 as f32, sy - y0 as f32);
            let y0 = y0 - top;
            if y0 < -1 || y0 >= t.h as isize {
                continue;
            }
            let b = b * look.fog.as_ref().map_or(1.0, |g| g.transmittance(view.eye, d, g.sky_distance));
            for (dx, dy, w) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
                let y = y0 + dy;
                if y < 0 || y >= t.h as isize {
                    continue;
                }
                let i = y as usize * t.w + x0 + dx;
                if t.id[i] == 0 {
                    t.hdr[i] = add(t.hdr[i], [b * w; 3]);
                }
            }
        }
    }

    /// HDR to 8-bit sRGB.
    fn resolve(&self, t: &mut Canvas, f: i32, now: f32, exposure: f32, threads: usize) {
        let post = &self.shot.post;
        post::bloom(&mut t.hdr, t.w, t.h, post, &mut t.bloom, threads);
        post::flare(&mut t.hdr, t.w, t.h, post, &mut t.flare);
        post::lens(&mut t.hdr, t.w, t.h, post, now, &mut t.dof);
        let grain = post::Grain::at(post, f);
        let (hdr, w) = (&t.hdr, t.w);
        post::par_rows(&mut t.rgb, 3 * w, threads, |top, rgb| {
            for (i, (o, c)) in rgb.chunks_exact_mut(3).zip(&hdr[top * w..]).enumerate() {
                let d = post::to_display(*c, post, exposure);
                let mut s = d.map(linear_to_srgb);
                if let Some(g) = &grain {
                    s = g.apply(s, i % w, top + i / w);
                }
                for k in 0..3 {
                    o[k] = (s[k] * 255.0 + 0.5) as u8;
                }
            }
        });
    }
}

pub(crate) mod smallpoly {
    /// Up to 4 corners: a triangle clipped by one plane.
    pub struct Poly {
        v: [super::Cv; 4],
        n: usize,
    }
    impl Poly {
        pub fn new() -> Self {
            let z = super::Cv { p: [0.0; 3], b: [0.0; 3] };
            Poly { v: [z; 4], n: 0 }
        }
        pub fn push(&mut self, c: super::Cv) {
            if self.n < 4 {
                self.v[self.n] = c;
                self.n += 1;
            }
        }
        pub fn len(&self) -> usize {
            self.n
        }
    }
    impl std::ops::Index<usize> for Poly {
        type Output = super::Cv;
        fn index(&self, i: usize) -> &super::Cv {
            &self.v[i]
        }
    }
}

/// First and last pixel (of `n`) whose centre lies between the least and greatest of
/// three coordinates; none for the many small triangles that fall between centres.
#[inline]
pub(crate) fn centres(a: f32, b: f32, c: f32, n: usize) -> Option<(usize, usize)> {
    // A hair of slack, so rounding here never drops a pixel the edge tests keep.
    let lo = (a.min(b).min(c) - 0.501).ceil().max(0.0);
    let hi = (a.max(b).max(c) - 0.499).floor().min(n as f32 - 1.0);
    (lo <= hi).then_some((lo as usize, hi as usize))
}

/// Rasterise one screen triangle (`[x, y, 1/z]`, `y` in frame rows) into the
/// visibility buffer of `t`'s rows.
fn raster(t: &mut Target, p: [[f32; 3]; 3], b: [V3; 3], id: u32, double_sided: bool, keep: impl Fn(V3) -> bool) {
    let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0]);
    // Outward counter-clockwise faces turn clockwise once y points down.
    if area.abs() < 1e-12 || (area > 0.0 && !double_sided) {
        return;
    }
    let Some((x0, x1)) = centres(p[0][0], p[1][0], p[2][0], t.w) else { return };
    let Some((y0, y1)) = centres(p[0][1], p[1][1], p[2][1], t.top + t.h) else { return };
    let y0 = y0.max(t.top);
    let inv_area = 1.0 / area;
    let edge = |a: [f32; 3], c: [f32; 3], x: f32, y: f32| (c[0] - a[0]) * (y - a[1]) - (c[1] - a[1]) * (x - a[0]);
    for y in y0..=y1 {
        let py = y as f32 + 0.5;
        let row = (y - t.top) * t.w;
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            let w0 = edge(p[1], p[2], px, py) * inv_area;
            let w1 = edge(p[2], p[0], px, py) * inv_area;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let iz = w0 * p[0][2] + w1 * p[1][2] + w2 * p[2][2];
            let i = row + x;
            if iz <= t.inv_z[i] {
                continue;
            }
            // Perspective-correct weights of the screen corners, then of the source triangle.
            let (q0, q1, q2) = (w0 * p[0][2] / iz, w1 * p[1][2] / iz, w2 * p[2][2] / iz);
            let sb = add(add(scale(b[0], q0), scale(b[1], q1)), scale(b[2], q2));
            if !keep(sb) {
                continue;
            }
            t.inv_z[i] = iz;
            t.id[i] = id;
            t.bary[i] = [sb[1], sb[2]];
            t.layer[i] = t.drawing;
        }
    }
}

/// Whether a part's bounding sphere can cover any of rows `0..h` of `view`
/// (a band's view, its first row at 0). Spheres crossing the near plane always can.
fn reaches_rows(view: &View, x: &Xform, part: &Part, h: usize) -> bool {
    ball_reaches_rows(view, x, part.center, part.radius, h)
}

/// Whether a ball (model-space `center`, `radius`) under `x` can reach rows `0..h` of `view`.
fn ball_reaches_rows(view: &View, x: &Xform, center: V3, radius: f32, h: usize) -> bool {
    let c = sub(x.point(center), view.eye);
    let r = radius * x.scale;
    let (vy, vz) = (dot(c, view.up), dot(c, view.fwd));
    if vz - r <= view.near {
        return true;
    }
    // Highest and lowest y/z over the sphere's bounding box (z > 0 throughout).
    let (top, bottom) = (vy + r, vy - r);
    let hi = (top / (vz - r)).max(top / (vz + r));
    let lo = (bottom / (vz - r)).min(bottom / (vz + r));
    // Screen y grows downwards; one row of slack for pixel-centre rounding.
    let (y0, y1) = (view.cy - hi * view.focal - 1.0, view.cy - lo * view.focal + 1.0);
    y1 >= 0.0 && y0 < h as f32
}

/// Split every triangle into four, `levels` times (corners stay unwelded).
fn subdivide(part: &mut Part, levels: u32) {
    for _ in 0..levels {
        let n = part.tri_mat.len();
        let (mut pos, mut nrm, mut uv) = (Vec::with_capacity(12 * n), Vec::with_capacity(12 * n), Vec::with_capacity(12 * n));
        let painted = !part.col.is_empty();
        let mut col = Vec::with_capacity(if painted { 12 * n } else { 0 });
        let mut per_tri = Vec::with_capacity(4 * n);
        for t in 0..n {
            let k = 3 * t;
            let mid = |a: usize, b: usize| {
                (math::lerp(part.pos[k + a], part.pos[k + b], 0.5), norm(add(part.nrm[k + a], part.nrm[k + b])),
                 [0.5 * (part.uv[k + a][0] + part.uv[k + b][0]), 0.5 * (part.uv[k + a][1] + part.uv[k + b][1])])
            };
            let c = |a: usize| (part.pos[k + a], part.nrm[k + a], part.uv[k + a]);
            let (m01, m12, m20) = (mid(0, 1), mid(1, 2), mid(2, 0));
            for tri in [[c(0), m01, m20], [m01, c(1), m12], [m20, m12, c(2)], [m01, m12, m20]] {
                for (p, nn, u) in tri {
                    pos.push(p);
                    nrm.push(nn);
                    uv.push(u);
                }
                per_tri.push(t);
            }
            if painted {
                let cc = |a: usize| part.col[k + a];
                let cm = |a: usize, b: usize| math::lerp(part.col[k + a], part.col[k + b], 0.5);
                let (c01, c12, c20) = (cm(0, 1), cm(1, 2), cm(2, 0));
                col.extend([cc(0), c01, c20, c01, cc(1), c12, c20, c12, cc(2), c01, c12, c20]);
            }
        }
        part.pos = pos;
        part.nrm = nrm;
        part.uv = uv;
        part.col = col;
        part.tri_mat = per_tri.iter().map(|&t| part.tri_mat[t]).collect();
        part.tan = per_tri.iter().map(|&t| part.tan[t]).collect();
        part.tan_w = per_tri.iter().map(|&t| part.tan_w[t]).collect();
        part.uv_density = per_tri.iter().map(|&t| part.uv_density[t] * 2.0).collect();
    }
}

/// Subdivide, then push each corner out from the part centre by noise; corners
/// that share a position move together, so the surface stays closed. Normals
/// are rebuilt smooth across shared positions.
fn displace(part: &mut Part, pr: &shot::Procedural) {
    subdivide(part, 2);
    for p in &mut part.pos {
        // Blender's Clouds texture at noise size 0.6 m, values spread to about 0..1.
        let q = scale(sub(*p, part.center), 1.0 / 0.6);
        let d = ((sky::fbm(q, 3, 21) - 0.5) * 3.0 + 0.5).clamp(0.0, 1.0) * pr.displace;
        let r = sub(*p, part.center);
        *p = add(*p, scale(norm(r), d));
    }
    let key = |p: V3| p.map(|c| (c * 1e4).round() as i64);
    let mut acc: std::collections::HashMap<[i64; 3], V3> = Default::default();
    for c in part.pos.chunks_exact(3) {
        let n = cross(sub(c[1], c[0]), sub(c[2], c[0]));
        for &p in c {
            let e = acc.entry(key(p)).or_insert([0.0; 3]);
            *e = add(*e, n);
        }
    }
    for (i, p) in part.pos.iter().enumerate() {
        part.nrm[i] = norm(acc[&key(*p)]);
    }
}

/// Two-tone noise colour and a bumped normal at model-space point `lp`.
fn procedural(pr: &shot::Procedural, lp: V3, n: V3, xp: &Xform, part: &Part) -> (Option<V3>, V3) {
    let oct = pr.octaves;
    // Metres per noise-space unit.
    let unit = if pr.space == "world" { 1.0 } else { (2.0 * part.radius).max(1e-3) };
    let lp = if pr.space == "world" { lp } else { add(scale(sub(lp, part.center), 1.0 / unit), [0.5; 3]) };
    let eps = 0.25 / pr.detail_scale.max(pr.scale);
    // The coarse noise here and a step along each axis; colour only needs the first.
    let coarse = if pr.bump > 0.0 {
        sky::fbm_steps(scale(lp, pr.scale), eps * pr.scale, oct, 3)
    } else if pr.colors.is_some() {
        [sky::fbm(scale(lp, pr.scale), oct, 3); 4]
    } else {
        return (None, n);
    };
    let cells = pr.pattern == "cells";
    // Cells: 1 inside a cell, falling to 0 in a crack.
    let w = pr.crack_width.max(1e-4);
    let open = |edge: f32| math::smoothstep(0.5 * w, w, edge);
    let here = if cells { sky::cells(scale(lp, pr.scale), 5) } else { (1.0, 0.0) };
    let base = pr.colors.map(|[c0, c1]| {
        if cells {
            let cell = math::lerp(c0, c1, (0.65 * here.1 + 0.35 * ((coarse[0] - 0.3) / 0.4)).clamp(0.0, 1.0));
            return math::lerp(pr.crack.unwrap_or(scale(c0, 0.25)), cell, open(here.0));
        }
        let t = if pr.pattern == "bands" {
            let along = pr.scale * lp[match pr.axis.as_str() { "x" => 0, "y" => 1, _ => 2 }];
            let warp = pr.distortion * (2.0 * coarse[0] - 1.0);
            0.5 + 0.5 * (20.0 * along + warp).sin()
        } else {
            ((coarse[0] - 0.3) / 0.4).clamp(0.0, 1.0)
        };
        math::lerp(c0, c1, t)
    });
    if pr.bump <= 0.0 {
        return (base, n);
    }
    let fine = sky::fbm_steps(scale(lp, pr.detail_scale), eps * pr.detail_scale, oct.min(4), 9);
    let grooves: [f32; 4] = if cells && pr.crack_depth > 0.0 {
        let at = |d: V3| open(sky::cells(scale(add(lp, d), pr.scale), 5).0);
        [open(here.0), at([eps, 0.0, 0.0]), at([0.0, eps, 0.0]), at([0.0, 0.0, eps])].map(|o| pr.crack_depth * (o - 1.0))
    } else {
        [0.0; 4]
    };
    let height = |k: usize| coarse[k] + 0.5 * fine[k] + grooves[k];
    let g = [1, 2, 3].map(|k| (height(k) - height(0)) / eps);
    let g = scale(xp.dir(g), 1.0 / unit);
    let tangential = sub(g, scale(n, dot(n, g)));
    (base, norm(sub(n, scale(tangential, pr.bump))))
}

/// Blend the puffs over `t`, far to near. Each is a soft disc facing the
/// camera, lit once at its centre (shadows included), with a noise grain, and
/// thinned where it passes into the surfaces behind it, or a picture from its emitter's sheet lit the same way.
/// `gap` frames pass until the next sub-frame: small puffs are drawn along their way there.
fn particle_pass(view: &View, puffs: &[particles::Puff], sheets: &[Option<std::sync::Arc<particles::Sheet>>], lights: &[light::FrameLight], look: &Look, gap: f32, t: &mut Target) {
    if puffs.is_empty() {
        return;
    }
    let to_view = |p: V3| {
        let d = sub(p, view.eye);
        [dot(d, view.right), dot(d, view.up), dot(d, view.fwd)]
    };
    let mut order: Vec<(f32, usize)> = puffs
        .iter()
        .enumerate()
        .map(|(k, p)| (to_view(p.pos)[2], k))
        .filter(|&(z, k)| z > view.near + puffs[k].radius * 0.5)
        .collect();
    order.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    for (z, k) in order {
        let p = &puffs[k];
        let c = to_view(p.pos);
        // Frame rows, so rounding matches a whole-frame render.
        let (sx, sy) = (view.cx + c[0] * view.focal / z, (view.cy + t.top as f32) - c[1] * view.focal / z);
        let px = p.radius * view.focal / z;
        // Below a pixel or so, draw a pixel-sized disc with the same coverage.
        let (reach, thin) = if px < 0.75 { (0.75, (px / 0.75).powi(2)) } else { (px, 1.0) };
        // The half of its way on screen before now, and after.
        let way = if gap > 0.0 && p.step != [0.0; 3] {
            let q = to_view(add(p.pos, scale(p.step, 0.5 * gap)));
            if q[2] > view.near { [view.cx + q[0] * view.focal / q[2] - sx, (view.cy + t.top as f32) - q[1] * view.focal / q[2] - sy] } else { [0.0; 2] }
        } else {
            [0.0; 2]
        };
        let long = 2.0 * way[0].hypot(way[1]);
        // Its light is spread over the streak.
        let thin = if long > 0.5 { thin * 2.0 * reach / (2.0 * reach + long) } else { thin };
        let x0 = (sx - reach - way[0].abs()).floor().max(0.0) as usize;
        let y0 = ((sy - reach - way[1].abs()).floor().max(0.0) as usize).max(t.top);
        let x1 = ((sx + reach + way[0].abs()).ceil() as isize).min(t.w as isize - 1);
        let y1 = ((sy + reach + way[1].abs()).ceil() as isize).min((t.top + t.h) as isize - 1);
        if x1 < x0 as isize || y1 < y0 as isize || p.alpha * thin <= 1e-4 {
            continue;
        }
        let mut col = math::mul(p.color, add(look.ambient, scatter(p.pos, lights)));
        col = add(col, scale(p.color, p.glow));
        if let Some(fog) = &look.fog {
            let d = sub(p.pos, view.eye);
            col = fog.apply(col, view.eye, norm(d), math::len(d));
        }
        let seed = p.id as f32 * 0.618;
        let sheet = p.pic.as_ref().and_then(|pic| Some((pic, sheets.get(pic.emitter)?.as_ref()?)));
        for y in y0..=y1 as usize {
            for x in x0..=x1 as usize {
                let (mut dx, mut dy) = (x as f32 + 0.5 - sx, y as f32 + 0.5 - sy);
                if long > 0.5 {
                    // From the nearest point of the way.
                    let u = ((dx * way[0] + dy * way[1]) / (0.25 * long * long)).clamp(-1.0, 1.0);
                    (dx, dy) = (dx - u * way[0], dy - u * way[1]);
                }
                let (dx, dy) = (dx / reach, dy / reach);
                let d2 = dx * dx + dy * dy;
                // A picture fills its square, turned within the circle.
                if d2 >= 1.0 && sheet.is_none() {
                    continue;
                }
                let i = (y - t.top) * t.w + x;
                // The share of the puff's depth through this pixel that is in front of the surface.
                let half = p.radius * (1.0 - d2).max(0.04).sqrt();
                let behind = if t.inv_z[i] > 0.0 { 1.0 / t.inv_z[i] } else { f32::INFINITY };
                let front = ((behind - (z - half)) / (2.0 * half).max(1e-4)).clamp(0.0, 1.0);
                if front <= 0.0 {
                    continue;
                }
                if let Some((pic, sheet)) = sheet {
                    let c = sheet.sample(pic, dx, dy, reach);
                    let k = p.alpha * thin * front;
                    t.hdr[i] = std::array::from_fn(|n| t.hdr[i][n] * (1.0 - c[3] * k) + col[n] * c[n] * k);
                    continue;
                }
                let grain = 0.45 + 1.1 * particles::grain(1.6 * dx + seed, 1.6 * dy + 0.37 * seed);
                let a = (p.alpha * thin * (1.0 - d2) * (1.0 - d2) * front * grain).min(1.0);
                t.hdr[i] = add(scale(t.hdr[i], 1.0 - a), scale(col, a));
            }
        }
    }
}

/// Light a puff takes from the lamps and suns, shadows included, as a dull
/// sphere: half the light a face turned square to it would get.
fn scatter(p: V3, lights: &[light::FrameLight]) -> V3 {
    let mut e = [0.0; 3];
    for l in lights {
        let (dir, rgb) = if l.point {
            let d = sub(l.vec, p);
            let r2 = dot(d, d).max(1e-4);
            (scale(d, 1.0 / r2.sqrt()), scale(l.rgb, 1.0 / r2))
        } else {
            (l.vec, l.rgb)
        };
        let vis = l.shadow.as_ref().map_or(1.0, |m| m.lit(p, dir));
        e = add(e, scale(rgb, vis * 0.5 / std::f32::consts::PI));
    }
    e
}

/// How much of a texture projected along each axis shows on a surface facing `n`: only one,
/// except where it faces between two.
fn sides(n: V3) -> V3 {
    let face = norm(n).map(|c| c.powi(8));
    let face = face.map(|c| if c < 0.02 * (face[0] + face[1] + face[2]) { 0.0 } else { c });
    scale(face, 1.0 / (face[0] + face[1] + face[2]))
}

/// How much the lines of `c` cover a pixel `spread` metres wide at `lp` on a face with normal `face`.
fn contour_cover(c: &shot::Contours, xp: &Xform, lp: V3, face: V3, ray: V3, spread: f32) -> f32 {
    let axis = overlay::axis(&c.axis).unwrap_or(2);
    let mut up = [0.0; 3];
    up[axis] = 1.0;
    let (height, up) = match c.space.as_str() {
        "object" => (lp[axis], scale(xp.dir(up), 1.0 / xp.scale.max(1e-9))),
        _ => (xp.point(lp)[axis], up),
    };
    // Height gained along the face for a step across the ray.
    let slant = dot(face, ray);
    let climb = math::len(sub(up, scale(face, dot(up, ray) / if slant.abs() < 1e-3 { 1e-3f32.copysign(slant) } else { slant })));
    // Level ground has no line to cross it, only one that would fill it.
    if math::len(cross(up, face)) < 1e-3 * math::len(up) {
        return 0.0;
    }
    let pixel = (climb * spread).max(1e-12);
    let cover = |every: f32, width: f32| {
        let off = (height - c.from) / every;
        let away = (off - off.round()).abs() * every / pixel;
        // Lines closer together than they are wide would only turn the surface dark.
        let room = math::smoothstep(1.5, 3.0, every / pixel / width);
        (0.5 * width.max(1.0) + 0.5 - away).clamp(0.0, 1.0) * width.min(1.0) * room
    };
    let bold = if c.bold_every > 0 { cover(c.every * c.bold_every as f32, c.bold_width.unwrap_or(2.0 * c.width)) } else { 0.0 };
    cover(c.every, c.width).max(bold)
}

/// How much wear covers a point, 0..=1: streaks hanging from the top of the
/// part down its steep faces (from the part-space point `lp`, so they stay on
/// a moving part) and grime below a world height (from the world point `p`).
fn wear_cover(w: &shot::Wear, part: &Part, lp: V3, p: V3, n: V3) -> f32 {
    let mut cover = 0.0f32;
    if w.streaks > 0.0 {
        // Streaks need a face to run down: none on floors and roofs.
        let steep = 1.0 - math::smoothstep(0.55, 0.9, n[2].abs());
        if steep > 0.0 {
            let s = w.streak_scale;
            // Noise stretched twelvefold down the face gives thin runs, each
            // reaching its own way down from the top of the part.
            let runs = sky::fbm([lp[0] * s, lp[1] * s, lp[2] * s / 12.0], 3, 21);
            let reach = 0.3 + 1.4 * sky::fbm([lp[0] * s * 0.5, lp[1] * s * 0.5, 0.0], 2, 22);
            let drop = (part.hi[2] - lp[2]) / (part.hi[2] - part.lo[2]).max(1e-3);
            let t = 0.68 - 0.3 * w.streaks;
            cover = steep * math::smoothstep(t, t + 0.08, runs) * (1.0 - math::smoothstep(0.4 * reach, reach, drop));
        }
    }
    if let Some([full, none]) = w.grime {
        // The edge wanders by up to half the band either way.
        let span = none - full;
        if span < 0.0 {
            // From the top down: runs of dirt, thinning out as they go.
            let runs = (sky::fbm([lp[0] * 9.0, lp[1] * 9.0, lp[2] * 0.7], 4, 24) - 0.5) * 2.5 * span;
            return cover.max(math::smoothstep(none, full, p[2] + runs)) * w.strength;
        }
        if p[2] < full - 0.5 * span {
            return w.strength;
        }
        if p[2] < none + 0.5 * span {
            let ragged = (sky::fbm(scale(lp, 2.0), 3, 23) - 0.5) * span;
            cover = cover.max(math::smoothstep(none, full, p[2] + ragged));
        }
    }
    cover * w.strength
}

/// Call `f(pixel, [b0, b1, b2, 1/z])` for each pixel centre inside a screen triangle
/// (`[x, y, 1/z]`, `y` in frame rows) on rows `top..top + h`, with perspective-correct
/// barycentrics; `pixel` counts from row `top`. Both windings draw. A centre exactly
/// on an edge shared by two triangles goes to one of them only (the top-left rule),
/// so a blended surface has no doubled seams.
fn raster_each(w: usize, top: usize, h: usize, p: [[f32; 3]; 3], mut f: impl FnMut(usize, [f32; 4])) {
    let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0]);
    if area.abs() < 1e-12 {
        return;
    }
    let inv_area = 1.0 / area;
    // Wound so that the inside is on the positive side of every edge.
    let q = if area > 0.0 { p } else { [p[0], p[2], p[1]] };
    let x0 = p.iter().map(|v| v[0]).fold(f32::MAX, f32::min).floor().max(0.0) as usize;
    let x1 = (p.iter().map(|v| v[0]).fold(f32::MIN, f32::max).ceil() as isize).min(w as isize - 1);
    let y0 = (p.iter().map(|v| v[1]).fold(f32::MAX, f32::min).floor().max(0.0) as usize).max(top);
    let y1 = (p.iter().map(|v| v[1]).fold(f32::MIN, f32::max).ceil() as isize).min((top + h) as isize - 1);
    if x1 < x0 as isize || y1 < y0 as isize {
        return;
    }
    let edge = |a: [f32; 3], c: [f32; 3], x: f32, y: f32| (c[0] - a[0]) * (y - a[1]) - (c[1] - a[1]) * (x - a[0]);
    // Each edge as a start and a direction, taken from the same end by both triangles
    // sharing it, so their two answers are exact opposites. A left or top edge (`owns`)
    // keeps the centres lying on it.
    let [e0, e1, e2] = [(q[0], q[1]), (q[1], q[2]), (q[2], q[0])].map(|(a, c)| {
        let owns = c[1] < a[1] || (c[1] == a[1] && c[0] > a[0]);
        let (from, to, side) = if (c[1], c[0]) < (a[1], a[0]) { (c, a, -1.0) } else { (a, c, 1.0) };
        (from, side * (to[0] - from[0]), side * (to[1] - from[1]), owns)
    });
    let covers = |(a, dx, dy, owns): ([f32; 3], f32, f32, bool), x: f32, y: f32| {
        let e = dx * (y - a[1]) - dy * (x - a[0]);
        e > 0.0 || (e == 0.0 && owns)
    };
    for y in y0..=y1 as usize {
        let py = y as f32 + 0.5;
        for x in x0..=x1 as usize {
            let px = x as f32 + 0.5;
            if !(covers(e0, px, py) && covers(e1, px, py) && covers(e2, px, py)) {
                continue;
            }
            let w0 = edge(p[1], p[2], px, py) * inv_area;
            let w1 = edge(p[2], p[0], px, py) * inv_area;
            let w2 = 1.0 - w0 - w1;
            let iz = w0 * p[0][2] + w1 * p[1][2] + w2 * p[2][2];
            f((y - top) * w + x, [w0 * p[0][2] / iz, w1 * p[1][2] / iz, w2 * p[2][2] / iz, iz]);
        }
    }
}

/// Element `i` (from 1) of the base-`b` Halton sequence, in `0..1`.
fn halton(mut i: usize, b: usize) -> f32 {
    let (mut f, mut r) = (1.0f32, 0.0f32);
    while i > 0 {
        f /= b as f32;
        r += f * (i % b) as f32;
        i /= b;
    }
    r
}

/// Per-run statistics.
#[derive(Debug, Clone)]
pub struct Stats {
    pub frames: usize,
    pub load_s: f64,
    pub render_s: f64,
    pub threads: usize,
}

/// Expand `f_%04d.png`-style patterns (also `####`).
pub fn frame_path(pattern: &str, f: i32) -> PathBuf {
    if let Some(i) = pattern.find('%') {
        let rest = &pattern[i + 1..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if rest[digits.len()..].starts_with('d') {
            let width = digits.trim_start_matches('0').parse::<usize>().unwrap_or(0);
            let tail = &rest[digits.len() + 1..];
            return PathBuf::from(format!("{}{:0width$}{}", &pattern[..i], f, tail, width = width));
        }
    }
    if let Some(i) = pattern.find('#') {
        let n = pattern[i..].chars().take_while(|&c| c == '#').count();
        return PathBuf::from(format!("{}{:0n$}{}", &pattern[..i], f, &pattern[i + n..], n = n));
    }
    PathBuf::from(pattern)
}

pub fn encode_png(w: usize, h: usize, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(rgb).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Render `frames` (a subset of the shot's range is fine) to `pattern`, on `threads` threads.
/// Returns the seconds it took and where they went; `each` hears about every finished frame.
///
/// A worker that cannot get memory for its shadow maps hands its frame back and
/// stops, freeing what it held. What is left over is rendered one frame at a
/// time, and only then is the failure reported.
pub fn render_frames(
    shot: &Shot,
    scene: &Scene,
    frames: &[i32],
    pattern: &str,
    threads: usize,
    each: &(dyn Fn(i32, &Timings) + Sync),
) -> Result<(f64, Timings), String> {
    let write = |f: i32, rgb: &[u8]| write_frame(shot, pattern, f, rgb);
    render_to(shot, scene, frames, threads, &write, each)
}

/// Write the finished pixels of frame `f` to its place in `pattern`.
fn write_frame(shot: &Shot, pattern: &str, f: i32, rgb: &[u8]) -> Result<(), String> {
    let [w, h] = shot.retro.as_ref().map_or([shot.width, shot.height], |r| r.out);
    write_png(&frame_path(pattern, f), &encode_png(w, h, rgb)?)
}

/// Never leave half a picture behind if the render is stopped.
fn write_png(path: &Path, png: &[u8]) -> Result<(), String> {
    let part = path.with_extension("part");
    std::fs::write(&part, png).and_then(|()| std::fs::rename(&part, path)).map_err(|e| format!("write {}: {e}", path.display()))
}

/// As [`render_frames`], but into `sheet`, which is then written to `path`; with
/// a `pattern` the same frames are written there too. Each frame renders once.
#[expect(clippy::too_many_arguments, reason = "render_frames with a sheet")]
pub fn render_sheet(
    shot: &Shot,
    scene: &Scene,
    sheet: &sheet::Sheet,
    frames: &[i32],
    path: &Path,
    pattern: Option<&str>,
    threads: usize,
    each: &(dyn Fn(i32, &Timings) + Sync),
) -> Result<(f64, Timings), String> {
    let start = Instant::now();
    let add = |f: i32, rgb: &[u8]| {
        if let Some(pattern) = pattern {
            write_frame(shot, pattern, f, rgb)?;
        }
        sheet.add(f, rgb)
    };
    let (_, time) = render_to(shot, scene, frames, threads, &add, each)?;
    write_png(path, &sheet.png()?)?;
    Ok((start.elapsed().as_secs_f64(), time))
}

/// Takes the number and the finished 8-bit pixels of a frame, on any thread.
type Done<'a> = dyn Fn(i32, &[u8]) -> Result<(), String> + Sync + 'a;

/// Render `frames` and hand the finished 8-bit pixels of each to `done`.
fn render_to(
    shot: &Shot,
    scene: &Scene,
    frames: &[i32],
    threads: usize,
    done: &Done,
    each: &(dyn Fn(i32, &Timings) + Sync),
) -> Result<(f64, Timings), String> {
    let start = Instant::now();
    // With a clip playing, each worker poses its own copy of the scene per frame.
    let posing = !scene.posed.is_empty();
    let shared = Renderer::new(shot, scene);
    let workers = threads.clamp(1, frames.len().max(1));
    let inner = (threads / workers).max(1);
    let queue = std::sync::Mutex::new(frames.iter().rev().copied().collect::<Vec<i32>>());
    let locked = |e: std::sync::PoisonError<_>| format!("render queue: {e}");
    let work = |last: bool| -> Result<Timings, String> {
        let mut t = Canvas::new(shot.width, shot.height, inner);
        let mut sum = Timings::default();
        let mut local = posing.then(|| scene.clone());
        loop {
            let Some(f) = queue.lock().map_err(locked)?.pop() else { return Ok(sum) };
            let posed_now;
            let r = match &mut local {
                Some(s) => {
                    skin::pose(s, shot.fps, shot.moment(f).at);
                    posed_now = shared.reposed(s);
                    &posed_now
                }
                None => &shared,
            };
            if let Err(e) = r.render_into(f, inner, &mut t) {
                if last {
                    return Err(e);
                }
                eprintln!("warning: {e}; going on with fewer threads");
                queue.lock().map_err(locked)?.push(f);
                return Ok(sum);
            }
            let mut clock = Instant::now();
            done(f, &t.rgb)?;
            t.time.lap(Stage::Png, &mut clock);
            each(f, &t.time);
            sum.merge(&std::mem::take(&mut t.time));
        }
    };
    let results: Vec<Result<Timings, String>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..workers).map(|_| s.spawn(|| work(false))).collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("render thread panicked".into()))).collect()
    });
    let mut sum = Timings::default();
    for t in results {
        sum.merge(&t?);
    }
    sum.merge(&work(true)?);
    Ok((start.elapsed().as_secs_f64(), sum))
}

/// Render one frame to RGB bytes (for tests and embedding).
pub fn render_rgb(shot: &Shot, scene: &Scene, f: i32) -> Vec<u8> {
    render_rgb_on(shot, scene, f, 1)
}

/// As [`render_rgb`], with the frame split between `threads` threads.
pub fn render_rgb_on(shot: &Shot, scene: &Scene, f: i32, threads: usize) -> Vec<u8> {
    let mut posed = None;
    if !scene.posed.is_empty() {
        let mut s = scene.clone();
        skin::pose(&mut s, shot.fps, shot.moment(f).at);
        posed = Some(s);
    }
    let r = Renderer::new(shot, posed.as_ref().unwrap_or(scene));
    let mut t = Canvas::new(shot.width, shot.height, threads);
    r.render_into(f, threads, &mut t).expect("the shadow maps fit in memory");
    t.rgb
}

/// How far apart two 8-bit images are.
#[derive(Debug, Clone, Copy)]
pub struct Diff {
    /// Peak signal to noise ratio in dB (infinite when equal).
    pub psnr: f64,
    /// Largest difference in any channel of any pixel.
    pub worst: u8,
    /// Share of pixels with some channel more than 4 levels off.
    pub off: f64,
}

/// Compare two PNGs of the same size.
pub fn compare_png(a: &Path, b: &Path) -> Result<Diff, String> {
    let read = |p: &Path| -> Result<(u32, u32, Vec<u8>), String> {
        let mut dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(p).map_err(|e| format!("read {}: {e}", p.display()))?));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut r = dec.read_info().map_err(|e| format!("{}: {e}", p.display()))?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("png too large")?];
        let info = r.next_frame(&mut buf).map_err(|e| format!("{}: {e}", p.display()))?;
        let ch = info.color_type.samples();
        let rgb = buf[..info.buffer_size()].chunks_exact(ch).flat_map(|px| if ch < 3 { [px[0]; 3] } else { [px[0], px[1], px[2]] }).collect();
        Ok((info.width, info.height, rgb))
    };
    let ((wa, ha, a), (wb, hb, b)) = (read(a)?, read(b)?);
    if (wa, ha) != (wb, hb) {
        return Err(format!("sizes differ: {wa}x{ha} and {wb}x{hb}"));
    }
    let (mut sq, mut worst, mut off) = (0u64, 0u8, 0usize);
    for (pa, pb) in a.chunks_exact(3).zip(b.chunks_exact(3)) {
        let d = [0, 1, 2].map(|k| pa[k].abs_diff(pb[k]));
        sq += d.iter().map(|&v| v as u64 * v as u64).sum::<u64>();
        let m = d[0].max(d[1]).max(d[2]);
        worst = worst.max(m);
        off += (m > 4) as usize;
    }
    let mse = sq as f64 / a.len().max(1) as f64;
    let psnr = if mse == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64 * 255.0 / mse).log10() };
    Ok(Diff { psnr, worst, off: off as f64 / (a.len() / 3).max(1) as f64 })
}

/// Parse a shot file; returns it with the directory its paths are relative to.
pub fn read_shot(path: &Path) -> Result<(Shot, PathBuf), String> {
    read_shot_styled(path, None)
}

/// Parse a shot file's text and set its style up; `style` (`ps1`, `photoreal` or `lowpoly`) turns
/// that one on whether or not the file asks for it.
pub fn parse_shot(text: &str, style: Option<&str>) -> Result<Shot, String> {
    if style == Some("ps1") {
        return ps1::parse(text, true);
    }
    let mut shot: Shot = serde_json::from_str(text).map_err(|e| e.to_string())?;
    match (style, shot.style.as_deref()) {
        (Some("lowpoly"), None | Some("lowpoly")) | (None, Some("lowpoly")) => return lowpoly::parse(text),
        (Some("photoreal"), None | Some("photoreal")) | (None, Some("photoreal")) => photoreal::set_up(&mut shot)?,
        (Some(a), Some(b)) => return Err(format!("the file asks for style `{b}`, not `{a}`")),
        (Some(other), None) => return Err(format!("style `{other}`: expected ps1, photoreal or lowpoly")),
        (None, None) => {}
        (None, Some("ps1")) => return ps1::parse(text, false),
        (None, Some(other)) => return Err(format!("style `{other}`: expected ps1, photoreal or lowpoly")),
    }
    Ok(shot)
}

/// As [`read_shot`], with the style [`parse_shot`] is to turn on.
pub fn read_shot_styled(path: &Path, style: Option<&str>) -> Result<(Shot, PathBuf), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut shot = parse_shot(&text, style).map_err(|e| format!("shot {}: {e}", path.display()))?;
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let root = shot.root.as_ref().map_or(dir.clone(), |r| dir.join(r));
    shot.notes = fight::stage(&mut shot, &root)?;
    shot.notes.extend(shot.background_note());
    shot.validate()?;
    Ok((shot, root))
}

#[cfg(test)]
mod tests {
    use super::raster_each;

    /// A jittered grid of triangles, both windings, with corners on half pixels so
    /// that many centres lie exactly on edges: each inside pixel is drawn once.
    #[test]
    fn a_mesh_of_triangles_covers_each_pixel_once() {
        const N: usize = 12;
        for seed in 0..50usize {
            let at = |i: usize, j: usize| {
                // The rim stays straight; corners inside move by up to 1.5 pixels.
                let wob = |k: usize| if i == 0 || j == 0 || i == N || j == N { 0.0 } else { ((i * 7 + j * 13 + seed * k) % 7) as f32 * 0.5 - 1.5 };
                [(i * 5) as f32 + 2.5 + wob(3), (j * 5) as f32 + 2.5 + wob(5), 1.0]
            };
            let side = N * 5 + 5;
            let mut hits = vec![0u8; side * side];
            for i in 0..N {
                for j in 0..N {
                    let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
                    for tri in [[a, b, c], [a, d, c]] {
                        raster_each(side, 0, side, tri, |p, _| hits[p] += 1);
                    }
                }
            }
            for y in 3..N * 5 + 2 {
                for x in 3..N * 5 + 2 {
                    assert_eq!(hits[y * side + x], 1, "seed {seed}, pixel ({x}, {y})");
                }
            }
        }
    }
}
