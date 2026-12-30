//! The low-poly style: chunky, chamfered, slightly uneven building blocks that share one style file.
//!
//! A [`Style`] holds what makes a set of models look made by the same hand: chamfer sizes in model
//! units (not a share of each part), a palette, how uneven pieces are, and triangle budgets. The
//! builders here take all of that from the style, so a script only says what to build.
//!
//! Pieces are closed shells that may pass through each other, as artists build them: a beam stands in
//! a wall, a tile lies on a roof. Their faces carry [`KIT_TAG`], which tells the scene that the
//! overlaps are meant. Join pieces with [`assemble`], not with a boolean.

use crate::export::srgb_to_linear;
use crate::math::{Aabb, Vec3};
use crate::mesh::{Material, PolyMesh};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

mod joined;
mod pieces;
pub use joined::{buried_faces, loose_pieces, Fault, Loose};
pub use pieces::{arch, cloth, door, fence, limb, patch, slab, stairs, wheel, window, Cloth, PatchShape, Ring};

/// Marks faces of loose pieces whose overlaps are deliberate.
pub const KIT_TAG: &str = "kit";
/// Marks faces of cloth, whose thin edges need no chamfer.
const SOFT_TAG: &str = "kit_soft";
/// Marks chamfers, which catch the light.
const EDGE_TAG: &str = "kit_edge";
const SHADED_TAG: &str = "kit_shaded";
const VILLAGE: &str = include_str!("../assets/styles/village.json");
const MODERN: &str = include_str!("../assets/styles/modern.json");
const ANIMALS: &str = include_str!("../assets/styles/animals.json");
/// Most pieces one builder call may make.
const MAX_PIECES: usize = 4096;

/// A palette entry: a display sRGB colour, or an object that also sets the surface.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Swatch {
    Color([f32; 3]),
    Surface {
        color: [f32; 3],
        #[serde(default = "matte")]
        roughness: f32,
        #[serde(default)]
        metallic: f32,
        #[serde(default)]
        emissive: [f32; 3],
        #[serde(default = "one")]
        emissive_strength: f32,
    },
}

fn matte() -> f32 {
    0.9
}

fn one() -> f32 {
    1.0
}

/// Rules shared by every model of a set. Lengths are in model units, made for metres.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Style {
    pub name: String,
    /// Chamfer of small pieces (tiles, boards) and of big ones (beams, stones).
    pub chamfer: [f64; 2],
    /// Pieces are never thinner than this.
    pub min_thickness: f64,
    /// Trim (beams, roof edges, tiles) is this much thicker than life.
    pub trim_scale: f64,
    /// How far corners stray, as a share of a piece's thickness.
    pub wobble: f64,
    /// Share of corners with a chunk knocked off.
    pub chips: f64,
    pub tile_width: [f64; 2],
    /// Share of roof tiles that are missing.
    pub tile_gaps: f64,
    /// Display sRGB tint at the foot of each material; it fades out towards the top.
    pub shade_low: [f32; 3],
    /// How much darker flat faces are than their worn, light edges.
    #[serde(default)]
    pub edge_light: f32,
    /// How much darker pieces get where they go into another one.
    #[serde(default)]
    pub crease_dark: f32,
    /// Triangle budget of a part, and of one under 2 units across.
    pub max_tris: usize,
    pub max_prop_tris: usize,
    pub palette: BTreeMap<String, Swatch>,
}

impl Style {
    /// A style that ships with Sculta.
    pub fn named(name: &str) -> Result<Self, String> {
        match name {
            "village" => Self::from_json(VILLAGE),
            "modern" => Self::from_json(MODERN),
            "animals" => Self::from_json(ANIMALS),
            other => Err(format!("no built-in style '{other}' (known: village, modern, animals; or give a .json file)")),
        }
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let s: Self = serde_json::from_str(text).map_err(|e| format!("style file: {e}"))?;
        s.validate()?;
        Ok(s)
    }

