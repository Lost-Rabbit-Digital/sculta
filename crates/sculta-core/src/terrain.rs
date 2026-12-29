//! Height field ground (#115): a triangulated grid with an optional closed skirt, shaping ops that
//! move the ground vertices along Z, a height query and height/slope vertex colours.
//!
//! The ground faces carry the tags `ground` and `top`. Every op here reads those tags, so it keeps
//! working after a move or a turn about Z. Heights are measured along Z.

use crate::deform::fbm3;
use crate::math::Vec3;
use crate::mesh::{PolyMesh, Tag};
use smallvec::smallvec;

/// Largest number of grid cells a terrain may have (two triangles each).
pub const MAX_TERRAIN_CELLS: usize = 250_000;
/// Largest height map file, side and pixel count. The pixel limit is a 4097 x 4097 map.
pub const MAX_HEIGHTMAP_BYTES: usize = 64 << 20;
#[cfg(feature = "textures")]
const MAX_HEIGHTMAP_SIDE: u32 = 8192;
#[cfg(feature = "textures")]
const MAX_HEIGHTMAP_PIXELS: u64 = 4097 * 4097;

/// An image or a survey read as heights. The top row is the +Y edge of the terrain.
pub struct HeightMap {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// Rows from the top, 0 at the lowest height there can be.
    pub(crate) values: Vec<f32>,
    /// The highest there can be: white in an image.
    pub(crate) top: f32,
    /// What a survey says about itself; an image has none.
    pub survey: Option<Survey>,
}

/// The real size of a survey grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Survey {
    /// Metres from the first point to the last along X and Y, if the file says.
    pub size: Option<(f64, f64)>,
    /// Lowest and highest point, in metres.
    pub heights: (f64, f64),
    /// Points without a height, filled in from those around them.
    pub filled: usize,
}

impl HeightMap {
    /// Read a height map or a survey: a PNG or JPEG, a GeoTIFF, or lines of `x y z`.
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        if crate::survey::is_tiff(bytes) {
            return crate::survey::read_tiff(bytes);
        }
        match std::str::from_utf8(bytes) {
            Ok(text) if !text.trim().is_empty() => crate::survey::read_xyz(text),
            _ => Self::decode(bytes),
        }
    }

    /// Points along X and Y.
    pub fn points(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Read a PNG (8 or 16 bit) or JPEG. Colour images are reduced to luminance, alpha is ignored
    /// and pixel values are used as stored, without gamma conversion.
    #[cfg(feature = "textures")]
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        use image::{ImageFormat, ImageReader};
        let open = || {
            let reader = ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .map_err(|e| e.to_string())?;
            match reader.format() {
                Some(ImageFormat::Png | ImageFormat::Jpeg) => Ok(reader),
                _ => Err("not a PNG or JPEG image".to_string()),
            }
        };
        let (w, h) = open()?.into_dimensions().map_err(|e| e.to_string())?;
        if w.max(h) > MAX_HEIGHTMAP_SIDE || u64::from(w) * u64::from(h) > MAX_HEIGHTMAP_PIXELS {
            return Err(format!(
                "image is {w} x {h}; the limit is {MAX_HEIGHTMAP_SIDE} per side and {MAX_HEIGHTMAP_PIXELS} pixels"
            ));
        }
        let image = open()?.decode().map_err(|e| e.to_string())?.into_luma16();
        Ok(Self { width: w as usize, height: h as usize, values: image.into_raw().into_iter().map(f32::from).collect(), top: f32::from(u16::MAX), survey: None })
    }

    #[cfg(not(feature = "textures"))]
    pub fn decode(_bytes: &[u8]) -> Result<Self, String> {
        Err("this build of Sculta cannot read images; use the native `sculta` CLI".into())
    }

    /// Value 0..1 at `u` (left to right) and `v` (top to bottom), both 0..1: a Catmull-Rom spline
    /// through the pixels, continued in a straight line past the border pixels.
    fn sample(&self, u: f64, v: f64) -> f64 {
        let cubic = |p: [f64; 4], t: f64| {
            p[1] + 0.5 * t * (p[2] - p[0]
                + t * (2.0 * p[0] - 5.0 * p[1] + 4.0 * p[2] - p[3]
                    + t * (3.0 * (p[1] - p[2]) + p[3] - p[0])))
        };
        // The four values around position `s` of a row of `n`, read through `get`.
        let around = |s: f64, n: usize, get: &dyn Fn(usize) -> f64| {
            let i = (s.floor() as usize).min(n.saturating_sub(2));
            let (a, b) = (get(i), get((i + 1).min(n - 1)));
            let before = if i > 0 { get(i - 1) } else { 2.0 * a - b };
            let after = if i + 2 < n { get(i + 2) } else { 2.0 * b - a };
            cubic([before, a, b, after], s - i as f64)
        };
        let x = u.clamp(0.0, 1.0) * (self.width - 1) as f64;
        let y = v.clamp(0.0, 1.0) * (self.height - 1) as f64;
        let row = |j: usize| around(x, self.width, &|i| f64::from(self.values[j * self.width + i]));
        (around(y, self.height, &row) / f64::from(self.top)).clamp(0.0, 1.0)
    }
}

