//! Game-ready characters: every bound part of a rigged export joined into one skinned mesh with
//! one material, and the part colours baked into one texture atlas.
//!
//! The parts are unwrapped together before the `.glb` is written, so normals and weights are the
//! ones the multi-part export has. The written primitives are then joined and drawn into the atlas.

use crate::export::linear_to_srgb;
use crate::mesh::{PolyMesh, Texture};
use crate::export::PackedGlbPrim;
use crate::rig_export::{accessor, floats, push};
use crate::rig_morph::{write_targets, Target};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Side of the atlas when none is asked for, and the largest one, in pixels.
pub const MAX_ATLAS_SIZE: u32 = 2048;
const MIN_ATLAS_SIZE: u32 = 64;
/// Gap between two islands, in pixels.
const GUTTER: f32 = 6.0;

/// How many times in a row an island that runs over itself is cut in two.
const MAX_SPLITS: usize = 10;

/// Options of a game-ready rigged export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameReady {
    /// Side of the square atlas in pixels: a power of two from 64 to 2048.
    pub atlas_size: u32,
    /// Also write a metallic-roughness image. Without it the one material has the parts'
    /// area-weighted mean metalness and roughness, and the file has a single texture.
    pub roughness_map: bool,
}

impl Default for GameReady {
    fn default() -> Self {
        Self { atlas_size: MAX_ATLAS_SIZE, roughness_map: false }
    }
}

impl GameReady {
    pub fn validate(&self) -> Result<(), String> {
        if self.atlas_size.is_power_of_two() && (MIN_ATLAS_SIZE..=MAX_ATLAS_SIZE).contains(&self.atlas_size) {
            return Ok(());
        }
        Err(format!(
            "atlas size must be a power of two from {MIN_ATLAS_SIZE} to {MAX_ATLAS_SIZE}, got {}",
            self.atlas_size
        ))
    }
}

/// Skin weights of one part's written vertices: `JOINTS_0` and `WEIGHTS_0`, four per vertex.
pub(crate) type PartWeights = (Vec<u16>, Vec<f32>);
/// The weights of a part's written positions, or `None` for a part that is not to be joined.
pub(crate) type WeightsOf<'a> = dyn Fn(&str, &[[f32; 3]]) -> Result<Option<PartWeights>, String> + 'a;

/// Refuse what one opaque colour texture cannot carry, rather than drop it.
fn check_materials(name: &str, mesh: &PolyMesh) -> Result<(), String> {
    for (i, m) in mesh.materials.iter().enumerate() {
        if !mesh.faces.iter().any(|f| f.mat_id as usize == i) {
            continue;
        }
        let what = if m.is_alpha_blended() || mesh.faces.iter().any(|f| f.mat_id as usize == i && f.colors.iter().any(|c| c[3] < 1.0)) {
            "transparency"
        } else if m.has_emissive() || m.emissive_tex.is_some() {
            "emission"
        } else if m.transmission > 1e-4 || (m.ior - 1.5).abs() > 1e-4 {
            "transmission or a custom ior"
        } else {
            continue;
        };
        return Err(format!(
            "game-ready: material '{}' of part '{name}' has {what}, which the colour atlas cannot hold; \
             change it, or export without the game-ready option",
            m.name
        ));
    }
    Ok(())
}

/// Whether the UVs of `parts` already are one atlas: inside the square, with no spot used twice
/// and no triangle squeezed to a point or line, as models coloured from a palette image have them.
fn one_layout(parts: &[(&str, &mut Arc<PolyMesh>)]) -> bool {
    const GRID: usize = MAX_ATLAS_SIZE as usize;
    let mut used = vec![false; GRID * GRID];
    let mut areas = Vec::new();
    for (_, mesh) in parts {
        for (f, face) in mesh.faces.iter().enumerate() {
            let inside = |uv: &[f32; 2]| uv.iter().all(|c| (-1e-4..=1.0001).contains(c));
            if face.uvs.len() != face.verts.len() || !face.uvs.iter().all(inside) {
                return false;
            }
            for corners in mesh.triangulate_face_corners(f) {
                let uv = corners.map(|c| face.uvs[c]);
                let [a, b, c] = corners.map(|c| mesh.verts[face.verts[c]]);
                let flat = (uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0]);
                areas.push(((b - a).cross(c - a).len(), f64::from(flat.abs())));
                let mut free = true;
                for_texels(uv.map(|uv| uv.map(|v| v * GRID as f32)), GRID, 1e-3, |at, _| {
                    free &= !std::mem::replace(&mut used[at], true);
                });
                if !free {
                    return false;
                }
            }
        }
    }
    let (solid, flat) = areas.iter().fold((0.0, 0.0), |s, a| (s.0 + a.0, s.1 + a.1));
    // A few squeezed slivers do not make a layout useless; a visible share of the surface does.
    let squeezed: f64 = areas.iter().filter(|a| a.1 * solid < 1e-3 * a.0 * flat).map(|a| a.0).sum();
    flat > 0.0 && squeezed < 1e-3 * solid
}

