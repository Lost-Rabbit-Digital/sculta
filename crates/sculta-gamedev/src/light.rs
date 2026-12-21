//! Bake sun, sky, point lights, bounced light and ambient occlusion of a whole room into one
//! texture atlas, written as a single unlit mesh. The engine then needs no lights for it.
//!
//! Lighting units follow Blender's Cycles so the numbers from the old `bake_room.py` carry over:
//! a sun of strength `s` adds `albedo * s * cos / pi`, a sky adds its radiance to every ray that
//! escapes, and a point light of `power` watts adds `albedo * power * cos / (4 pi^2 d^2)`.

use crate::bake::encode_rgb_png;
use crate::bvh::TriBvh;
use crate::textures::TextureSet;
use crate::uvs::{project_box_uv0, unwrap_hullyeah_atlas_scaled};
use crate::{GameError, Result};
use sculta_core::export_opts::{patch_glb_json, write_glb_nodes, GlbNode};
use sculta_core::math::Vec3;
use sculta_core::{GlbOptions, Material, PolyMesh, Scene, Texture, Unit};
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy)]
pub struct PointLight {
    /// Model coordinates (Z up).
    pub position: [f64; 3],
    /// Linear RGB.
    pub color: [f64; 3],
    pub power: f64,
}

#[derive(Debug, Clone)]
pub struct LightBakeOptions {
    /// Atlas width and height in texels.
    pub size: u32,
    /// Hemisphere rays per texel.
    pub samples: u32,
    /// How strongly occlusion darkens on top of the traced light, 0 to 1.
    pub ao: f64,
    /// How far occlusion looks, in model units.
    pub ao_distance: f64,
    /// Degrees about Z from -Y (the front), and degrees above the horizon.
    pub sun_azimuth: f64,
    pub sun_elevation: f64,
    /// 0 turns the sun off.
    pub sun_strength: f64,
    pub sun_color: [f64; 3],
    /// Angular diameter in degrees, which softens shadow edges.
    pub sun_angle: f64,
    pub sky_color: [f64; 3],
    pub sky_strength: f64,
    pub lights: Vec<PointLight>,
    /// PBR sets that replace materials by name; the bake samples their base colour.
    pub textures: Vec<TextureSet>,
    /// World size of one repeat for textured faces that have no UVs of their own.
    pub box_uv_meters: f64,
    /// Smooth the traced light (not the textures) to remove sampling noise.
    pub denoise: bool,
    /// Diffuse bounces, as Cycles counts them (its default is 4). 1 traces only light that
    /// bounces once; each further bounce costs a pass of a quarter of `samples` rays per texel.
    pub bounces: u32,
    /// Places the player can stand, in model coordinates (Z up). When any are given, faces that
    /// none of them can see still cast shadows and bounce light but get no atlas space and are
    /// left out of the output: the outsides of a room's walls and roof, the bottoms of crates.
    pub views: Vec<[f64; 3]>,
    /// Texel density per part, by name: `("crates", 2.0)` gives the part named `crates` (and
    /// `crates_1`, `crates.2`...) twice the texels in each direction. Everything else is 1.
    pub texel_scales: Vec<(String, f64)>,
}