pub struct TerrainSpec {
    /// Extent along X and Y in model units, centred on the origin.
    pub size: (f64, f64),
    /// Grid cells along X and Y.
    pub cells: (usize, usize),
    /// Noise layers as (frequency in cycles per model unit, height). Each layer adds -height..height.
    pub noise: Vec<(f64, f64)>,
    /// Fold each layer into sharp crests, for mountains and dunes.
    pub ridged: bool,
    pub seed: u32,
    /// Depth of the flat base below the lowest ground point; 0 leaves an open sheet.
    pub skirt: f64,
    /// Metres per model unit, so that UVs are in metres.
    pub uv_scale: f64,
    /// A height map stretched over `size`, with the heights of black and white. Noise adds to it.
    pub heightmap: Option<(HeightMap, (f64, f64))>,
    /// Cells widen with distance from this (x, y) point.
    pub anchor: Option<Anchor>,
}

/// A point near which the grid is finest, such as the spot under a camera.
pub struct Anchor {
    pub at: (f64, f64),
    /// Distance from `at` at which a cell is twice as wide as it is there.
    pub reach: f64,
}

/// Grid lines from `-len / 2` to `len / 2`: `n` cells whose width grows as `reach + |x - at|`.
fn graded_lines(len: f64, n: usize, at: f64, reach: f64) -> Result<Vec<f64>, String> {
    let warp = |x: f64| ((x - at).abs() / reach).ln_1p().copysign(x - at);
    let (from, to) = (warp(-0.5 * len), warp(0.5 * len));
    let mut lines: Vec<f64> = (0..=n)
        .map(|i| {
            let s = from + (to - from) * (i as f64 / n as f64);
            at + (reach * s.abs().exp_m1()).copysign(s)
        })
        .collect();
    lines[0] = -0.5 * len;
    lines[n] = 0.5 * len;
    if !lines.windows(2).all(|p| p[1] - p[0] > 1e-7 * len) {
        return Err("terrain: cells collapse; use a larger reach or an anchor nearer the terrain".into());
    }
    Ok(lines)
}

fn noise_height(spec: &TerrainSpec, x: f64, y: f64) -> f64 {
    let mut h = 0.0;
    for (k, &(freq, height)) in spec.noise.iter().enumerate() {
        let seed = spec.seed.wrapping_add((k as u32).wrapping_mul(104_729));
        let n = fbm3(Vec3::new(x * freq, y * freq, 0.0), 1, seed);
        let n = if spec.ridged {
            let crest = 1.0 - n.abs();
            2.0 * crest * crest - 1.0
        } else {
            n
        };
        h += height * n;
    }
    h
}

