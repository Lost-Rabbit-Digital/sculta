//! PBR image textures: decoded once into mip chains and sampled with the
//! triangles' UVs (`unwrap()` / glTF `TEXCOORD_0`).

use crate::math::V3;
use crate::sky::{read_png, Image};
use std::path::Path;

/// One texture as a box-filtered mip chain of linear RGB.
pub struct Mipped {
    levels: Vec<Image>,
}

impl std::fmt::Debug for Mipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Mipped({}px)", self.width())
    }
}

impl Mipped {
    pub fn new(img: Image) -> Mipped {
        let mut levels = vec![img];
        while let Some(prev) = levels.last() {
            if prev.w <= 1 && prev.h <= 1 {
                break;
            }
            let (w, h) = ((prev.w / 2).max(1), (prev.h / 2).max(1));
            let mut px = Vec::with_capacity(w * h);
            for y in 0..h {
                for x in 0..w {
                    let mut acc = [0.0; 3];
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (2 * x + dx).min(prev.w - 1);
                        let sy = (2 * y + dy).min(prev.h - 1);
                        let c = prev.px[sy * prev.w + sx];
                        for k in 0..3 {
                            acc[k] += 0.25 * c[k];
                        }
                    }
                    px.push(acc);
                }
            }
            levels.push(Image { w, h, px });
        }
        Mipped { levels }
    }

    pub fn width(&self) -> usize {
        self.levels[0].w
    }

    fn bilinear(img: &Image, u: f32, v: f32) -> V3 {
        // Repeat wrap; V up in Sculta UVs, rows top-down in the image.
        let x = (u - u.floor()) * img.w as f32 - 0.5;
        let y = ((1.0 - v) - (1.0 - v).floor()) * img.h as f32 - 0.5;
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let wrap = |i: f32, n: usize| (i as isize).rem_euclid(n as isize) as usize;
        let (x0, y0) = (wrap(x.floor(), img.w), wrap(y.floor(), img.h));
        let (x1, y1) = ((x0 + 1) % img.w, (y0 + 1) % img.h);
        let at = |xx: usize, yy: usize| img.px[yy * img.w + xx];
        let a = crate::math::lerp(at(x0, y0), at(x1, y0), fx);
        let b = crate::math::lerp(at(x0, y1), at(x1, y1), fx);
        crate::math::lerp(a, b, fy)
    }

    /// The one full-resolution texel under `uv`, unblended.
    pub fn nearest(&self, uv: [f32; 2]) -> V3 {
        let img = &self.levels[0];
        img.px[texel(uv, img.w, img.h)]
    }

    /// Sample at `lod` (0 = full resolution), blending the two nearest levels.
    pub fn sample(&self, uv: [f32; 2], lod: f32) -> V3 {
        let max = (self.levels.len() - 1) as f32;
        let lod = lod.clamp(0.0, max);
        let l0 = lod.floor() as usize;
        let c0 = Self::bilinear(&self.levels[l0], uv[0], uv[1]);
        let t = lod - l0 as f32;
        if t < 0.05 || l0 + 1 >= self.levels.len() {
            return c0;
        }
        crate::math::lerp(c0, Self::bilinear(&self.levels[l0 + 1], uv[0], uv[1]), t)
    }
}

/// Index of the texel of a `w` x `h` image that `uv` falls in, wrapped as in [`Mipped::sample`].
fn texel(uv: [f32; 2], w: usize, h: usize) -> usize {
    let at = |t: f32, n: usize| (((t - t.floor()) * n as f32) as usize).min(n - 1);
    at(1.0 - uv[1], h) * w + at(uv[0], w)
}

/// Channels of a [`Packed`] texel, in order.
const CH: usize = 10;

/// Every map of a material in one mip chain, 16 bits a channel, so one look-up
/// reads one run of memory instead of five: base colour (3), roughness,
/// metallic, ambient occlusion, normal (3). Linear values in 0..1.
pub struct Packed {
    levels: Vec<(usize, usize, Vec<[u16; CH]>)>,
}

/// A sampled [`Packed`] texel; maps the material lacks read as `None`.
pub struct Sample {
    pub base: Option<V3>,
    pub roughness: Option<f32>,
    pub metallic: Option<f32>,
    pub ao: Option<f32>,
    pub normal: Option<V3>,
}