impl Default for LightBakeOptions {
    fn default() -> Self {
        Self {
            size: 1024,
            samples: 64,
            ao: 0.5,
            ao_distance: 1.0,
            sun_azimuth: 35.0,
            sun_elevation: 45.0,
            sun_strength: 3.0,
            sun_color: [1.0; 3],
            sun_angle: 8.0,
            sky_color: [0.6, 0.7, 0.85],
            sky_strength: 0.7,
            lights: Vec::new(),
            textures: Vec::new(),
            box_uv_meters: 1.0,
            denoise: true,
            bounces: 4,
            views: Vec::new(),
            texel_scales: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LightBake {
    pub glb: Vec<u8>,
    pub png: Vec<u8>,
    pub size: u32,
    pub texels: usize,
    pub triangles: usize,
    pub charts: usize,
    /// Faces left out because no view sees them.
    pub unseen_faces: usize,
    /// Collider parts carried over as they were, unbaked.
    pub colliders: Vec<String>,
}

fn is_collider(name: &str) -> bool {
    ["-col", "-colonly", "-convcolonly", "_col", "_colonly", "_convcolonly"]
        .iter()
        .any(|s| name.ends_with(s))
}

/// Bake every part of a scene (instances included).
pub fn bake_light_scene(scene: &Scene, opts: &LightBakeOptions) -> Result<LightBake> {
    let mut visible = Vec::new();
    let mut colliders = Vec::new();
    let mut face_scale = Vec::new();
    for node in scene.placed_nodes() {
        let mesh = node.world_mesh().into_owned();
        if is_collider(node.name) {
            colliders.push((node.name.to_string(), mesh));
        } else {
            face_scale.extend(std::iter::repeat_n(texel_scale(node.name, opts), mesh.faces.len()));
            visible.push(mesh);
        }
    }
    let normals = visible.iter().flat_map(PolyMesh::compute_corner_normals).collect();
    let mut parts = visible.into_iter();
    let mut merged = parts
        .next()
        .ok_or_else(|| GameError::InvalidGeometry("no meshes to bake".into()))?;
    for part in parts {
        merged.append_mesh(&part);
    }
    bake_merged(&merged, normals, &face_scale, &colliders, scene.unit, opts)
}

/// The texel scale `opts` gives a part: its own name, or a name it continues with `_`, `.` or `-`.
fn texel_scale(name: &str, opts: &LightBakeOptions) -> f64 {
    opts.texel_scales
        .iter()
        .find(|(part, _)| {
            name.strip_prefix(part.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['_', '.', '-']))
        })
        .map_or(1.0, |&(_, scale)| scale)
}

/// Radius of a point light in metres.
const LIGHT_RADIUS: f64 = 0.08;
const SUN_RAYS: u32 = 16;
const SUN_TURNS: u32 = 16;

/// A decoded texture in linear light, sampled with repeat.
struct Map {
    width: usize,
    height: usize,
    texels: Vec<[f32; 3]>,
}

impl Map {
    /// A colour texture: sRGB, converted to linear light.
    fn decode(data: &[u8]) -> Result<Self> {
        Self::decode_with(data, |c| linear(c) as f32)
    }

    fn decode_with(data: &[u8], convert: impl Fn(f64) -> f32) -> Result<Self> {
        let image = image::load_from_memory(data)
            .map_err(|e| GameError::InvalidOption(format!("texture: {e}")))?
            .to_rgb8();
        Ok(Self {
            width: image.width() as usize,
            height: image.height() as usize,
            texels: image.pixels().map(|p| p.0.map(|c| convert(f64::from(c) / 255.0))).collect(),
        })
    }

    fn average(&self) -> [f64; 3] {
        let mut sum = [0.0; 3];
        for t in &self.texels {
            for c in 0..3 {
                sum[c] += f64::from(t[c]);
            }
        }
        sum.map(|s| s / self.texels.len().max(1) as f64)
    }

    /// Bilinear, at a mesh UV (V up).
    fn sample(&self, uv: [f64; 2]) -> [f64; 3] {
        let x = uv[0] * self.width as f64 - 0.5;
        let y = (1.0 - uv[1]) * self.height as f64 - 0.5;
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let wrap = |v: f64, n: usize| (v.floor() as i64).rem_euclid(n as i64) as usize;
        let (x0, y0) = (wrap(x, self.width), wrap(y, self.height));
        let (x1, y1) = ((x0 + 1) % self.width, (y0 + 1) % self.height);
        std::array::from_fn(|c| {
            let at = |x: usize, y: usize| f64::from(self.texels[y * self.width + x][c]);
            (at(x0, y0) * (1.0 - fx) + at(x1, y0) * fx) * (1.0 - fy) + (at(x0, y1) * (1.0 - fx) + at(x1, y1) * fx) * fy
        })
    }
}

/// What a material shows before lighting.
#[derive(Default)]
struct Paint {
    factor: [f64; 3],
    base: Option<Map>,
    emission: [f64; 3],
    glow: Option<Map>,
    /// Tangent-space normal map, stored as data (0..1), OpenGL convention.
    bumps: Option<Map>,
}

struct Surface {
    normal: Vec3,
    /// Linear, averaged over the texture: what bounce light sees.
    albedo: [f64; 3],
    emission: [f64; 3],
    double_sided: bool,
}

struct Tracer<'a> {
    bvh: TriBvh,
    surfaces: Vec<Surface>,
    opts: &'a LightBakeOptions,
    sun_dirs: Vec<Vec3>,
    sky: [f64; 3],
    bias: f64,
    far: f64,
    meters: f64,
}

fn linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn srgb(c: f64) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

fn basis(n: Vec3) -> (Vec3, Vec3) {
    let other = if n.z.abs() < 0.9 { Vec3::new(0.0, 0.0, 1.0) } else { Vec3::new(1.0, 0.0, 0.0) };
    let t = other.cross(n).normalized();
    (t, n.cross(t))
}

/// Point `i` of `n` spread evenly over the unit disk, turned by `turn` radians.
fn disk(i: u32, n: u32, turn: f64) -> (f64, f64) {
    let r = ((f64::from(i) + 0.5) / f64::from(n)).sqrt();
    let a = f64::from(i) * 2.399_963_229_728_653 + turn;
    (r * a.cos(), r * a.sin())
}

impl Tracer<'_> {
    /// Which faces some view can see. With no views, all of them.
    fn seen_faces(&self, mesh: &PolyMesh, corners: &Corners) -> Vec<bool> {
        let mut seen = vec![self.opts.views.is_empty(); mesh.faces.len()];
        if self.opts.views.is_empty() {
            return seen;
        }
        let views: Vec<Vec3> = self.opts.views.iter().map(|&v| Vec3::from_array(v)).collect();
        // A grid of points over each triangle, so a face seen only past an obstacle still counts.
        const STEPS: usize = 6;
        for (ti, &(fi, tri)) in corners.iter().enumerate() {
            if seen[fi] {
                continue;
            }
            let p = tri.map(|k| mesh.verts[mesh.faces[fi].verts[k]]);
            let surface = &self.surfaces[ti];
            let n = surface.normal;
            seen[fi] = (0..=STEPS).any(|i| {
                (0..=STEPS - i).any(|j| {
                    // Pulled in from the edges, so a point is not on the neighbouring face too.
                    let (a, b) = ((i as f64 + 0.1) / (STEPS as f64 + 0.3), (j as f64 + 0.1) / (STEPS as f64 + 0.3));
                    let point = p[0] + (p[1] - p[0]) * a + (p[2] - p[0]) * b;
                    views.iter().any(|&v| {
                        let facing = n.dot(v - point);
                        let side = if facing >= 0.0 { 1.0 } else { -1.0 };
                        (facing > 0.0 || surface.double_sided) && self.visible(point + n * (self.bias * 4.0 * side), v)
                    })
                })
            });
        }
        seen
    }

    /// Whether `target` is in sight. Glowing surfaces do not block, so a light can sit inside
    /// or against the bulb that represents it.
    fn visible(&self, origin: Vec3, target: Vec3) -> bool {
        let to = target - origin;
        let dist = to.len().max(1e-9);
        let dir = to * (1.0 / dist);
        let mut from = 0.0;
        while let Some((t, tri)) = self.bvh.first_hit(origin, dir, from, dist - self.bias) {
            if self.surfaces[tri].emission.iter().all(|&e| e <= 0.0) {
                return false;
            }
            from = t + self.bias;
        }
        true
    }

    /// Light from the sun and point lights arriving at `p`, per unit albedo. `turn` rotates the
    /// sample pattern so neighbouring texels do not share one.
    fn direct(&self, p: Vec3, n: Vec3, sun_dirs: &[Vec3], turn: f64) -> [f64; 3] {
        let origin = p + n * self.bias;
        let mut out = [0.0; 3];
        if self.opts.sun_strength > 0.0 {
            let mut lit = 0.0;
            for d in sun_dirs {
                let cos = n.dot(*d);
                if cos > 0.0 && !self.bvh.any_hit(origin, *d, 0.0, self.far) {
                    lit += cos;
                }
            }
            let k = self.opts.sun_strength / PI * lit / sun_dirs.len() as f64;
            for (o, s) in out.iter_mut().zip(self.opts.sun_color) {
                *o += s * k;
            }
        }
        for light in &self.opts.lights {
            let centre = Vec3::from_array(light.position);
            let to = centre - p;
            let dist = to.len().max(1e-6);
            let cos = n.dot(to * (1.0 / dist));
            if cos <= 0.0 {
                continue;
            }
            // A light has a size, which softens the edge of its shadows.
            let (t, b) = basis(to * (1.0 / dist));
            let radius = LIGHT_RADIUS / self.meters;
            let seen = (0..sun_dirs.len().min(SUN_RAYS as usize))
                .filter(|&i| {
                    let (x, y) = disk(i as u32, SUN_RAYS, turn);
                    let target = if sun_dirs.len() == 1 { centre } else { centre + (t * x + b * y) * radius };
                    self.visible(origin, target)
                })
                .count();
            // Keep a light that sits on a surface from blowing up.
            let metres = (dist * self.meters).max(0.05);
            let rays = sun_dirs.len().min(SUN_RAYS as usize) as f64;
            let k = light.power * cos / (4.0 * PI * PI * metres * metres) * seen as f64 / rays;
            for (o, l) in out.iter_mut().zip(light.color) {
                *o += l * k;
            }
        }
        out
    }