/// Build the ground grid: `cells.0 * cells.1 * 2` triangles facing up, plus walls and a base when
/// `skirt > 0`, which makes the mesh a closed solid.
pub fn make_terrain(spec: &TerrainSpec, op_id: u32) -> Result<PolyMesh, String> {
    let (w, d) = spec.size;
    let (nx, ny) = spec.cells;
    if !(w.is_finite() && d.is_finite() && w > 1e-6 && d > 1e-6) {
        return Err(format!("terrain: size must be finite and > 0 (got {w} x {d})"));
    }
    if nx == 0 || ny == 0 || nx.saturating_mul(ny) > MAX_TERRAIN_CELLS {
        return Err(format!(
            "terrain: cells must be at least 1 x 1 and at most {MAX_TERRAIN_CELLS} in total (got {nx} x {ny})"
        ));
    }
    if spec.noise.iter().any(|&(f, h)| !f.is_finite() || !h.is_finite()) {
        return Err("terrain: noise layers must be finite (frequency, height) pairs".into());
    }
    if !(spec.skirt.is_finite() && spec.skirt >= 0.0) {
        return Err(format!("terrain: skirt must be >= 0 (got {})", spec.skirt));
    }

    if spec.heightmap.as_ref().is_some_and(|(_, (a, b))| !(a.is_finite() && b.is_finite())) {
        return Err("terrain: heights must be a finite (black, white) pair".into());
    }
    let (xs, ys) = match &spec.anchor {
        Some(Anchor { at, reach }) => {
            if !(at.0.is_finite() && at.1.is_finite() && reach.is_finite() && *reach > 0.0) {
                return Err("terrain: anchor must be a finite (x, y) point and reach > 0".into());
            }
            (graded_lines(w, nx, at.0, *reach)?, graded_lines(d, ny, at.1, *reach)?)
        }
        None => (
            (0..=nx).map(|i| w * (i as f64 / nx as f64 - 0.5)).collect(),
            (0..=ny).map(|j| d * (j as f64 / ny as f64 - 0.5)).collect::<Vec<f64>>(),
        ),
    };

    let uv = spec.uv_scale;
    let mut m = PolyMesh::new();
    let mut low = f64::INFINITY;
    for &y in &ys {
        for &x in &xs {
            let mut z = noise_height(spec, x, y);
            if let Some((map, (black, white))) = &spec.heightmap {
                z += black + (white - black) * map.sample(x / w + 0.5, 0.5 - y / d);
            }
            if !z.is_finite() {
                return Err("terrain: noise produced a non-finite height".into());
            }
            low = low.min(z);
            m.add_vert(Vec3::new(x, y, z));
        }
    }
    let at = |i: usize, j: usize| j * (nx + 1) + i;
    for j in 0..ny {
        for i in 0..nx {
            let (a, b, c, e) = (at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1));
            for tri in [[a, b, c], [a, c, e]] {
                let uvs: Vec<[f32; 2]> = tri
                    .iter()
                    .map(|&v| {
                        let p = m.verts[v];
                        [((p.x + 0.5 * w) * uv) as f32, ((p.y + 0.5 * d) * uv) as f32]
                    })
                    .collect();
                let f = m.add_face(smallvec![tri[0], tri[1], tri[2]], op_id, Some("ground"));
                m.faces[f].add_tag("top");
                if spec.anchor.is_some() {
                    m.faces[f].add_tag("graded");
                }
                m.faces[f].uvs = uvs;
            }
        }
    }
    if spec.skirt <= 0.0 {
        return Ok(m);
    }

    // Perimeter, counter-clockwise seen from above, with the side each edge belongs to.
    let mut rim: Vec<(usize, &str)> = Vec::with_capacity(2 * (nx + ny));
    rim.extend((0..nx).map(|i| (at(i, 0), "front")));
    rim.extend((0..ny).map(|j| (at(nx, j), "right")));
    rim.extend((0..nx).map(|i| (at(nx - i, ny), "back")));
    rim.extend((0..ny).map(|j| (at(0, ny - j), "left")));

    let base = low - spec.skirt;
    let foot: Vec<usize> = rim
        .iter()
        .map(|&(v, _)| {
            let p = m.verts[v];
            m.add_vert(Vec3::new(p.x, p.y, base))
        })
        .collect();
    let centre = m.add_vert(Vec3::new(0.0, 0.0, base));
    let mut run = 0.0;
    for k in 0..rim.len() {
        let next = (k + 1) % rim.len();
        let (a, side) = rim[k];
        let b = rim[next].0;
        let (pa, pb) = (m.verts[a], m.verts[b]);
        let end = run + (pb.x - pa.x).hypot(pb.y - pa.y);
        let f = m.add_face(smallvec![a, foot[k], foot[next], b], op_id, Some("sides"));
        m.faces[f].add_tag(side);
        m.faces[f].uvs = vec![
            [(run * uv) as f32, ((pa.z - base) * uv) as f32],
            [(run * uv) as f32, 0.0],
            [(end * uv) as f32, 0.0],
            [(end * uv) as f32, ((pb.z - base) * uv) as f32],
        ];
        run = end;

        let tri = [centre, foot[next], foot[k]];
        let uvs = tri.map(|v| {
            let p = m.verts[v];
            [((p.x + 0.5 * w) * uv) as f32, ((p.y + 0.5 * d) * uv) as f32]
        });
        let f = m.add_face(smallvec![tri[0], tri[1], tri[2]], op_id, Some("bottom"));
        m.faces[f].uvs = uvs.to_vec();
    }
    Ok(m)
}

