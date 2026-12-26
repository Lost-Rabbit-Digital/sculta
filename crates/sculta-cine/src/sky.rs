//! The world behind the scene: a colour, an equirectangular image and noise
//! nebulae baked once into a cube map, plus stars splatted as points each frame.

use crate::math::{add, dot, norm, scale, sub, V3};
use crate::shot::{Daylight, World};
use crate::srgb_to_linear;
use std::path::Path;

/// Cube map face resolution for the baked background.
const FACE: usize = 512;

#[derive(Clone)]
pub struct Sky {
    /// Six faces (+X, -X, +Y, -Y, +Z, -Z) of linear RGB.
    faces: Vec<V3>,
    pub ambient: V3,
    /// Unit direction and linear brightness.
    pub stars: Vec<(V3, f32)>,
    /// With `sky_light`: what each side of the sky sends.
    pub(crate) light: Option<SkyLight>,
}

/// The sky blurred for soft light: over the half a surface faces, and over what
/// surfaces of a few roughnesses mirror.
#[derive(Clone)]
pub(crate) struct SkyLight {
    /// Average over all directions.
    mean: V3,
    /// Light on a surface facing each way, as the radiance that would light it evenly.
    facing: Vec<V3>,
    /// Per [`ROUGH`]: what is mirrored towards each way.
    mirrored: Vec<Vec<V3>>,
}

/// Directions by longitude and latitude.
const LONG: usize = 64;
const LAT: usize = 32;
const ROUGH: [f32; 5] = [0.15, 0.3, 0.5, 0.7, 1.0];

impl SkyLight {
    fn new(sky: &Sky) -> SkyLight {
        let dirs: Vec<V3> = (0..LONG * LAT)
            .map(|i| {
                let a = ((i % LONG) as f32 + 0.5) / LONG as f32 * std::f32::consts::TAU;
                let (s, c) = (((i / LONG) as f32 + 0.5) / LAT as f32 * std::f32::consts::PI).sin_cos();
                [s * a.cos(), s * a.sin(), c]
            })
            .collect();
        // Share of the sphere, and the colour there.
        let from: Vec<(V3, f32, V3)> = dirs.iter().map(|&d| (d, (1.0 - d[2] * d[2]).max(0.0).sqrt(), sky.sample(d))).collect();
        let blur = |weight: &(dyn Fn(f32) -> f32 + Sync)| -> Vec<V3> {
            crate::par_map(&dirs, |&n| {
                let (mut sum, mut all) = ([0.0; 3], 0.0);
                for &(d, area, c) in &from {
                    let w = area * weight(crate::math::dot(n, d));
                    sum = add(sum, scale(c, w));
                    all += w;
                }
                scale(sum, 1.0 / all.max(1e-6))
            })
        };
        let mirrored = ROUGH
            .iter()
            .map(|r| {
                // The width of the highlight of this roughness, as a power of the cosine.
                let a2 = r.powi(4);
                let power = (0.5 / a2 - 0.5).max(1.0);
                blur(&move |c| ((c - 1.0) * power).exp())
            })
            .collect();
        let all: f32 = from.iter().map(|f| f.1).sum();
        let mean = scale(from.iter().fold([0.0; 3], |s, &(_, a, c)| add(s, scale(c, a))), 1.0 / all);
        SkyLight { mean, facing: blur(&|c| c.max(0.0)), mirrored }
    }

    fn at(map: &[V3], d: V3) -> V3 {
        let x = (d[1].atan2(d[0]) / std::f32::consts::TAU).rem_euclid(1.0) * LONG as f32 - 0.5;
        let y = (d[2].clamp(-1.0, 1.0).acos() / std::f32::consts::PI * LAT as f32 - 0.5).clamp(0.0, LAT as f32 - 1.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (i, j) = ((x0 as isize).rem_euclid(LONG as isize) as usize, y0 as usize);
        let (i1, j1) = ((i + 1) % LONG, (j + 1).min(LAT - 1));
        let row = |j: usize| crate::math::lerp(map[j * LONG + i], map[j * LONG + i1], x - x0);
        crate::math::lerp(row(j), row(j1), y - y0)
    }

    /// The soft light `s` sends to `v`, facing `n`, when the sky averages `ambient`. `through`
    /// is what the air makes of a colour from a direction.
    pub(crate) fn on(&self, s: &crate::light::Surface, n: V3, v: V3, ambient: V3, through: impl Fn(V3, V3) -> V3) -> V3 {
        use crate::math::{dot, lerp, mul, sub};
        let level = [0, 1, 2].map(|k| ambient[k] / self.mean[k].max(1e-6));
        let matte = mul(mul(scale(s.base, 1.0 - s.metallic), SkyLight::at(&self.facing, n)), level);
        let nv = dot(n, v).clamp(0.0, 1.0);
        let r = sub(scale(n, 2.0 * dot(n, v)), v);
        let i = ROUGH.iter().rposition(|&q| q <= s.roughness).unwrap_or(0).min(ROUGH.len() - 2);
        let t = ((s.roughness - ROUGH[i]) / (ROUGH[i + 1] - ROUGH[i])).clamp(0.0, 1.0);
        let seen = lerp(SkyLight::at(&self.mirrored[i], r), SkyLight::at(&self.mirrored[i + 1], r), t);
        // Karis's fit of how much a rough surface mirrors.
        let q = s.roughness.clamp(0.0, 1.0);
        let (a, b, c, d) = (1.0 - q, 0.0425 - 0.0275 * q, 1.04 - 0.572 * q, 0.022 * q - 0.04);
        let k = (a * a).min(2f32.powf(-9.28 * nv)) * a + b;
        let f0 = lerp([0.04; 3], s.base, s.metallic);
        let share = f0.map(|f| f * (c - 1.04 * k) + 1.04 * k + d);
        scale(add(matte, mul(share.map(|x| x.max(0.0)), through(mul(seen, level), r))), s.ao)
    }
}

/// An 8-bit or 16-bit PNG decoded to linear RGB (sRGB unless `linear`).
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<V3>,
}