    /// Sun and point light arriving at a texel, with soft shadows.
    fn direct_at(&self, p: Vec3, n: Vec3, seed: u32) -> [f64; 3] {
        let set = 1 + (seed.wrapping_mul(2_246_822_519) >> 16) as usize % SUN_TURNS as usize * SUN_RAYS as usize;
        let soft = self.sun_dirs.get(set..set + SUN_RAYS as usize).unwrap_or(&self.sun_dirs);
        self.direct(p, n, soft, turn_of(seed))
    }

    /// Light arriving at a texel per unit albedo from `rays` hemisphere rays: the sky, glowing
    /// surfaces, and other surfaces lit as `field` says (or, where it has no texel, by the sun
    /// and lights alone). One pass of this adds one bounce to `field`.
    fn gather(&self, p: Vec3, n: Vec3, face: Vec3, seed: u32, rays: u32, field: &Field) -> [f64; 3] {
        let turn = turn_of(seed);
        let (t, b) = basis(n);
        let origin = p + face * self.bias;
        let mut sum = [0.0; 3];
        for i in 0..rays {
            let (x, y) = disk(i, rays, turn);
            let mut dir = t * x + b * y + n * (1.0 - x * x - y * y).max(0.0).sqrt();
            let under = dir.dot(face);
            if under < 0.0 {
                dir = dir - face * (2.0 * under);
            }
            match self.bvh.first_hit(origin, dir, 0.0, self.far) {
                None => {
                    for (o, s) in sum.iter_mut().zip(self.sky) {
                        *o += s;
                    }
                }
                Some((dist, tri)) => {
                    let hit = &self.surfaces[tri];
                    let facing = hit.normal.dot(dir) < 0.0;
                    if !facing && !hit.double_sided {
                        continue;
                    }
                    let at = origin + dir * dist;
                    let lit = field.at(tri, at).unwrap_or_else(|| {
                        let normal = if facing { hit.normal } else { hit.normal * -1.0 };
                        self.direct(at, normal, &self.sun_dirs[..1], turn)
                    });
                    for c in 0..3 {
                        sum[c] += hit.albedo[c] * lit[c] + hit.emission[c];
                    }
                }
            }
        }
        sum.map(|v| v / f64::from(rays.max(1)))
    }

    /// Light arriving at a surface point per unit albedo, occlusion included. `n` shades, `face`
    /// is the geometric normal, `here` is [`Self::direct_at`] for the point, and `further` adds
    /// the light that reached a hit surface by bouncing (see [`Self::gather`]).
    fn light(&self, p: Vec3, n: Vec3, face: Vec3, seed: u32, here: [f64; 3], further: Option<&Field>) -> [f64; 3] {
        let turn = turn_of(seed);
        let (t, b) = basis(n);
        let origin = p + face * self.bias;
        let mut gathered = here;
        let samples = self.opts.samples.max(1);
        let mut bounce = [0.0; 3];
        let mut blocked = 0.0;
        for i in 0..samples {
            // Cosine-weighted: the average of incoming radiance is the diffuse response.
            let (x, y) = disk(i, samples, turn);
            let mut dir = t * x + b * y + n * (1.0 - x * x - y * y).max(0.0).sqrt();
            // A smoothed normal can tip a ray under the triangle; mirror it back out.
            let under = dir.dot(face);
            if under < 0.0 {
                dir = dir - face * (2.0 * under);
            }
            match self.bvh.first_hit(origin, dir, 0.0, self.far) {
                None => {
                    for (o, s) in bounce.iter_mut().zip(self.sky) {
                        *o += s;
                    }
                }
                Some((dist, tri)) => {
                    // Fades out with distance, so there is no edge where occlusion stops.
                    blocked += (1.0 - dist / self.opts.ao_distance.max(1e-9)).max(0.0);
                    let hit = &self.surfaces[tri];
                    let facing = hit.normal.dot(dir) < 0.0;
                    if !facing && !hit.double_sided {
                        continue;
                    }
                    let normal = if facing { hit.normal } else { hit.normal * -1.0 };
                    let at = origin + dir * dist;
                    let mut lit = self.direct(at, normal, &self.sun_dirs[..1], turn);
                    if let Some(more) = further.and_then(|f| f.at(tri, at)) {
                        for c in 0..3 {
                            lit[c] += more[c];
                        }
                    }
                    for c in 0..3 {
                        bounce[c] += hit.albedo[c] * lit[c] + hit.emission[c];
                    }
                }
            }
        }
        let open = 1.0 - self.opts.ao.clamp(0.0, 1.0) * blocked / f64::from(samples);
        for c in 0..3 {
            gathered[c] = (gathered[c] + bounce[c] / f64::from(samples)) * open;
        }
        gathered
    }
}

/// `f(index, texel)` for every texel, on every core.
fn per_texel(texels: &[Texel], f: impl Fn(usize, &Texel) -> [f64; 3] + Sync) -> Vec<[f64; 3]> {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let chunk = texels.len().div_ceil(threads).max(1);
    let mut out = vec![[0.0f64; 3]; texels.len()];
    std::thread::scope(|s| {
        for (n, (work, slots)) in texels.chunks(chunk).zip(out.chunks_mut(chunk)).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (k, (t, o)) in work.iter().zip(slots).enumerate() {
                    *o = f(n * chunk + k, t);
                }
            });
        }
    });
    out
}

fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// A turn of the sample pattern per texel, so neighbouring texels do not share one.
fn turn_of(seed: u32) -> f64 {
    f64::from(seed.wrapping_mul(2_654_435_761) >> 8) / f64::from(1u32 << 24) * 2.0 * PI
}

/// Light per unit albedo stored in the atlas, looked up where a ray hits a surface.
struct Field<'a> {
    size: usize,
    /// Atlas pixel position of each triangle's corners; `None` for faces not in the atlas.
    tri_px: &'a [Option<[(f64, f64); 3]>],
    tri_p: &'a [[Vec3; 3]],
    image: Vec<[f64; 3]>,
    filled: Vec<bool>,
}