impl Packed {
    /// Pack `maps` if every map present has the base colour's size.
    fn new(maps: &PbrMaps) -> Option<Packed> {
        let base = maps.base.as_ref()?;
        let all = [&maps.roughness, &maps.metallic, &maps.ao, &maps.normal];
        let same = |m: &Mipped| m.levels.len() == base.levels.len() && m.levels[0].w == base.levels[0].w && m.levels[0].h == base.levels[0].h;
        if !all.iter().all(|m| m.as_ref().is_none_or(same)) {
            return None;
        }
        let q = |v: f32| (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
        let levels = base
            .levels
            .iter()
            .enumerate()
            .map(|(l, img)| {
                let at = |m: &Option<Mipped>, i: usize| m.as_ref().map_or([0.0; 3], |m| m.levels[l].px[i]);
                let px = (0..img.px.len())
                    .map(|i| {
                        let (b, n) = (img.px[i], at(&maps.normal, i));
                        [q(b[0]), q(b[1]), q(b[2]), q(at(&maps.roughness, i)[0]), q(at(&maps.metallic, i)[0]), q(at(&maps.ao, i)[0]), q(n[0]), q(n[1]), q(n[2]), 0]
                    })
                    .collect();
                (img.w, img.h, px)
            })
            .collect();
        Some(Packed { levels })
    }

    fn bilinear(&self, l: usize, u: f32, v: f32, out: &mut [f32; CH], weight: f32) {
        let (w, h, px) = (&self.levels[l].0, &self.levels[l].1, &self.levels[l].2);
        let x = (u - u.floor()) * *w as f32 - 0.5;
        let y = ((1.0 - v) - (1.0 - v).floor()) * *h as f32 - 0.5;
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let wrap = |i: f32, n: usize| (i as isize).rem_euclid(n as isize) as usize;
        let (x0, y0) = (wrap(x.floor(), *w), wrap(y.floor(), *h));
        let (x1, y1) = ((x0 + 1) % w, (y0 + 1) % h);
        let k = weight / 65535.0;
        for (i, wt) in [(y0 * w + x0, (1.0 - fx) * (1.0 - fy)), (y0 * w + x1, fx * (1.0 - fy)), (y1 * w + x0, (1.0 - fx) * fy), (y1 * w + x1, fx * fy)] {
            let t = &px[i];
            for c in 0..CH {
                out[c] += t[c] as f32 * wt * k;
            }
        }
    }

    /// As [`Mipped::sample`], for all the maps at once.
    pub fn sample(&self, maps: &PbrMaps, uv: [f32; 2], lod: f32) -> Sample {
        let max = (self.levels.len() - 1) as f32;
        let lod = lod.clamp(0.0, max);
        let l0 = lod.floor() as usize;
        let t = lod - l0 as f32;
        let mut c = [0.0; CH];
        if t < 0.05 || l0 + 1 >= self.levels.len() {
            self.bilinear(l0, uv[0], uv[1], &mut c, 1.0);
        } else {
            self.bilinear(l0, uv[0], uv[1], &mut c, 1.0 - t);
            self.bilinear(l0 + 1, uv[0], uv[1], &mut c, t);
        }
        Self::unpack(maps, &c)
    }

    /// As [`Mipped::nearest`], for all the maps at once.
    fn nearest(&self, maps: &PbrMaps, uv: [f32; 2]) -> Sample {
        let (w, h, px) = &self.levels[0];
        Self::unpack(maps, &px[texel(uv, *w, *h)].map(|v| v as f32 / 65535.0))
    }

    fn unpack(maps: &PbrMaps, c: &[f32; CH]) -> Sample {
        Sample {
            base: Some([c[0], c[1], c[2]]),
            roughness: maps.roughness.as_ref().map(|_| c[3]),
            metallic: maps.metallic.as_ref().map(|_| c[4]),
            ao: maps.ao.as_ref().map(|_| c[5]),
            normal: maps.normal.as_ref().map(|_| [c[6], c[7], c[8]]),
        }
    }
}

/// The maps of one material; any may be missing.
#[derive(Default)]
pub struct PbrMaps {
    pub base: Option<Mipped>,
    pub roughness: Option<Mipped>,
    pub metallic: Option<Mipped>,
    /// Tangent-space normal map (OpenGL convention, +Y up).
    pub normal: Option<Mipped>,
    pub ao: Option<Mipped>,
    /// How high the surface stands, from 0 to 1.
    pub height: Option<Mipped>,
    /// Light given off.
    pub glow: Option<Mipped>,
    /// Base colour alpha, kept only for `MASK` and `BLEND` materials; `base` is
    /// then premultiplied by it.
    pub alpha: Option<Mipped>,
    /// An embedded image's file, to decode again should a material use its alpha.
    pub(crate) source: Option<std::sync::Arc<[u8]>>,
    /// All of the above in one chain, when their sizes match.
    pub packed: Option<Packed>,
    /// The image files' contents, hashed.
    pub hash: u64,
    /// The base colour map is multiplied by the material's colour (glTF's rule for
    /// embedded images); maps from a `textures` folder replace it.
    pub tinted: bool,
}

/// The images of a [`crate::shot::Tile`].
pub(crate) struct TileSet {
    pub maps: std::sync::Arc<PbrMaps>,
    /// Metres they cover, where the shot does not say.
    pub meters: f32,
    /// Whether the tile's colour is already in them.
    pub colored: bool,
}

impl PbrMaps {
    /// Read `<dir>/<pattern>` with `{mat}` and `{channel}` substituted, for the
    /// channels `baseColor`, `roughness`, `metallic`, `normal` and `ambientOcclusion`.
    pub fn load(dir: &Path, pattern: &str, mat: &str, with_ao: bool, keep_alpha: bool) -> Result<Option<PbrMaps>, String> {
        let path = |ch: &str| dir.join(pattern.replace("{mat}", mat).replace("{channel}", ch));
        let read = |ch: &str, linear: bool| -> Result<Option<Mipped>, String> {
            let p = path(ch);
            if !p.exists() {
                return Ok(None);
            }
            Ok(Some(Mipped::new(read_png(&p, linear)?)))
        };
        let p = path("baseColor");
        let cut = if keep_alpha && p.exists() {
            let bytes = std::fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
            crate::sky::decode_cutout(&bytes, false).map_err(|e| format!("{}: {e}", p.display()))?
        } else {
            None
        };
        let (base, alpha) = match cut {
            Some((colour, alpha)) => (Some(Mipped::new(colour)), Some(Mipped::new(alpha))),
            None => (read("baseColor", false)?, None),
        };
        if base.is_none() {
            return Ok(None);
        }
        let mut maps = PbrMaps {
            base,
            alpha,
            source: None,
            roughness: read("roughness", true)?,
            metallic: read("metallic", true)?,
            normal: read("normal", true)?,
            ao: if with_ao { read("ambientOcclusion", true)? } else { None },
            height: None,
            glow: None,
            packed: None,
            hash: 0,
            tinted: false,
        };
        let mut h = crate::keys::Fnv::default();
        for ch in ["baseColor", "roughness", "metallic", "normal", "ambientOcclusion"] {
            h.u64(crate::keys::file_hash(&path(ch)));
        }
        maps.hash = h.finish();
        maps.pack();
        Ok(Some(maps))
    }