    fn validate(&self) -> Result<(), String> {
        let positive = [self.chamfer[0], self.chamfer[1], self.min_thickness, self.trim_scale, self.tile_width[0]];
        if positive.iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return Err("style: chamfer, min_thickness, trim_scale and tile_width must be above 0".into());
        }
        if self.chamfer[0] > self.chamfer[1] || self.tile_width[0] > self.tile_width[1] || !self.tile_width[1].is_finite() {
            return Err("style: chamfer and tile_width are [small, big]".into());
        }
        if !(0.0..=0.25).contains(&self.wobble) || !(0.0..=1.0).contains(&self.chips) || !(0.0..=0.5).contains(&self.tile_gaps) {
            return Err("style: wobble must be 0 to 0.25, chips 0 to 1 and tile_gaps 0 to 0.5".into());
        }
        if self.palette.is_empty() {
            return Err("style: the palette is empty".into());
        }
        let share = |v: &f32| (0.0..=1.0).contains(v);
        if !self.shade_low.iter().chain([&self.edge_light, &self.crease_dark]).all(share) {
            return Err("style: shade_low, edge_light and crease_dark must be 0 to 1".into());
        }
        for (name, swatch) in &self.palette {
            let ok = match swatch {
                Swatch::Color(c) => c.iter().all(share),
                Swatch::Surface { color, roughness, metallic, emissive, emissive_strength } => {
                    color.iter().chain(emissive).chain([roughness, metallic]).all(share) && emissive_strength.is_finite() && *emissive_strength >= 0.0
                }
            };
            if !ok {
                return Err(format!("style: palette '{name}' has a value outside 0 to 1"));
            }
        }
        Ok(())
    }

    /// The palette's material of that name.
    pub fn material(&self, name: &str) -> Option<Material> {
        let base = |c: &[f32; 3]| Material { name: name.into(), color: [c[0], c[1], c[2], 1.0], roughness: matte(), ..Default::default() };
        Some(match self.palette.get(name)? {
            Swatch::Color(c) => base(c),
            Swatch::Surface { color, roughness, metallic, emissive, emissive_strength } => {
                Material { roughness: *roughness, metallic: *metallic, emissive: *emissive, emissive_strength: *emissive_strength, ..base(color) }
            }
        })
    }

    fn need(&self, name: &str) -> Result<Material, String> {
        self.material(name).ok_or_else(|| {
            let known: Vec<&str> = self.palette.keys().map(String::as_str).collect();
            format!("style '{}' has no colour '{name}' (palette: {})", self.name, known.join(", "))
        })
    }

    /// What breaks the style in a part, as (code, message).
    pub fn check(&self, mesh: &PolyMesh) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let tris: usize = mesh.faces.iter().map(|f| f.verts.len().saturating_sub(2)).sum();
        let size = mesh.aabb().size();
        let budget = if size.x.max(size.y).max(size.z) < 2.0 { self.max_prop_tris } else { self.max_tris };
        if tris > budget {
            out.push(("STYLE_TRIS", format!("{tris} triangles, over the style's {budget}")));
        }
        let used: std::collections::BTreeSet<u16> = mesh.faces.iter().map(|f| f.mat_id).collect();
        let off: Vec<&str> = mesh.materials.iter().enumerate()
            .filter(|(i, m)| used.contains(&(*i as u16)) && self.material(&m.name).is_none_or(|p| p.color != m.color))
            .map(|(_, m)| m.name.as_str())
            .collect();
        if !off.is_empty() || mesh.materials.is_empty() {
            out.push(("STYLE_PALETTE", format!("colours not from the style's palette: {}", if off.is_empty() { "none set".into() } else { off.join(", ") })));
        }
        // Long square corners: nothing there catches the light. Long is set by the style, as models may be in any unit.
        let long = self.chamfer[1] * 7.0;
        let sharp = mesh.build_adjacency().edge_faces.iter()
            .filter(|(&(a, b), f)| {
                let [f, g] = f[..] else { return false };
                if mesh.faces[f].has_tag(SOFT_TAG) {
                    return false;
                }
                let (n, m) = (mesh.face_normal(f), mesh.face_normal(g));
                // An inside corner needs none.
                (mesh.verts[a] - mesh.verts[b]).len() > long && n.dot(m) < 0.26 && n.dot(mesh.face_centroid(g) - mesh.verts[a]) < 0.0
            })
            .count();
        if sharp > 0 {
            out.push(("STYLE_NO_CHAMFER", format!("{sharp} long corners without a chamfer")));
        }
        if mesh.smooth_angle_deg.is_some() && mesh.faces.iter().any(|f| !f.has_tag(KIT_TAG)) {
            out.push(("STYLE_SMOOTH", "smooth shading hides the facets; add | flat()".into()));
        }
        out
    }
}

/// True when every face belongs to a loose piece, so overlapping shells are meant.
pub fn is_kit(mesh: &PolyMesh) -> bool {
    !mesh.faces.is_empty() && mesh.faces.iter().all(|f| f.has_tag(KIT_TAG))
}

/// Small deterministic random numbers (splitmix64).
struct Dice(u64);

impl Dice {
    /// Seeded from the piece itself, so adding a line to a script leaves the other pieces alone.
    fn new(seed: u64, of: &[f64]) -> Self {
        let mut d = Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x51_7C_C1_B7);
        for v in of {
            // `+ 0.0` makes -0 and 0 alike.
            d.0 ^= (v + 0.0).to_bits();
            d.next();
        }
        d
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * ((self.next() >> 11) as f64 / (1u64 << 53) as f64)
    }

    fn chance(&mut self, p: f64) -> bool {
        self.range(0.0, 1.0) < p
    }
}

/// A block before it is made.
#[derive(Debug, Clone)]
pub struct Block {
    pub size: Vec3,
    pub at: Vec3,
    /// Euler degrees, as `rot()`.
    pub rot: Vec3,
    /// Size of the top as a share of the foot.
    pub taper: [f64; 2],
    /// Default: the style's wobble.
    pub wobble: Option<f64>,
    /// Default: the style's big chamfer.
    pub chamfer: Option<f64>,
    pub chips: Option<f64>,
}

impl Block {
    pub fn new(size: Vec3, at: Vec3) -> Self {
        Self { size, at, rot: Vec3::ZERO, taper: [1.0; 2], wobble: None, chamfer: None, chips: None }
    }