impl<'a> Field<'a> {
    fn new(
        size: usize,
        tri_px: &'a [Option<[(f64, f64); 3]>],
        tri_p: &'a [[Vec3; 3]],
        texels: &[Texel],
        values: impl Iterator<Item = [f64; 3]>,
    ) -> Self {
        let mut image = vec![[0.0; 3]; size * size];
        let mut filled = vec![false; size * size];
        for (t, v) in texels.iter().zip(values) {
            image[t.index] = v;
            filled[t.index] = true;
        }
        // Spread into the gutters a little, for hits on a chart's very edge. Gutters are wider
        // than twice this, so charts never mix.
        for _ in 0..2 {
            let before = filled.clone();
            for y in 0..size {
                for x in 0..size {
                    let i = y * size + x;
                    if before[i] {
                        continue;
                    }
                    let mut sum = [0.0; 3];
                    let mut n = 0.0;
                    for (dx, dy) in [(-1i64, 0i64), (1, 0), (0, -1), (0, 1)] {
                        let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                        if nx < 0 || ny < 0 || nx >= size as i64 || ny >= size as i64 {
                            continue;
                        }
                        let j = ny as usize * size + nx as usize;
                        if before[j] {
                            for c in 0..3 {
                                sum[c] += image[j][c];
                            }
                            n += 1.0;
                        }
                    }
                    if n > 0.0 {
                        image[i] = sum.map(|v| v / n);
                        filled[i] = true;
                    }
                }
            }
        }
        Self { size, tri_px, tri_p, image, filled }
    }

    /// The stored light at `point` on triangle `tri`, if the triangle has texels there.
    fn at(&self, tri: usize, point: Vec3) -> Option<[f64; 3]> {
        let px = self.tri_px.get(tri).copied().flatten()?;
        let [a, b, c] = self.tri_p[tri];
        let (v0, v1, v2) = (b - a, c - a, point - a);
        let (d00, d01, d11) = (v0.dot(v0), v0.dot(v1), v1.dot(v1));
        let (d20, d21) = (v2.dot(v0), v2.dot(v1));
        let den = d00 * d11 - d01 * d01;
        if den.abs() < 1e-18 {
            return None;
        }
        let w1 = ((d11 * d20 - d01 * d21) / den).clamp(0.0, 1.0);
        let w2 = ((d00 * d21 - d01 * d20) / den).clamp(0.0, 1.0 - w1);
        let w0 = 1.0 - w1 - w2;
        let x = px[0].0 * w0 + px[1].0 * w1 + px[2].0 * w2;
        let y = px[0].1 * w0 + px[1].1 * w1 + px[2].1 * w2;
        let at = |v: f64| (v.max(0.0) as usize).min(self.size - 1);
        let i = at(y) * self.size + at(x);
        self.filled[i].then_some(self.image[i])
    }
}

struct Texel {
    index: usize,
    point: Vec3,
    normal: Vec3,
    tri: usize,
    /// Source UVs at four points inside the texel, for the material's textures.
    uvs: [[f64; 2]; 4],
    /// World size the texel covers.
    footprint: f64,
}

type Corners = Vec<(usize, [usize; 3])>;

/// The directions in which U and V grow across a triangle. `None` when its UVs have no area.
fn uv_axes(p: [Vec3; 3], uv: [[f64; 2]; 3]) -> Option<(Vec3, Vec3)> {
    let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
    let (du1, dv1) = (uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]);
    let (du2, dv2) = (uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]);
    let det = du1 * dv2 - du2 * dv1;
    (det.abs() > 1e-12).then(|| ((e1 * dv2 - e2 * dv1) * (1.0 / det), (e2 * du1 - e1 * du2) * (1.0 / det)))
}

/// Tilt the shading normal `n` by a normal-map sample in 0..1, using the triangle's UV axes.
fn bump(n: Vec3, (u, v): (Vec3, Vec3), sample: [f64; 3]) -> Vec3 {
    let [x, y, z] = sample.map(|c| c * 2.0 - 1.0);
    let t = u - n * n.dot(u);
    if t.len_sq() <= 0.0 {
        return n;
    }
    let t = t.normalized();
    let b = n.cross(t);
    // Mirrored UVs turn the frame the other way round.
    let b = if b.dot(v) < 0.0 { b * -1.0 } else { b };
    let tilted = t * x + b * y + n * z;
    if tilted.len_sq() > 0.0 {
        tilted.normalized()
    } else {
        n
    }
}

/// The scene's triangles ready for ray casting, and the face corners behind each one.
fn tracer<'a>(mesh: &PolyMesh, unit: Unit, paints: &[Paint], opts: &'a LightBakeOptions) -> (Tracer<'a>, Corners) {
    let diag = mesh.aabb().size().len().max(1e-6);
    let mut surfaces = Vec::new();
    let mut corners: Vec<(usize, [usize; 3])> = Vec::new();
    for (fi, face) in mesh.faces.iter().enumerate() {
        let material = mesh.materials.get(face.mat_id as usize).cloned().unwrap_or_default();
        let paint = &paints[(face.mat_id as usize).min(paints.len() - 1)];
        let average = paint.base.as_ref().map_or([1.0; 3], Map::average);
        let glow = paint.glow.as_ref().map_or([1.0; 3], Map::average);
        for tri in mesh.triangulate_face_corners(fi) {
            let [a, b, c] = tri.map(|k| mesh.verts[face.verts[k]]);
            surfaces.push(Surface {
                normal: (b - a).cross(c - a).normalized(),
                albedo: std::array::from_fn(|i| paint.factor[i] * average[i]),
                emission: std::array::from_fn(|i| paint.emission[i] * glow[i]),
                double_sided: material.double_sided,
            });
            corners.push((fi, tri));
        }
    }

    let (el, az) = (opts.sun_elevation.to_radians(), opts.sun_azimuth.to_radians());
    let sun = Vec3::new(el.cos() * az.sin(), -el.cos() * az.cos(), el.sin());
    let (st, sb) = basis(sun);
    let spread = (opts.sun_angle.to_radians() * 0.5).tan();
    // One sharp direction for bounce light, then soft-shadow sets turned against each other so
    // penumbrae come out as fine noise rather than stacked copies of the shadow.
    let mut sun_dirs = vec![sun];
    for turn in 0..SUN_TURNS {
        let turn_by = f64::from(turn) * 2.0 * PI / f64::from(SUN_TURNS);
        sun_dirs.extend((0..SUN_RAYS).map(|i| {
            let (x, y) = disk(i, SUN_RAYS, turn_by);
            (sun + (st * x + sb * y) * spread).normalized()
        }));
    }

    let tracer = Tracer {
        bvh: TriBvh::from_polymesh(mesh),
        surfaces,
        opts,
        sun_dirs,
        sky: std::array::from_fn(|i| opts.sky_color[i] * opts.sky_strength),
        bias: diag * 1e-5,
        far: diag * 4.0,
        meters: unit.meters_per_unit(),
    };

    (tracer, corners)
}