    /// A base colour map from a glTF's embedded image (sRGB PNG or JPEG bytes).
    pub fn embedded(bytes: &[u8]) -> Result<PbrMaps, String> {
        let mut maps = PbrMaps { base: Some(Mipped::new(crate::sky::decode_image(bytes, false)?)), tinted: true, ..Default::default() };
        let mut h = crate::keys::Fnv::default();
        h.bytes(bytes);
        maps.hash = h.finish();
        maps.packed = Packed::new(&maps);
        Ok(maps)
    }

    /// Maps read from single files, and the base colour's alpha if it is to be `cut` out.
    pub(crate) fn files(base: &Path, normal: Option<&Path>, ao: Option<&Path>, cut: bool) -> Result<PbrMaps, String> {
        let mut h = crate::keys::Fnv::default();
        let mut read = |p: &Path| {
            let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
            h.bytes(&bytes);
            Ok::<_, String>(bytes)
        };
        let named = |p: &Path, e: String| format!("{}: {e}", p.display());
        let bytes = read(base)?;
        let cut = if cut { crate::sky::decode_cutout(&bytes, false).map_err(|e| named(base, e))? } else { None };
        let (colour, alpha) = match cut {
            Some((colour, alpha)) => (colour, Some(Mipped::new(alpha))),
            None => (crate::sky::decode_image(&bytes, false).map_err(|e| named(base, e))?, None),
        };
        let mut plain = |p: Option<&Path>| {
            p.map(|p| crate::sky::decode_image(&read(p)?, true).map(Mipped::new).map_err(|e| named(p, e))).transpose()
        };
        let (normal, ao) = (plain(normal)?, plain(ao)?);
        let mut maps = PbrMaps { base: Some(Mipped::new(colour)), alpha, normal, ao, tinted: true, hash: h.finish(), ..Default::default() };
        maps.pack();
        Ok(maps)
    }