    fn turned(mut self, x: f64, y: f64, z: f64) -> Self {
        self.rot = Vec3::new(x, y, z);
        self
    }

    fn tapered(mut self, x: f64, y: f64) -> Self {
        self.taper = [x, y];
        self
    }
}

fn new_piece(style: &Style, mat: &str) -> Result<PolyMesh, String> {
    let mut m = PolyMesh::new();
    m.add_material(style.need(mat)?);
    m.smooth_angle_deg = None;
    m.weighted_normals = false;
    Ok(m)
}

/// Add a chamfered, slightly uneven block to `m`: 24 corners, 44 triangles.
fn add_block(m: &mut PolyMesh, style: &Style, dice: &mut Dice, b: &Block, mat: u16, op_id: u32) {
    let size = [b.size.x, b.size.y, b.size.z].map(|v| v.max(style.min_thickness));
    let half = size.map(|v| v * 0.5);
    let thin = size[0].min(size[1]).min(size[2]);
    let chamfer = b.chamfer.unwrap_or(style.chamfer[1]).min(thin * 0.24);
    let wobble = b.wobble.unwrap_or(style.wobble) * thin;
    let chips = b.chips.unwrap_or(style.chips);
    let sign = |k: usize, a: usize| if k >> a & 1 == 1 { 1.0 } else { -1.0 };
    // The eight outer corners, moved; the chamfered ones are placed between them.
    let mut cage = [Vec3::ZERO; 8];
    let mut cut = [chamfer; 8];
    for (k, (corner, cut)) in cage.iter_mut().zip(&mut cut).enumerate() {
        let top = sign(k, 2) > 0.0;
        let (tx, ty) = if top { (b.taper[0], b.taper[1]) } else { (1.0, 1.0) };
        let mut stray = || dice.range(-wobble, wobble);
        *corner = Vec3::new(sign(k, 0) * half[0] * tx + stray(), sign(k, 1) * half[1] * ty + stray(), sign(k, 2) * half[2] + stray());
        if chips > 0.0 && dice.chance(chips) {
            *cut = (chamfer * dice.range(1.8, 3.2)).min(thin * 0.45);
        }
    }
    let first = m.verts.len();
    for (k, &cut) in cut.iter().enumerate() {
        for axis in 0..3 {
            // On the face that looks along `axis`, in from the other two sides.
            let t: [f64; 3] = std::array::from_fn(|i| {
                let v = sign(k, i) * (half[i] - if i == axis { 0.0 } else { cut });
                v / size[i] + 0.5
            });
            let mut p = Vec3::ZERO;
            for (c, &corner) in cage.iter().enumerate() {
                let w: f64 = (0..3).map(|i| if c >> i & 1 == 1 { t[i] } else { 1.0 - t[i] }).product();
                p += corner * w;
            }
            m.add_vert(p.rotate_euler_xyz_deg(b.rot.x, b.rot.y, b.rot.z) + b.at);
        }
    }
    // Every face looks away from the middle of the block as it is before its corners stray.
    let plain = |i: usize| -> Vec3 {
        let (k, axis) = ((i - first) / 3, (i - first) % 3);
        Vec3::from_array(std::array::from_fn(|c| sign(k, c) * (half[c] - if c == axis { 0.0 } else { cut[k] })))
    };
    let at = |k: usize, axis: usize| first + k * 3 + axis;
    let mut face = |v: &[usize], edge: bool| {
        let [p, q, r] = [plain(v[0]), plain(v[1]), plain(v[2])];
        let mut v = smallvec::SmallVec::<[usize; 4]>::from_slice(v);
        if (q - p).cross(r - p).dot(p + q + r) < 0.0 {
            v.reverse();
        }
        let f = m.faces.len();
        m.add_face(v, op_id, Some(KIT_TAG));
        m.faces[f].mat_id = mat;
        if edge {
            m.faces[f].add_tag(EDGE_TAG);
        }
    };
    for a in 0..3 {
        let (u, v) = ((a + 1) % 3, (a + 2) % 3);
        for s in 0..2 {
            let k = s << a;
            face(&[k, k | 1 << u, k | 1 << u | 1 << v, k | 1 << v].map(|k| at(k, a)), false);
        }
        for side in 0..4 {
            let k0 = (side & 1) << u | (side >> 1) << v;
            let k1 = k0 | 1 << a;
            face(&[at(k0, u), at(k1, u), at(k1, v), at(k0, v)], true);
        }
    }
    for k in 0..8 {
        face(&[at(k, 0), at(k, 1), at(k, 2)], true);
    }
}

fn dims(what: &str, values: &[f64]) -> Result<(), String> {
    if values.iter().all(|v| v.is_finite() && *v > 0.0 && *v < 1e6) { Ok(()) } else { Err(format!("{what} must be above 0")) }
}