/// One `Paint` per material (at least one), with `--texture` sets taking the place of their material.
fn paints(mesh: &PolyMesh, opts: &LightBakeOptions) -> Result<Vec<Paint>> {
    let fallback = [Material::default()];
    let materials: &[Material] = if mesh.materials.is_empty() { &fallback } else { &mesh.materials };
    if let Some(set) = opts.textures.iter().find(|s| materials.iter().all(|m| m.name != s.material)) {
        return Err(GameError::InvalidOption(format!("--texture: no material named '{}'", set.material)));
    }
    materials
        .iter()
        .map(|m| {
            let set = opts.textures.iter().find(|s| s.material == m.name).and_then(|s| s.base_color.as_deref());
            let base = match set {
                Some(data) => Some(Map::decode(data)?),
                None => m.base_color_tex.as_ref().map(|t| Map::decode(&t.data)).transpose()?,
            };
            let bumps = opts.textures.iter().find(|s| s.material == m.name).and_then(|s| s.normal.as_deref());
            Ok(Paint {
                bumps: bumps.map(|data| Map::decode_with(data, |c| c as f32)).transpose()?,
                // A replacing set brings its own colour, as `compile --texture` does.
                factor: if set.is_some() { [1.0; 3] } else { std::array::from_fn(|i| linear(f64::from(m.color[i]))) },
                base,
                emission: std::array::from_fn(|i| linear(f64::from(m.emissive[i])) * f64::from(m.emissive_strength)),
                glow: m.emissive_tex.as_ref().map(|t| Map::decode(&t.data)).transpose()?,
            })
        })
        .collect()
}