/// Decode a PNG or JPEG held in memory (a glTF's embedded image) to linear RGB.
pub fn decode_image(bytes: &[u8], linear: bool) -> Result<Image, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_rgb8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let lut: Vec<f32> = (0..256).map(|v| {
        let c = v as f32 / 255.0;
        if linear { c } else { srgb_to_linear(c) }
    }).collect();
    let px = img.pixels().map(|p| [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]]).collect();
    Ok(Image { w, h, px })
}

/// An image that is not opaque throughout, as its colour premultiplied by alpha
/// (so filtering never bleeds the colour of see-through texels) and its alpha in
/// all three channels. `None` when every texel is opaque.
pub(crate) fn decode_cutout(bytes: &[u8], linear: bool) -> Result<Option<(Image, Image)>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?.into_rgba8();
    if img.pixels().all(|p| p[3] == 255) {
        return Ok(None);
    }
    let (w, h) = (img.width() as usize, img.height() as usize);
    let lut = |v: u8| {
        let c = v as f32 / 255.0;
        if linear { c } else { srgb_to_linear(c) }
    };
    let alpha: Vec<V3> = img.pixels().map(|p| [p[3] as f32 / 255.0; 3]).collect();
    let px = img.pixels().zip(&alpha).map(|(p, a)| [lut(p[0]) * a[0], lut(p[1]) * a[0], lut(p[2]) * a[0]]).collect();
    Ok(Some((Image { w, h, px }, Image { w, h, px: alpha })))
}

pub fn read_png(path: &Path, linear: bool) -> Result<Image, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("png too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("{}: {e}", path.display()))?;
    let ch = info.color_type.samples();
    let (w, h) = (info.width as usize, info.height as usize);
    let lut: Vec<f32> = (0..256).map(|v| {
        let c = v as f32 / 255.0;
        if linear { c } else { srgb_to_linear(c) }
    }).collect();
    let px = buf[..w * h * ch]
        .chunks_exact(ch)
        .map(|p| match ch {
            1 | 2 => [lut[p[0] as usize]; 3],
            _ => [lut[p[0] as usize], lut[p[1] as usize], lut[p[2] as usize]],
        })
        .collect();
    Ok(Image { w, h, px })
}

#[inline(always)]
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

pub(crate) fn hash3(i: i32, j: i32, k: i32, seed: u32) -> f32 {
    let h = hash((i as u32).wrapping_mul(73_856_093) ^ (j as u32).wrapping_mul(19_349_663)
        ^ (k as u32).wrapping_mul(83_492_791) ^ seed.wrapping_mul(0x9e37_79b9));
    (h >> 8) as f32 / (1u32 << 24) as f32
}