    /// A glTF's normal image with its scale, and its metallic-roughness image (roughness in
    /// green, metalness in blue) with the factors for the two.
    pub(crate) fn relief(normal: Option<(&[u8], f32)>, mr: Option<(&[u8], f32, f32)>) -> Result<PbrMaps, String> {
        let mut maps = PbrMaps::default();
        let mut h = crate::keys::Fnv::default();
        if let Some((bytes, scale)) = normal {
            let mut img = crate::sky::decode_image(bytes, true)?;
            for c in &mut img.px {
                (c[0], c[1]) = (0.5 + scale * (c[0] - 0.5), 0.5 + scale * (c[1] - 0.5));
            }
            maps.normal = Some(Mipped::new(img));
            h.bytes(bytes).floats(&[scale]);
        }
        if let Some((bytes, rough, metal)) = mr {
            let img = crate::sky::decode_image(bytes, true)?;
            let one = |k: usize, factor: f32| Mipped::new(Image { w: img.w, h: img.h, px: img.px.iter().map(|c| [c[k] * factor; 3]).collect() });
            (maps.roughness, maps.metallic) = (Some(one(1, rough)), Some(one(2, metal)));
            h.bytes(bytes).floats(&[rough, metal]);
        }
        maps.hash = h.finish();
        Ok(maps)
    }

    /// The images in a folder downloaded from ambientCG or Poly Haven, told apart by name.
    pub fn folder(dir: &Path) -> Result<PbrMaps, String> {
        let fail = |e: String| format!("{}: {e}", dir.display());
        let mut files: Vec<_> = std::fs::read_dir(dir).map_err(|e| fail(e.to_string()))?.flatten().map(|f| f.path()).collect();
        files.sort();
        let mut h = crate::keys::Fnv::default();
        let mut read = |marks: &[&str], linear: bool| -> Result<Option<Mipped>, String> {
            let named = |p: &&std::path::PathBuf| {
                let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                [".png", ".jpg", ".jpeg"].iter().any(|e| name.ends_with(e)) && marks.iter().any(|m| name.contains(m))
            };
            let Some(path) = files.iter().find(named) else { return Ok(None) };
            let bytes = std::fs::read(path).map_err(|e| fail(e.to_string()))?;
            h.bytes(&bytes);
            Ok(Some(Mipped::new(crate::sky::decode_image(&bytes, linear).map_err(fail)?)))
        };
        let mut maps = PbrMaps {
            base: read(&["_color.", "_diff_", "_diffuse", "_albedo", "_basecolor"], false)?,
            roughness: read(&["_rough"], true)?,
            metallic: read(&["_metal"], true)?,
            normal: read(&["_normalgl", "_nor_gl"], true)?,
            ao: read(&["_ambientocclusion", "_ao_", "_ao."], true)?,
            glow: read(&["_emission", "_emissive", "_emit"], false)?,
            height: read(&["_displacement", "_disp_"], true)?,
            ..Default::default()
        };
        if maps.base.is_none() && maps.roughness.is_none() && maps.normal.is_none() {
            return Err(fail("no images named like `*_Color.jpg`, `*_Roughness.jpg` or `*_NormalGL.jpg`".into()));
        }
        maps.hash = h.finish();
        maps.pack();
        Ok(maps)
    }