/// One chamfered block.
pub fn chunk(style: &Style, block: &Block, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("size", &block.size.to_array())?;
    dims("taper", &block.taper)?;
    if block.wobble.is_some_and(|w| !(0.0..=0.25).contains(&w)) {
        return Err("wobble must be 0 to 0.25".into());
    }
    if block.chamfer.is_some_and(|c| !c.is_finite() || c <= 0.0) {
        return Err("chamfer must be above 0".into());
    }
    let mut m = new_piece(style, mat)?;
    let s = block.size;
    let mut dice = Dice::new(seed, &[s.x, s.y, s.z]);
    add_block(&mut m, style, &mut dice, block, 0, op_id);
    Ok(m)
}

fn add_timber(m: &mut PolyMesh, style: &Style, dice: &mut Dice, ends: [Vec3; 2], thick: f64, mat: u16, op_id: u32) {
    let d = ends[1] - ends[0];
    let len = d.len();
    // A level beam keeps its sides upright; its thick end is the first.
    let yaw = if d.x.abs() + d.y.abs() < 1e-9 { 0.0 } else { d.y.atan2(d.x).to_degrees() };
    let pitch = (d.z / len).clamp(-1.0, 1.0).acos().to_degrees();
    let b = Block::new(Vec3::new(thick, thick, len), (ends[0] + ends[1]) * 0.5).turned(0.0, pitch, yaw).tapered(0.9, 0.9);
    add_block(m, style, dice, &b, mat, op_id);
}

/// A squared beam from one point to another, thicker at its first end. `thick` is the size in
/// life; the style's `trim_scale` makes it chunkier.
pub fn timber(style: &Style, ends: [Vec3; 2], thick: f64, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("thickness", &[thick])?;
    if !ends[0].is_finite() || !ends[1].is_finite() || (ends[1] - ends[0]).len() < 1e-6 {
        return Err("the two ends must be apart".into());
    }
    let mut m = new_piece(style, mat)?;
    let [a, b] = ends;
    let mut dice = Dice::new(seed, &[a.x, a.y, a.z, b.x, b.y, b.z]);
    add_timber(&mut m, style, &mut dice, ends, thick * style.trim_scale, 0, op_id);
    Ok(m)
}

/// Upright boards side by side, `size` = (width, thickness, height), centred, with the foot at z = 0.
/// One of three or more is cut short.
pub fn boards(style: &Style, size: Vec3, n: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("size", &size.to_array())?;
    if !(1..=256).contains(&n) {
        return Err("n must be 1 to 256".into());
    }
    let mut m = new_piece(style, mat)?;
    let mut dice = Dice::new(seed, &[size.x, size.y, size.z, n as f64]);
    let shares: Vec<f64> = (0..n).map(|_| dice.range(0.8, 1.2)).collect();
    let total: f64 = shares.iter().sum();
    let short = if n > 2 { 1 + (dice.next() % (n as u64 - 2)) as usize } else { n };
    let mut x = -size.x * 0.5;
    for (i, share) in shares.iter().enumerate() {
        let w = size.x * share / total;
        let h = size.z * if i == short { dice.range(0.90, 0.94) } else { dice.range(0.97, 1.0) };
        let mut b = Block::new(Vec3::new(w * 0.95, size.y * dice.range(0.85, 1.15), h), Vec3::new(x + w * 0.5, 0.0, h * 0.5));
        b.chamfer = Some(style.chamfer[0]);
        add_block(&mut m, style, &mut dice, &b, 0, op_id);
        x += w;
    }
    Ok(m)
}

/// A loose cluster of `n` stones showing through a wall in the XZ plane, facing -Y: the biggest at the
/// foot, fewer and smaller above. `size` = (width, height).
pub fn cobbles(style: &Style, size: [f64; 2], n: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("size", &size)?;
    if !(1..=256).contains(&n) {
        return Err("n must be 1 to 256".into());
    }
    let mut m = new_piece(style, mat)?;
    let mut dice = Dice::new(seed, &[size[0], size[1], n as f64]);
    // Rows of 1, 2, 3... from the top; what is left over goes to the foot.
    let mut rows = Vec::new();
    let mut left = n;
    while left > 0 {
        let k = (rows.len() + 1).min(left);
        rows.push(k);
        left -= k;
    }
    rows.sort_unstable_by(|a, b| b.cmp(a));
    let count = rows.len() as f64;
    let widest = rows[0] as f64;
    for (r, k) in rows.into_iter().enumerate() {
        let up = r as f64 / count;
        let (w, h) = (size[0] / widest, size[1] / count);
        let start = dice.range(-0.15, 0.15) * w - (k as f64 - 1.0) * 0.5 * w;
        for i in 0..k {
            let big = (1.0 - 0.3 * up) * dice.range(0.78, 0.98);
            let b = Block::new(
                Vec3::new(w * big, 0.13, h * dice.range(0.72, 0.9)),
                Vec3::new(start + i as f64 * w, 0.0, h * (r as f64 + 0.5) + dice.range(-0.05, 0.05) * h),
            );
            let b = b.turned(0.0, dice.range(-4.0, 4.0), 0.0);
            add_block(&mut m, style, &mut dice, &b, 0, op_id);
        }
    }
    Ok(m)
}

/// A gable roof before it is made: ridge along Y, eaves of the walls at z = 0, centred.
#[derive(Debug, Clone)]
pub struct GableRoof {
    /// Across the walls (X) and along the ridge (Y).
    pub size: [f64; 2],
    pub rise: f64,
    /// How far the slope runs past the walls.
    pub over: f64,
    pub rows: usize,
}