/// Voronoi cells of unit size with one jittered seed point each: the distance
/// from `p` to the nearest border between cells (exact, in cell units), and a
/// number in 0..1 that is the same everywhere in `p`'s cell.
pub fn cells(p: V3, seed: u32) -> (f32, f32) {
    let n = p.map(f32::floor);
    let (ni, nj, nk) = (n[0] as i32, n[1] as i32, n[2] as i32);
    let f = sub(p, n);
    // The seed point of cell (i, j, k) relative to `p`: one hash, ten bits per axis.
    let point = |i: i32, j: i32, k: i32| -> V3 {
        let h = hash(((ni + i) as u32).wrapping_mul(73_856_093) ^ ((nj + j) as u32).wrapping_mul(19_349_663)
            ^ ((nk + k) as u32).wrapping_mul(83_492_791) ^ seed.wrapping_mul(0x9e37_79b9));
        let u = |s: u32| ((h >> s) & 0x3ff) as f32 / 1024.0;
        [i as f32 + u(0) - f[0], j as f32 + u(10) - f[1], k as f32 + u(20) - f[2]]
    };
    // The 27 cells around `p`, kept for the second pass.
    let mut near27 = [[0.0f32; 3]; 27];
    let (mut best, mut at) = (f32::MAX, 13);
    for (c, slot) in near27.iter_mut().enumerate() {
        let (i, j, k) = (c as i32 % 3 - 1, c as i32 / 3 % 3 - 1, c as i32 / 9 - 1);
        *slot = point(i, j, k);
        let d = dot(*slot, *slot);
        if d < best {
            (best, at) = (d, c);
        }
    }
    let near = near27[at];
    let cell = (at as i32 % 3 - 1, at as i32 / 3 % 3 - 1, at as i32 / 9 - 1);
    // Distance to each border: along the line between the two seeds, from their midpoint.
    let mut edge = f32::MAX;
    for k in -1..=1 {
        for j in -1..=1 {
            for i in -1..=1 {
                let (a, b, c) = (cell.0 + i, cell.1 + j, cell.2 + k);
                let r = if a.abs() <= 1 && b.abs() <= 1 && c.abs() <= 1 {
                    near27[((c + 1) * 9 + (b + 1) * 3 + (a + 1)) as usize]
                } else {
                    point(a, b, c)
                };
                let d = sub(r, near);
                let len2 = dot(d, d);
                if len2 > 1e-8 {
                    edge = edge.min(dot(scale(add(near, r), 0.5), d) / len2.sqrt());
                }
            }
        }
    }
    (edge, hash3(ni + cell.0, nj + cell.1, nk + cell.2, seed ^ 0x7f4a))
}

/// Smooth value noise in 0..1.
fn value_noise(p: V3, seed: u32) -> f32 {
    let f = p.map(f32::floor);
    let (i, j, k) = (f[0] as i32, f[1] as i32, f[2] as i32);
    let t = [p[0] - f[0], p[1] - f[1], p[2] - f[2]].map(|t| t * t * (3.0 - 2.0 * t));
    let mut acc = 0.0;
    for c in 0..8 {
        let (dx, dy, dz) = (c & 1, (c >> 1) & 1, (c >> 2) & 1);
        let w = (if dx == 1 { t[0] } else { 1.0 - t[0] })
            * (if dy == 1 { t[1] } else { 1.0 - t[1] })
            * (if dz == 1 { t[2] } else { 1.0 - t[2] });
        acc += w * hash3(i + dx, j + dy, k + dz, seed);
    }
    acc
}

/// Fractal noise in roughly 0..1, centred near 0.5.
pub fn fbm(p: V3, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut norm_sum, mut q) = (0.0, 1.0, 0.0, p);
    for o in 0..octaves.max(1) {
        sum += amp * value_noise(q, seed.wrapping_add(o));
        norm_sum += amp;
        amp *= 0.55;
        q = scale(q, 2.03);
    }
    sum / norm_sum
}

/// [`fbm`] at `p` and at `p` moved by `d` along each axis in turn (finite
/// differences for bump mapping), the four evaluated side by side.
pub fn fbm_steps(p: V3, d: f32, octaves: u32, seed: u32) -> [f32; 4] {
    let (mut sum, mut amp, mut norm_sum) = ([0.0f32; 4], 1.0f32, 0.0f32);
    // Lane k is the point stepped along axis k - 1 (lane 0 not at all).
    let mut q = [[p[0], p[0] + d, p[0], p[0]], [p[1], p[1], p[1] + d, p[1]], [p[2], p[2], p[2], p[2] + d]];
    #[cfg(target_arch = "x86_64")]
    let fast = std::arch::is_x86_feature_detected!("avx2");
    for o in 0..octaves.max(1) {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: only called where the CPU has AVX2.
        let v = if fast { unsafe { avx2::value_noise4(q, seed.wrapping_add(o)) } } else { value_noise4(q, seed.wrapping_add(o)) };
        #[cfg(not(target_arch = "x86_64"))]
        let v = value_noise4(q, seed.wrapping_add(o));
        for k in 0..4 {
            sum[k] += amp * v[k];
        }
        norm_sum += amp;
        amp *= 0.55;
        q = q.map(|a| a.map(|v| v * 2.03));
    }
    sum.map(|s| s / norm_sum)
}