/// Unwrap `parts` together into one `[0, 1]` square. Islands never cross a part or material
/// border, so every island has one flat colour unless the part has vertex colours or an image.
/// Textured parts whose UVs together already are one atlas keep them.
pub(crate) fn unwrap_together(parts: &mut [(&str, &mut Arc<PolyMesh>)], opts: &GameReady) -> Result<(), String> {
    let mut all = PolyMesh::new();
    let mut groups = Vec::new();
    for (i, (name, mesh)) in parts.iter().enumerate() {
        check_materials(name, mesh)?;
        groups.extend(mesh.faces.iter().map(|f| ((i as u64) << 16) | u64::from(f.mat_id)));
        all.append_mesh(mesh);
    }
    if all.faces.is_empty() {
        return Err("game-ready: no part is bound to a bone, so there is nothing to join".into());
    }
    let textured = |mesh: &PolyMesh| mesh.faces.iter().any(|f| texture_of(mesh, f.mat_id as usize).is_some());
    if parts.iter().any(|(_, mesh)| textured(mesh)) && one_layout(parts) {
        return Ok(());
    }
    let gutter = GUTTER / opts.atlas_size as f32;
    crate::uv::unwrap_seams(&mut all, &groups, None, gutter)?;
    // The unwrap makes no flipped triangle, but a long curved island can still run over itself.
    // Such an island is cut in two, each piece tried on its own, until all of them lie flat.
    let mut folded: Vec<(Vec<usize>, usize)> = overlapping_islands(&all).into_iter().map(|f| (f, 0)).collect();
    if !folded.is_empty() {
        let mut next_group = u64::MAX;
        while let Some((island, depth)) = folded.pop() {
            for half in halves(&all, &island) {
                for &f in &half {
                    groups[f] = next_group;
                }
                next_group -= 1;
                if depth < MAX_SPLITS && half.len() > 1 {
                    let mut piece = submesh(&all, &half);
                    crate::uv::unwrap_seams(&mut piece, &vec![0; half.len()], None, gutter)?;
                    folded.extend(
                        overlapping_islands(&piece).into_iter().map(|f| (f.into_iter().map(|i| half[i]).collect(), depth + 1)),
                    );
                }
            }
        }
        crate::uv::unwrap_seams(&mut all, &groups, None, gutter)?;
    }
    let mut faces = all.faces.into_iter();
    for (_, mesh) in parts {
        let mut own = (***mesh).clone();
        for (face, unwrapped) in own.faces.iter_mut().zip(&mut faces) {
            face.uvs = unwrapped.uvs;
        }
        **mesh = Arc::new(own);
    }
    Ok(())
}

fn texture_of(mesh: &PolyMesh, material: usize) -> Option<&Texture> {
    mesh.materials.get(material)?.base_color_tex.as_ref()
}

/// Where a triangle reads its image: the number of the image, and its corners' own UVs.
type Source = Option<(usize, [[f32; 2]; 3])>;

/// What each written triangle of `packed` reads from the image its part had. `mesh` is the part
/// with its own UVs, face for face the one that was packed. New images are added to `images`.
pub(crate) fn sources(mesh: &PolyMesh, packed: &[PackedGlbPrim], images: &mut Vec<Texture>) -> Vec<Source> {
    let mut out = Vec::new();
    for corners in packed.iter().flat_map(|p| p.corners.chunks_exact(3)) {
        let face = &mesh.faces[corners[0].0 as usize];
        let texture = texture_of(mesh, face.mat_id as usize).filter(|_| face.uvs.len() == face.verts.len());
        out.push(texture.map(|t| {
            let image = images.iter().position(|i| i == t).unwrap_or_else(|| {
                images.push(t.clone());
                images.len() - 1
            });
            // Faces hold V upwards; an image, like glTF, counts it down from the top.
            (image, std::array::from_fn(|i| face.uvs[corners[i].1 as usize]).map(|[u, v]: [f32; 2]| [u, 1.0 - v]))
        }));
    }
    out
}

/// A decoded image: sRGB bytes, row by row from the top, and how it is sampled.
struct Picture {
    size: [usize; 2],
    rgb: Vec<u8>,
    nearest: bool,
    wrap: [u16; 2],
    linear: [f32; 256],
}

impl Picture {
    #[cfg(feature = "textures")]
    fn decode(texture: &Texture) -> Result<Self, String> {
        let image = image::load_from_memory(&texture.data)
            .map_err(|e| format!("game-ready: image '{}' cannot be read: {e}", texture.name))?
            .into_rgb8();
        Ok(Self {
            size: [image.width() as usize, image.height() as usize],
            rgb: image.into_raw(),
            nearest: texture.sampler[0] == 9728,
            wrap: [texture.sampler[2], texture.sampler[3]],
            linear: std::array::from_fn(|v| crate::export::srgb_to_linear(v as f32 / 255.0)),
        })
    }

    #[cfg(not(feature = "textures"))]
    fn decode(texture: &Texture) -> Result<Self, String> {
        Err(format!("game-ready: this build cannot read the image '{}'", texture.name))
    }

    /// Linear colour of the pixel at `x`, `y`, which may lie outside the image.
    fn pixel(&self, at: [i64; 2]) -> [f32; 3] {
        let [x, y] = std::array::from_fn(|i| {
            let n = self.size[i] as i64;
            match self.wrap[i] {
                33071 => at[i].clamp(0, n - 1),
                33648 => {
                    let v = at[i].rem_euclid(2 * n);
                    v.min(2 * n - 1 - v)
                }
                _ => at[i].rem_euclid(n),
            }
        });
        let i = (y as usize * self.size[0] + x as usize) * 3;
        std::array::from_fn(|c| self.linear[self.rgb[i + c] as usize])
    }

    /// Linear colour at a place given in pixels.
    fn sample(&self, at: [f32; 2]) -> [f32; 3] {
        if self.nearest {
            return self.pixel(at.map(|v| v.floor() as i64));
        }
        let low = at.map(|v| (v - 0.5).floor());
        let part: [f32; 2] = std::array::from_fn(|i| at[i] - 0.5 - low[i]);
        let low = low.map(|v| v as i64);
        let mut out = [0.0; 3];
        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let along = |d: i64, f: f32| if d == 1 { f } else { 1.0 - f };
            let weight = along(dx, part[0]) * along(dy, part[1]);
            if weight > 0.0 {
                let pixel = self.pixel([low[0] + dx, low[1] + dy]);
                out = std::array::from_fn(|c| out[c] + weight * pixel[c]);
            }
        }
        out
    }

    /// Mean colour over one atlas texel around `at`, whose sides cover `step` in pixels.
    fn mean(&self, at: [f32; 2], step: [[f32; 2]; 2]) -> [f32; 3] {
        let side = step.iter().map(|s| s[0].hypot(s[1])).fold(0.0, f32::max);
        let n = if side.is_finite() { (side - 0.01).ceil().clamp(1.0, 16.0) as usize } else { 1 };
        let mut sum = [0.0; 3];
        for i in 0..n * n {
            let off = [i % n, i / n].map(|v| (v as f32 + 0.5) / n as f32 - 0.5);
            let color = self.sample(std::array::from_fn(|c| at[c] + off[0] * step[0][c] + off[1] * step[1][c]));
            sum = std::array::from_fn(|c| sum[c] + color[c]);
        }
        sum.map(|v| v / (n * n) as f32)
    }
}