/// Edge-aware blur of the traced light: texels mix only with near ones on the same surface that
/// are about as bright, so shadow edges and creases survive.
fn denoise(size: usize, texels: &[Texel], light: &mut [[f64; 3]]) {
    let mut at = vec![usize::MAX; size * size];
    for (i, t) in texels.iter().enumerate() {
        at[t.index] = i;
    }
    let luma = |c: [f64; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    const KERNEL: [f64; 5] = [0.0625, 0.25, 0.375, 0.25, 0.0625];
    for step in [1isize, 2, 4] {
        let previous = light.to_vec();
        for (i, t) in texels.iter().enumerate() {
            let (x, y) = ((t.index % size) as isize, (t.index / size) as isize);
            let mine = luma(previous[i]);
            let reach = (t.footprint * step as f64 * 2.0).max(1e-9);
            let (mut sum, mut total) = ([0.0; 3], 0.0);
            for (ky, wy) in KERNEL.iter().enumerate() {
                for (kx, wx) in KERNEL.iter().enumerate() {
                    let nx = x + (kx as isize - 2) * step;
                    let ny = y + (ky as isize - 2) * step;
                    if nx < 0 || ny < 0 || nx >= size as isize || ny >= size as isize {
                        continue;
                    }
                    let j = at[ny as usize * size + nx as usize];
                    if j == usize::MAX {
                        continue;
                    }
                    let apart = (texels[j].point - t.point).len() / reach;
                    let facing = texels[j].normal.dot(t.normal).max(0.0).powi(32);
                    let shade = (luma(previous[j]) - mine).abs() / (0.15 * mine + 0.02);
                    let w = wx * wy * facing * (-apart * apart * 0.5 - shade).exp();
                    for c in 0..3 {
                        sum[c] += previous[j][c] * w;
                    }
                    total += w;
                }
            }
            if total > 0.0 {
                light[i] = sum.map(|s| s / total);
            }
        }
    }
}

/// Bake one mesh. `colliders` are written beside it unchanged.
pub fn bake_light(
    mesh: &PolyMesh,
    colliders: &[(String, PolyMesh)],
    unit: Unit,
    opts: &LightBakeOptions,
) -> Result<LightBake> {
    bake_merged(mesh, mesh.compute_corner_normals(), &[], colliders, unit, opts)
}

fn bake_merged(
    mesh: &PolyMesh,
    normals: Vec<Vec<Vec3>>,
    face_scale: &[f64],
    colliders: &[(String, PolyMesh)],
    unit: Unit,
    opts: &LightBakeOptions,
) -> Result<LightBake> {
    if mesh.faces.is_empty() {
        return Err(GameError::InvalidGeometry("no faces to bake".into()));
    }
    if !(64..=4096).contains(&opts.size) {
        return Err(GameError::InvalidOption("size must be 64 to 4096".into()));
    }
    if !(1..=1024).contains(&opts.samples) {
        return Err(GameError::InvalidOption("samples must be 1 to 1024".into()));
    }
    if !(1..=16).contains(&opts.bounces) {
        return Err(GameError::InvalidOption("bounces must be 1 to 16".into()));
    }
    if opts.texel_scales.iter().any(|(_, s)| !(0.1..=16.0).contains(s)) {
        return Err(GameError::InvalidOption("a texel scale must be 0.1 to 16".into()));
    }
    let size = opts.size as usize;
    let paints = paints(mesh, opts)?;
    let (tracer, corners) = tracer(mesh, unit, &paints, opts);
    let seen = tracer.seen_faces(mesh, &corners);
    let mut kept = mesh.clone();
    kept.faces = mesh.faces.iter().zip(&seen).filter(|(_, &s)| s).map(|(f, _)| f.clone()).collect();
    if kept.faces.is_empty() {
        return Err(GameError::InvalidGeometry("no face can be seen from the views".into()));
    }
    let kept_scale: Vec<f64> =
        face_scale.iter().zip(&seen).filter(|(_, &s)| s).map(|(&x, _)| x).collect();
    let (kept_uvs, report) = unwrap_hullyeah_atlas_scaled(&kept, 66.0, opts.size, 4.0, &kept_scale);
    let mut kept_uvs = kept_uvs.into_iter();
    let uvs: Vec<Option<Vec<[f32; 2]>>> =
        seen.iter().map(|&s| if s { kept_uvs.next() } else { None }).collect();
    let box_uvs = project_box_uv0(mesh, opts.box_uv_meters / unit.meters_per_unit());

    // Which surface point each texel stands for.
    let mut texels = Vec::new();
    let mut filled = vec![false; size * size];
    let mut tri_px: Vec<Option<[(f64, f64); 3]>> = vec![None; corners.len()];
    let tri_p: Vec<[Vec3; 3]> = corners.iter().map(|&(fi, tri)| tri.map(|k| mesh.verts[mesh.faces[fi].verts[k]])).collect();
    for (ti, &(fi, tri)) in corners.iter().enumerate() {
        let Some(face_uvs) = &uvs[fi] else { continue };
        let uv = tri.map(|k| {
            let [u, v] = face_uvs[k];
            (f64::from(u) * size as f64, (1.0 - f64::from(v)) * size as f64)
        });
        let p = tri.map(|k| mesh.verts[mesh.faces[fi].verts[k]]);
        let vn = tri.map(|k| normals[fi][k]);
        let face = &mesh.faces[fi];
        let source = tri.map(|k| {
            let uv = if face.uvs.len() == face.verts.len() { face.uvs[k] } else { box_uvs[fi][k] };
            [f64::from(uv[0]), f64::from(uv[1])]
        });
        let area = (uv[1].0 - uv[0].0) * (uv[2].1 - uv[0].1) - (uv[1].1 - uv[0].1) * (uv[2].0 - uv[0].0);
        if area.abs() < 1e-9 {
            continue;
        }
        tri_px[ti] = Some(uv);
        let span = |values: [f64; 3]| {
            let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            (lo.floor().max(0.0) as usize, (hi.ceil().max(0.0) as usize).min(size - 1))
        };
        let footprint = ((p[1] - p[0]).cross(p[2] - p[0]).len() / area.abs()).sqrt();
        let bumps = paints[(face.mat_id as usize).min(paints.len() - 1)]
            .bumps
            .as_ref()
            .zip(uv_axes(p, source));
        let (x0, x1) = span(uv.map(|c| c.0));
        let (y0, y1) = span(uv.map(|c| c.1));
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (cx, cy) = (x as f64 + 0.5, y as f64 + 0.5);
                let w = |a: (f64, f64), b: (f64, f64)| ((a.0 - cx) * (b.1 - cy) - (a.1 - cy) * (b.0 - cx)) / area;
                let (w0, w1) = (w(uv[1], uv[2]), w(uv[2], uv[0]));
                let w2 = 1.0 - w0 - w1;
                let index = y * size + x;
                if w0 < -1e-6 || w1 < -1e-6 || w2 < -1e-6 || filled[index] {
                    continue;
                }
                filled[index] = true;
                let inside = |w: [f64; 3]| {
                    let sum = w.iter().map(|v| v.max(0.0)).sum::<f64>().max(1e-12);
                    w.map(|v| v.max(0.0) / sum)
                };
                let [w0, w1, w2] = inside([w0, w1, w2]);
                let point = p[0] * w0 + p[1] * w1 + p[2] * w2;
                let normal = (vn[0] * w0 + vn[1] * w1 + vn[2] * w2).normalized();
                // Lift the ray origin onto the curve the smooth normals describe, or facets
                // shadow themselves where the light grazes them.
                let lift = |i: usize| point - vn[i] * (point - p[i]).dot(vn[i]).min(0.0);
                let origin = lift(0) * w0 + lift(1) * w1 + lift(2) * w2;
                let uvs = std::array::from_fn(|i| {
                    let (sx, sy) = (cx + [-0.25, 0.25, -0.25, 0.25][i], cy + [-0.25, -0.25, 0.25, 0.25][i]);
                    let at = |a: (f64, f64), b: (f64, f64)| ((a.0 - sx) * (b.1 - sy) - (a.1 - sy) * (b.0 - sx)) / area;
                    let (u0, u1) = (at(uv[1], uv[2]), at(uv[2], uv[0]));
                    std::array::from_fn(|c| source[0][c] * u0 + source[1][c] * u1 + source[2][c] * (1.0 - u0 - u1))
                });
                let normal = bumps.map_or(normal, |(map, axes)| {
                    let s = uvs.map(|uv| map.sample(uv));
                    bump(normal, axes, std::array::from_fn(|c| (s[0][c] + s[1][c] + s[2][c] + s[3][c]) * 0.25))
                });
                texels.push(Texel { index, point: origin, normal, tri: ti, uvs, footprint });
            }
        }
    }

    let face_of = |t: &Texel| tracer.surfaces[t.tri].normal;
    let direct = per_texel(&texels, |_, t| tracer.direct_at(t.point - t.normal * tracer.bias + face_of(t) * tracer.bias, t.normal, t.index as u32));
    // Light that has bounced more than once, built a bounce per pass from cheaper rays, then
    // added where the full-quality pass's rays hit something.
    let further = (opts.bounces > 1).then(|| {
        let rays = (opts.samples / 4).max(8);
        let mut indirect = vec![[0.0f64; 3]; texels.len()];
        for _ in 0..opts.bounces - 1 {
            let total = Field::new(size, &tri_px, &tri_p, &texels, direct.iter().zip(&indirect).map(|(d, i)| add(*d, *i)));
            indirect = per_texel(&texels, |_, t| tracer.gather(t.point, t.normal, face_of(t), t.index as u32, rays, &total));
        }
        Field::new(size, &tri_px, &tri_p, &texels, indirect.into_iter())
    });
    let mut colors = per_texel(&texels, |k, t| {
        tracer.light(t.point, t.normal, face_of(t), t.index as u32, direct[k], further.as_ref())
    });

    if opts.denoise {
        denoise(size, &texels, &mut colors);
    }
    let mut rgb = vec![0u8; size * size * 3];
    for (t, light) in texels.iter().zip(&colors) {
        let face = &mesh.faces[corners[t.tri].0];
        let paint = &paints[(face.mat_id as usize).min(paints.len() - 1)];
        let mean = |map: &Option<Map>| {
            map.as_ref().map_or([1.0; 3], |m| {
                let s = t.uvs.map(|uv| m.sample(uv));
                std::array::from_fn(|c| (s[0][c] + s[1][c] + s[2][c] + s[3][c]) * 0.25)
            })
        };
        let (base, glow) = (mean(&paint.base), mean(&paint.glow));
        let color: [f64; 3] = std::array::from_fn(|c| paint.factor[c] * base[c] * light[c] + paint.emission[c] * glow[c]);
        rgb[t.index * 3..t.index * 3 + 3].copy_from_slice(&color.map(srgb));
    }
    dilate(size, &mut filled, &mut rgb, 8);
    let png = encode_rgb_png(opts.size, opts.size, &rgb);

    let mut baked = kept;
    for (face, uv) in baked.faces.iter_mut().zip(uvs.into_iter().flatten()) {
        face.uvs = uv;
        face.mat_id = 0;
    }
    baked.compact_unused_verts();
    baked.materials = vec![Material {
        name: "baked".into(),
        color: [1.0; 4],
        metallic: 0.0,
        roughness: 1.0,
        base_color_tex: Some(Texture {
            name: "baked".into(),
            mime: "image/png",
            data: png.clone().into(),
            sampler: [0; 4],
        }),
        ..Material::default()
    }];
    let mut nodes = vec![GlbNode { name: "baked", mesh: &baked, translation: [0.0; 3], extras: None }];
    nodes.extend(colliders.iter().map(|(name, mesh)| GlbNode {
        name,
        mesh,
        translation: [0.0; 3],
        extras: None,
    }));
    let glb = write_glb_nodes(&nodes, &GlbOptions::new(true, unit)).map_err(GameError::InvalidGeometry)?;
    let glb = patch_glb_json(&glb, |root| {
        for material in root["materials"].as_array_mut().into_iter().flatten() {
            if material["name"] == "baked" {
                material["extensions"]["KHR_materials_unlit"] = serde_json::json!({});
            }
        }
        let used = &mut root["extensionsUsed"];
        if !used.is_array() {
            *used = serde_json::json!([]);
        }
        if let Some(list) = used.as_array_mut() {
            list.push(serde_json::json!("KHR_materials_unlit"));
        }
    })
    .map_err(GameError::InvalidGeometry)?;

    Ok(LightBake {
        glb,
        png,
        size: opts.size,
        texels: texels.len(),
        triangles: corners.len(),
        charts: report.chart_count,
        unseen_faces: seen.iter().filter(|&&s| !s).count(),
        colliders: colliders.iter().map(|(n, _)| n.clone()).collect(),
    })
}