/// [`value_noise`] at four points at once (`p[axis][lane]`).
#[inline(always)]
fn value_noise4(p: [[f32; 4]; 3], seed: u32) -> [f32; 4] {
    let salt = seed.wrapping_mul(0x9e37_79b9);
    let primes = [73_856_093u32, 19_349_663, 83_492_791];
    let mut t = [[0.0f32; 4]; 3];
    // Per axis and lane, the hash inputs of the cell's lower and upper lattice lines.
    let mut h = [[[0u32; 4]; 2]; 3];
    for a in 0..3 {
        for k in 0..4 {
            let f = p[a][k].floor();
            let u = p[a][k] - f;
            t[a][k] = u * u * (3.0 - 2.0 * u);
            let i = f as i32;
            h[a][0][k] = (i as u32).wrapping_mul(primes[a]);
            h[a][1][k] = (i.wrapping_add(1) as u32).wrapping_mul(primes[a]);
        }
    }
    let mut acc = [0.0f32; 4];
    for c in 0..8 {
        let (dx, dy, dz) = (c & 1, (c >> 1) & 1, (c >> 2) & 1);
        for k in 0..4 {
            let v = hash(h[0][dx][k] ^ h[1][dy][k] ^ h[2][dz][k] ^ salt);
            let v = (v >> 8) as i32 as f32 / (1u32 << 24) as f32;
            let w = |a: usize, s: usize| if s == 1 { t[a][k] } else { 1.0 - t[a][k] };
            acc[k] += w(0, dx) * w(1, dy) * w(2, dz) * v;
        }
    }
    acc
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    use std::arch::x86_64::{
        __m128, __m128i, __m256i, _mm256_add_ps, _mm256_castps256_ps128, _mm256_cvtepi32_ps, _mm256_extractf128_ps, _mm256_mul_ps,
        _mm256_mullo_epi32, _mm256_set1_epi32, _mm256_set1_ps, _mm256_set_m128, _mm256_set_m128i, _mm256_setzero_ps, _mm256_srli_epi32,
        _mm256_xor_si256, _mm_add_epi32, _mm_add_ps, _mm_cvtps_epi32, _mm_floor_ps, _mm_loadu_ps, _mm_mul_ps, _mm_mullo_epi32,
        _mm_set1_epi32, _mm_set1_ps, _mm_storeu_ps, _mm_sub_ps, _mm_xor_si128,
    };

    /// [`super::hash`] on eight lanes.
    #[inline]
    #[target_feature(enable = "avx2")]
    unsafe fn hash(x: __m256i) -> __m256i {
        let x = _mm256_xor_si256(x, _mm256_srli_epi32::<16>(x));
        let x = _mm256_mullo_epi32(x, _mm256_set1_epi32(0x7feb_352d));
        let x = _mm256_xor_si256(x, _mm256_srli_epi32::<15>(x));
        let x = _mm256_mullo_epi32(x, _mm256_set1_epi32(0x846c_a68b_u32 as i32));
        _mm256_xor_si256(x, _mm256_srli_epi32::<16>(x))
    }

    /// [`super::value_noise4`], eight lattice corners per instruction.
    #[target_feature(enable = "avx2")]
    pub(super) unsafe fn value_noise4(p: [[f32; 4]; 3], seed: u32) -> [f32; 4] {
        let primes = [73_856_093, 19_349_663, 83_492_791];
        let one = _mm_set1_ps(1.0);
        let mut w: [[__m128; 2]; 3] = [[one; 2]; 3];
        let mut h: [[__m128i; 2]; 3] = [[_mm_set1_epi32(0); 2]; 3];
        for a in 0..3 {
            // SAFETY: `p[a]` is four f32s.
            let v = unsafe { _mm_loadu_ps(p[a].as_ptr()) };
            let f = _mm_floor_ps(v);
            let u = _mm_sub_ps(v, f);
            let t = _mm_mul_ps(_mm_mul_ps(u, u), _mm_sub_ps(_mm_set1_ps(3.0), _mm_add_ps(u, u)));
            w[a] = [_mm_sub_ps(one, t), t];
            let i = _mm_cvtps_epi32(f);
            let prime = _mm_set1_epi32(primes[a]);
            h[a] = [_mm_mullo_epi32(i, prime), _mm_mullo_epi32(_mm_add_epi32(i, _mm_set1_epi32(1)), prime)];
        }
        // Low half: the corners at x, high half: at x + 1.
        let hx = _mm256_set_m128i(h[0][1], h[0][0]);
        let wx = _mm256_set_m128(w[0][1], w[0][0]);
        let salt = _mm256_set1_epi32(seed.wrapping_mul(0x9e37_79b9) as i32);
        let unit = _mm256_set1_ps(1.0 / (1u32 << 24) as f32);
        let mut acc = _mm256_setzero_ps();
        for dy in 0..2 {
            for dz in 0..2 {
                let hyz = _mm_xor_si128(h[1][dy], h[2][dz]);
                let key = _mm256_xor_si256(_mm256_xor_si256(hx, _mm256_set_m128i(hyz, hyz)), salt);
                // SAFETY: this function only runs where the CPU has AVX2.
                let hashed = unsafe { hash(key) };
                let v = _mm256_mul_ps(_mm256_cvtepi32_ps(_mm256_srli_epi32::<8>(hashed)), unit);
                let wyz = _mm_mul_ps(w[1][dy], w[2][dz]);
                acc = _mm256_add_ps(acc, _mm256_mul_ps(v, _mm256_mul_ps(wx, _mm256_set_m128(wyz, wyz))));
            }
        }
        let sum = _mm_add_ps(_mm256_castps256_ps128(acc), _mm256_extractf128_ps::<1>(acc));
        let mut out = [0.0f32; 4];
        // SAFETY: `out` is four f32s.
        unsafe { _mm_storeu_ps(out.as_mut_ptr(), sum) };
        out
    }
}