fn ground_verts(mesh: &PolyMesh, op: &str) -> Result<Vec<bool>, String> {
    let mut used = vec![false; mesh.verts.len()];
    let mut any = false;
    for f in mesh.faces.iter().filter(|f| f.has_tag("ground")) {
        any = true;
        for &v in &f.verts {
            used[v] = true;
        }
    }
    if any {
        Ok(used)
    } else {
        Err(format!("{op}: needs a terrain() mesh (no faces tagged 'ground')"))
    }
}

/// Set the height of every ground vertex from `height(position)`, then lower the base and the wall
/// UVs as far as needed to keep the skirt below the ground.
fn reshape(
    mesh: &PolyMesh,
    op: &str,
    uv_scale: f64,
    height: impl Fn(usize, Vec3) -> f64,
) -> Result<PolyMesh, String> {
    let ground = ground_verts(mesh, op)?;
    let mut base_verts = vec![false; mesh.verts.len()];
    for f in mesh.faces.iter().filter(|f| f.has_tag("bottom")) {
        for &v in &f.verts {
            base_verts[v] = true;
        }
    }
    let lowest = |m: &PolyMesh, set: &[bool]| {
        m.verts.iter().zip(set).filter(|(_, &used)| used).map(|(p, _)| p.z).fold(f64::INFINITY, f64::min)
    };
    let (old_low, old_base) = (lowest(mesh, &ground), lowest(mesh, &base_verts));

    let mut out = mesh.clone();
    for (v, (p, _)) in out.verts.iter_mut().zip(&ground).enumerate().filter(|(_, (_, &used))| used) {
        p.z = height(v, *p);
    }
    if old_base.is_finite() {
        let base = old_base.min(lowest(&out, &ground) - (old_low - old_base));
        for (p, _) in out.verts.iter_mut().zip(&base_verts).filter(|(_, &used)| used) {
            p.z = base;
        }
        let verts = &out.verts;
        let walls = out.faces.iter_mut().filter(|f| f.has_tag("sides") && f.uvs.len() == f.verts.len());
        for f in walls {
            for (uv, &v) in f.uvs.iter_mut().zip(&f.verts) {
                uv[1] = ((verts[v].z - base) * uv_scale) as f32;
            }
        }
    }
    Ok(out)
}