/// How a place in an image moves with one texel right and one texel down in the atlas.
fn steps(atlas: [[f32; 2]; 3], image: [[f32; 2]; 3]) -> [[f32; 2]; 2] {
    let side = |t: [[f32; 2]; 3], i: usize| [t[i][0] - t[0][0], t[i][1] - t[0][1]];
    let (a, b, p, q) = (side(atlas, 1), side(atlas, 2), side(image, 1), side(image, 2));
    let det = a[0] * b[1] - a[1] * b[0];
    if det == 0.0 {
        return [[0.0; 2]; 2];
    }
    [
        std::array::from_fn(|c| (p[c] * b[1] - q[c] * a[1]) / det),
        std::array::from_fn(|c| (q[c] * a[0] - p[c] * b[0]) / det),
    ]
}

/// `faces` cut in two across their longest side.
pub fn halves(mesh: &PolyMesh, faces: &[usize]) -> [Vec<usize>; 2] {
    let centre = |f: usize, axis: usize| mesh.face_centroid(f).to_array()[axis];
    let span = |axis: usize| {
        let (lo, hi) = faces.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &f| {
            (lo.min(centre(f, axis)), hi.max(centre(f, axis)))
        });
        hi - lo
    };
    let axis = (0..3).max_by(|&a, &b| span(a).total_cmp(&span(b))).unwrap_or(0);
    let mut low = faces.to_vec();
    low.sort_by(|&a, &b| centre(a, axis).total_cmp(&centre(b, axis)));
    let high = low.split_off(low.len() / 2);
    [low, high]
}

/// `faces` as a mesh of their own, in the same order.
fn submesh(mesh: &PolyMesh, faces: &[usize]) -> PolyMesh {
    let mut out = PolyMesh::new();
    // In vertex order, so the piece flattens as it does inside the whole mesh.
    let used: BTreeSet<usize> = faces.iter().flat_map(|&f| mesh.faces[f].verts.iter().copied()).collect();
    let index: HashMap<usize, usize> = used.iter().enumerate().map(|(new, &old)| (old, new)).collect();
    out.verts = used.iter().map(|&v| mesh.verts[v]).collect();
    out.faces = faces
        .iter()
        .map(|&f| {
            let mut face = mesh.faces[f].clone();
            for v in &mut face.verts {
                *v = index[v];
            }
            face.surface = None;
            face
        })
        .collect();
    out
}

/// The faces of every UV island that covers some spot of the square twice.
pub fn overlapping_islands(mesh: &PolyMesh) -> Vec<Vec<usize>> {
    const GRID: usize = MAX_ATLAS_SIZE as usize;
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    // Faces that share a vertex at the same UV are one island.
    let mut parent: Vec<usize> = (0..mesh.faces.len()).collect();
    let mut seen: HashMap<(usize, [u32; 2]), usize> = HashMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        for (&v, uv) in face.verts.iter().zip(&face.uvs) {
            let other = *seen.entry((v, uv.map(f32::to_bits))).or_insert(f);
            let (a, b) = (root(&mut parent, f), root(&mut parent, other));
            parent[a] = b;
        }
    }
    let mut owner = vec![usize::MAX; GRID * GRID];
    let mut folded = BTreeSet::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        if face.uvs.len() != face.verts.len() {
            continue;
        }
        for corners in mesh.triangulate_face_corners(f) {
            let uv = corners.map(|c| face.uvs[c].map(|v| v * GRID as f32));
            // A hair inside the edge, so neighbours that share one do not count as an overlap.
            for_texels(uv, GRID, 1e-3, |at, _| {
                if owner[at] == usize::MAX {
                    owner[at] = f;
                } else if owner[at] != f {
                    folded.insert(root(&mut parent, f));
                }
            });
        }
    }
    let mut islands: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for f in 0..mesh.faces.len() {
        let r = root(&mut parent, f);
        if folded.contains(&r) {
            islands.entry(r).or_default().push(f);
        }
    }
    islands.into_values().filter(|faces| faces.len() > 1).collect()
}

/// Call `hit` with the index and barycentric weights of each texel centre inside a triangle given
/// in texels, at least the weight `inset` away from its edges.
pub(crate) fn for_texels(uv: [[f32; 2]; 3], size: usize, inset: f32, mut hit: impl FnMut(usize, [f32; 3])) {
    let [a, b, c] = uv;
    let edge = |p: [f32; 2], q: [f32; 2], x: f32, y: f32| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
    let area = edge(a, b, c[0], c[1]);
    if area == 0.0 || !area.is_finite() {
        return;
    }
    let span = |i: usize| texel(a[i].min(b[i]).min(c[i]), size)..=texel(a[i].max(b[i]).max(c[i]), size);
    for y in span(1) {
        for x in span(0) {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let w = [edge(b, c, px, py), edge(c, a, px, py), edge(a, b, px, py)].map(|e| e / area);
            if w.iter().all(|w| *w >= inset) {
                hit(y * size + x, w);
            }
        }
    }
}

fn texel(v: f32, size: usize) -> usize {
    (v.max(0.0) as usize).min(size - 1)
}