/// A sheet with loose tiles, ridge caps and thick boards along both gable edges.
pub fn gable_roof(style: &Style, roof: &GableRoof, mats: [&str; 3], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let ([w, l], rise, over) = (roof.size, roof.rise, roof.over);
    dims("size and rise", &[w, l, rise])?;
    if !(0.0..=1e5).contains(&over) || !(1..=64).contains(&roof.rows) {
        return Err("over must be 0 or more and rows 1 to 64".into());
    }
    if l / style.tile_width[0] * roof.rows as f64 * 2.0 > MAX_PIECES as f64 {
        return Err("too many tiles; use fewer rows, or a style with wider tiles".into());
    }
    let mut m = new_piece(style, mats[0])?;
    let sheet = m.add_material(style.need(mats[1])?);
    let trim = m.add_material(style.need(mats[2])?);
    let mut dice = Dice::new(seed, &[w, l, rise, over]);
    let angle = rise.atan2(w * 0.5);
    let (sin, cos) = angle.sin_cos();
    let deg = angle.to_degrees();
    let slope = rise.hypot(w * 0.5) + over;
    let row = slope / roof.rows as f64;
    let small = Some(style.chamfer[0]);
    let thick = 0.062 * style.trim_scale;
    // A point `s` down the slope and `up` off it.
    let on = |side: f64, s: f64, y: f64, up: f64| Vec3::new(side * (s * cos + up * sin), y, rise - s * sin + up * cos);
    for side in [-1.0, 1.0] {
        let mut b = Block::new(Vec3::new(slope, l * 0.98, 0.10), on(side, slope * 0.5, 0.0, 0.0)).turned(0.0, side * deg, 0.0);
        (b.wobble, b.chips) = (Some(0.0), Some(0.0));
        add_block(&mut m, style, &mut dice, &b, sheet, op_id);
        for r in 0..roof.rows {
            let mut y = -l * 0.5;
            while y < l * 0.5 - 1e-6 {
                let left = l * 0.5 - y;
                let mut tw = dice.range(style.tile_width[0], style.tile_width[1]);
                if left - tw < style.tile_width[0] * 0.6 {
                    tw = left;
                }
                let edge = r + 1 == roof.rows || y == -l * 0.5 || tw >= left;
                if edge || !dice.chance(style.tile_gaps) {
                    let last = r + 1 == roof.rows;
                    let len = row * if last { dice.range(1.12, 1.24) } else { dice.range(1.15, 1.5) };
                    let s = r as f64 * row + len * 0.5 + if r > 0 && !last { dice.range(-0.12, 0.12) * row } else { 0.0 };
                    let mut b = Block::new(Vec3::new(len, tw * 0.96, thick), on(side, s, y + tw * 0.5, thick * 0.95))
                        .turned(dice.range(-2.0, 2.0), side * (deg - 5.0), dice.range(-3.0, 3.0));
                    b.chamfer = small;
                    b.wobble = Some((style.wobble * 2.2).min(0.25));
                    add_block(&mut m, style, &mut dice, &b, 0, op_id);
                }
                y += tw;
            }
        }
    }
    let caps = ((l / 0.55).round() as usize).clamp(2, 256);
    for i in 0..caps {
        let len = l / caps as f64;
        let at = Vec3::new(0.0, -l * 0.5 + len * (i as f64 + 0.5), rise + thick * 0.8);
        let b = Block::new(Vec3::new(0.40, len * 1.08, 0.15 * style.trim_scale), at)
            .turned(dice.range(-3.0, 3.0), 0.0, dice.range(-3.0, 3.0))
            .tapered(0.55, 1.0);
        add_block(&mut m, style, &mut dice, &b, 0, op_id);
    }
    // Last and thickest: the edge that draws the roof's outline.
    let board = 0.12 * style.trim_scale;
    for y in [-l * 0.5 - board * 0.3, l * 0.5 + board * 0.3] {
        for side in [-1.0, 1.0] {
            let b = Block::new(Vec3::new(slope + 0.06, board, board * 1.25), on(side, slope * 0.5, y, thick * 0.4)).turned(0.0, side * deg, 0.0);
            add_block(&mut m, style, &mut dice, &b, trim, op_id);
        }
    }
    Ok(m)
}

