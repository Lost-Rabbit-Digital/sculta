//! `sculta sprite`: game sprites with the look of a Blender Cycles sprite kit.
//!
//! A job is one picture of one scene, seen by a tilted orthographic camera (with a
//! pixel aspect, so a ground tile can stay square) under one sun and a plain sky.
//! It writes up to three transparent PNGs: the picture, a team-colour mask and the
//! shadow the scene throws on the ground, as a shadow catcher would.
//!
//! The pieces are chosen to match Cycles: its Perlin noise, a small node graph for
//! materials, a bump from that graph, GGX over Lambert, a Blackman-Harris pixel
//! filter and the Standard view (linear to sRGB, clipped). See `docs/sprite.md`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::Deserialize;

use crate::math::{add, cross, dot, mul, norm, scale, sub, V3};
use crate::trace::{Bvh, Hit, Tri};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub width: usize,
    pub height: usize,
    pub camera: Camera,
    pub sun: Sun,
    pub world: Sky,
    #[serde(default = "samples")]
    pub samples: usize,
    #[serde(default = "bounces")]
    pub bounces: usize,
    #[serde(default)]
    pub seed: u32,
    pub materials: BTreeMap<String, Material>,
    pub objects: Vec<Object>,
    /// Filter out the noise that is left.
    #[serde(default = "yes")]
    pub denoise: bool,
    /// Output PNGs; a pass without a path is not rendered.
    pub picture: Option<String>,
    pub team: Option<String>,
    pub shadow: Option<String>,
    /// Paths per pixel of the shadow pass (default a quarter of `samples`).
    pub shadow_samples: Option<usize>,
    /// Render only the pixels inside `[left, top, right, bottom]`; the rest stays clear.
    pub border: Option<[usize; 4]>,
}

fn samples() -> usize {
    64
}

fn bounces() -> usize {
    4
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub px_per_unit: f32,
    /// Degrees the camera looks down from the horizon; it looks toward +Y.
    pub elevation: f32,
    /// Width of a pixel over its height, as Blender's `pixel_aspect_x / pixel_aspect_y`.
    #[serde(default = "one")]
    pub pixel_aspect: f32,
    /// Pixel on which the world origin lands.
    pub anchor: [f32; 2],
}