fn face_dir(face: usize, u: f32, v: f32) -> V3 {
    // u, v in -1..1
    norm(match face {
        0 => [1.0, -v, -u],
        1 => [-1.0, -v, u],
        2 => [u, 1.0, v],
        3 => [u, -1.0, -v],
        4 => [u, -v, 1.0],
        _ => [-u, -v, -1.0],
    })
}

fn dir_face(d: V3) -> (usize, f32, f32) {
    let a = d.map(f32::abs);
    if a[0] >= a[1] && a[0] >= a[2] {
        if d[0] > 0.0 { (0, -d[2] / a[0], -d[1] / a[0]) } else { (1, d[2] / a[0], -d[1] / a[0]) }
    } else if a[1] >= a[2] {
        if d[1] > 0.0 { (2, d[0] / a[1], d[2] / a[1]) } else { (3, d[0] / a[1], -d[2] / a[1]) }
    } else if d[2] > 0.0 {
        (4, d[0] / a[2], -d[1] / a[2])
    } else {
        (5, -d[0] / a[2], -d[1] / a[2])
    }
}

/// A Radiance `.hdr` image, linear and unclipped.
fn read_hdr(path: &Path) -> Result<Image, String> {
    let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.into_rgb32f();
    let (w, h) = (img.width() as usize, img.height() as usize);
    Ok(Image { w, h, px: img.pixels().map(|p| p.0.map(|c| if c.is_finite() { c.max(0.0) } else { 0.0 })).collect() })
}

/// Metres: the ground's and the top of the air's distance from the Earth's centre.
const GROUND: f32 = 6_360_000.0;
const TOP: f32 = 6_420_000.0;
/// Per metre at sea level: scattering by air, by dust, and absorption by ozone.
const AIR: V3 = [5.802e-6, 13.558e-6, 33.1e-6];
const DUST: f32 = 4.0e-6;
const OZONE: V3 = [0.650e-6, 1.881e-6, 0.085e-6];

/// Air, dust and ozone at a height, each as a share of its densest.
fn air_at(height: f32) -> V3 {
    let h = height.max(0.0);
    [(-h / 8000.0).exp(), (-h / 1200.0).exp(), (1.0 - (h - 25_000.0).abs() / 15_000.0).max(0.0)]
}

/// Metres along `d` from `p` (heights from the Earth's centre) to the sphere of radius `r` around it.
fn to_shell(p: V3, d: V3, r: f32) -> Option<(f32, f32)> {
    // In f64: these are planet-sized numbers.
    let (p, d, r) = (p.map(f64::from), d.map(f64::from), f64::from(r));
    let b: f64 = (0..3).map(|k| p[k] * d[k]).sum();
    let c: f64 = (0..3).map(|k| p[k] * p[k]).sum::<f64>() - r * r;
    let q = b * b - c;
    (q >= 0.0).then(|| ((-b - q.sqrt()) as f32, (-b + q.sqrt()) as f32))
}

/// Light left after the way out of the atmosphere from `p` along `d`; none through the Earth.
fn sun_left(p: V3, d: V3, dust: f32) -> V3 {
    if to_shell(p, d, GROUND).is_some_and(|(a, _)| a > 0.0) {
        return [0.0; 3];
    }
    let far = to_shell(p, d, TOP).map_or(0.0, |s| s.1);
    const N: usize = 8;
    let mut sum = [0.0; 3];
    let mut from = 0.0;
    for i in 1..=N {
        // Short steps near the ground, where the air is.
        let to = far * (i as f32 / N as f32).powi(2);
        let at = add(p, scale(d, 0.5 * (from + to)));
        sum = add(sum, scale(air_at(crate::math::len(at) - GROUND), to - from));
        from = to;
    }
    left_after(sum, dust)
}

fn left_after(depth: V3, dust: f32) -> V3 {
    [0, 1, 2].map(|k| (-(AIR[k] * depth[0] + DUST * 1.11 * dust * depth[1] + OZONE[k] * depth[2])).exp())
}