/// Little-endian components of a tightly packed accessor this crate wrote.
fn read<const N: usize>(json: &Value, bin: &[u8], index: &Value) -> Result<Vec<[u8; N]>, String> {
    let bad = || "malformed accessor".to_string();
    let acc = &json["accessors"][index.as_u64().ok_or_else(bad)? as usize];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or_else(bad)? as usize];
    let at = view["byteOffset"].as_u64().ok_or_else(bad)? as usize;
    let count = acc["count"].as_u64().ok_or_else(bad)? as usize;
    let data = bin.get(at..at + count * N).ok_or_else(bad)?;
    Ok(data.chunks_exact(N).map(|c| std::array::from_fn(|i| c[i])).collect())
}

fn read_floats<const N: usize>(json: &Value, bin: &[u8], index: &Value) -> Result<Vec<[f32; N]>, String> {
    let acc = &json["accessors"][index.as_u64().unwrap_or(u64::MAX) as usize];
    let count = acc["count"].as_u64().ok_or("malformed accessor")? as usize;
    let view = &json["bufferViews"][acc["bufferView"].as_u64().ok_or("malformed accessor")? as usize];
    let at = view["byteOffset"].as_u64().ok_or("malformed accessor")? as usize;
    let data = bin.get(at..at + count * N * 4).ok_or("malformed accessor")?;
    let float = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    Ok(data.chunks_exact(N * 4).map(|c| std::array::from_fn(|i| float(&c[i * 4..]))).collect())
}

/// What one texel holds: linear colour, then metalness and roughness.
type Surface = [f32; 5];

/// Where a part's unwrapped vertices go: the vertex each stands for in the part as it is written on
/// its own, and that vertex list for the few no unwrapped triangle uses.
pub(crate) struct PartOrder {
    /// Per unwrapped vertex, its number in the separate part; `None` for a copy made by a UV seam.
    first: Vec<Option<u32>>,
    alone: Vec<([f32; 3], [f32; 3])>,
    targets: Vec<Target>,
    /// Loaded weights: of the separate part, then of the unwrapped one.
    pub(crate) loaded: Option<[(Vec<u16>, Vec<f32>); 2]>,
    /// Per written triangle of the unwrapped part, where it reads its image.
    pub(crate) sources: Vec<Source>,
}

impl PartOrder {
    pub(crate) fn new(alone: &[PackedGlbPrim], unwrapped: &[PackedGlbPrim], targets: Vec<Target>) -> Self {
        let mut number: HashMap<(u32, u32), u32> = HashMap::new();
        let mut start = 0;
        for prim in alone {
            number.extend(prim.corners.iter().zip(&prim.indices).map(|(&c, &i)| (c, start + i)));
            start += prim.positions.len() as u32;
        }
        let mut taken = vec![false; start as usize];
        let mut first = Vec::new();
        for prim in unwrapped {
            let base = first.len();
            first.resize(base + prim.positions.len(), None);
            for (corner, &i) in prim.corners.iter().zip(&prim.indices) {
                let slot = &mut first[base + i as usize];
                if let (None, Some(&n)) = (*slot, number.get(corner)) {
                    if !std::mem::replace(&mut taken[n as usize], true) {
                        *slot = Some(n);
                    }
                }
            }
        }
        let alone = alone.iter().flat_map(|p| p.positions.iter().copied().zip(p.normals.iter().copied())).collect();
        Self { first, alone, targets, loaded: None, sources: Vec::new() }
    }
}

/// The joined geometry while it is collected.
#[derive(Default)]
struct Joined {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    surfaces: Vec<Surface>,
    joints: Vec<u16>,
    weights: Vec<f32>,
    indices: Vec<u32>,
    /// Per triangle; shorter when the last ones have no image.
    sources: Vec<Source>,
    images: Vec<Picture>,
}

/// Replace the mesh nodes named in `weights` with one node called `name` that holds them all.
/// `json` is a scene as the exporter wrote it: flat, before a skeleton or markers are added.
pub(crate) fn join_parts(
    json: &mut Value,
    bin: &mut Vec<u8>,
    name: &str,
    opts: &GameReady,
    orders: &HashMap<&str, PartOrder>,
    images: &[Texture],
    weights: &WeightsOf<'_>,
) -> Result<(), String> {
    let nodes = json["nodes"].as_array().cloned().unwrap_or_default();
    let mut kept = Vec::new();
    let mut out = Joined::default();
    let mut double_sided = false;
    let mut joined_parts: Vec<(String, usize)> = Vec::new();
    for node in nodes {
        let part = node["name"].as_str().unwrap_or_default();
        let mesh = node["mesh"].as_u64().map(|m| json["meshes"][m as usize].clone());
        let prims = mesh.as_ref().and_then(|m| m["primitives"].as_array()).cloned().unwrap_or_default();
        let mut taken = false;
        for prim in prims {
            let attr = &prim["attributes"];
            let positions = read_floats::<3>(json, bin, &attr["POSITION"])?;
            let Some((joints, w)) = weights(part, &positions)? else { break };
            taken = true;
            let base = out.positions.len() as u32;
            let material = &json["materials"][prim["material"].as_u64().unwrap_or(u64::MAX) as usize];
            double_sided |= material["doubleSided"] == true;
            let surface = material_surface(material);
            let colors = if attr["COLOR_0"].is_null() { Vec::new() } else { read::<8>(json, bin, &attr["COLOR_0"])? };
            out.surfaces.extend((0..positions.len()).map(|i| {
                let mut s = surface;
                if let Some(c) = colors.get(i) {
                    for k in 0..3 {
                        s[k] *= f32::from(u16::from_le_bytes([c[2 * k], c[2 * k + 1]])) / 65535.0;
                    }
                }
                s
            }));
            out.normals.extend(read_floats::<3>(json, bin, &attr["NORMAL"])?);
            out.uvs.extend(read_floats::<2>(json, bin, &attr["TEXCOORD_0"])?);
            let short = json["accessors"][prim["indices"].as_u64().unwrap_or(u64::MAX) as usize]["componentType"] == 5123;
            if short {
                out.indices.extend(read::<2>(json, bin, &prim["indices"])?.into_iter().map(|b| base + u32::from(u16::from_le_bytes(b))));
            } else {
                out.indices.extend(read::<4>(json, bin, &prim["indices"])?.into_iter().map(|b| base + u32::from_le_bytes(b)));
            }
            out.positions.extend(positions);
            out.joints.extend(joints);
            out.weights.extend(w);
        }
        if taken {
            joined_parts.push((part.to_string(), out.positions.len()));
        } else {
            kept.push(node);
        }
    }
    if out.indices.is_empty() {
        return Err("game-ready: the bound parts have no triangles".into());
    }
    let targets = reorder(&mut out, &joined_parts, orders, weights)?;
    out.images = images.iter().map(Picture::decode).collect::<Result<_, _>>()?;
    keep_only(json, bin, kept)?;
    let mesh = write_joined(json, bin, name, opts, &out, double_sided);
    write_targets(json, bin, mesh, &[out.positions.len()], &targets);
    Ok(())
}