/// A round thing with flat sides (pot, barrel, dome, column): an outline of (radius, height) points
/// from foot to top, turned about Z. `sides` of 8 to 12 suit most props.
pub fn turned(style: &Style, outline: &[(f64, f64)], sides: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    if !(3..=48).contains(&sides) || !(2..=64).contains(&outline.len()) {
        return Err("needs 2 to 64 (radius, height) points and 3 to 48 sides".into());
    }
    if outline.iter().any(|(r, z)| !r.is_finite() || !z.is_finite() || *r <= 0.0) || outline.windows(2).any(|w| w[1].1 <= w[0].1) {
        return Err("radii must be above 0 and heights must rise".into());
    }
    let mut m = new_piece(style, mat)?;
    let mut dice = Dice::new(seed, &outline.iter().flat_map(|&(r, z)| [r, z]).collect::<Vec<_>>());
    for &(r, z) in outline {
        for i in 0..sides {
            let a = std::f64::consts::TAU * (i as f64 + 0.5) / sides as f64;
            let r = r * (1.0 + dice.range(-style.wobble, style.wobble) * 0.3);
            m.add_vert(Vec3::new(r * a.cos(), r * a.sin(), z));
        }
    }
    let last = (outline.len() - 1) * sides;
    m.add_face((0..sides).rev().collect::<smallvec::SmallVec<[usize; 4]>>(), op_id, Some(KIT_TAG));
    m.add_face((last..last + sides).collect::<smallvec::SmallVec<[usize; 4]>>(), op_id, Some(KIT_TAG));
    for ring in 0..outline.len() - 1 {
        for i in 0..sides {
            let (a, b) = (ring * sides + i, ring * sides + (i + 1) % sides);
            m.add_face(smallvec::smallvec![a, b, b + sides, a + sides], op_id, Some(KIT_TAG));
        }
    }
    Ok(m)
}

/// A faceted clump of leaves, straw or snow: 80 triangles.
pub fn foliage(style: &Style, radius: f64, squash: f64, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("radius and squash", &[radius, squash])?;
    let mut m = new_piece(style, mat)?;
    let ball = crate::primitives::make_icosphere(1.0, 1, op_id);
    let mut dice = Dice::new(seed, &[radius, squash]);
    for v in &ball.verts {
        let r = radius * dice.range(0.88, 1.1);
        m.add_vert(Vec3::new(v.x * r, v.y * r, v.z * r * squash));
    }
    for f in &ball.faces {
        m.add_face(f.verts.clone(), op_id, Some(KIT_TAG));
    }
    Ok(m)
}

/// Put pieces together as they are, overlaps and all, and shade each material from the style's
/// `shade_low` at its foot to its own colour at the top.
pub fn assemble(style: &Style, pieces: &[PolyMesh], shade: bool) -> Result<PolyMesh, String> {
    let mut m = PolyMesh::new();
    m.smooth_angle_deg = None;
    m.weighted_normals = false;
    for p in pieces {
        m.append_mesh(p);
    }
    if m.faces.is_empty() {
        return Err("give it at least one piece".into());
    }
    for f in &mut m.faces {
        if !f.has_tag(KIT_TAG) {
            f.add_tag(KIT_TAG);
        }
    }
    if shade {
        shade_feet(&mut m, style);
    }
    Ok(m)
}

fn shade_feet(m: &mut PolyMesh, style: &Style) {
    let low = style.shade_low.map(srgb_to_linear);
    let mut span: BTreeMap<u16, (f64, f64)> = BTreeMap::new();
    for f in &m.faces {
        let s = span.entry(f.mat_id).or_insert((f64::INFINITY, f64::NEG_INFINITY));
        for &v in &f.verts {
            let z = m.verts[v].z;
            *s = (s.0.min(z), s.1.max(z));
        }
    }
    let reach = style.chamfer[1] * 1.5;
    let creases = if style.crease_dark > 0.0 { joined::covered(m, reach) } else { Vec::new() };
    // On a long face the dark of a corner would run across the whole of it.
    let short = style.chamfer[1] * 24.0;
    for f in &mut m.faces {
        // An inner kit() has shaded its own pieces already.
        if f.has_tag(SHADED_TAG) {
            continue;
        }
        f.add_tag(SHADED_TAG);
        if f.colors.len() != f.verts.len() {
            f.colors = vec![[1.0; 4]; f.verts.len()];
        }
        let glows = m.materials.get(f.mat_id as usize).is_some_and(Material::has_emissive);
        let (lo, hi) = span[&f.mat_id];
        let flat = if glows || f.has_tag(EDGE_TAG) { 1.0 } else { 1.0 - style.edge_light };
        let n = f.verts.len();
        let creased = !glows && !creases.is_empty() && (0..n).all(|i| (m.verts[f.verts[i]] - m.verts[f.verts[(i + 1) % n]]).len() < short);
        for (c, &v) in f.colors.iter_mut().zip(&f.verts) {
            let t = if glows || hi - lo < 1e-9 { 1.0 } else { ((m.verts[v].z - lo) / (hi - lo)) as f32 };
            let shade = if creased && creases[v] { flat * (1.0 - style.crease_dark) } else { flat };
            for k in 0..3 {
                c[k] *= (low[k] + (1.0 - low[k]) * t) * shade;
            }
        }
    }
}

/// How a finished building bends as one, in model units. The ridge runs along Y.
#[derive(Debug, Clone, Copy, Default)]
pub struct Settle {
    /// Where the walls end; default 0.45 of the height.
    pub eave: Option<f64>,
    /// How far the middle of the ridge sinks.
    pub sag: f64,
    /// How far the eaves kick up at their outer edge.
    pub flare: f64,
    /// Growth of the walls from foot to eave, as a share: 0.06 leans them outwards.
    pub spread: f64,
    /// How far the top leans towards +X.
    pub lean: f64,
}