/// Daylight's sun: the unit vector towards it, and its light on the ground.
pub(crate) fn daylight_sun(day: &Daylight) -> (V3, V3) {
    let (se, ce) = day.elevation.to_radians().sin_cos();
    let (sa, ca) = day.azimuth.to_radians().sin_cos();
    let to = [ce * ca, ce * sa, se];
    (to, scale(sun_left([0.0, 0.0, GROUND + 10.0], to, day.dust), day.strength))
}

/// A clear sky seen along `d`: sunlight scattered once by air and dust on the way to the
/// eye, over a ground lit by the sun and an average sky.
fn daylight(day: &Daylight, d: V3) -> V3 {
    let (sun, on_ground) = daylight_sun(day);
    // The horizon is a few texels soft, so it does not alias.
    let below = crate::math::smoothstep(0.004, -0.004, d[2]);
    let d = if d[2] < 0.0 { norm([d[0], d[1], 0.0]) } else { d };
    let eye = [0.0, 0.0, GROUND + 10.0];
    let far = to_shell(eye, d, TOP).map_or(0.0, |s| s.1);
    let mu = crate::math::dot(d, sun);
    let pi = std::f32::consts::PI;
    let by_air = 3.0 / (16.0 * pi) * (1.0 + mu * mu);
    // Cornette-Shanks, as dust throws light forwards.
    let g = 0.8f32;
    let by_dust = 3.0 / (8.0 * pi) * (1.0 - g * g) * (1.0 + mu * mu) / ((2.0 + g * g) * (1.0 + g * g - 2.0 * g * mu).powf(1.5));
    const N: usize = 16;
    let (mut col, mut depth, mut from) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
    for i in 1..=N {
        let to = far * (i as f32 / N as f32).powi(2);
        let at = add(eye, scale(d, 0.5 * (from + to)));
        let here = scale(air_at(crate::math::len(at) - GROUND), to - from);
        let left = left_after(add(depth, scale(here, 0.5)), day.dust);
        let lit = sun_left(at, sun, day.dust);
        for k in 0..3 {
            col[k] += left[k] * lit[k] * (AIR[k] * here[0] * by_air + DUST * day.dust * here[1] * by_dust);
        }
        depth = add(depth, here);
        from = to;
    }
    let col = scale(col, day.strength);
    if below <= 0.0 {
        return col;
    }
    // The sky's own light on the ground is about a tenth of a high sun's, and bluer.
    let sky = scale([0.6, 0.85, 1.3], 0.1 * day.strength * (sun[2] + 0.1).clamp(0.0, 1.0));
    let ground = crate::math::mul(day.ground, scale(add(scale(on_ground, sun[2].max(0.0)), sky), 1.0 / pi));
    crate::math::lerp(col, ground, below)
}

fn sample_equirect(img: &Image, d: V3) -> V3 {
    let u = 0.5 + d[1].atan2(d[0]) / std::f32::consts::TAU;
    let v = 0.5 - d[2].clamp(-1.0, 1.0).asin() / std::f32::consts::PI;
    let x = ((u * img.w as f32) as usize).min(img.w - 1);
    let y = ((v * img.h as f32) as usize).min(img.h - 1);
    img.px[y * img.w + x]
}

impl Sky {
    pub fn flat(color: V3) -> Sky {
        Sky { faces: vec![color], ambient: color, stars: Vec::new(), light: None }
    }