/// Put the vertices in the order of the separate parts, seam copies last, and gather the morph
/// targets of all parts over them. `parts` are names with the end of their vertices.
fn reorder(
    m: &mut Joined,
    parts: &[(String, usize)],
    orders: &HashMap<&str, PartOrder>,
    weights: &WeightsOf<'_>,
) -> Result<Vec<Target>, String> {
    let order = |name: &str| orders.get(name).ok_or("game-ready: a joined part has no vertex order");
    let mut total = 0;
    for (name, _) in parts {
        total += order(name)?.alone.len();
    }
    let mut place = Vec::with_capacity(m.positions.len());
    let mut out = Joined {
        positions: vec![[0.0; 3]; total],
        normals: vec![[0.0; 3]; total],
        uvs: vec![[0.0; 2]; total],
        surfaces: vec![[0.0; 5]; total],
        joints: vec![0; total * 4],
        weights: vec![0.0; total * 4],
        ..Joined::default()
    };
    let mut base = 0;
    for (name, end) in parts {
        let order = order(name)?;
        if place.len() + order.first.len() != *end {
            return Err(format!("game-ready: part '{name}' was written with another vertex count than planned"));
        }
        if let Some([_, (joints, w)]) = &order.loaded {
            m.joints[place.len() * 4..end * 4].copy_from_slice(joints);
            m.weights[place.len() * 4..end * 4].copy_from_slice(w);
        }
        out.sources.extend_from_slice(&order.sources);
        // Vertices of the separate part that no triangle uses still hold their number.
        let positions: Vec<[f32; 3]> = order.alone.iter().map(|v| v.0).collect();
        let own = match &order.loaded {
            Some([alone, _]) => Some(alone.clone()),
            None => weights(name, &positions)?,
        };
        if let Some((joints, w)) = own {
            out.joints[base * 4..][..joints.len()].copy_from_slice(&joints);
            out.weights[base * 4..][..w.len()].copy_from_slice(&w);
        }
        for (i, v) in order.alone.iter().enumerate() {
            (out.positions[base + i], out.normals[base + i]) = *v;
        }
        for first in &order.first {
            place.push(match first {
                Some(n) => base + *n as usize,
                None => {
                    total += 1;
                    total - 1
                }
            });
        }
        base += order.alone.len();
    }
    out.positions.resize(total, [0.0; 3]);
    out.normals.resize(total, [0.0; 3]);
    out.uvs.resize(total, [0.0; 2]);
    out.surfaces.resize(total, [0.0; 5]);
    out.joints.resize(total * 4, 0);
    out.weights.resize(total * 4, 0.0);
    for (from, &to) in place.iter().enumerate() {
        out.positions[to] = m.positions[from];
        out.normals[to] = m.normals[from];
        out.uvs[to] = m.uvs[from];
        out.surfaces[to] = m.surfaces[from];
        out.joints[to * 4..to * 4 + 4].copy_from_slice(&m.joints[from * 4..from * 4 + 4]);
        out.weights[to * 4..to * 4 + 4].copy_from_slice(&m.weights[from * 4..from * 4 + 4]);
    }
    out.indices = m.indices.iter().map(|&i| place[i as usize] as u32).collect();
    let mut targets: Vec<Target> = Vec::new();
    let mut from = 0;
    for (name, end) in parts {
        for t in &order(name)?.targets {
            let at = targets.iter().position(|o| o.name == t.name).unwrap_or_else(|| {
                targets.push(Target { name: t.name.clone(), rank: t.rank, positions: vec![[0.0; 3]; total], normals: vec![[0.0; 3]; total] });
                targets.len() - 1
            });
            for (i, &to) in place[from..*end].iter().enumerate() {
                targets[at].positions[to] = t.positions[i];
                targets[at].normals[to] = t.normals[i];
            }
        }
        from = *end;
    }
    targets.sort_by_key(|t| t.rank);
    *m = out;
    Ok(targets)
}

fn material_surface(material: &Value) -> Surface {
    let pbr = &material["pbrMetallicRoughness"];
    let num = |v: &Value, or: f64| v.as_f64().unwrap_or(or) as f32;
    // A mesh with no materials is written without one: glTF's default is white, fully metallic
    // and rough.
    [
        num(&pbr["baseColorFactor"][0], 1.0),
        num(&pbr["baseColorFactor"][1], 1.0),
        num(&pbr["baseColorFactor"][2], 1.0),
        num(&pbr["metallicFactor"], 1.0),
        num(&pbr["roughnessFactor"], 1.0),
    ]
}