/// Grow the charts into their gutters so filtering and mipmaps never pick up black.
fn dilate(size: usize, filled: &mut [bool], rgb: &mut [u8], passes: usize) {
    for _ in 0..passes {
        let before = filled.to_vec();
        for y in 0..size {
            for x in 0..size {
                let index = y * size + x;
                if before[index] {
                    continue;
                }
                let mut sum = [0u32; 3];
                let mut count = 0;
                for ny in y.saturating_sub(1)..=(y + 1).min(size - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(size - 1) {
                        let n = ny * size + nx;
                        if before[n] {
                            for c in 0..3 {
                                sum[c] += u32::from(rgb[n * 3 + c]);
                            }
                            count += 1;
                        }
                    }
                }
                if let Some(count) = std::num::NonZeroU32::new(count) {
                    for c in 0..3 {
                        rgb[index * 3 + c] = (sum[c] / count) as u8;
                    }
                    filled[index] = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sculta_lang::{eval_script, Dialect};

    fn room(src: &str) -> Scene {
        let mut scene = Scene::new();
        eval_script(&mut scene, Dialect::Pipe, src).unwrap();
        scene
    }

    fn quick() -> LightBakeOptions {
        LightBakeOptions { size: 128, samples: 16, ..LightBakeOptions::default() }
    }

    #[test]
    fn output_is_one_unlit_textured_mesh_and_keeps_colliders() {
        let scene = room("floor = box(4,4,0.2)\ncrate = box(1,1,1, at=(0,0,0.6))\nfloor_col = box(4,4,0.2)");
        let out = bake_light_scene(&scene, &quick()).unwrap();
        assert_eq!(out.colliders, ["floor_col"]);
        assert!(out.texels > 1000);
        let len = u32::from_le_bytes(out.glb[12..16].try_into().unwrap()) as usize;
        let json: serde_json::Value = serde_json::from_slice(&out.glb[20..20 + len]).unwrap();
        assert_eq!(json["meshes"].as_array().unwrap().len(), 2);
        assert_eq!(json["images"].as_array().unwrap().len(), 1);
        assert_eq!(json["extensionsUsed"], serde_json::json!(["KHR_materials_unlit"]));
    }

    /// Brightness of the middle of the floor's top face.
    fn floor_top(src: &str, opts: &LightBakeOptions) -> f64 {
        let scene = room(src);
        let mut parts = scene.placed_nodes().map(|n| n.world_mesh().into_owned());
        let mut mesh = parts.next().unwrap();
        for part in parts {
            mesh.append_mesh(&part);
        }
        let paints = paints(&mesh, opts).unwrap();
        let (tracer, _) = tracer(&mesh, scene.unit, &paints, opts);
        let up = Vec3::new(0.0, 0.0, 1.0);
        let p = Vec3::new(0.0, 0.0, 0.1);
        0.5 * tracer.light(p, up, up, 7, tracer.direct_at(p, up, 7), None)[0]
    }

    #[test]
    fn a_texture_set_is_sampled_into_the_atlas() {
        // Red left half, blue right half.
        let mut png = Vec::new();
        image::RgbImage::from_fn(8, 8, |x, _| image::Rgb(if x < 4 { [255, 0, 0] } else { [0, 0, 255] }))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let scene = room("floor = box(4,4,0.2) | mat(\"tiles\", color=(0, 1, 0))");
        let textured = LightBakeOptions {
            textures: vec![TextureSet { material: "tiles".into(), base_color: Some(png), ..TextureSet::default() }],
            ..quick()
        };
        let pixels = image::load_from_memory(&bake_light_scene(&scene, &textured).unwrap().png).unwrap().to_rgb8();
        let count = |f: fn([u8; 3]) -> bool| pixels.pixels().filter(|p| f(p.0)).count();
        assert!(count(|[r, g, b]| r > 100 && g < 40 && b < 40) > 100);
        assert!(count(|[r, g, b]| b > 100 && g < 40 && r < 40) > 100);
        assert_eq!(count(|[r, g, b]| g > 100 && r < 40 && b < 40), 0, "the flat colour is replaced");
        let unknown = LightBakeOptions { textures: vec![TextureSet { material: "nope".into(), ..TextureSet::default() }], ..quick() };
        assert!(bake_light_scene(&scene, &unknown).is_err());
    }

    #[test]
    fn a_normal_map_tilts_the_light_along_u_and_v() {
        let scene = room("floor = box(4,4,0.2) | mat(\"tiles\")");
        let mut mesh = scene.placed_nodes().next().unwrap().world_mesh().into_owned();
        // U grows along +X and V along +Y on the top face; the sides get no UV area.
        for face in &mut mesh.faces {
            face.uvs = face.verts.iter().map(|&v| [(mesh.verts[v].x / 4.0 + 0.5) as f32, (mesh.verts[v].y / 4.0 + 0.5) as f32]).collect();
        }
        let mean = |rgb: [u8; 3], azimuth: f64| {
            let mut png = Vec::new();
            image::RgbImage::from_pixel(4, 4, image::Rgb(rgb))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let opts = LightBakeOptions {
                textures: vec![TextureSet { material: "tiles".into(), normal: Some(png), ..TextureSet::default() }],
                sun_elevation: 30.0,
                sun_azimuth: azimuth,
                sky_strength: 0.0,
                denoise: false,
                ..quick()
            };
            let out = bake_light(&mesh, &[], scene.unit, &opts).unwrap();
            let pixels = image::load_from_memory(&out.png).unwrap().to_rgb8();
            pixels.pixels().map(|p| f64::from(p.0[0])).sum::<f64>() / f64::from(pixels.width() * pixels.height())
        };
        let flat = [128, 128, 255];
        // Azimuth 90 puts the sun towards +X, 180 towards +Y.
        for (towards, away, azimuth) in [([210, 128, 228], [46, 128, 228], 90.0), ([128, 210, 228], [128, 46, 228], 180.0)] {
            let (lit, level, shaded) = (mean(towards, azimuth), mean(flat, azimuth), mean(away, azimuth));
            assert!(lit > level + 1.0 && level > shaded + 1.0, "{azimuth}: {lit} {level} {shaded}");
        }
    }

    #[test]
    fn a_roof_darkens_and_a_lamp_lights_what_is_under_it() {
        let opts = quick();
        let open = floor_top("floor = box(4,4,0.2)", &opts);
        let room_src = "floor = box(4,4,0.2)\nroof = box(8,8,0.2, at=(0,0,1.2))";
        let roofed = floor_top(room_src, &opts);
        assert!(roofed < open * 0.5, "open {open} roofed {roofed}");
        let lamp = LightBakeOptions {
            lights: vec![PointLight { position: [0.0, 0.0, 0.8], color: [1.0; 3], power: 40.0 }],
            ..quick()
        };
        let bright = floor_top(room_src, &lamp);
        assert!(bright > roofed + 0.2);
        // A glowing bulb around the light must not black it out.
        let bulb = format!("{room_src}\nbulb = sphere(0.2) | move(0, 0, 0.8) | mat(\"bulb\", color=(1, 1, 1), emissive=(1, 1, 1))");
        assert!(floor_top(&bulb, &lamp) > bright * 0.8);
    }

    #[test]
    fn views_leave_out_faces_no_one_sees_and_give_the_rest_more_texels() {
        let src = "floor = box(4, 4, 0.2, z0=-0.2)\ncrate = box(1, 1, 1, z0=0)";
        let all = bake_light_scene(&room(src), &quick()).unwrap();
        assert_eq!(all.unseen_faces, 0);
        // From in front and above: the bottoms, the crate's back and the floor's far sides are hidden.
        let opts = LightBakeOptions { views: vec![[0.0, -1.5, 1.5]], ..quick() };
        let seen = bake_light_scene(&room(src), &opts).unwrap();
        assert!(seen.unseen_faces >= 5, "{}", seen.unseen_faces);
        assert!(seen.charts < all.charts);
        assert!(seen.texels as f64 > all.texels as f64 * 1.1, "{} vs {}", seen.texels, all.texels);
        // A view inside a solid sees nothing.
        let opts = LightBakeOptions { views: vec![[0.0, 0.0, 0.5]], ..quick() };
        assert!(bake_light_scene(&room("crate = box(1, 1, 1, z0=0)"), &opts).is_err());
    }

    #[test]
    fn a_texel_scale_matches_a_part_and_its_numbered_copies() {
        let opts = LightBakeOptions { texel_scales: vec![("crate".into(), 2.0)], ..quick() };
        assert_eq!(texel_scale("crate", &opts), 2.0);
        assert_eq!(texel_scale("crate_3", &opts), 2.0);
        assert_eq!(texel_scale("crate.1", &opts), 2.0);
        assert_eq!(texel_scale("crates", &opts), 1.0);
        assert_eq!(texel_scale("floor", &opts), 1.0);
        let bad = LightBakeOptions { texel_scales: vec![("crate".into(), 0.0)], ..quick() };
        assert!(bake_light_scene(&room("crate = box(1, 1, 1)"), &bad).is_err());
    }

    #[test]
    fn a_texel_scale_gives_a_part_that_much_more_atlas() {
        let scene = room("a = box(1, 1, 1)\nb = box(1, 1, 1, at=(3, 0, 0))");
        let mut merged = PolyMesh::default();
        let mut scale = Vec::new();
        for node in scene.placed_nodes() {
            let mesh = node.world_mesh().into_owned();
            scale.extend(std::iter::repeat_n(if node.name == "b" { 3.0 } else { 1.0 }, mesh.faces.len()));
            merged.append_mesh(&mesh);
        }
        let (uvs, _) = unwrap_hullyeah_atlas_scaled(&merged, 66.0, 512, 4.0, &scale);
        let area = |range: std::ops::Range<usize>| -> f64 {
            range
                .map(|fi| {
                    let p = &uvs[fi];
                    (1..p.len() - 1)
                        .map(|k| {
                            let (a, b, c) = (p[0], p[k], p[k + 1]);
                            0.5 * f64::from((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs()
                        })
                        .sum::<f64>()
                })
                .sum()
        };
        let half = merged.faces.len() / 2;
        let ratio = area(half..merged.faces.len()) / area(0..half);
        assert!((ratio - 9.0).abs() < 0.5, "b should get 3x3 the area of a, got {ratio}");
    }

    #[test]
    fn more_bounces_light_a_closed_room_more_and_converge() {
        // A pale room lit through a small window: most of it sees only bounced light.
        let src = "floor = box(4, 4, 0.2, z0=-0.2) | mat(\"pale\", color=(0.8, 0.8, 0.8))
roof = box(4, 4, 0.2, z0=2) | mat(\"pale\", color=(0.8, 0.8, 0.8))
n = box(4, 0.2, 2, at=(0, 2.1, 0)) | mat(\"pale\", color=(0.8, 0.8, 0.8))
e = box(0.2, 4.4, 2, at=(2.1, 0, 0)) | mat(\"pale\", color=(0.8, 0.8, 0.8))
w = box(0.2, 4.4, 2, at=(-2.1, 0, 0)) | mat(\"pale\", color=(0.8, 0.8, 0.8))
sl = box(1.6, 0.2, 2, at=(-1.2, -2.1, 0)) | mat(\"pale\", color=(0.8, 0.8, 0.8))
sr = box(1.6, 0.2, 2, at=(1.2, -2.1, 0)) | mat(\"pale\", color=(0.8, 0.8, 0.8))";
        let mean = |bounces: u32| {
            let opts = LightBakeOptions { bounces, ao: 0.0, views: vec![[0.0, 0.0, 1.0]], ..quick() };
            let out = bake_light_scene(&room(src), &opts).unwrap();
            let img = image::load_from_memory(&out.png).unwrap().to_rgb8();
            let lit: Vec<f64> = img.pixels().filter(|p| p.0 != [0, 0, 0]).map(|p| linear(f64::from(p.0[1]) / 255.0)).collect();
            lit.iter().sum::<f64>() / lit.len() as f64
        };
        let (one, two, four, eight) = (mean(1), mean(2), mean(4), mean(8));
        assert!(two > one * 1.2, "{one} -> {two}");
        assert!(four > two, "{two} -> {four}");
        // Each bounce adds less: 4 is most of the way to 8.
        assert!(eight < four * 1.1, "{four} -> {eight}");
        let bad = LightBakeOptions { bounces: 0, ..quick() };
        assert!(bake_light_scene(&room(src), &bad).is_err());
    }
}