/// Cut long faces where the plane `axis` = `at` crosses them, so that they can bend there. Only edges
/// longer than `min` along the axis are cut, and both faces of an edge agree, so shells stay closed.
fn slice(mesh: &mut PolyMesh, axis: usize, at: f64, min: f64) {
    let along = |v: Vec3| v.to_array()[axis];
    let mut cuts: HashMap<(usize, usize), usize> = HashMap::new();
    let mut faces = Vec::with_capacity(mesh.faces.len());
    for face in std::mem::take(&mut mesh.faces) {
        let n = face.verts.len();
        let (uvs, colors) = (face.uvs.len() == n, face.colors.len() == n);
        // Corners as (vertex, uv, colour, is a cut).
        let mut ring = Vec::with_capacity(n + 2);
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b) = (face.verts[i], face.verts[j]);
            let uv = |k: usize| if uvs { face.uvs[k] } else { [0.0; 2] };
            let color = |k: usize| if colors { face.colors[k] } else { [1.0; 4] };
            ring.push((a, uv(i), color(i), false));
            let (da, db) = (along(mesh.verts[a]) - at, along(mesh.verts[b]) - at);
            if da * db >= 0.0 || (da - db).abs() < min || da.abs().min(db.abs()) < min * 0.05 {
                continue;
            }
            let t = da / (da - db);
            let v = *cuts.entry((a.min(b), a.max(b))).or_insert_with(|| {
                let p = mesh.verts[a].lerp(mesh.verts[b], t);
                mesh.verts.push(p);
                mesh.verts.len() - 1
            });
            let t = t as f32;
            let (u0, u1, c0, c1) = (uv(i), uv(j), color(i), color(j));
            ring.push((v, std::array::from_fn(|k| u0[k] + (u1[k] - u0[k]) * t), std::array::from_fn(|k| c0[k] + (c1[k] - c0[k]) * t), true));
        }
        let at: Vec<usize> = (0..ring.len()).filter(|&i| ring[i].3).collect();
        let halves = match at[..] {
            [a, b] => vec![ring[a..=b].to_vec(), ring[b..].iter().chain(&ring[..=a]).copied().collect()],
            _ => vec![ring],
        };
        for half in halves {
            let mut f = face.clone();
            f.verts = half.iter().map(|c| c.0).collect();
            f.uvs = if uvs { half.iter().map(|c| c.1).collect() } else { Vec::new() };
            f.colors = if colors { half.iter().map(|c| c.2).collect() } else { Vec::new() };
            f.lineage = mesh.alloc_lineage();
            faces.push(f);
        }
    }
    mesh.faces = faces;
}