/// Keep `nodes` with their meshes, materials and buffer data, and drop everything else.
fn keep_only(json: &mut Value, bin: &mut Vec<u8>, mut nodes: Vec<Value>) -> Result<(), String> {
    let old = json.clone();
    let old_bin = std::mem::take(bin);
    let mut views: BTreeMap<u64, usize> = BTreeMap::new();
    let mut accessors: BTreeMap<u64, usize> = BTreeMap::new();
    let mut materials: BTreeMap<u64, usize> = BTreeMap::new();
    let mut meshes: BTreeMap<u64, usize> = BTreeMap::new();
    for key in ["meshes", "materials", "accessors", "bufferViews"] {
        json[key] = json!([]);
    }
    let mut keep_view = |json: &mut Value, bin: &mut Vec<u8>, slot: &mut Value| -> Result<(), String> {
        let Some(id) = slot.as_u64() else { return Ok(()) };
        if let Some(done) = views.get(&id) {
            *slot = json!(done);
        } else {
            let mut view = old["bufferViews"][id as usize].clone();
            let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
            let len = view["byteLength"].as_u64().ok_or("malformed bufferView")? as usize;
            while bin.len() % 4 != 0 {
                bin.push(0);
            }
            view["byteOffset"] = json!(bin.len());
            bin.extend_from_slice(old_bin.get(at..at + len).ok_or("malformed bufferView")?);
            let next = push(json, "bufferViews", view);
            views.insert(id, next);
            *slot = json!(next);
        }
        Ok(())
    };
    for node in &mut nodes {
        let Some(id) = node["mesh"].as_u64() else { continue };
        if let Some(done) = meshes.get(&id) {
            node["mesh"] = json!(done);
        } else {
            let mut mesh = old["meshes"][id as usize].clone();
            for prim in mesh["primitives"].as_array_mut().into_iter().flatten() {
                if let Some(m) = prim["material"].as_u64() {
                    let next = *materials
                        .entry(m)
                        .or_insert_with(|| push(json, "materials", old["materials"][m as usize].clone()));
                    prim["material"] = json!(next);
                }
                let mut slots: Vec<&mut Value> = Vec::new();
                let prim = prim.as_object_mut().ok_or("malformed primitive")?;
                for (key, value) in prim.iter_mut() {
                    match key.as_str() {
                        "indices" => slots.push(value),
                        "attributes" => slots.extend(value.as_object_mut().into_iter().flat_map(|a| a.values_mut())),
                        _ => {}
                    }
                }
                for slot in slots {
                    let id = slot.as_u64().ok_or("malformed primitive")?;
                    if let Some(done) = accessors.get(&id) {
                        *slot = json!(done);
                    } else {
                        let mut acc = old["accessors"][id as usize].clone();
                        keep_view(json, bin, &mut acc["bufferView"])?;
                        let next = push(json, "accessors", acc);
                        accessors.insert(id, next);
                        *slot = json!(next);
                    }
                }
            }
            let next = push(json, "meshes", mesh);
            meshes.insert(id, next);
            node["mesh"] = json!(next);
        }
    }
    // Images of the joined parts are in the atlas now; those of the other parts stay.
    for key in ["textures", "images", "samplers"] {
        json.as_object_mut().ok_or("malformed glTF")?.remove(key);
    }
    let mut kept: [BTreeMap<u64, usize>; 3] = Default::default();
    let mut materials = json["materials"].take();
    for material in materials.as_array_mut().into_iter().flatten() {
        for path in ["/pbrMetallicRoughness/baseColorTexture/index", "/emissiveTexture/index"] {
            let Some(slot) = material.pointer_mut(path) else { continue };
            let id = slot.as_u64().ok_or("malformed texture")?;
            if let Some(done) = kept[0].get(&id) {
                *slot = json!(done);
                continue;
            }
            let mut texture = old["textures"][id as usize].clone();
            for (i, key, list) in [(1, "source", "images"), (2, "sampler", "samplers")] {
                let Some(from) = texture[key].as_u64() else { continue };
                let next = if let Some(done) = kept[i].get(&from) {
                    *done
                } else {
                    let mut item = old[list][from as usize].clone();
                    if list == "images" {
                        keep_view(json, bin, &mut item["bufferView"])?;
                    }
                    let next = push(json, list, item);
                    kept[i].insert(from, next);
                    next
                };
                texture[key] = json!(next);
            }
            texture.as_object_mut().ok_or("malformed texture")?.retain(|_, v| !v.is_null());
            let next = push(json, "textures", texture);
            kept[0].insert(id, next);
            *slot = json!(next);
        }
    }
    json["materials"] = materials;
    json["scenes"][0]["nodes"] = json!((0..nodes.len()).collect::<Vec<_>>());
    json["nodes"] = json!(nodes);
    Ok(())
}