    /// The sky as it is on frame `f0`; keyed `color` and `ambient` are applied per frame by the renderer.
    pub fn build(world: &World, fallback: V3, root: &Path, f0: f32) -> Result<Sky, String> {
        let base = world.color.as_ref().map_or(fallback, |c| c.at(f0).map(srgb_to_linear));
        let hdr = world.image.as_ref().is_some_and(|p| p.to_ascii_lowercase().ends_with(".hdr"));
        let img = world.image.as_ref().map(|p| if hdr { read_hdr(&root.join(p)) } else { read_png(&root.join(p), false) }).transpose()?;
        let (sin, cos) = world.turn.to_radians().sin_cos();
        let turned = |d: V3| if world.turn == 0.0 { d } else { [d[0] * cos + d[1] * sin, d[1] * cos - d[0] * sin, d[2]] };
        let mut sky = if img.is_none() && world.nebula.is_empty() && world.daylight.is_none() {
            Sky::flat(scale(base, world.strength))
        } else {
            let mut faces = vec![[0.0; 3]; 6 * FACE * FACE];
            std::thread::scope(|s| {
                for (face, chunk) in faces.chunks_mut(FACE * FACE).enumerate() {
                    let img = img.as_ref();
                    s.spawn(move || {
                        for (i, px) in chunk.iter_mut().enumerate() {
                            let u = ((i % FACE) as f32 + 0.5) / FACE as f32 * 2.0 - 1.0;
                            let v = ((i / FACE) as f32 + 0.5) / FACE as f32 * 2.0 - 1.0;
                            let d = face_dir(face, u, v);
                            let mut c = match (img, &world.daylight) {
                                (Some(im), _) if hdr => {
                                    // Averaged over the texel, so a sun a few pixels wide keeps its light.
                                    const N: usize = 4;
                                    let step = |k: usize| ((k as f32 + 0.5) / N as f32 - 0.5) * 2.0 / FACE as f32;
                                    let sum = (0..N * N).fold([0.0; 3], |s, k| add(s, sample_equirect(im, turned(face_dir(face, u + step(k % N), v + step(k / N))))));
                                    scale(sum, 1.0 / (N * N) as f32)
                                }
                                (Some(im), _) => sample_equirect(im, turned(d)),
                                (None, Some(day)) => daylight(day, d),
                                (None, None) => base,
                            };
                            for n in &world.nebula {
                                let f = fbm(scale(add(d, [1.7, 3.1, 0.3]), n.scale), n.octaves, n.seed);
                                let t = ((f - n.ramp[0]) / (n.ramp[1] - n.ramp[0]).max(1e-4)).clamp(0.0, 1.0);
                                c = add(c, scale(n.color, t * t * (3.0 - 2.0 * t)));
                            }
                            *px = scale(c, world.strength);
                        }
                    });
                }
            });
            let mut mean = [0.0f64; 3];
            for c in &faces {
                for k in 0..3 {
                    mean[k] += c[k] as f64;
                }
            }
            let n = faces.len() as f64;
            Sky { faces, ambient: mean.map(|m| (m / n) as f32), stars: Vec::new(), light: None }
        };
        if world.sky_light > 0.0 {
            sky.light = Some(SkyLight::new(&sky));
        }
        if let Some(a) = &world.ambient {
            sky.ambient = a.at(f0);
        }
        if let Some(st) = &world.stars {
            sky.stars = (0..st.count as u32)
                .map(|i| {
                    let r = |k: u32| (hash(i.wrapping_mul(4).wrapping_add(k) ^ st.seed.wrapping_mul(0x51ed_270b)) >> 8) as f32
                        / (1u32 << 24) as f32;
                    let z = 2.0 * r(0) - 1.0;
                    let phi = std::f32::consts::TAU * r(1);
                    let s = (1.0 - z * z).max(0.0).sqrt();
                    // Most stars faint, a few bright.
                    let b = st.brightness * r(2).powf(6.0).max(0.02);
                    ([s * phi.cos(), s * phi.sin(), z], b)
                })
                .collect();
        }
        Ok(sky)
    }

    pub fn sample(&self, d: V3) -> V3 {
        if self.faces.len() == 1 {
            return self.faces[0];
        }
        let (f, u, v) = dir_face(d);
        let x = (((u + 1.0) * 0.5 * FACE as f32 - 0.5).max(0.0)).min(FACE as f32 - 1.001);
        let y = (((v + 1.0) * 0.5 * FACE as f32 - 0.5).max(0.0)).min(FACE as f32 - 1.001);
        let (x0, y0) = (x as usize, y as usize);
        let (tx, ty) = (x - x0 as f32, y - y0 as f32);
        let at = |xx: usize, yy: usize| self.faces[f * FACE * FACE + yy.min(FACE - 1) * FACE + xx.min(FACE - 1)];
        let a = crate::math::lerp(at(x0, y0), at(x0 + 1, y0), tx);
        let b = crate::math::lerp(at(x0, y0 + 1), at(x0 + 1, y0 + 1), tx);
        crate::math::lerp(a, b, ty)
    }
}

/// Cells along a cube face's side in [`Glow`].
const CELLS: usize = 128;

/// Picks directions by how bright the sky is there, for the photoreal style.
pub(crate) struct Glow {
    /// Per cell, the chance of picking it, and the running sum up to and including it.
    share: Vec<f32>,
    upto: Vec<f32>,
}

impl Glow {
    /// `None` for a sky of one colour, or a black one: there is nothing to aim at.
    pub fn new(sky: &Sky) -> Option<Glow> {
        if sky.faces.len() == 1 {
            return None;
        }
        const T: usize = FACE / CELLS;
        let mut share: Vec<f32> = (0..6 * CELLS * CELLS)
            .map(|i| {
                let (face, x, y) = (i / (CELLS * CELLS), i % CELLS, i / CELLS % CELLS);
                let sum: f32 = (0..T * T).map(|k| {
                    let c = sky.faces[face * FACE * FACE + (y * T + k / T) * FACE + x * T + k % T];
                    c[0] + c[1] + c[2]
                }).sum();
                let [u, v] = [x, y].map(|k| (k as f32 + 0.5) / CELLS as f32 * 2.0 - 1.0);
                sum / widen(u, v)
            })
            .collect();
        let total: f64 = share.iter().map(|&s| f64::from(s)).sum();
        if total <= 0.0 {
            return None;
        }
        // A little everywhere, as colours blend between texels across cells.
        let n = share.len() as f64;
        let mut sum = 0.0f64;
        let upto = share
            .iter_mut()
            .map(|s| {
                *s = (0.98 * f64::from(*s) / total + 0.02 / n) as f32;
                sum += f64::from(*s);
                sum as f32
            })
            .collect();
        Some(Glow { share, upto })
    }