/// Bend a whole building, so that tiles, beams and walls follow one shape.
pub fn settle(mesh: &mut PolyMesh, s: &Settle) -> Result<(), String> {
    let bb: Aabb = mesh.aabb();
    let size = bb.size();
    dims("the part's size", &size.to_array())?;
    if [s.sag, s.flare, s.spread, s.lean].iter().any(|v| !v.is_finite()) || s.spread <= -1.0 {
        return Err("sag, flare, spread and lean must be numbers, spread above -1".into());
    }
    let eave = s.eave.unwrap_or(size.z * 0.45);
    if !(eave > 0.0 && eave < size.z) {
        return Err(format!("eave must be between 0 and the part's height, {:.2}", size.z));
    }
    if s.sag >= size.z - eave {
        return Err("sag must be less than the height of the roof".into());
    }
    let mid = bb.center();
    let half = [size.x * 0.5, size.y * 0.5];
    // Long pieces have corners only at their ends: give them more where the shape bends.
    if s.sag != 0.0 {
        for k in [-0.6, -0.2, 0.2, 0.6] {
            slice(mesh, 1, mid.y + k * half[1], size.y * 0.3);
        }
    }
    if s.flare != 0.0 {
        for k in [-0.8, 0.8] {
            slice(mesh, 0, mid.x + k * half[0], size.x * 0.25);
        }
    }
    for v in &mut mesh.verts {
        let (dx, dy, z) = (v.x - mid.x, v.y - mid.y, v.z - bb.min.z);
        let grow = 1.0 + s.spread * (z / eave).clamp(0.0, 1.0);
        let along = 1.0 - (dy / half[1]).powi(2);
        let across = (dx.abs() / half[0]).min(1.0);
        let roof = ((z - eave * 0.8) / (size.z - eave * 0.8)).clamp(0.0, 1.0);
        let edge = ((across - 0.7) / 0.3).max(0.0).powi(2);
        let near_roof = ((z - eave * 0.6) / (eave * 0.2)).clamp(0.0, 1.0);
        v.x = mid.x + dx * grow + s.lean * (z / size.z).powi(2);
        v.y = mid.y + dy * grow;
        v.z += s.flare * edge * near_roof - s.sag * along * (1.0 - across) * roof.min(0.5) * 2.0;
    }
    mesh.clear_surfaces();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::MeshInvariants;

    fn village() -> Style {
        Style::named("village").expect("built-in style")
    }

    #[test]
    fn blocks_are_closed_cheap_and_repeatable() {
        let s = village();
        let make = |seed| chunk(&s, &Block::new(Vec3::new(0.4, 0.3, 1.2), Vec3::ZERO), "wood", seed, 1).expect("block");
        for seed in 0..200 {
            let m = make(seed);
            let inv = MeshInvariants::compute(&m);
            assert!(inv.watertight && inv.consistent_winding && inv.signed_volume > 0.08, "seed {seed}: {inv:?}");
            assert_eq!(inv.tris, 44);
            assert_eq!(crate::boolean::check_self_intersections(&m, u64::MAX), crate::boolean::OverlapCheck::Clear, "seed {seed}");
        }
        assert_eq!(make(3).verts, make(3).verts);
        assert_ne!(make(3).verts, make(4).verts);
    }

    #[test]
    fn chamfers_have_one_size_on_big_and_small_blocks() {
        let mut s = village();
        (s.wobble, s.chips) = (0.0, 0.0);
        let cut = |size: f64| {
            let m = chunk(&s, &Block::new(Vec3::splat(size), Vec3::ZERO), "stone", 0, 1).expect("block");
            // Corner 7 on the X face: in from the side by the chamfer.
            size * 0.5 - m.verts[7 * 3].y
        };
        assert!((cut(0.3) - s.chamfer[1]).abs() < 1e-9 && (cut(3.0) - s.chamfer[1]).abs() < 1e-9);
    }

    #[test]
    fn every_builder_makes_closed_shells() {
        let s = village();
        let roof = GableRoof { size: [2.6, 3.4], rise: 1.7, over: 0.35, rows: 5 };
        let made = [
            timber(&s, [Vec3::ZERO, Vec3::new(1.0, 0.4, 0.0)], 0.15, "wood", 0, 1),
            boards(&s, Vec3::new(0.9, 0.08, 1.5), 4, "wood_dark", 0, 1),
            cobbles(&s, [0.9, 0.6], 6, "stone", 0, 1),
            gable_roof(&s, &roof, ["roof", "roof_under", "wood"], 0, 1),
            foliage(&s, 1.0, 0.8, "leaf", 0, 1),
            turned(&s, &[(0.3, 0.0), (0.5, 0.3), (0.25, 0.8)], 10, "stone", 0, 1),
        ];
        for (i, m) in made.into_iter().enumerate() {
            let inv = MeshInvariants::compute(&m.expect("made"));
            assert!(inv.watertight && inv.consistent_winding && inv.signed_volume > 0.0, "builder {i}: {inv:?}");
        }
    }

    #[test]
    fn settling_sinks_the_middle_of_the_ridge_and_keeps_the_feet() {
        let s = village();
        let roof = GableRoof { size: [2.0, 4.0], rise: 1.5, over: 0.2, rows: 3 };
        let mut m = gable_roof(&s, &roof, ["roof", "roof_under", "wood"], 0, 1).expect("roof");
        m.translate(Vec3::new(0.0, 0.0, 2.0));
        m.append_mesh(&chunk(&s, &Block::new(Vec3::new(2.0, 4.0, 2.0), Vec3::new(0.0, 0.0, 1.0)), "plaster", 0, 1).expect("walls"));
        let before = m.verts.clone();
        settle(&mut m, &Settle { sag: 0.2, ..Default::default() }).expect("settles");
        let drop = |near: f64| before.iter().zip(&m.verts).filter(|(b, _)| b.z > 3.3 && (b.y.abs() - near).abs() < 0.3).map(|(b, a)| b.z - a.z).fold(0.0, f64::max);
        assert!(drop(0.0) > 0.15 && drop(2.0) < 0.5 * drop(0.0), "{} {}", drop(0.0), drop(2.0));
        assert!(before.iter().zip(&m.verts).filter(|(b, _)| b.z < 0.5).all(|(b, a)| (*b - *a).len() < 1e-9));
        let inv = MeshInvariants::compute(&m);
        assert!(inv.watertight && inv.consistent_winding, "{inv:?}");
        assert!(m.verts.len() > before.len(), "the long sheet and boards get corners to bend at");
    }

    #[test]
    fn the_check_names_what_breaks_the_style() {
        let s = village();
        let codes = |m: &PolyMesh| s.check(m).into_iter().map(|(c, _)| c).collect::<Vec<_>>();
        assert_eq!(codes(&crate::primitives::make_box(1.0, 1.0, 1.0, 0)), ["STYLE_PALETTE", "STYLE_NO_CHAMFER", "STYLE_SMOOTH"]);
        let good = chunk(&s, &Block::new(Vec3::splat(1.0), Vec3::ZERO), "wood", 0, 1).expect("block");
        assert!(codes(&good).is_empty(), "{:?}", s.check(&good));
    }

    #[test]
    fn bad_styles_and_colours_are_refused() {
        assert!(Style::named("nope").is_err() && Style::named("modern").is_ok());
        assert!(Style::from_json(&VILLAGE.replace("0.06,", "0.6,")).is_err());
        assert!(chunk(&village(), &Block::new(Vec3::splat(1.0), Vec3::ZERO), "pink", 0, 1).expect_err("unknown colour").contains("palette:"));
    }
}