fn write_joined(json: &mut Value, bin: &mut Vec<u8>, name: &str, opts: &GameReady, m: &Joined, double_sided: bool) -> usize {
    const VERTICES: Option<u32> = Some(34962);
    let count = m.positions.len();
    let wide = |v: &[f32]| floats(v.iter().copied().map(f64::from));
    let position = accessor(json, bin, &wide(m.positions.as_flattened()), 5126, count, "VEC3", VERTICES);
    let bound = |pick: fn(f32, f32) -> f32, from: f32| {
        m.positions.iter().fold([from; 3], |b, p| std::array::from_fn(|i| pick(b[i], p[i])))
    };
    json["accessors"][position]["min"] = json!(bound(f32::min, f32::INFINITY));
    json["accessors"][position]["max"] = json!(bound(f32::max, f32::NEG_INFINITY));
    let normal = accessor(json, bin, &wide(m.normals.as_flattened()), 5126, count, "VEC3", VERTICES);
    let uv = accessor(json, bin, &wide(m.uvs.as_flattened()), 5126, count, "VEC2", VERTICES);
    let joint_bytes: Vec<u8> = m.joints.iter().flat_map(|j| j.to_le_bytes()).collect();
    let joints = accessor(json, bin, &joint_bytes, 5123, count, "VEC4", VERTICES);
    let weights = accessor(json, bin, &wide(&m.weights), 5126, count, "VEC4", VERTICES);
    // 65535 is the primitive-restart value, so it is never a 16-bit index.
    let (index_bytes, kind): (Vec<u8>, u32) = if count <= usize::from(u16::MAX) {
        (m.indices.iter().flat_map(|&i| (i as u16).to_le_bytes()).collect(), 5123)
    } else {
        (m.indices.iter().flat_map(|i| i.to_le_bytes()).collect(), 5125)
    };
    let indices = accessor(json, bin, &index_bytes, kind, m.indices.len(), "SCALAR", Some(34963));

    let size = opts.atlas_size as usize;
    let atlas = bake(m, size);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let color: Vec<u8> = atlas.iter().flat_map(|s| [s[0], s[1], s[2]].map(|c| byte(linear_to_srgb(c)))).collect();
    let texture = |json: &mut Value, bin: &mut Vec<u8>, label: &str, rgb: Vec<u8>| -> usize {
        let png = crate::render::encode_rgb_png(size, size, rgb);
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let view = push(json, "bufferViews", json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": png.len()}));
        bin.extend_from_slice(&png);
        let image = push(json, "images", json!({"name": label, "bufferView": view, "mimeType": "image/png"}));
        // Trilinear filtering, clamped at the border. Pictures that were all drawn unfiltered stay so.
        let hard = !m.images.is_empty() && m.images.iter().all(|i| i.nearest);
        let [mag, min] = if hard { [9728, 9984] } else { [9729, 9987] };
        let sampler = push(json, "samplers", json!({"magFilter": mag, "minFilter": min, "wrapS": 33071, "wrapT": 33071}));
        push(json, "textures", json!({"source": image, "sampler": sampler}))
    };
    let color = texture(json, bin, &format!("{name}_color"), color);
    let mut pbr = json!({"baseColorTexture": {"index": color}});
    if opts.roughness_map {
        let map: Vec<u8> = atlas.iter().flat_map(|s| [255, byte(s[4]), byte(s[3])]).collect();
        let map = texture(json, bin, &format!("{name}_metallic_roughness"), map);
        pbr["metallicRoughnessTexture"] = json!({"index": map});
        pbr["metallicFactor"] = json!(1.0);
        pbr["roughnessFactor"] = json!(1.0);
    } else {
        let [metallic, roughness] = mean_metal_rough(m);
        pbr["metallicFactor"] = json!(metallic);
        pbr["roughnessFactor"] = json!(roughness);
    }
    let mut material = json!({"name": name, "pbrMetallicRoughness": pbr});
    if double_sided {
        material["doubleSided"] = json!(true);
    }
    let material = push(json, "materials", material);
    let mesh = push(
        json,
        "meshes",
        json!({"name": name, "primitives": [{
            "attributes": {"POSITION": position, "NORMAL": normal, "TEXCOORD_0": uv, "JOINTS_0": joints, "WEIGHTS_0": weights},
            "indices": indices, "material": material, "mode": 4
        }]}),
    );
    let node = push(json, "nodes", json!({"name": name, "mesh": mesh}));
    push(&mut json["scenes"][0], "nodes", json!(node));
    mesh
}

/// Metalness and roughness averaged over the surface.
fn mean_metal_rough(m: &Joined) -> [f32; 2] {
    let mut sum = [0.0f64; 3];
    for t in m.indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|i| m.positions[t[i] as usize].map(f64::from));
        let (u, v): ([f64; 3], [f64; 3]) = (std::array::from_fn(|i| b[i] - a[i]), std::array::from_fn(|i| c[i] - a[i]));
        let cross = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let area = cross.iter().map(|x| x * x).sum::<f64>().sqrt();
        let s = m.surfaces[t[0] as usize];
        sum[0] += area * f64::from(s[3]);
        sum[1] += area * f64::from(s[4]);
        sum[2] += area;
    }
    let mean = |v: f64| ((v / sum[2].max(1e-30)) * 1e4).round() as f32 / 1e4;
    [mean(sum[0]), mean(sum[1])]
}