fn one() -> f32 {
    1.0
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sun {
    /// The way the light travels.
    pub dir: V3,
    /// Irradiance, like Blender's sun strength.
    pub energy: f32,
    /// Linear RGB.
    pub color: V3,
    /// Degrees across the disc.
    #[serde(default)]
    pub angle: f32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sky {
    /// Linear RGB.
    pub color: V3,
    pub strength: f32,
}

/// A number or colour: written out, or the result of node `n`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Node { n: usize },
    Color(V3),
    Number(f32),
}

impl Default for Value {
    fn default() -> Self {
        Value::Number(0.0)
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Node {
    /// The point in the object's own coordinates.
    Object,
    /// The point in the world.
    Position,
    /// The smooth shading normal in the world, before any bump.
    Normal,
    /// Where the object's origin lies.
    Location,
    /// Where the point lies when the model rests: the object's `rest` matrix.
    Rest,
    /// `a` (a `rest` position) laid flat along the face's main axis, as `[u, v, 0]`.
    Planar { a: Value },
    /// Cycles' Ambient Occlusion node with one sample: 1 if a ray over the hemisphere gets `distance` far.
    Occlusion { distance: f32 },
    /// Cycles' Bevel node with one sample: the normal as if edges were rounded by `radius`.
    Rounded { radius: f32 },
    /// Mortar share (`Fac`) of Blender's Brick Texture.
    Brick { vector: Value, scale: f32, mortar: f32, smooth: f32, width: f32, height: f32, offset: f32 },
    /// A repeating sRGB picture, read at `vector`'s x and y (y up).
    Image { vector: Value, path: String },
    /// Cycles' fractal Perlin noise at `vector`, 0..1.
    Noise { vector: Value, scale: f32, detail: f32, #[serde(default = "half")] roughness: f32 },
    Math {
        f: String,
        a: Value,
        #[serde(default)]
        b: Value,
        #[serde(default)]
        c: Value,
    },
    VectorMath { f: String, a: Value, #[serde(default)] b: Value },
    Separate { a: Value, axis: usize },
    /// Linear colour ramp.
    Ramp { a: Value, stops: Vec<(f32, V3)> },
    MapRange { a: Value, from: [f32; 2], to: [f32; 2], #[serde(default)] smooth: bool },
    Mix { factor: Value, a: Value, b: Value },
}

fn half() -> f32 {
    0.5
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bump {
    pub height: Value,
    pub strength: f32,
    pub distance: f32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Material {
    /// Linear RGB.
    pub base: Value,
    #[serde(default = "rough")]
    pub roughness: Value,
    #[serde(default)]
    pub metallic: f32,
    /// Blender's "Specular IOR Level": 0.5 reflects 4 % head on, 0 nothing.
    #[serde(default = "half")]
    pub specular: f32,
    #[serde(default)]
    pub emission: Value,
    #[serde(default)]
    pub alpha: Option<Value>,
    #[serde(default)]
    pub bump: Option<Bump>,
    /// Painted white in the team mask.
    #[serde(default)]
    pub team: bool,
    #[serde(default)]
    pub nodes: Vec<Node>,
}

fn rough() -> Value {
    Value::Number(0.5)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Object {
    pub material: String,
    /// Row-major 4x4, object to world.
    pub matrix: [f32; 16],
    pub verts: Vec<V3>,
    pub faces: Vec<Vec<usize>>,
    #[serde(default)]
    pub smooth: bool,
    /// With `smooth`: edges sharper than this many degrees stay sharp (Edge Split).
    pub split: Option<f32>,
    /// Width of a two-segment bevel on edges sharper than 30 degrees.
    #[serde(default)]
    pub bevel: f32,
    /// Whether it throws shadows.
    #[serde(default = "yes")]
    pub shadow: bool,
    /// Whether the camera sees it; hidden from the camera it still throws shadows and bounces light.
    #[serde(default = "yes")]
    pub camera: bool,
    /// Catches shadows: the shadow pass shows on it what the others take from its light.
    #[serde(default)]
    pub catcher: bool,
    /// A hole in the picture: the camera sees nothing here, nor what lies behind.
    #[serde(default)]
    pub holdout: bool,
    /// Further materials; `face_slot` picks one per face, 0 being `material`.
    #[serde(default)]
    pub slots: Vec<String>,
    #[serde(default)]
    pub face_slot: Vec<usize>,
    /// Row-major 4x4, object to the model at rest (default `matrix`): what `rest` nodes read.
    pub rest: Option<[f32; 16]>,
    /// Melt the pieces into one surface first.
    pub remesh: Option<Remesh>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remesh {
    /// Voxel size in object units.
    pub voxel: f32,
    /// Then this many smoothing steps, each moving a vertex `factor` of the way to its neighbours' middle.
    #[serde(default)]
    pub iterations: usize,
    #[serde(default)]
    pub factor: f32,
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------- noise, as in Cycles

fn hash3(x: i32, y: i32, z: i32) -> u32 {
    let init = 0xdead_beefu32.wrapping_add(3 << 2).wrapping_add(13);
    let (mut a, mut b, mut c) = (init.wrapping_add(x as u32), init.wrapping_add(y as u32), init.wrapping_add(z as u32));
    for (i, k) in [14, 11, 25, 16, 4, 14, 24].into_iter().enumerate() {
        match i % 3 {
            0 => c = (c ^ b).wrapping_sub(b.rotate_left(k)),
            1 => a = (a ^ c).wrapping_sub(c.rotate_left(k)),
            _ => b = (b ^ a).wrapping_sub(a.rotate_left(k)),
        }
    }
    c
}

fn grad(h: u32, x: f32, y: f32, z: f32) -> f32 {
    let h = h & 15;
    let u = if h < 8 { x } else { y };
    let vt = if h == 12 || h == 14 { x } else { z };
    let v = if h < 4 { y } else { vt };
    (if h & 1 != 0 { -u } else { u }) + if h & 2 != 0 { -v } else { v }
}

/// Signed Perlin noise, about -1..1.
fn perlin(p: V3) -> f32 {
    let cell = p.map(f32::floor);
    let [fx, fy, fz] = sub(p, cell);
    let [x, y, z] = cell.map(|c| c as i32);
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let [u, v, w] = [fade(fx), fade(fy), fade(fz)];
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let at = |i: i32, j: i32, k: i32| grad(hash3(x + i, y + j, z + k), fx - i as f32, fy - j as f32, fz - k as f32);
    let near = lerp(lerp(at(0, 0, 0), at(1, 0, 0), u), lerp(at(0, 1, 0), at(1, 1, 0), u), v);
    let far = lerp(lerp(at(0, 0, 1), at(1, 0, 1), u), lerp(at(0, 1, 1), at(1, 1, 1), u), v);
    0.982 * lerp(near, far, w)
}

/// [`perlin`] with the eight corners in one AVX2 register: the same arithmetic, the same result.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
#[inline]
fn perlin_avx2(p: V3) -> f32 {
    use std::arch::x86_64::{
        __m256, __m256i, _mm256_add_epi32, _mm256_add_ps, _mm256_and_si256, _mm256_blendv_ps, _mm256_castsi256_ps,
        _mm256_cmpeq_epi32, _mm256_cmpgt_epi32, _mm256_cvtepi32_ps, _mm256_or_si256, _mm256_set1_epi32, _mm256_set1_ps,
        _mm256_setr_epi32, _mm256_slli_epi32, _mm256_srli_epi32, _mm256_storeu_ps, _mm256_sub_epi32, _mm256_sub_ps,
        _mm256_xor_ps, _mm256_xor_si256,
    };
    let cell = p.map(f32::floor);
    let [fx, fy, fz] = sub(p, cell);
    let [x, y, z] = cell.map(|c| c as i32);
    let init = 0xdead_beefu32.wrapping_add(3 << 2).wrapping_add(13) as i32;
    let xs = _mm256_setr_epi32(0, 1, 0, 1, 0, 1, 0, 1);
    let ys = _mm256_setr_epi32(0, 0, 1, 1, 0, 0, 1, 1);
    let zs = _mm256_setr_epi32(0, 0, 0, 0, 1, 1, 1, 1);
    let mut a = _mm256_add_epi32(_mm256_set1_epi32(init.wrapping_add(x)), xs);
    let mut b = _mm256_add_epi32(_mm256_set1_epi32(init.wrapping_add(y)), ys);
    let mut c = _mm256_add_epi32(_mm256_set1_epi32(init.wrapping_add(z)), zs);
    macro_rules! mix {
        ($a:ident, $b:ident, $k:literal) => {
            let turned = _mm256_or_si256(_mm256_slli_epi32::<$k>($b), _mm256_srli_epi32::<{ 32 - $k }>($b));
            $a = _mm256_sub_epi32(_mm256_xor_si256($a, $b), turned);
        };
    }
    mix!(c, b, 14);
    mix!(a, c, 11);
    mix!(b, a, 25);
    mix!(c, b, 16);
    mix!(a, c, 4);
    mix!(b, a, 14);
    mix!(c, b, 24);
    let h = _mm256_and_si256(c, _mm256_set1_epi32(15));
    let dx = _mm256_sub_ps(_mm256_set1_ps(fx), _mm256_cvtepi32_ps(xs));
    let dy = _mm256_sub_ps(_mm256_set1_ps(fy), _mm256_cvtepi32_ps(ys));
    let dz = _mm256_sub_ps(_mm256_set1_ps(fz), _mm256_cvtepi32_ps(zs));
    let below = |n: i32| _mm256_castsi256_ps(_mm256_cmpgt_epi32(_mm256_set1_epi32(n), h));
    let is = |n: i32| _mm256_cmpeq_epi32(h, _mm256_set1_epi32(n));
    let u = _mm256_blendv_ps(dy, dx, below(8));
    let vt = _mm256_blendv_ps(dz, dx, _mm256_castsi256_ps(_mm256_or_si256(is(12), is(14))));
    let v = _mm256_blendv_ps(vt, dy, below(4));
    let flip = |x: __m256, bit: __m256i| _mm256_xor_ps(x, _mm256_castsi256_ps(bit));
    let u = flip(u, _mm256_slli_epi32::<31>(h));
    let v = flip(v, _mm256_slli_epi32::<30>(_mm256_and_si256(h, _mm256_set1_epi32(2))));
    let mut at = [0.0f32; 8];
    let sum = _mm256_add_ps(u, v);
    // SAFETY: `at` holds eight floats.
    unsafe { _mm256_storeu_ps(at.as_mut_ptr(), sum) };
    blend(at, [fx, fy, fz])
}

/// Between the eight corners' values.
#[inline(always)]
fn blend(at: [f32; 8], [fx, fy, fz]: V3) -> f32 {
    let fade = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let [u, v, w] = [fade(fx), fade(fy), fade(fz)];
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let near = lerp(lerp(at[0], at[1], u), lerp(at[2], at[3], u), v);
    let far = lerp(lerp(at[4], at[5], u), lerp(at[6], at[7], u), v);
    0.982 * lerp(near, far, w)
}


/// Blender's Noise Texture "Fac" (fBM, lacunarity 2, normalized).
fn fbm(p: V3, detail: f32, roughness: f32) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: the CPU has AVX2.
        return unsafe { fbm_avx2(p, detail, roughness) };
    }
    fbm_by(p, detail, roughness, perlin)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn fbm_avx2(p: V3, detail: f32, roughness: f32) -> f32 {
    fbm_by(p, detail, roughness, |q| perlin_avx2(q))
}

#[inline(always)]
fn fbm_by(p: V3, detail: f32, roughness: f32, perlin: impl Fn(V3) -> f32) -> f32 {
    let (mut size, mut amp, mut most, mut sum) = (1.0f32, 1.0f32, 0.0f32, 0.0f32);
    let whole = detail.clamp(0.0, 15.0) as usize;
    for _ in 0..=whole {
        sum += perlin(scale(p, size)) * amp;
        most += amp;
        amp *= roughness;
        size *= 2.0;
    }
    let rest = detail - detail.floor();
    if rest > 0.0 {
        let more = sum + perlin(scale(p, size)) * amp;
        let a = 0.5 * sum / most + 0.5;
        let b = 0.5 * more / (most + amp) + 0.5;
        return a + (b - a) * rest;
    }
    0.5 * sum / most + 0.5
}

// ---------------------------------------------------------------- the material graph

fn get(v: &Value, done: &[V3]) -> V3 {
    match v {
        Value::Node { n } => done[*n],
        Value::Color(c) => *c,
        Value::Number(x) => [*x; 3],
    }
}

const MATHS: [&str; 11] =
    ["add", "subtract", "multiply", "divide", "power", "absolute", "minimum", "maximum", "sine", "less_than", "greater_than"];

fn math(f: &str, a: f32, b: f32) -> f32 {
    match f {
        "add" => a + b,
        "subtract" => a - b,
        "multiply" => a * b,
        "divide" => {
            if b == 0.0 {
                0.0
            } else {
                a / b
            }
        }
        "power" => a.abs().powf(b),
        "absolute" => a.abs(),
        "minimum" => a.min(b),
        "maximum" => a.max(b),
        "sine" => a.sin(),
        "less_than" => f32::from(u8::from(a < b)),
        "greater_than" => f32::from(u8::from(a > b)),
        _ => a,
    }
}

/// Blender's Brick Texture mortar share at `p` (already scaled).
fn brick(p: V3, mortar: f32, smooth: f32, width: f32, height: f32, offset: f32) -> f32 {
    let row = (p[1] / height).floor();
    let shift = if (row as i64).rem_euclid(2) == 0 { offset * width } else { 0.0 };
    let x = p[0] + shift - width * ((p[0] + shift) / width).floor();
    let y = p[1] - height * row;
    let near = x.min(y).min(width - x).min(height - y);
    if near >= mortar {
        return 0.0;
    }
    let depth = 1.0 - near / mortar;
    if smooth <= 0.0 || depth >= smooth {
        return 1.0;
    }
    let t = (depth / smooth).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ramp(stops: &[(f32, V3)], x: f32) -> V3 {
    let Some(first) = stops.first() else { return [0.0; 3] };
    if x <= first.0 {
        return first.1;
    }
    for pair in stops.windows(2) {
        let ((a, ca), (b, cb)) = (pair[0], pair[1]);
        if x <= b {
            let t = (x - a) / (b - a).max(1e-6);
            return add(scale(ca, 1.0 - t), scale(cb, t));
        }
    }
    stops[stops.len() - 1].1
}

// ---------------------------------------------------------------- textures

/// A picture for `image` nodes, in linear colour.
struct Texture {
    w: usize,
    h: usize,
    px: Vec<V3>,
}

impl Texture {
    fn open(path: &str) -> Result<Self, String> {
        let img = image::open(path).map_err(|e| format!("{path}: {e}"))?.to_rgb8();
        let linear = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        Ok(Texture { w: img.width() as usize, h: img.height() as usize, px: img.pixels().map(|p| p.0.map(linear)).collect() })
    }

    /// Linear interpolation, repeating; `v` runs up the picture.
    fn at(&self, u: f32, v: f32) -> V3 {
        let (x, y) = (u * self.w as f32 - 0.5, (1.0 - v) * self.h as f32 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let get = |dx: i64, dy: i64| {
            let i = (x0 as i64 + dx).rem_euclid(self.w as i64) as usize;
            let j = (y0 as i64 + dy).rem_euclid(self.h as i64) as usize;
            self.px[j * self.w + i]
        };
        let near = add(scale(get(0, 0), 1.0 - fx), scale(get(1, 0), fx));
        let far = add(scale(get(0, 1), 1.0 - fx), scale(get(1, 1), fx));
        add(scale(near, 1.0 - fy), scale(far, fy))
    }
}

// ---------------------------------------------------------------- geometry

/// Per triangle: what shading needs.
struct Face {
    /// Index of the material.
    object: u32,
    /// Index of the job's object.
    piece: u32,
    /// Corner positions in object coordinates.
    local: [V3; 3],
    /// Corner normals in world space.
    normal: [V3; 3],
}

/// What one job object gives its material nodes.
struct Piece {
    location: V3,
    rest: [f32; 16],
    rest_normal: [V3; 3],
    camera: bool,
    catcher: bool,
    holdout: bool,
}

/// The point a material is evaluated at.
#[derive(Clone, Copy)]
struct At<'f> {
    local: V3,
    world: V3,
    normal: V3,
    face: &'f Face,
}

struct Scene<'a> {
    job: &'a Job,
    materials: Vec<&'a Material>,
    faces: Vec<Face>,
    pieces: Vec<Piece>,
    textures: BTreeMap<String, Texture>,
    /// Per material: the nodes its bump height reads.
    bump_needs: Vec<Vec<bool>>,
    bvh: Option<Bvh>,
    sun: V3,
    sun_rgb: V3,
    sky: V3,
}

fn point(m: &[f32; 16], p: V3) -> V3 {
    [0, 1, 2].map(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

/// Normals go by the cofactor matrix, which also copes with uneven and mirroring scales.
fn cofactor(m: &[f32; 16]) -> [V3; 3] {
    let row = |r: usize| [m[4 * r], m[4 * r + 1], m[4 * r + 2]];
    let (a, b, c) = (row(0), row(1), row(2));
    let k = [cross(b, c), cross(c, a), cross(a, b)];
    if dot(a, k[0]) < 0.0 {
        k.map(|r| scale(r, -1.0))
    } else {
        k
    }
}

/// The object's vertices and faces, bevelled by Sculta's kernel when asked for.
/// A mesh the kernel will not bevel (open, or too thin) is drawn as it is.
fn shape(o: &Object) -> (Vec<V3>, Vec<Vec<usize>>) {
    if let Some(r) = &o.remesh {
        if let Some(out) = melted(o, r) {
            return out;
        }
    }
    if o.bevel > 0.0 {
        let mut mesh = sculta_core::PolyMesh::new();
        for v in &o.verts {
            mesh.add_vert(sculta_core::math::Vec3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2])));
        }
        // The kernel only bevels a mesh whose faces agree.
        let mut faces = o.faces.clone();
        orient(&o.verts, &mut faces);
        for f in &faces {
            mesh.add_face(f.to_vec(), 0, None);
        }
        mesh.ensure_outward_winding();
        let sharp = sculta_core::selector::EdgeSelector::Sharp { min_deg: 30.0 };
        if let Ok(out) = sculta_core::ops::bevel_edges(&mesh, &sharp, f64::from(o.bevel), 2, 1) {
            let verts = out.verts.iter().map(|v| [v.x as f32, v.y as f32, v.z as f32]).collect();
            let faces = out.faces.iter().map(|f| f.verts.to_vec()).collect();
            return (verts, faces);
        }
    }
    (o.verts.clone(), o.faces.clone())
}

/// Voxel remesh and smooth, as Blender's Remesh and Smooth modifiers.
fn melted(o: &Object, r: &Remesh) -> Option<(Vec<V3>, Vec<Vec<usize>>)> {
    let mut mesh = sculta_core::PolyMesh::new();
    for v in &o.verts {
        mesh.add_vert(sculta_core::math::Vec3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2])));
    }
    for f in &o.faces {
        mesh.add_face(f.to_vec(), 0, None);
    }
    mesh.ensure_outward_winding();
    let out = sculta_core::remesh::remesh_voxel(&mesh, f64::from(r.voxel), 0).ok()?;
    let mut verts: Vec<V3> = out.verts.iter().map(|v| [v.x as f32, v.y as f32, v.z as f32]).collect();
    let faces: Vec<Vec<usize>> = out.faces.iter().map(|f| f.verts.to_vec()).collect();
    for _ in 0..r.iterations {
        let mut sum = vec![([0.0; 3], 0u32); verts.len()];
        for f in &faces {
            for i in 0..f.len() {
                let (a, b) = (f[i], f[(i + 1) % f.len()]);
                sum[a] = (add(sum[a].0, verts[b]), sum[a].1 + 1);
                sum[b] = (add(sum[b].0, verts[a]), sum[b].1 + 1);
            }
        }
        for (v, (total, n)) in verts.iter_mut().zip(sum) {
            if n > 0 {
                let middle = scale(total, 1.0 / n as f32);
                *v = add(*v, scale(sub(middle, *v), r.factor));
            }
        }
    }
    Some((verts, faces))
}

/// Turn faces so that neighbours agree and closed pieces face outward, as Blender's
/// "recalculate normals" does: recipes need not wind their faces with care.
fn orient(verts: &[V3], faces: &mut [Vec<usize>]) {
    let mut edges: std::collections::HashMap<(usize, usize), Vec<usize>> = std::collections::HashMap::new();
    for (fi, f) in faces.iter().enumerate() {
        for i in 0..f.len() {
            let (a, b) = (f[i], f[(i + 1) % f.len()]);
            edges.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    let goes = |f: &[usize], a: usize, b: usize| (0..f.len()).any(|i| f[i] == a && f[(i + 1) % f.len()] == b);
    let mut seen = vec![false; faces.len()];
    for start in 0..faces.len() {
        if seen[start] {
            continue;
        }
        seen[start] = true;
        let mut piece = vec![start];
        let mut at = 0;
        while at < piece.len() {
            let fi = piece[at];
            at += 1;
            let f = faces[fi].clone();
            for i in 0..f.len() {
                let (a, b) = (f[i], f[(i + 1) % f.len()]);
                for &g in edges.get(&(a.min(b), a.max(b))).into_iter().flatten() {
                    if !seen[g] {
                        seen[g] = true;
                        if goes(&faces[g], a, b) {
                            faces[g].reverse();
                        }
                        piece.push(g);
                    }
                }
            }
        }
        let volume: f32 = piece.iter().map(|&fi| dot(verts[faces[fi][0]], newell(verts, &faces[fi]))).sum();
        if volume < 0.0 {
            for &fi in &piece {
                faces[fi].reverse();
            }
        }
    }
}

/// Newell's normal of a polygon, as long as twice its area.
fn newell(verts: &[V3], f: &[usize]) -> V3 {
    let mut n = [0.0; 3];
    for i in 0..f.len() {
        let (a, b) = (verts[f[i]], verts[f[(i + 1) % f.len()]]);
        n = add(n, cross(a, b));
    }
    n
}

impl<'a> Scene<'a> {
    /// With `ground`, a 60 unit square of it lies at height 0: what bounces off the
    /// ground in the shadow pass, and so lights the undersides of things just above it.
    fn new(job: &'a Job, ground: Option<&'a Material>) -> Result<Self, String> {
        let names: Vec<&String> = job.materials.keys().collect();
        let materials: Vec<&Material> = job.materials.values().collect();
        for (name, m) in &job.materials {
            let used = m.nodes.iter().enumerate().all(|(i, n)| refs(n).iter().all(|v| !matches!(v, Value::Node { n } if *n >= i)));
            let outputs =
                [Some(&m.base), Some(&m.roughness), Some(&m.emission), m.alpha.as_ref(), m.bump.as_ref().map(|b| &b.height)];
            if !used || outputs.iter().flatten().any(|v| matches!(v, Value::Node { n } if *n >= m.nodes.len())) {
                return Err(format!("material {name}: a node refers to one that does not come before it"));
            }
        }
        for node in job.materials.values().flat_map(|m| &m.nodes) {
            let known = |f: &str| MATHS.contains(&f);
            let f = match node {
                Node::Math { f, .. } if f != "multiply_add" && !known(f) => f,
                Node::VectorMath { f, .. } if f != "dot_product" && f != "length" && !known(f) => f,
                _ => continue,
            };
            return Err(format!("unknown math operation {f}"));
        }
        let mut materials = materials;
        let mut faces = Vec::new();
        let mut pieces = Vec::new();
        let mut textures = BTreeMap::new();
        for node in job.materials.values().flat_map(|m| &m.nodes) {
            if let Node::Image { path, .. } = node {
                if !textures.contains_key(path) {
                    textures.insert(path.clone(), Texture::open(path)?);
                }
            }
        }
        let mut tris = Vec::new();
        if let Some(ground) = ground {
            let (a, b, c, d) = ([-30.0, -30.0, 0.0], [30.0, -30.0, 0.0], [30.0, 30.0, 0.0], [-30.0, 30.0, 0.0]);
            for w in [[a, b, c], [a, c, d]] {
                // Not a caster: the sun's rays never need to meet it.
                tris.push(Tri { v0: w[0], e1: sub(w[1], w[0]), e2: sub(w[2], w[0]), part: 1, tri: faces.len() as u32, solid: false });
                faces.push(Face { object: materials.len() as u32, piece: u32::MAX, local: w, normal: [[0.0, 0.0, 1.0]; 3] });
            }
            materials.push(ground);
        }
        for o in &job.objects {
            let material = names.iter().position(|n| **n == o.material).ok_or_else(|| format!("no material {}", o.material))?;
            if o.faces.iter().any(|f| f.len() < 3 || f.iter().any(|&i| i >= o.verts.len())) {
                return Err("a face needs three or more of the object's vertices".into());
            }
            let (verts, mut polys) = shape(o);
            orient(&verts, &mut polys);
            let world: Vec<V3> = verts.iter().map(|&v| point(&o.matrix, v)).collect();
            let cof = cofactor(&o.matrix);
            let local_n: Vec<V3> = polys.iter().map(|f| newell(&verts, f)).collect();
            // Which faces each vertex is on, for smooth shading.
            let mut on: Vec<Vec<usize>> = vec![Vec::new(); verts.len()];
            for (fi, f) in polys.iter().enumerate() {
                for &v in f {
                    on[v].push(fi);
                }
            }
            // A bevelled solid is shaded smooth across the bevel only.
            let limit = o.split.unwrap_or(180.0).to_radians().cos();
            // The material of each face that came out; a bevel makes new faces, which take the nearest one's.
            let mut used = vec![material as u32];
            for slot in &o.slots {
                let i = names.iter().position(|n| *n == slot).ok_or_else(|| format!("no material {slot}"))?;
                used.push(i as u32);
            }
            let middle = |v: &[V3], f: &[usize]| scale(f.iter().fold([0.0; 3], |s, &i| add(s, v[i])), 1.0 / f.len() as f32);
            let before: Vec<(V3, u32)> = o
                .faces
                .iter()
                .enumerate()
                .map(|(i, f)| (middle(&o.verts, f), used[o.face_slot.get(i).copied().unwrap_or(0).min(used.len() - 1)]))
                .collect();
            let of_face = |f: &[usize]| {
                if used.len() == 1 {
                    return used[0];
                }
                let at = middle(&verts, f);
                let far = |p: V3| dot(sub(p, at), sub(p, at));
                before.iter().min_by(|a, b| far(a.0).total_cmp(&far(b.0))).map_or(used[0], |b| b.1)
            };
            let casts = o.shadow;
            let piece = pieces.len() as u32;
            let rest = o.rest.unwrap_or(o.matrix);
            pieces.push(Piece { location: [o.matrix[3], o.matrix[7], o.matrix[11]], rest, rest_normal: cofactor(&rest), camera: o.camera, catcher: o.catcher, holdout: o.holdout });
            for (fi, f) in polys.iter().enumerate() {
                let own = norm(local_n[fi]);
                let object = of_face(f);
                let corner = |v: usize| {
                    let n = if o.smooth {
                        on[v].iter().filter(|&&g| dot(norm(local_n[g]), own) >= limit - 1e-4).fold([0.0; 3], |s, &g| add(s, local_n[g]))
                    } else {
                        local_n[fi]
                    };
                    norm([dot(cof[0], n), dot(cof[1], n), dot(cof[2], n)])
                };
                for [a, b, c] in triangles(&verts, f, own) {
                    let w = [world[a], world[b], world[c]];
                    tris.push(Tri { v0: w[0], e1: sub(w[1], w[0]), e2: sub(w[2], w[0]), part: u32::from(!casts), tri: faces.len() as u32, solid: casts });
                    faces.push(Face { object, piece, local: [verts[a], verts[b], verts[c]], normal: [corner(a), corner(b), corner(c)] });
                }
            }
        }
        let c = job.sun.color;
        let bump_needs = materials.iter().map(|m| needs(m)).collect();
        Ok(Scene {
            pieces,
            textures,
            bump_needs,
            job,
            materials,
            faces,
            bvh: (!tris.is_empty()).then(|| Bvh::new(&tris)),
            sun: norm(scale(job.sun.dir, -1.0)),
            sun_rgb: scale(c, job.sun.energy),
            sky: scale(job.world.color, job.world.strength),
        })
    }
}

fn refs(n: &Node) -> Vec<&Value> {
    match n {
        Node::Object | Node::Position | Node::Normal | Node::Location | Node::Rest => vec![],
        Node::Occlusion { .. } | Node::Rounded { .. } => vec![],
        Node::Planar { a } => vec![a],
        Node::Brick { vector, .. } | Node::Image { vector, .. } => vec![vector],
        Node::Noise { vector, .. } => vec![vector],
        Node::Math { a, b, c, .. } => vec![a, b, c],
        Node::VectorMath { a, b, .. } => vec![a, b],
        Node::Separate { a, .. } | Node::Ramp { a, .. } | Node::MapRange { a, .. } => vec![a],
        Node::Mix { factor, a, b } => vec![factor, a, b],
    }
}

/// Which nodes the bump height reads, so that bumping does not run the rest again.
fn needs(m: &Material) -> Vec<bool> {
    let mut wanted = vec![false; m.nodes.len()];
    let mark = |v: &Value, wanted: &mut Vec<bool>| {
        if let Value::Node { n } = v {
            if let Some(w) = wanted.get_mut(*n) {
                *w = true;
            }
        }
    };
    if let Some(b) = &m.bump {
        mark(&b.height, &mut wanted);
        for i in (0..m.nodes.len()).rev() {
            if wanted[i] {
                for v in refs(&m.nodes[i]) {
                    mark(v, &mut wanted);
                }
            }
        }
    }
    wanted
}

/// Cut a flat polygon into triangles (ear clipping, so dished outlines work).
fn triangles(verts: &[V3], f: &[usize], n: V3) -> Vec<[usize; 3]> {
    let mut left: Vec<usize> = f.to_vec();
    let mut out = Vec::new();
    while left.len() > 3 {
        let len = left.len();
        let ear = (0..len).find(|&i| {
            let [a, b, c] = [left[(i + len - 1) % len], left[i], left[(i + 1) % len]];
            let (pa, pb, pc) = (verts[a], verts[b], verts[c]);
            if dot(cross(sub(pb, pa), sub(pc, pa)), n) <= 0.0 {
                return false;
            }
            !left.iter().any(|&v| {
                v != a && v != b && v != c && {
                    let p = verts[v];
                    [(pa, pb), (pb, pc), (pc, pa)].iter().all(|&(s, e)| dot(cross(sub(e, s), sub(p, s)), n) > 0.0)
                }
            })
        });
        let i = ear.unwrap_or(1);
        out.push([left[(i + len - 1) % len], left[i], left[(i + 1) % len]]);
        left.remove(i);
    }
    if left.len() == 3 {
        out.push([left[0], left[1], left[2]]);
    }
    out
}

// ---------------------------------------------------------------- light

/// PCG32.
struct Dice(u64);

impl Dice {
    fn one(&mut self) -> f32 {
        let old = self.0;
        self.0 = old.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let x = (((old >> 18) ^ old) >> 27) as u32;
        (x.rotate_right((old >> 59) as u32) >> 8) as f32 * (1.0 / 16_777_216.0)
    }
}

const TAU: f32 = std::f32::consts::TAU;

fn basis(n: V3) -> (V3, V3) {
    let t = norm(cross(if n[0].abs() > 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] }, n));
    (t, cross(n, t))
}

fn around(n: V3, cos: f32, turn: f32) -> V3 {
    let (t, b) = basis(n);
    let sin = (1.0 - cos * cos).max(0.0).sqrt();
    add(scale(n, cos), add(scale(t, sin * (TAU * turn).cos()), scale(b, sin * (TAU * turn).sin())))
}

/// What a ray finds, with the material worked out.
struct Surf {
    p: V3,
    /// Geometric normal, toward the ray's side.
    flat: V3,
    n: V3,
    base: V3,
    emission: V3,
    rough: f32,
    metal: f32,
    specular: f32,
    catcher: bool,
    team: bool,
}

/// How much of the light from a view `nv` a GGX surface of roughness `r` sends on,
/// as `f0 * a + b` (Karis' fit).
fn albedo(r: f32, nv: f32) -> [f32; 2] {
    let c = [-1.0, -0.0275, -0.572, 0.022];
    let d = [1.0, 0.0425, 1.04, -0.04];
    let q: [f32; 4] = std::array::from_fn(|i| c[i] * r + d[i]);
    let a004 = (q[0] * q[0]).min((-9.28 * nv).exp2()) * q[0] + q[1];
    [-1.04 * a004 + q[2], 1.04 * a004 + q[3]]
}

struct Lobes {
    f0: V3,
    diffuse: V3,
    boost: V3,
    a: f32,
    /// Chance of sending the next ray off the glossy lobe.
    glossy: f32,
}

impl Surf {
    fn lobes(&self, v: V3) -> Lobes {
        let nv = dot(self.n, v).max(1e-4);
        let r = self.rough.clamp(0.04, 1.0);
        let [a, b] = albedo(r, nv);
        let ess = (a + b).clamp(0.05, 1.0);
        let dielectric = 0.08 * self.specular;
        let f0 = add(scale([dielectric; 3], 1.0 - self.metal), scale(self.base, self.metal));
        // Energy that bounces between the facets comes out again.
        let boost = f0.map(|f| 1.0 + f * (1.0 - ess) / ess);
        let spec = dielectric * a + b;
        let diffuse = scale(self.base, (1.0 - self.metal) * (1.0 - spec).max(0.0));
        let gloss = (self.metal + (1.0 - self.metal) * spec) * 1.0;
        let dull = diffuse[0].max(diffuse[1]).max(diffuse[2]);
        let glossy = (gloss / (gloss + dull).max(1e-4)).clamp(0.05, 0.95);
        Lobes { f0, diffuse, boost, a: r * r, glossy }
    }

    /// Light sent from `l` to `v`, times the cosine at `l`; and the chance of picking `l`.
    fn send(&self, lobes: &Lobes, v: V3, l: V3) -> (V3, f32) {
        let nl = dot(self.n, l);
        if nl <= 0.0 || dot(self.flat, l) <= 0.0 {
            return ([0.0; 3], 0.0);
        }
        let nv = dot(self.n, v).max(1e-4);
        let h = norm(add(l, v));
        let (nh, vh) = (dot(self.n, h).max(0.0), dot(v, h).max(0.0));
        let a2 = lobes.a * lobes.a;
        let t = nh * nh * (a2 - 1.0) + 1.0;
        let dist = a2 / (std::f32::consts::PI * t * t);
        let g1 = |x: f32| 2.0 * x / (x + (a2 + (1.0 - a2) * x * x).sqrt());
        let lambda = |x: f32| 0.5 * ((1.0 + a2 * (1.0 - x * x) / (x * x)).sqrt() - 1.0);
        let shade = 1.0 / (1.0 + lambda(nv) + lambda(nl));
        let fres = (1.0 - vh).clamp(0.0, 1.0).powi(5);
        let spec = dist * shade / (4.0 * nv);
        let f = lobes.f0.map(|f0| f0 + (1.0 - f0) * fres);
        let out = add(scale(mul(f, lobes.boost), spec), scale(lobes.diffuse, nl / std::f32::consts::PI));
        let chance = lobes.glossy * dist * g1(nv) / (4.0 * nv) + (1.0 - lobes.glossy) * nl / std::f32::consts::PI;
        (out, chance)
    }

    fn pick(&self, lobes: &Lobes, v: V3, dice: &mut Dice) -> V3 {
        let which = dice.one();
        let (x, y) = (dice.one(), dice.one());
        if which >= lobes.glossy {
            return around(self.n, x.sqrt(), y);
        }
        // A facet among those the view can see (Heitz 2018).
        let (t, b) = basis(self.n);
        let ve = [dot(v, t), dot(v, b), dot(v, self.n).max(1e-4)];
        let vh = norm([lobes.a * ve[0], lobes.a * ve[1], ve[2]]);
        let len = vh[0] * vh[0] + vh[1] * vh[1];
        let t1 = if len > 1e-10 { scale([-vh[1], vh[0], 0.0], len.sqrt().recip()) } else { [1.0, 0.0, 0.0] };
        let t2 = cross(vh, t1);
        let r = x.sqrt();
        let (p1, mut p2) = (r * (TAU * y).cos(), r * (TAU * y).sin());
        let s = 0.5 * (1.0 + vh[2]);
        p2 = (1.0 - s) * (1.0 - p1 * p1).max(0.0).sqrt() + s * p2;
        let nh = add(add(scale(t1, p1), scale(t2, p2)), scale(vh, (1.0 - p1 * p1 - p2 * p2).max(0.0).sqrt()));
        let m = norm([lobes.a * nh[0], lobes.a * nh[1], nh[2].max(1e-6)]);
        let h = norm(add(add(scale(t, m[0]), scale(b, m[1])), scale(self.n, m[2])));
        sub(scale(h, 2.0 * dot(v, h)), v)
    }
}

impl Scene<'_> {
    fn closest(&self, o: V3, d: V3) -> Option<Hit> {
        self.bvh.as_ref()?.closest(o, d, 1e4)
    }

    /// Every node's value at `at`. Nodes only look at earlier ones; those not `wanted` are skipped.
    fn run(&self, nodes: &[Node], at: At, wanted: Option<&[bool]>, dice: &mut Dice, out: &mut Vec<V3>) {
        out.clear();
        for (i, node) in nodes.iter().enumerate() {
            if wanted.is_some_and(|w| !w[i]) {
                out.push([0.0; 3]);
                continue;
            }
            let piece = self.pieces.get(at.face.piece as usize);
            let value = match node {
                Node::Object => at.local,
                Node::Position => at.world,
                Node::Normal => at.normal,
                Node::Location => piece.map_or([0.0; 3], |p| p.location),
                Node::Rest => piece.map_or(at.world, |p| point(&p.rest, at.local)),
                Node::Planar { a } => {
                    let p = get(a, out);
                    let flat = cross(sub(at.face.local[1], at.face.local[0]), sub(at.face.local[2], at.face.local[0]));
                    let n = piece.map_or(flat, |q| [dot(q.rest_normal[0], flat), dot(q.rest_normal[1], flat), dot(q.rest_normal[2], flat)]);
                    let [x, y, z] = n.map(f32::abs);
                    if x > y.max(z) {
                        [p[1], p[2], 0.0]
                    } else if y > z {
                        [p[0], p[2], 0.0]
                    } else {
                        [p[0], p[1], 0.0]
                    }
                }
                Node::Occlusion { distance } => [self.open(at, *distance, dice); 3],
                Node::Rounded { radius } => self.rounded(at, *radius, dice),
                Node::Brick { vector, scale: size, mortar, smooth, width, height, offset } => {
                    [brick(scale(get(vector, out), *size), *mortar, *smooth, *width, *height, *offset); 3]
                }
                Node::Image { vector, path } => {
                    let v = get(vector, out);
                    self.textures.get(path).map_or([0.0; 3], |t| t.at(v[0], v[1]))
                }
                Node::Noise { vector, scale: size, detail, roughness } => [fbm(scale(get(vector, out), *size), *detail, *roughness); 3],
                Node::Math { f, a, b, c } => {
                    let (a, b) = (get(a, out)[0], get(b, out)[0]);
                    [if f == "multiply_add" { a * b + get(c, out)[0] } else { math(f, a, b) }; 3]
                }
                Node::VectorMath { f, a, b } => {
                    let (a, b) = (get(a, out), get(b, out));
                    match f.as_str() {
                        "dot_product" => [dot(a, b); 3],
                        "length" => [dot(a, a).sqrt(); 3],
                        _ => [math(f, a[0], b[0]), math(f, a[1], b[1]), math(f, a[2], b[2])],
                    }
                }
                Node::Separate { a, axis } => [get(a, out)[(*axis).min(2)]; 3],
                Node::Ramp { a, stops } => ramp(stops, get(a, out)[0]),
                Node::MapRange { a, from, to, smooth } => {
                    let span = from[1] - from[0];
                    let mut t = if span == 0.0 { 0.0 } else { ((get(a, out)[0] - from[0]) / span).clamp(0.0, 1.0) };
                    if *smooth {
                        t = t * t * (3.0 - 2.0 * t);
                    }
                    [to[0] + (to[1] - to[0]) * t; 3]
                }
                Node::Mix { factor, a, b } => {
                    let t = get(factor, out)[0].clamp(0.0, 1.0);
                    let (a, b) = (get(a, out), get(b, out));
                    add(scale(a, 1.0 - t), scale(b, t))
                }
            };
            out.push(value);
        }
    }

    /// 1 if a cosine-weighted ray over the hemisphere travels `distance` without meeting anything.
    fn open(&self, at: At, distance: f32, dice: &mut Dice) -> f32 {
        let l = around(at.normal, dice.one().sqrt(), dice.one());
        let from = add(at.world, scale(at.normal, 1e-4));
        let near = self.closest(from, l).is_some_and(|h| h.t < distance);
        f32::from(u8::from(!near))
    }

    /// Cycles' Bevel node: probe a small disk around the point along one of three axes and average
    /// the normals of the same object's surfaces found within `radius`.
    fn rounded(&self, at: At, radius: f32, dice: &mut Dice) -> V3 {
        let (t, b) = basis(at.normal);
        let pick = dice.one();
        let (axis, one, two) = if pick < 0.5 {
            (at.normal, t, b)
        } else if pick < 0.75 {
            (t, b, at.normal)
        } else {
            (b, at.normal, t)
        };
        let r = radius * dice.one().sqrt();
        let (sin, cos) = (TAU * dice.one()).sin_cos();
        let height = (radius * radius - r * r).max(0.0).sqrt();
        let mut o = add(add(add(at.world, scale(one, r * cos)), scale(two, r * sin)), scale(axis, height));
        let down = scale(axis, -1.0);
        let (mut sum, mut left) = ([0.0; 3], 2.0 * height);
        for _ in 0..6 {
            let Some(hit) = self.closest(o, down) else { break };
            if hit.t > left {
                break;
            }
            let face = &self.faces[hit.tri.tri as usize];
            let p = add(o, scale(down, hit.t));
            if face.piece == at.face.piece && dot(sub(p, at.world), sub(p, at.world)) <= radius * radius {
                let [b1, b2] = hit.b;
                let n = norm(add(add(scale(face.normal[0], 1.0 - b1 - b2), scale(face.normal[1], b1)), scale(face.normal[2], b2)));
                // Weighted as one hit of three ways to find it.
                let chance = 0.5 * dot(n, at.normal).abs() + 0.25 * dot(n, t).abs() + 0.25 * dot(n, b).abs();
                sum = add(sum, scale(n, 1.0 / chance.max(0.05)));
            }
            o = add(p, scale(down, 1e-4));
            left -= hit.t + 1e-4;
        }
        if dot(sum, sum) < 1e-12 {
            at.normal
        } else {
            norm(sum)
        }
    }

    /// The hit as a point of its material, with the geometric and the shading normal, both
    /// toward the ray's side.
    fn point_of(&self, hit: &Hit, o: V3, d: V3) -> (At<'_>, V3) {
        let face = &self.faces[hit.tri.tri as usize];
        let [b1, b2] = hit.b;
        let mix = |v: &[V3; 3]| add(add(scale(v[0], 1.0 - b1 - b2), scale(v[1], b1)), scale(v[2], b2));
        let mut flat = norm(cross(hit.tri.e1, hit.tri.e2));
        let mut n = norm(mix(&face.normal));
        if dot(flat, d) > 0.0 {
            flat = scale(flat, -1.0);
        }
        if dot(n, flat) < 0.0 {
            n = scale(n, -1.0);
        }
        (At { local: mix(&face.local), world: add(o, scale(d, hit.t)), normal: n, face }, flat)
    }

    /// Where a ray meets a surface and how much of it is there. Opaque materials are not
    /// worked out for this; the others leave their nodes in `work`.
    fn seen(&self, hit: &Hit, o: V3, d: V3, dice: &mut Dice, work: &mut Vec<V3>) -> (V3, f32) {
        let m = self.materials[self.faces[hit.tri.tri as usize].object as usize];
        let Some(alpha) = &m.alpha else { return (add(o, scale(d, hit.t)), 1.0) };
        let (at, _) = self.point_of(hit, o, d);
        self.run(&m.nodes, at, None, dice, work);
        (at.world, get(alpha, work)[0].clamp(0.0, 1.0))
    }

    /// The rest of what a ray has [`seen`](Self::seen), for a surface that is not looked through.
    fn surface(&self, hit: &Hit, o: V3, d: V3, dice: &mut Dice, work: &mut Vec<V3>) -> Surf {
        let (at, flat) = self.point_of(hit, o, d);
        let (face, p) = (at.face, at.world);
        let m = self.materials[face.object as usize];
        let mut n = at.normal;
        if m.alpha.is_none() {
            self.run(&m.nodes, at, None, dice, work);
        }
        let rough = get(&m.roughness, work)[0].clamp(0.0, 1.0);
        let base = get(&m.base, work);
        let emission = get(&m.emission, work);
        if let Some(bump) = &m.bump {
            let here = get(&bump.height, work)[0];
            n = self.bumped(bump, m, &self.bump_needs[face.object as usize], at, hit, n, here, dice, work);
        }
        // A smoothed or bumped normal turned away from the ray would shade black.
        let v = scale(d, -1.0);
        let away = dot(n, v);
        if away < 0.02 {
            n = norm(add(n, scale(v, 0.02 - away)));
        }
        Surf { p, flat, n, base, emission, catcher: self.pieces.get(face.piece as usize).is_some_and(|p| p.catcher), rough, metal: m.metallic, specular: m.specular, team: m.team }
    }

    /// Cycles' Bump node: tilt the normal by how the height changes over about a pixel.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    fn bumped(
        &self,
        bump: &Bump,
        m: &Material,
        wanted: &[bool],
        here_at: At,
        hit: &Hit,
        n: V3,
        here: f32,
        dice: &mut Dice,
        work: &mut Vec<V3>,
    ) -> V3 {
        let face = here_at.face;
        let step = 1.0 / self.job.camera.px_per_unit;
        let (t, b) = basis(n);
        // World step to object step, by way of the triangle's own two edges.
        let (e1, e2) = (hit.tri.e1, hit.tri.e2);
        let (l1, l2) = (sub(face.local[1], face.local[0]), sub(face.local[2], face.local[0]));
        let (a, bb, c) = (dot(e1, e1), dot(e1, e2), dot(e2, e2));
        let det = a * c - bb * bb;
        if det.abs() < 1e-18 {
            return n;
        }
        let local_step = |w: V3| {
            let (p, q) = (dot(w, e1), dot(w, e2));
            let (u, v) = ((c * p - bb * q) / det, (a * q - bb * p) / det);
            add(scale(l1, u), scale(l2, v))
        };
        let mut slope = [0.0; 3];
        for axis in [t, b] {
            let moved = scale(axis, step);
            let there = At { local: add(here_at.local, local_step(moved)), world: add(here_at.world, moved), ..here_at };
            self.run(&m.nodes, there, Some(wanted), dice, work);
            let rise = get(&bump.height, work)[0] - here;
            slope = add(slope, scale(axis, rise / step));
        }
        let bumped = norm(sub(n, scale(slope, bump.distance)));
        norm(add(scale(n, 1.0 - bump.strength), scale(bumped, bump.strength)))
    }

    /// Share of the sun that reaches `p`, along one ray to a point of its disc.
    fn sunward(&self, dice: &mut Dice) -> V3 {
        let half = (0.5 * self.job.sun.angle).to_radians().cos();
        around(self.sun, 1.0 - dice.one() * (1.0 - half), dice.one())
    }

    /// The nearest surface among the objects to `keep` (the built-in ground always counts).
    fn closest_of(&self, o: V3, d: V3, keep: impl Fn(&Piece) -> bool) -> Option<Hit> {
        let of = |tri: &Tri| self.pieces.get(self.faces[tri.tri as usize].piece as usize).is_none_or(&keep);
        self.bvh.as_ref()?.closest_where(o, d, 1e4, of)
    }

    /// With `only_catchers`, as if the casters were not there.
    fn lit(&self, p: V3, l: V3, only_catchers: bool, dice: &mut Dice, work: &mut Vec<V3>) -> bool {
        let mut o = p;
        for _ in 0..16 {
            let Some(hit) = self.closest_of(o, l, |p| p.catcher || !only_catchers) else { return true };
            let m = self.materials[self.faces[hit.tri.tri as usize].object as usize];
            if hit.tri.solid && m.alpha.is_none() {
                return false;
            }
            let (p, alpha) = self.seen(&hit, o, l, dice, work);
            if hit.tri.solid && dice.one() < alpha {
                return false;
            }
            o = add(p, scale(l, 1e-4));
        }
        false
    }

    /// The first surface along a ray that is not looked through. A `camera` ray passes what it cannot see.
    fn first(&self, mut o: V3, d: V3, camera: bool, dice: &mut Dice, work: &mut Vec<V3>) -> Option<Surf> {
        // A camera ray passes what it cannot see; other rays pass holdout sheets.
        let seen = |p: &Piece| if camera { p.camera } else { !p.holdout };
        for _ in 0..16 {
            let mut hit = self.closest_of(o, d, seen)?;
            if camera && self.pieces.get(self.faces[hit.tri.tri as usize].piece as usize).is_some_and(|p| p.holdout) {
                // What lies in the sheet's own plane still shows.
                let near = self.closest_of(o, d, |p| p.camera && !p.holdout).filter(|h| h.t < hit.t + 1e-3)?;
                hit = near;
            }
            let (p, alpha) = self.seen(&hit, o, d, dice, work);
            if alpha >= 1.0 || dice.one() < alpha {
                return Some(self.surface(&hit, o, d, dice, work));
            }
            o = add(p, scale(d, 1e-4));
        }
        None
    }

    /// Light arriving back along a path that has just met `s` coming from `v`.
    fn radiance(&self, mut s: Surf, mut v: V3, dice: &mut Dice, work: &mut Vec<V3>) -> V3 {
        let mut got = [0.0; 3];
        let mut through = [1.0; 3];
        for bounce in 0..=self.job.bounces {
            let mut add_light = |x: V3| {
                let most = x[0].max(x[1]).max(x[2]);
                // Cycles clamps what comes back by way of bounces.
                let k = if bounce > 0 && most > 10.0 { 10.0 / most } else { 1.0 };
                got = add(got, scale(x, k));
            };
            add_light(mul(through, s.emission));
            let lobes = s.lobes(v);
            let from = add(s.p, scale(s.flat, 1e-4));
            let l = self.sunward(dice);
            let (f, _) = s.send(&lobes, v, l);
            if f != [0.0; 3] && self.lit(from, l, false, dice, work) {
                add_light(mul(through, mul(f, self.sun_rgb)));
            }
            if bounce == self.job.bounces && self.job.bounces > 0 {
                break;
            }
            if self.job.bounces == 0 {
                // Direct light only: the sky still counts, as a light does in Cycles. A few rays,
                // for a pass that measures shadow from this light would show their noise.
                const RAYS: usize = 4;
                for _ in 0..RAYS {
                    let l = s.pick(&lobes, v, dice);
                    let (f, chance) = s.send(&lobes, v, l);
                    if chance > 0.0 && self.lit(from, l, false, dice, work) {
                        got = add(got, mul(through, mul(scale(f, 1.0 / (chance * RAYS as f32)), self.sky)));
                    }
                }
                break;
            }
            let l = s.pick(&lobes, v, dice);
            let (f, chance) = s.send(&lobes, v, l);
            if chance <= 0.0 {
                break;
            }
            through = mul(through, scale(f, 1.0 / chance));
            match self.first(from, l, false, dice, work) {
                Some(next) => {
                    s = next;
                    v = scale(l, -1.0);
                }
                None => {
                    let sky = mul(through, self.sky);
                    let most = sky[0].max(sky[1]).max(sky[2]);
                    let k = if bounce > 0 && most > 10.0 { 10.0 / most } else { 1.0 };
                    got = add(got, scale(sky, k));
                    break;
                }
            }
        }
        got
    }

    /// The shadow catcher: the share of the ground's light that the scene takes away.
    fn taken(&self, p: V3, dice: &mut Dice, work: &mut Vec<V3>) -> f32 {
        let weight = |c: V3| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let up = [0.0, 0.0, 1.0];
        let from = [p[0], p[1], 1e-5];
        let sun = scale(self.sun_rgb, self.sun[2].max(0.0) / std::f32::consts::PI);
        let open = weight(sun) + weight(self.sky);
        let l = self.sunward(dice);
        let mut left = if self.lit(from, l, false, dice, work) { weight(sun) } else { 0.0 };
        let l = around(up, dice.one().sqrt(), dice.one());
        // A bounce ray also meets what throws no shadow, as Cycles' diffuse rays do.
        left += match self.first(from, l, false, dice, work) {
            Some(s) => weight(self.radiance(s, scale(l, -1.0), dice, work)),
            None => weight(self.sky),
        };
        (1.0 - left / open.max(1e-6)).clamp(-1.0, 1.0)
    }
}

impl Scene<'_> {
    /// Like `taken`, on a catcher's own surface: the light the casters take away there.
    fn taken_from(&self, s: &Surf, dice: &mut Dice, work: &mut Vec<V3>) -> f32 {
        let weight = |c: V3| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        let from = add(s.p, scale(s.flat, 1e-4));
        let sun = scale(self.sun_rgb, dot(s.n, self.sun).max(0.0) / std::f32::consts::PI);
        let open = weight(sun) + weight(self.sky);
        let mut taken = 0.0;
        let l = self.sunward(dice);
        if dot(s.flat, l) > 0.0 && self.lit(from, l, true, dice, work) && !self.lit(from, l, false, dice, work) {
            taken += weight(sun);
        }
        let l = around(s.n, dice.one().sqrt(), dice.one());
        if let Some(hit) = self.first(from, l, false, dice, work) {
            if !hit.catcher {
                taken += weight(self.sky) - weight(self.radiance(hit, scale(l, -1.0), dice, work));
            }
        }
        (taken / open.max(1e-6)).clamp(-1.0, 1.0)
    }
}

// ---------------------------------------------------------------- noise filter

/// One pixel before filtering, with what guides the filter.
#[derive(Clone, Default)]
struct Pixel {
    /// Mean light, and how uncertain its brightness is (variance of the mean).
    light: V3,
    var: f32,
    albedo: V3,
    n: V3,
    p: V3,
    cover: f32,
}

#[derive(Default)]
struct Sum {
    light: V3,
    albedo: V3,
    n: V3,
    p: V3,
    lum: f32,
    lum2: f32,
    count: f32,
}

impl Sum {
    fn add(&mut self, light: V3, s: Option<(V3, V3, V3)>) {
        self.light = add(self.light, light);
        if let Some((albedo, n, p)) = s {
            self.albedo = add(self.albedo, albedo);
            self.n = add(self.n, n);
            self.p = add(self.p, p);
        }
        let l = luminance(light);
        self.lum += l;
        self.lum2 += l * l;
        self.count += 1.0;
    }

    fn done(&self, samples: usize) -> Pixel {
        if self.count == 0.0 {
            return Pixel::default();
        }
        let k = 1.0 / self.count;
        let mean = self.lum * k;
        Pixel {
            light: scale(self.light, k),
            var: (self.lum2 * k - mean * mean).max(0.0) * k,
            albedo: scale(self.albedo, k),
            n: norm(self.n),
            p: scale(self.p, k),
            cover: self.count / samples as f32,
        }
    }
}

fn luminance(c: V3) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Smooth the light (not the surface colour) between pixels of one surface whose
/// difference the noise explains. Three passes, each reaching twice as far.
/// `unit` is the size of a pixel in world units.
fn denoise(px: &mut [Pixel], w: usize, h: usize, unit: f32) {
    // Light without the surface's colour, so texture stays sharp.
    let tint = |p: &Pixel| p.albedo.map(|a| a + 0.02);
    for p in px.iter_mut() {
        let t = tint(p);
        p.light = std::array::from_fn(|i| p.light[i] / t[i]);
        let l = luminance(t);
        p.var /= l * l;
    }
    for step in [1usize, 2, 3] {
        let from: Vec<Pixel> = px.to_vec();
        for (i, out) in px.iter_mut().enumerate() {
            if from[i].cover == 0.0 {
                continue;
            }
            let (x, y) = (i % w, i / w);
            let c = &from[i];
            // The noise of a single pixel is itself noisy: look at its neighbours too.
            let (mut spread, mut near) = (0.0, 0.0);
            for ny in y.saturating_sub(1)..(y + 2).min(h) {
                for nx in x.saturating_sub(1)..(x + 2).min(w) {
                    let q = &from[ny * w + nx];
                    if q.cover > 0.0 {
                        spread += q.var;
                        near += 1.0;
                    }
                }
            }
            let allow = 2.0 * (spread / f32::max(near, 1.0)).sqrt() + 1e-4;
            let (mut light, mut var, mut total) = ([0.0; 3], 0.0, 0.0);
            for dy in -1isize..=1 {
                for dx in -1isize..=1 {
                    let (nx, ny) = (x as isize + dx * step as isize, y as isize + dy * step as isize);
                    if nx < 0 || ny < 0 || nx >= w as isize || ny >= h as isize {
                        continue;
                    }
                    let q = &from[ny as usize * w + nx as usize];
                    if q.cover == 0.0 {
                        continue;
                    }
                    let facing = dot(c.n, q.n).max(0.0).powi(32);
                    let off = dot(sub(q.p, c.p), c.n).abs() / (unit * step as f32);
                    let differ = (luminance(q.light) - luminance(c.light)).abs() / allow;
                    let kernel = if dx == 0 { 2.0 } else { 1.0 } * if dy == 0 { 2.0 } else { 1.0 };
                    let weight = if dx == 0 && dy == 0 { kernel } else { kernel * facing * (-off - differ).exp() * q.cover };
                    light = add(light, scale(q.light, weight));
                    var += q.var * weight * weight;
                    total += weight;
                }
            }
            out.light = scale(light, 1.0 / total);
            out.var = var / (total * total);
        }
    }
    for p in px.iter_mut() {
        p.light = mul(p.light, tint(p));
    }
}

// ---------------------------------------------------------------- pictures

/// Offsets from the pixel centre under Cycles' default filter (Blackman-Harris, 1.5 px).
struct Filter(Vec<f32>);

impl Filter {
    fn new() -> Self {
        const STEPS: usize = 1024;
        let shape = |i: usize| {
            let t = (i as f32 + 0.5) / STEPS as f32 * TAU;
            0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos()
        };
        let total: f32 = (0..STEPS).map(shape).sum();
        let mut sum = 0.0;
        let mut at = 0;
        let inverse = (0..=STEPS)
            .map(|k| {
                let want = k as f32 / STEPS as f32 * total;
                while at < STEPS && sum + shape(at) < want {
                    sum += shape(at);
                    at += 1;
                }
                let inside = if at < STEPS { (want - sum) / shape(at).max(1e-9) } else { 0.0 };
                ((at as f32 + inside) / STEPS as f32 - 0.5) * 1.5
            })
            .collect();
        Filter(inverse)
    }

    fn at(&self, x: f32) -> f32 {
        let t = x * (self.0.len() - 1) as f32;
        let i = (t as usize).min(self.0.len() - 2);
        self.0[i] + (self.0[i + 1] - self.0[i]) * (t - i as f32)
    }
}

/// Run `pixel` over the picture on `threads` threads; rows are handed out as they are done.
fn over<T: Clone + Default + Send>(w: usize, h: usize, threads: usize, pixel: impl Fn(usize, usize, &mut Vec<V3>) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let out = Mutex::new(vec![T::default(); w * h]);
    std::thread::scope(|scope| {
        for _ in 0..threads.max(1) {
            scope.spawn(|| {
                let mut work = Vec::new();
                loop {
                    let y = next.fetch_add(1, Ordering::Relaxed);
                    if y >= h {
                        break;
                    }
                    let row: Vec<T> = (0..w).map(|x| pixel(x, y, &mut work)).collect();
                    if let Ok(mut out) = out.lock() {
                        out[w * y..w * (y + 1)].clone_from_slice(&row);
                    }
                }
            });
        }
    });
    out.into_inner().unwrap_or_default()
}

fn srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn byte(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Mean colour and coverage to a straight-alpha sRGB pixel; faint specks are cleared.
fn pixel_of(mean: V3, cover: f32) -> [u8; 4] {
    let alpha = byte(cover);
    if alpha < 6 {
        return [0; 4];
    }
    let [r, g, b] = mean.map(|c| byte(srgb(c)));
    [r, g, b, alpha]
}

fn save(path: &str, w: usize, h: usize, rgba: &[[u8; 4]]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut out| out.write_image_data(rgba.as_flattened())).map_err(|e| format!("{path}: {e}"))
}

pub fn render(job: &Job, threads: usize) -> Result<(), String> {
    let (w, h) = (job.width, job.height);
    let cam = &job.camera;
    if w == 0 || h == 0 || w > 8192 || h > 8192 || cam.px_per_unit <= 0.0 || cam.pixel_aspect <= 0.0 || job.samples == 0 {
        return Err("width, height, px_per_unit, pixel_aspect and samples must be positive (at most 8192 pixels)".into());
    }
    let [left, top, right, bottom] = job.border.unwrap_or([0, 0, w, h]);
    let inside = |x: usize, y: usize| x >= left && x < right && y >= top && y < bottom;
    let scene = Scene::new(job, None)?;
    let filter = Filter::new();
    let (sin, cos) = cam.elevation.to_radians().sin_cos();
    let forward = [0.0, cos, -sin];
    let up = [0.0, sin, cos];
    // Pixels per unit along the camera's up: a wide pixel packs more rows into a unit.
    let tall = cam.px_per_unit * cam.pixel_aspect;
    let eye = |x: f32, y: f32| {
        let across = (x - cam.anchor[0]) / cam.px_per_unit;
        let rise = (cam.anchor[1] - y) / tall;
        add(add([across, 0.0, 0.0], scale(up, rise)), scale(forward, -100.0))
    };
    let seed = |x: usize, y: usize, pass: u64| {
        let mut d = Dice((u64::from(job.seed) << 40 | (y as u64) << 20 | x as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ pass);
        d.one();
        d
    };
    // Stratified positions inside the filter, shuffled along one axis per pixel.
    let jitter = |k: usize, n: usize, dice: &mut Dice| {
        let golden = 0.618_034f32;
        let u = (k as f32 + dice.one()) / n as f32;
        let v = (k as f32 * golden + dice.one() / n as f32).fract();
        [filter.at(u), filter.at(v)]
    };

    let unit = 1.0 / cam.px_per_unit;
    let view = scale(forward, -1.0);

    if let Some(path) = &job.picture {
        let mut px = over(w, h, threads, |x, y, work| {
            let mut dice = seed(x, y, 1);
            let mut sum = Sum::default();
            for k in 0..if inside(x, y) { job.samples } else { 0 } {
                let [jx, jy] = jitter(k, job.samples, &mut dice);
                let o = eye(x as f32 + 0.5 + jx, y as f32 + 0.5 + jy);
                if let Some(s) = scene.first(o, forward, true, &mut dice, work) {
                    // Glows are not surface colour: leave them in the light.
                    let albedo = if s.emission == [0.0; 3] { s.base } else { [1.0; 3] };
                    let guide = (albedo, s.n, s.p);
                    sum.add(scene.radiance(s, view, &mut dice, work), Some(guide));
                }
            }
            sum.done(job.samples)
        });
        if job.denoise {
            denoise(&mut px, w, h, unit);
        }
        save(path, w, h, &px.iter().map(|p| pixel_of(p.light, p.cover)).collect::<Vec<_>>())?;
    }
    if let Some(path) = &job.team {
        let n = job.samples.min(32);
        let rgba = over(w, h, threads, |x, y, work| {
            let mut dice = seed(x, y, 2);
            let (mut team, mut covered) = (0.0f32, 0.0f32);
            for k in 0..if inside(x, y) { n } else { 0 } {
                let [jx, jy] = jitter(k, n, &mut dice);
                let o = eye(x as f32 + 0.5 + jx, y as f32 + 0.5 + jy);
                if let Some(s) = scene.first(o, forward, true, &mut dice, work) {
                    team += f32::from(u8::from(s.team));
                    covered += 1.0;
                }
            }
            pixel_of([team / covered.max(1.0); 3], covered / n as f32)
        });
        save(path, w, h, &rgba)?;
    }
    if let Some(path) = &job.shadow {
        // Blender's default material, which its shadow catcher plane has.
        let ground = Material {
            base: Value::Number(0.8),
            roughness: Value::Number(0.5),
            metallic: 0.0,
            specular: 0.5,
            emission: Value::default(),
            alpha: None,
            bump: None,
            team: false,
            nodes: Vec::new(),
        };
        let own = job.objects.iter().any(|o| o.catcher);
        let scene = Scene::new(job, (!own).then_some(&ground))?;
        let n = job.shadow_samples.unwrap_or(job.samples / 4).max(8);
        let mut px = over(w, h, threads, |x, y, work| {
            let mut dice = seed(x, y, 3);
            let mut sum = Sum::default();
            for k in 0..if inside(x, y) { n } else { 0 } {
                let [jx, jy] = jitter(k, n, &mut dice);
                let o = eye(x as f32 + 0.5 + jx, y as f32 + 0.5 + jy);
                if own {
                    if let Some(s) = scene.first(o, forward, true, &mut dice, work).filter(|s| s.catcher) {
                        let guide = Some(([0.98; 3], s.n, s.p));
                        sum.add([scene.taken_from(&s, &mut dice, work); 3], guide);
                    }
                    continue;
                }
                // Where the ray meets the ground, a plane 60 units square.
                let p = add(o, scale(forward, -o[2] / forward[2]));
                let taken = if p[0].abs() < 30.0 && p[1].abs() < 30.0 { scene.taken(p, &mut dice, work) } else { 0.0 };
                sum.add([taken; 3], Some(([0.98; 3], [0.0, 0.0, 1.0], p)));
            }
            sum.done(n)
        });
        if job.denoise {
            denoise(&mut px, w, h, unit);
        }
        let rgba: Vec<[u8; 4]> = px
            .iter()
            .map(|p| {
                let alpha = byte(p.light[0] * if own { p.cover } else { 1.0 });
                if alpha < 6 {
                    [0; 4]
                } else {
                    [0, 0, 0, alpha]
                }
            })
            .collect();
        save(path, w, h, &rgba)?;
    }
    Ok(())
}

/// Render the job file at `path`; its output paths are relative to where it lies.
pub fn run_file(path: &Path, threads: usize) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut job: Job = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let root = path.parent().unwrap_or(Path::new("."));
    let pictures = job.materials.values_mut().flat_map(|m| &mut m.nodes).filter_map(|n| match n {
        Node::Image { path, .. } => Some(path),
        _ => None,
    });
    for out in [&mut job.picture, &mut job.team, &mut job.shadow].into_iter().flatten().chain(pictures) {
        *out = root.join(&*out).to_string_lossy().into_owned();
    }
    render(&job, threads).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod noise_tests {
    use super::*;

    #[test]
    #[cfg(target_arch = "x86_64")]
    fn the_wide_noise_is_the_plain_noise() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let mut dice = Dice(1);
        for i in 0..20_000 {
            // Cell corners too, where the gradients' signs show.
            let p: V3 = std::array::from_fn(|_| {
                let x = (dice.one() - 0.5) * 600.0;
                if i % 7 == 0 { x.floor() } else { x }
            });
            // SAFETY: the CPU has AVX2.
            let wide = unsafe { perlin_avx2(p) };
            assert_eq!(wide.to_bits(), perlin(p).to_bits(), "at {p:?}");
        }
    }
}