    /// A direction for three random numbers, and its density per steradian.
    pub fn pick(&self, cell: f32, at: [f32; 2]) -> (V3, f32) {
        let i = self.upto.partition_point(|&s| s <= cell).min(self.share.len() - 1);
        let u = ((i % CELLS) as f32 + at[0]) / CELLS as f32 * 2.0 - 1.0;
        let v = ((i / CELLS % CELLS) as f32 + at[1]) / CELLS as f32 * 2.0 - 1.0;
        (face_dir(i / (CELLS * CELLS), u, v), self.per_steradian(i, u, v))
    }

    pub fn density(&self, d: V3) -> f32 {
        let (face, u, v) = dir_face(d);
        let cell = |a: f32| (((a + 1.0) * 0.5 * CELLS as f32) as usize).min(CELLS - 1);
        self.per_steradian((face * CELLS + cell(v)) * CELLS + cell(u), u, v)
    }

    fn per_steradian(&self, cell: usize, u: f32, v: f32) -> f32 {
        self.share[cell] * (CELLS * CELLS) as f32 * 0.25 * widen(u, v)
    }
}

/// Area on a cube face per steradian, at `u, v` in -1..1.
fn widen(u: f32, v: f32) -> f32 {
    (1.0 + u * u + v * v).powf(1.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(elevation: f32) -> Daylight {
        Daylight { elevation, azimuth: 0.0, strength: 5.0, dust: 1.0, ground: [0.2; 3], sun: true }
    }

    #[test]
    fn a_clear_day_is_blue_overhead_and_its_low_sun_is_red() {
        let zenith = daylight(&day(50.0), [0.0, 0.0, 1.0]);
        assert!(zenith[2] > 1.5 * zenith[0] && zenith[0] > 0.0, "{zenith:?}");
        let (high, low) = (daylight_sun(&day(60.0)).1, daylight_sun(&day(3.0)).1);
        assert!(high[2] / high[0] > 0.7 && low[2] / low[0] < 0.3, "{high:?} {low:?}");
        assert!(high.iter().all(|&c| c > 2.5 && c < 5.0));
        assert_eq!(daylight_sun(&day(-5.0)).1, [0.0; 3]);
    }

    #[test]
    fn aiming_at_the_sky_measures_the_light_in_it() {
        let world: World = serde_json::from_str(r#"{"daylight": {"elevation": 30, "sun": false}}"#).expect("world");
        let sky = Sky::build(&world, [0.0; 3], Path::new(""), 1.0).expect("sky");
        let glow = Glow::new(&sky).expect("not flat");
        // The sky's light by aimed directions, against an even grid over the sphere.
        let (mut aimed, mut even, n) = (0.0f64, 0.0f64, 200usize);
        for i in 0..n * n {
            let [a, b] = [i % n, i / n].map(|k| (k as f32 + 0.5) / n as f32);
            let (d, per) = glow.pick(a, [b, (b * 97.0).fract()]);
            assert!((glow.density(d) / per - 1.0).abs() < 0.02, "{d:?}");
            aimed += f64::from(sky.sample(d)[1] / per);
            let (z, phi) = (2.0 * a - 1.0, std::f32::consts::TAU * b);
            let s = (1.0 - z * z).sqrt();
            even += f64::from(sky.sample([s * phi.cos(), s * phi.sin(), z])[1]) * 4.0 * std::f64::consts::PI;
        }
        assert!((aimed / even - 1.0).abs() < 0.02, "{aimed} {even}");
        assert!(Glow::new(&Sky::flat([1.0; 3])).is_none());
    }

    #[test]
    fn stepped_noise_matches_one_point_at_a_time() {
        for i in 0..400 {
            let p = [0.37, 1.91, -2.77].map(|k| k * i as f32 * 0.31 - 20.0);
            let (d, oct) = (0.01 + 0.004 * i as f32, 1 + i % 6);
            let got = fbm_steps(p, d, oct, 9);
            let plain = [p, add(p, [d, 0.0, 0.0]), add(p, [0.0, d, 0.0]), add(p, [0.0, 0.0, d])].map(|q| fbm(q, oct, 9));
            for (a, b) in got.iter().zip(plain) {
                assert!((a - b).abs() < 2e-3, "{a} and {b} at {p:?} step {d}, {oct} octaves");
            }
        }
    }
}