/// Draw the joined triangles in texture space, then give every texel left over the value of the
/// nearest island, so filtering and mipmaps never pick up a background colour.
fn bake(m: &Joined, size: usize) -> Vec<Surface> {
    let mut texels: Vec<Option<Surface>> = vec![None; size * size];
    // The image a triangle reads and its corners in that image's pixels.
    let source = |t: usize| -> Option<(&Picture, [[f32; 2]; 3])> {
        let (image, uvs) = (*m.sources.get(t)?)?;
        let picture = &m.images[image];
        Some((picture, uvs.map(|uv| std::array::from_fn(|c| uv[c] * picture.size[c] as f32))))
    };
    let tint = |mut surface: Surface, color: [f32; 3]| {
        surface.iter_mut().zip(color).for_each(|(s, c)| *s *= c);
        surface
    };
    for (n, t) in m.indices.chunks_exact(3).enumerate() {
        let corner = [t[0], t[1], t[2]].map(|i| i as usize);
        let surface = corner.map(|i| m.surfaces[i]);
        let atlas = corner.map(|i| m.uvs[i].map(|c| c * size as f32));
        let source = source(n).map(|(picture, at)| (picture, at, steps(atlas, at)));
        for_texels(atlas, size, 0.0, |at, w| {
            let mut value: Surface = std::array::from_fn(|i| (0..3).map(|c| w[c] * surface[c][i]).sum());
            if let Some((picture, from, step)) = &source {
                let place = std::array::from_fn(|i| (0..3).map(|c| w[c] * from[c][i]).sum());
                value = tint(value, picture.mean(place, *step));
            }
            texels[at] = Some(value);
        });
    }
    // Then the texels only an edge runs through: a thin triangle may hold no texel centre at all.
    for (n, t) in m.indices.chunks_exact(3).enumerate() {
        let source = source(n);
        for (from, to) in [(0, 1), (1, 2), (2, 0)] {
            let (i, j) = (t[from] as usize, t[to] as usize);
            let (a, b) = (m.uvs[i].map(|c| c * size as f32), m.uvs[j].map(|c| c * size as f32));
            let steps = ((b[0] - a[0]).abs().max((b[1] - a[1]).abs()) * 4.0).ceil().clamp(1.0, 4.0 * size as f32);
            for step in 0..=steps as usize {
                let f = step as f32 / steps;
                let at = |k: usize| texel(a[k] + (b[k] - a[k]) * f, size);
                texels[at(1) * size + at(0)]
                    .get_or_insert_with(|| {
                        let value = std::array::from_fn(|k| m.surfaces[i][k] * (1.0 - f) + m.surfaces[j][k] * f);
                        match &source {
                            Some((picture, at)) => {
                                let place = std::array::from_fn(|k| at[from][k] + (at[to][k] - at[from][k]) * f);
                                tint(value, picture.sample(place))
                            }
                            None => value,
                        }
                    });
            }
        }
    }
    let mut front: Vec<usize> = (0..texels.len()).filter(|&i| texels[i].is_some()).collect();
    while !front.is_empty() {
        let mut next = Vec::new();
        for i in front {
            let (x, y) = (i % size, i / size);
            let near = [
                (x > 0).then(|| i - 1),
                (x + 1 < size).then(|| i + 1),
                (y > 0).then(|| i - size),
                (y + 1 < size).then(|| i + size),
            ];
            for n in near.into_iter().flatten() {
                if texels[n].is_none() {
                    texels[n] = texels[i];
                    next.push(n);
                }
            }
        }
        front = next;
    }
    texels.into_iter().map(|t| t.unwrap_or([0.0; 5])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::Vec3;
    use crate::mesh::Material;

    fn colored(mut mesh: PolyMesh, color: [f32; 4]) -> Arc<PolyMesh> {
        mesh.materials = vec![Material { color, ..Material::default() }];
        for f in &mut mesh.faces {
            f.mat_id = 0;
        }
        Arc::new(mesh)
    }

    /// A strip climbing three turns: flattened in one piece it runs over itself.
    fn helix() -> PolyMesh {
        let mut mesh = PolyMesh::new();
        for i in 0..=96 {
            let (s, c) = (f64::from(i) * std::f64::consts::TAU / 32.0).sin_cos();
            for r in [1.0, 1.4] {
                mesh.verts.push(Vec3::new(r * c, r * s, f64::from(i) * 0.01));
            }
        }
        for i in 0..96 {
            mesh.add_face([2 * i, 2 * i + 1, 2 * i + 3, 2 * i + 2], 0, None);
        }
        mesh
    }

    #[test]
    fn an_island_that_runs_over_itself_is_cut() {
        let mut whole = helix();
        let faces = whole.faces.len();
        crate::uv::unwrap_seams(&mut whole, &vec![0; faces], None, 0.005).unwrap();
        assert!(!overlapping_islands(&whole).is_empty(), "the helix must overlap for this test to mean anything");

        let mut part = Arc::new(helix());
        unwrap_together(&mut [("spring", &mut part)], &GameReady::default()).unwrap();
        assert!(overlapping_islands(&part).is_empty());
        assert_eq!(part.faces.len(), faces);
    }

    #[test]
    fn every_point_of_a_triangle_reads_its_own_colour() {
        // Two touching squares and a sliver far thinner than a texel.
        let quad = |x0: f32, x1: f32, h: f32| [[x0, 0.1], [x1, 0.1], [x1, 0.1 + h], [x0, 0.1 + h]];
        let mut m = Joined::default();
        for (corners, surface) in [
            (quad(0.1, 0.4, 0.3), [1.0, 0.0, 0.0, 0.0, 0.2]),
            (quad(0.5, 0.9, 0.3), [0.0, 1.0, 0.0, 1.0, 0.8]),
            (quad(0.5, 0.9, 0.0001).map(|[x, y]| [x, y + 0.5]), [0.0, 0.0, 1.0, 0.5, 0.5]),
        ] {
            let base = m.uvs.len() as u32;
            m.uvs.extend(corners);
            m.surfaces.extend([surface; 4]);
            m.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
        }
        let size = 64;
        let atlas = bake(&m, size);
        // Interpolating a constant rounds in the last bits.
        let same = |a: &Surface, b: &Surface| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5);
        for t in m.indices.chunks_exact(3) {
            for i in 0..=20 {
                for j in 0..=(20 - i) {
                    let w = [i as f32 / 20.0, j as f32 / 20.0, (20 - i - j) as f32 / 20.0];
                    let at = |k: usize| (0..3).map(|c| w[c] * m.uvs[t[c] as usize][k]).sum::<f32>() * size as f32;
                    let got = atlas[texel(at(1), size) * size + texel(at(0), size)];
                    assert!(same(&got, &m.surfaces[t[0] as usize]), "{got:?}");
                }
            }
        }
        // No texel keeps a background value.
        assert!(atlas.iter().all(|s| m.surfaces.iter().any(|want| same(s, want))));
    }

    #[test]
    fn what_a_colour_atlas_cannot_hold_is_refused() {
        let tri = || {
            let mut mesh = PolyMesh::new();
            mesh.verts = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
            mesh.add_face(vec![0, 1, 2], 0, None);
            mesh
        };
        let mut glass = colored(tri(), [1.0, 1.0, 1.0, 0.5]);
        let e = unwrap_together(&mut [("visor", &mut glass)], &GameReady::default()).unwrap_err();
        assert!(e.contains("'visor'") && e.contains("transparency"), "{e}");
        let mut solid = colored(tri(), [1.0, 0.0, 0.0, 1.0]);
        assert!(unwrap_together(&mut [("visor", &mut solid)], &GameReady::default()).is_ok());
        assert!(unwrap_together(&mut [], &GameReady::default()).is_err());
        for size in [0, 32, 1000, 4096] {
            assert!(GameReady { atlas_size: size, ..GameReady::default() }.validate().is_err(), "{size}");
        }
    }
}