    /// The images `t` names, relative to `root`.
    pub(crate) fn tile(t: &crate::shot::Tile, root: &Path) -> Result<TileSet, String> {
        let path = root.join(&t.from);
        let name = t.from.to_string_lossy();
        // A folder that has the name of a built-in surface still goes first.
        if path.is_dir() || !(path.is_file() || sculta_core::map_files::is_recipe(&name)) {
            return Ok(TileSet { maps: PbrMaps::folder(&path)?.into(), meters: 1.0, colored: false });
        }
        let source = if path.is_file() { path.to_string_lossy() } else { name };
        let what = sculta_core::map_files::TextureUse { source: &source, tile: None, size: t.texture_size, seed: t.seed, color: t.color, retro: false };
        let mut made = sculta_core::Material::default();
        let said = sculta_core::Scene::new().texture_material(&mut made, &what)?;
        let mut h = crate::keys::Fnv::default();
        let mut read = |t: &Option<sculta_core::mesh::Texture>, linear: bool| {
            t.as_ref().map(|t| {
                h.bytes(&t.data);
                crate::sky::decode_image(&t.data, linear).map_err(|e| format!("texture '{source}': {e}"))
            }).transpose()
        };
        let (base, normal, orm) = (read(&made.base_color_tex, false)?, read(&made.normal_tex, true)?, read(&made.metallic_roughness_tex, true)?);
        let one = |k: usize| orm.as_ref().map(|i| Mipped::new(Image { w: i.w, h: i.h, px: i.px.iter().map(|c| [c[k]; 3]).collect() }));
        let (ao, roughness, metallic) = (one(0), one(1), one(2));
        let mut maps = PbrMaps { base: base.map(Mipped::new), normal: normal.map(Mipped::new), ao, roughness, metallic, ..Default::default() };
        maps.hash = h.finish();
        maps.pack();
        Ok(TileSet { maps: maps.into(), meters: made.tile.map_or(1.0, |t| t[0] as f32), colored: said.colored })
    }

    /// Put all maps in one chain where their sizes allow, keeping only the sizes of each.
    fn pack(&mut self) {
        self.packed = Packed::new(self);
        if self.packed.is_some() {
            for m in [&mut self.base, &mut self.roughness, &mut self.metallic, &mut self.normal, &mut self.ao].into_iter().flatten() {
                for l in &mut m.levels {
                    l.px = Vec::new();
                }
            }
        }
    }

    /// This embedded map again with its alpha, or `None` if it has none to keep.
    pub(crate) fn cut_out(&self) -> Result<Option<PbrMaps>, String> {
        let Some(bytes) = &self.source else { return Ok(None) };
        let Some((colour, alpha)) = crate::sky::decode_cutout(bytes, false)? else { return Ok(None) };
        let mut maps = PbrMaps { base: Some(Mipped::new(colour)), alpha: Some(Mipped::new(alpha)), hash: self.hash, tinted: true, ..Default::default() };
        maps.packed = Packed::new(&maps);
        Ok(Some(maps))
    }

    /// Every map at `uv` and mip level `lod`.
    pub fn sample(&self, uv: [f32; 2], lod: f32) -> Sample {
        if let Some(p) = &self.packed {
            return p.sample(self, uv, lod);
        }
        self.each(|m| m.sample(uv, lod))
    }

    /// Every map's full-resolution texel under `uv`, unblended.
    pub fn nearest(&self, uv: [f32; 2]) -> Sample {
        match &self.packed {
            Some(p) => p.nearest(self, uv),
            None => self.each(|m| m.nearest(uv)),
        }
    }

    fn each(&self, read: impl Fn(&Mipped) -> V3) -> Sample {
        let one = |m: &Option<Mipped>| m.as_ref().map(&read);
        Sample {
            base: one(&self.base),
            roughness: one(&self.roughness).map(|c| c[0]),
            metallic: one(&self.metallic).map(|c| c[0]),
            ao: one(&self.ao).map(|c| c[0]),
            normal: one(&self.normal),
        }
    }

    pub fn width(&self) -> usize {
        [&self.base, &self.normal, &self.roughness].into_iter().flatten().next().map_or(1, Mipped::width)
    }
}

impl std::fmt::Debug for PbrMaps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PbrMaps({}px)", self.width())
    }
}