fn distance_to_path(p: Vec3, path: &[(f64, f64)]) -> f64 {
    let to_segment = |a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 0.0 {
            (((p.x - a.0) * dx + (p.y - a.1) * dy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (p.x - a.0 - t * dx).hypot(p.y - a.1 - t * dy)
    };
    match path {
        [only] => to_segment(*only, *only),
        _ => path.windows(2).map(|s| to_segment(s[0], s[1])).fold(f64::INFINITY, f64::min),
    }
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Level the ground to `z` along a polyline. The surface is exactly `z` everywhere within
/// `width / 2` of the path: vertices are levelled one triangle edge further out, so no triangle that
/// reaches into the strip has a corner off the level. That edge is the longest one on the ground,
/// or on an anchored grid the longest one at the vertex. Beyond that it eases back over `falloff`.
pub fn flatten(
    mesh: &PolyMesh,
    path: &[(f64, f64)],
    width: f64,
    z: f64,
    falloff: f64,
    uv_scale: f64,
) -> Result<PolyMesh, String> {
    if path.is_empty() || path.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return Err("flatten: path must be a list of finite (x, y) points".into());
    }
    if !(width.is_finite() && width > 0.0 && z.is_finite() && falloff.is_finite() && falloff >= 0.0) {
        return Err("flatten: width must be > 0, falloff >= 0 and z finite".into());
    }
    let mut edge = 0.0f64;
    let mut at_vert = vec![0.0f64; mesh.verts.len()];
    let mut graded = false;
    for f in mesh.faces.iter().filter(|f| f.has_tag("ground")) {
        graded |= f.has_tag("graded");
        let mut longest = 0.0f64;
        for k in 0..f.verts.len() {
            let (a, b) = (mesh.verts[f.verts[k]], mesh.verts[f.verts[(k + 1) % f.verts.len()]]);
            longest = longest.max((b.x - a.x).hypot(b.y - a.y));
        }
        for &v in &f.verts {
            at_vert[v] = at_vert[v].max(longest);
        }
        edge = edge.max(longest);
    }
    reshape(mesh, "flatten", uv_scale, |v, p| {
        let core = 0.5 * width + if graded { at_vert[v] } else { edge };
        let past = distance_to_path(p, path) - core;
        if past <= 1e-9 {
            z
        } else if past >= falloff {
            p.z
        } else {
            z + (p.z - z) * smoothstep(past / falloff)
        }
    })
}

/// Add a smooth mound of height `amount` (negative digs a hollow) centred on `at`, reaching zero at
/// `radius`.
pub fn mound(
    mesh: &PolyMesh,
    at: (f64, f64),
    radius: f64,
    amount: f64,
    uv_scale: f64,
) -> Result<PolyMesh, String> {
    if !(at.0.is_finite() && at.1.is_finite() && radius.is_finite() && radius > 0.0 && amount.is_finite()) {
        return Err("raise/dig: at and height must be finite and radius > 0".into());
    }
    reshape(mesh, "raise/dig", uv_scale, |_, p| {
        let q = (p.x - at.0).hypot(p.y - at.1) / radius;
        if q >= 1.0 {
            p.z
        } else {
            let k = 1.0 - q * q;
            p.z + amount * k * k
        }
    })
}

/// Height of the ground surface at `(x, y)`, on the same triangles that are exported.
pub fn height_at(mesh: &PolyMesh, x: f64, y: f64) -> Result<f64, String> {
    const EDGE: f64 = -1e-9;
    let ground = Tag::from("ground");
    let mut best: Option<f64> = None;
    for f in mesh.faces.iter().filter(|f| f.tags.contains(&ground)) {
        let a = mesh.verts[f.verts[0]];
        for k in 1..f.verts.len().saturating_sub(1) {
            let (b, c) = (mesh.verts[f.verts[k]], mesh.verts[f.verts[k + 1]]);
            let det = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
            if det.abs() < 1e-18 {
                continue;
            }
            let u = ((x - a.x) * (c.y - a.y) - (c.x - a.x) * (y - a.y)) / det;
            let v = ((b.x - a.x) * (y - a.y) - (x - a.x) * (b.y - a.y)) / det;
            if u >= EDGE && v >= EDGE && u + v <= 1.0 - EDGE {
                let h = a.z + u * (b.z - a.z) + v * (c.z - a.z);
                best = Some(best.map_or(h, |old| old.max(h)));
            }
        }
    }
    best.ok_or_else(|| format!("ground_z: ({x}, {y}) is not over any face tagged 'ground'"))
}

/// Vertex colours for the ground: `low` to `high` by height, blended to `steep` between the two
/// slope angles (degrees). Walls and base get `steep`. Colours are sRGB, like `color()`.
pub fn color_ground(
    mesh: &PolyMesh,
    low: [f32; 4],
    high: [f32; 4],
    steep: [f32; 4],
    slope: (f64, f64),
) -> Result<PolyMesh, String> {
    let ground = ground_verts(mesh, "ground_color")?;
    if !(slope.0.is_finite() && slope.1.is_finite() && slope.0 < slope.1) {
        return Err("ground_color: slope must be (from, to) degrees with from < to".into());
    }
    let mut normals = vec![Vec3::ZERO; mesh.verts.len()];
    for f in mesh.faces.iter().filter(|f| f.has_tag("ground")) {
        let a = mesh.verts[f.verts[0]];
        for k in 1..f.verts.len().saturating_sub(1) {
            let n = (mesh.verts[f.verts[k]] - a).cross(mesh.verts[f.verts[k + 1]] - a);
            for &v in &f.verts {
                normals[v] += n;
            }
        }
    }
    let heights = || mesh.verts.iter().zip(&ground).filter(|(_, &used)| used).map(|(p, _)| p.z);
    let bottom = heights().fold(f64::INFINITY, f64::min);
    let span = heights().fold(f64::NEG_INFINITY, f64::max) - bottom;
    let mix = |a: [f32; 4], b: [f32; 4], t: f64| -> [f32; 4] {
        std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t as f32)
    };
    let colour = |v: usize| {
        let t = if span > 1e-9 { (mesh.verts[v].z - bottom) / span } else { 0.0 };
        let n = normals[v];
        let angle = n.x.hypot(n.y).atan2(n.z).to_degrees();
        mix(mix(low, high, t), steep, smoothstep((angle - slope.0) / (slope.1 - slope.0)))
    };
    let mut out = mesh.clone();
    for f in &mut out.faces {
        f.colors = if f.has_tag("ground") {
            f.verts.iter().map(|&v| colour(v)).collect()
        } else {
            vec![steep; f.verts.len()]
        };
    }
    Ok(out)
}
