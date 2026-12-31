//! Shot materials baked into a model's own images, so that a game shows what the shot does.
//!
//! The `.glb` is edited rather than written anew: its nodes, normals, skins, clips and untouched
//! materials stay as they are. Only primitives with a cooked material get new UVs and images.

use crate::math::{add, cross, dot, len, norm, scale, sub, V3};
use crate::shot::Shot;
use crate::skin::{Glb, M4};
use crate::{load_scene_as, tri_tangent, AlphaMode, Mat, Part, Renderer, Scene, Sub, View};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::ImageEncoder;
use sculta_core::uv::unwrap_lscm;
use sculta_core::{Material, PolyMesh};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use texturecraft_geom::glam::{Vec2, Vec3};
use texturecraft_geom::{Mesh, UvGBuffer};
use texturecraft_texel::DilationMap;

/// Smooth, and never past the border, where charts may lie.
const SAMPLER: [u32; 4] = [9729, 9987, 33071, 33071];

/// A model written by [`cook`].
pub struct Cooked {
    pub file: PathBuf,
    pub materials: Vec<CookedMaterial>,
    /// What the images cannot show.
    pub notes: Vec<String>,
}

pub struct CookedMaterial {
    pub name: String,
    /// Metres across one texel.
    pub texel: f32,
}

/// Write each of the shot's models to the folder `dir`, the look `materials` gives them at the
/// first frame baked into images `size` pixels wide.
pub fn cook(shot: &Shot, root: &Path, dir: &Path, size: u32) -> Result<Vec<Cooked>, String> {
    if !(64..=8192).contains(&size) {
        return Err(format!("cooked images can be 64 to 8192 pixels wide, not {size}"));
    }
    let scene = load_scene_as(shot, root, true)?;
    let baker = Baker::new(shot, &scene, size);
    std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let (mut out, mut names): (Vec<Cooked>, Vec<(PathBuf, usize)>) = Default::default();
    let (mut first_part, mut first_mat) = (0, 0);
    for m in &shot.models {
        let path = root.join(&m.glb);
        let fail = |e: String| format!("{}: {e}", path.display());
        let bytes = std::fs::read(&path).map_err(|e| fail(e.to_string()))?;
        let glb = Glb::parse(&bytes).map_err(fail)?;
        let nodes = drawn_nodes(&glb).map_err(fail)?;
        let mats = glb.json["materials"].as_array().map_or(0, Vec::len).max(1);
        let model = Model { glb, nodes, first_part, first_mat };
        (first_part, first_mat) = (first_part + model.nodes.len(), first_mat + mats);
        // One file has one look: where it stands first decides.
        if let Some((_, at)) = names.iter().find(|(p, _)| *p == path) {
            let note = "the shot has this model more than once; the first is the one cooked".to_string();
            if !out[*at].notes.contains(&note) {
                out[*at].notes.push(note);
            }
            continue;
        }
        let file = dir.join(path.file_name().ok_or_else(|| fail("no file name".into()))?);
        if out.iter().any(|c| c.file == file) {
            return Err(fail(format!("two models would be written to {}", file.display())));
        }
        if file.canonicalize().is_ok_and(|f| path.canonicalize().is_ok_and(|p| p == f)) {
            return Err(fail("cooking would replace the model itself; choose another folder".into()));
        }
        let (glb, cooked) = model.cook(&baker, file).map_err(fail)?;
        std::fs::write(&cooked.file, glb).map_err(|e| format!("{}: {e}", cooked.file.display()))?;
        names.push((path, out.len()));
        out.push(cooked);
    }
    Ok(out)
}

/// The nodes the loader makes parts of, in its order.
fn drawn_nodes(glb: &Glb) -> Result<Vec<usize>, String> {
    let required = glb.json["extensionsRequired"].as_array().into_iter().flatten().filter_map(Value::as_str);
    if let Some(packed) = required.into_iter().find(|e| e.contains("draco") || e.contains("meshopt")) {
        return Err(format!("the model is compressed ({packed}); export it without"));
    }
    let mut out = Vec::new();
    for (i, node) in glb.json["nodes"].as_array().into_iter().flatten().enumerate() {
        let Some(mesh) = node["mesh"].as_u64() else { continue };
        let mut tris = 0;
        for prim in glb.get("meshes", mesh as usize)?["primitives"].as_array().into_iter().flatten() {
            tris += triangles(glb, prim)?.len();
        }
        if tris > 0 {
            out.push(i);
        }
    }
    Ok(out)
}

/// The vertices of a primitive's triangles as the loader reads them: none for lines and strips.
fn triangles(glb: &Glb, prim: &Value) -> Result<Vec<[u32; 3]>, String> {
    let Some(pos) = prim["attributes"]["POSITION"].as_u64().filter(|_| prim["mode"].as_u64().unwrap_or(4) == 4) else {
        return Ok(Vec::new());
    };
    let all = match prim["indices"].as_u64() {
        Some(a) => glb.indices(a as usize)?,
        None => (0..glb.get("accessors", pos as usize)?["count"].as_u64().unwrap_or(0) as u32).collect(),
    };
    Ok(all.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect())
}

/// Shades the surfaces of the scene from right above them.
struct Baker<'a> {
    draw: Renderer<'a>,
    look: crate::Look,
    sub: Sub,
    size: u32,
}

/// What a material looks like, one entry a texel.
struct Baked {
    images: Vec<(&'static str, Vec<u8>)>,
    /// How strong the brightest glow is.
    glow: f32,
    texel: f32,
    /// New UVs, V up, for the corners of each triangle cooked.
    uvs: Vec<[[f32; 2]; 3]>,
}

impl<'a> Baker<'a> {
    fn new(shot: &'a Shot, scene: &'a Scene, size: u32) -> Self {
        let f = shot.frames[0] as f32;
        let mut draw = Renderer::bare(shot, scene);
        // Stains lie on the set, wherever a model stands.
        draw.decals.clear();
        let view = View { eye: [0.0; 3], right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fwd: [0.0, 0.0, -1.0], focal: 1.0, near: 0.0, far: f32::MAX, cx: 0.0, cy: 0.0 };
        let sub = Sub { view, xf: draw.part_xforms(f), seen: Vec::new(), puffs: Vec::new(), bent: None, bend: Vec::new() };
        Baker { look: draw.look_at(f), draw, sub, size }
    }

    /// Bake material `mat` over the triangles `tris` (part and triangle), its only ones.
    fn bake(&self, mat: &Mat, tris: &[(usize, usize)]) -> Result<Baked, String> {
        let size = self.size;
        let scene = self.draw.scene;
        let uvs = unwrap(scene, tris, size)?;
        let mesh = flat_mesh(scene, tris, &uvs)?;
        let at = UvGBuffer::try_new(&mesh, 0, size, size).map_err(|e| e.to_string())?;
        // Metres a texel, and which way the image's up points, per triangle.
        let sides: Vec<(f32, f32)> = tris
            .iter()
            .zip(&uvs)
            .map(|(&(pi, ti), uv)| {
                let (c, n) = (&scene.parts[pi].pos[3 * ti..3 * ti + 3], &scene.parts[pi].nrm[3 * ti..3 * ti + 3]);
                // A mirrored node turns the winding round, but not the side that faces out.
                let wound = norm(cross(sub(c[1], c[0]), sub(c[2], c[0])));
                let out = if dot(wound, add(add(n[0], n[1]), n[2])) < 0.0 { scale(wound, -1.0) } else { wound };
                let (_, w, density) = tri_tangent(c, uv, out);
                (self.sub.xf[pi].scale / (density * size as f32).max(1e-9), w)
            })
            .collect();

        let n = (size * size) as usize;
        let mut spots = vec![Spot::default(); n];
        let threads = std::thread::available_parallelism().map_or(1, |t| t.get());
        let band = n.div_ceil(threads * 4).max(1);
        let next = std::sync::Mutex::new(spots.chunks_mut(band).enumerate());
        std::thread::scope(|s| {
            for _ in 0..threads {
                s.spawn(|| while let Some((b, chunk)) = next.lock().ok().and_then(|mut n| n.next()) {
                    for (k, spot) in chunk.iter_mut().enumerate() {
                        let i = b * band + k;
                        if !at.covered(i) {
                            continue;
                        }
                        let (t, Some(on)) = (at.tri[i] as usize, at.surface(&mesh, i)) else { continue };
                        *spot = self.spot(mat, tris[t], at.bary[i], sides[t], on.tangent.truncate().to_array());
                    }
                });
            }
        });

        // Empty texels take the nearest colour, so that none of them shows in small mip levels.
        let spread = DilationMap::new(&at.coverage_mask(), size, size, None);
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let png = |of: &dyn Fn(&Spot) -> [f32; 3], alpha: bool| -> Result<Vec<u8>, String> {
            let per = if alpha { 4 } else { 3 };
            let mut px: Vec<u8> = Vec::with_capacity(n * per);
            for s in &spots {
                px.extend(of(s).map(byte));
                if alpha {
                    px.push(byte(s.alpha));
                }
            }
            spread.apply(&mut px, per);
            let kind = if alpha { image::ExtendedColorType::Rgba8 } else { image::ExtendedColorType::Rgb8 };
            let mut out = Vec::new();
            PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive).write_image(&px, size, size, kind).map_err(|e| e.to_string())?;
            Ok(out)
        };
        let mut images = vec![
            ("basecolor", png(&|s| s.base.map(linear_to_srgb), mat.alpha_map().is_some())?),
            ("orm", png(&|s| s.orm, false)?),
        ];
        // Bumps too faint for 8 bits are none.
        if spots.iter().any(|s| s.normal[2] < 0.99999) {
            images.push(("normal", png(&|s| s.normal.map(|c| 0.5 + 0.5 * c), false)?));
        }
        let mut glow = 0.0;
        if mat.emissive != [0.0; 3] && (mat.emissive_map.is_some() || mat.tiles.iter().any(|t| t.1.glow.is_some())) {
            glow = spots.iter().flat_map(|s| s.glow).fold(0.0, f32::max);
            if glow > 0.0 {
                images.push(("emissive", png(&|s| s.glow.map(|c| linear_to_srgb(c / glow)), false)?));
            }
        }
        let areas: (f32, f32) = tris.iter().zip(&uvs).zip(&sides).fold((0.0, 0.0), |sum, ((_, uv), side)| {
            let used = 0.5 * ((uv[1][0] - uv[0][0]) * (uv[2][1] - uv[0][1]) - (uv[1][1] - uv[0][1]) * (uv[2][0] - uv[0][0])).abs();
            (sum.0 + used * side.0 * side.0, sum.1 + used)
        });
        Ok(Baked { images, glow, texel: (areas.0 / areas.1.max(1e-12)).sqrt(), uvs })
    }

    /// The surface at `bary` of a triangle, whose texels are `texel` metres wide.
    fn spot(&self, mat: &Mat, (pi, ti): (usize, usize), bary: [f32; 2], (texel, side): (f32, f32), tangent: V3) -> Spot {
        let part = &self.draw.scene.parts[pi];
        let xf = &self.sub.xf[pi];
        let (k, w) = (3 * ti, [1.0 - bary[0] - bary[1], bary[0], bary[1]]);
        let mix = |v: &[V3]| add(add(scale(v[k], w[0]), scale(v[k + 1], w[1])), scale(v[k + 2], w[2]));
        let smooth = self.draw.unbumped(&self.sub, pi, ti, bary);
        // From one texel above, a pixel of this view is as wide as the texel.
        let view = View { eye: add(xf.point(mix(&part.pos)), scale(smooth, texel)), ..self.sub.view };
        let (_, n, surf) = self.draw.spot(&view, &self.sub, &self.look, pi, ti, bary, bary, scale(smooth, -1.0));
        let t = norm(xf.dir(tangent));
        let b = scale(cross(smooth, t), side);
        let uv = crate::mix_uv([part.uv[k], part.uv[k + 1], part.uv[k + 2]], w);
        let alpha = mat.alpha_map().map_or(1.0, |a| {
            let texels = part.uv_density[ti] * a.width() as f32 * texel;
            a.sample(uv, texels.max(1e-6).log2())[0]
        });
        Spot {
            base: surf.base,
            alpha,
            orm: [surf.ao, surf.roughness, surf.metallic],
            normal: norm([dot(n, t), dot(n, b), dot(n, smooth).max(0.05)]),
            glow: self.draw.emission(&view, &self.sub, &self.look, pi, ti, bary),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Spot {
    /// Linear.
    base: V3,
    alpha: f32,
    orm: V3,
    /// Along the image's right and up, and out of the surface.
    normal: V3,
    glow: V3,
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 { 12.92 * c } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// A place of its own in one image, V up, for every triangle.
fn unwrap(scene: &Scene, tris: &[(usize, usize)], size: u32) -> Result<Vec<[[f32; 2]; 3]>, String> {
    let mut mesh = PolyMesh::new();
    let mut verts: HashMap<(usize, [u32; 3]), usize> = HashMap::new();
    let mut face_of = Vec::with_capacity(tris.len());
    for &(pi, ti) in tris {
        // Adding 0 turns -0 into 0, which is the same place.
        let c = [0, 1, 2].map(|k| scene.parts[pi].pos[3 * ti + k].map(|v| v + 0.0));
        let ids = c.map(|p| *verts.entry((pi, p.map(f32::to_bits))).or_insert_with(|| mesh.add_vert(sculta_core::math::Vec3::new(p[0].into(), p[1].into(), p[2].into()))));
        let flat = len(cross(sub(c[1], c[0]), sub(c[2], c[0]))) < 1e-14 || ids[0] == ids[1] || ids[1] == ids[2] || ids[0] == ids[2];
        face_of.push((!flat).then(|| mesh.add_face(ids.to_vec(), 0, None)));
    }
    mesh.materials.push(Material::default());
    unwrap_lscm(&mut mesh, 45.0, 8.0 / size as f32)?;
    face_of
        .into_iter()
        .map(|f| match f {
            // A sliver without area takes no room.
            None => Ok([[0.0; 2]; 3]),
            Some(f) => <[[f32; 2]; 3]>::try_from(&mesh.faces[f].uvs[..]).map_err(|_| "a face could not be unwrapped".to_string()),
        })
        .collect()
}

/// The triangles with their new UVs, for the tangents an engine will work out from them.
fn flat_mesh(scene: &Scene, tris: &[(usize, usize)], uvs: &[[[f32; 2]; 3]]) -> Result<Mesh, String> {
    let mut seen: HashMap<[u32; 8], u32> = HashMap::new();
    let (mut pos, mut nrm, mut tex, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (&(pi, ti), uv) in tris.iter().zip(uvs) {
        let part = &scene.parts[pi];
        for k in 0..3 {
            let (p, n, t) = (part.pos[3 * ti + k], part.nrm[3 * ti + k], uv[k]);
            let key = [p[0], p[1], p[2], n[0], n[1], n[2], t[0], t[1]].map(f32::to_bits);
            idx.push(*seen.entry(key).or_insert_with(|| {
                pos.push(Vec3::from(p));
                nrm.push(Vec3::from(n));
                tex.push(Vec2::new(t[0], 1.0 - t[1]));
                pos.len() as u32 - 1
            }));
        }
    }
    Mesh::from_parts(pos, Some(nrm), tex, idx, "cooked").map_err(|e| e.to_string())
}

/// One `.glb` of the shot, and where its parts and materials begin in the scene.
struct Model<'a> {
    glb: Glb<'a>,
    nodes: Vec<usize>,
    first_part: usize,
    first_mat: usize,
}

impl Model<'_> {
    fn cook(&self, baker: &Baker, file: PathBuf) -> Result<(Vec<u8>, Cooked), String> {
        let (shot, scene) = (baker.draw.shot, baker.draw.scene);
        let parts = self.first_part..self.first_part + self.nodes.len();
        let mut notes = Vec::new();
        let mut json = self.glb.json.clone();
        // An index into the scene's materials to the triangles that have it.
        let mut wearers: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
        let mut pushed = Vec::with_capacity(self.nodes.len());
        for pi in parts {
            let part: &Part = &scene.parts[pi];
            let out = part.tri_mat.first().and_then(|&m| scene.mats[m as usize].procedural.as_ref()).is_some_and(|p| p.displace > 0.0);
            pushed.push(out);
            for (ti, &m) in part.tri_mat.iter().enumerate() {
                let mat = &scene.mats[m as usize];
                let folder = mat.maps.as_ref().is_some_and(|maps| !maps.tinted);
                // The UVs of a part pushed out are its images' own, so those are baked too.
                if mat.procedural.is_some() || mat.wear.is_some() || !mat.tiles.is_empty() || folder || (out && mat.maps.is_some()) {
                    wearers.entry(m as usize).or_default().push((pi, ti));
                }
            }
        }

        let mut bin = self.glb.bin.to_vec();
        let mut uvs: HashMap<(usize, usize), [[f32; 2]; 3]> = HashMap::new();
        let mut done = Vec::new();
        let no_materials = json["materials"].as_array().is_none_or(Vec::is_empty);
        for (mi, mat) in scene.mats.iter().enumerate().skip(self.first_mat).take(if no_materials { 0 } else { usize::MAX }) {
            let own = mi - self.first_mat;
            let Some(entry) = json["materials"].as_array().and_then(|m| m.get(own)).cloned() else { break };
            let baked = match wearers.get(&mi) {
                Some(tris) => {
                    let baked = baker.bake(mat, tris).map_err(|e| format!("material {}: {e}", mat.name))?;
                    uvs.extend(tris.iter().copied().zip(baked.uvs.iter().copied()));
                    done.push(CookedMaterial { name: mat.name.clone(), texel: baked.texel });
                    Some(baked)
                }
                None => None,
            };
            let Some(o) = shot.materials.get(&mat.name).map(Some).or(baked.as_ref().map(|_| None)) else { continue };
            let entry = patch_material(entry, mat, o, baked.as_ref(), &mut json, &mut bin);
            json["materials"][own] = entry;
            if mat.fade.is_some() {
                notes.push(format!("material {}: `fade` is left out", mat.name));
            }
            if mat.fuzz.is_some() {
                notes.push(format!("material {}: `fuzz` is left out", mat.name));
            }
            if mat.wear.as_ref().is_some_and(|w| w.corners > 0.0) {
                notes.push(format!("material {}: wear in `corners` is left out", mat.name));
            }
        }
        if no_materials && !wearers.is_empty() {
            return Err("its parts have no material to cook".into());
        }

        for (k, &node) in self.nodes.iter().enumerate() {
            let pi = self.first_part + k;
            if pushed[k] || scene.parts[pi].tri_mat.iter().any(|&m| wearers.contains_key(&(m as usize))) {
                let mesh = self.new_mesh(node, pi, scene, pushed[k], &uvs, &mut json, &mut bin).map_err(|e| format!("part {}: {e}", scene.parts[pi].name))?;
                // Nodes that shared a mesh no longer do: each has its own place in the images.
                json["nodes"][node]["mesh"] = push(&mut json, "meshes", mesh).into();
            }
        }
        prune(&mut json, &mut bin);
        Ok((to_glb(&json, bin)?, Cooked { file, materials: done, notes }))
    }

    /// The mesh of `node` with the new UVs, and, if `pushed` out, its corners where they are now.
    #[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
    fn new_mesh(&self, node: usize, pi: usize, scene: &Scene, pushed: bool, uvs: &HashMap<(usize, usize), [[f32; 2]; 3]>, json: &mut Value, bin: &mut Vec<u8>) -> Result<Value, String> {
        let part = &scene.parts[pi];
        let mut mesh = self.glb.get("meshes", self.glb.get("nodes", node)?["mesh"].as_u64().unwrap_or(0) as usize)?.clone();
        let count = mesh["primitives"].as_array().map_or(0, Vec::len);
        // `displace` cuts each triangle in four, twice.
        let pieces = if pushed { 16 } else { 1 };
        let back = if pushed { Some(self.to_node(node)?) } else { None };
        let mut first = 0;
        for i in 0..count {
            let prim = mesh["primitives"][i].take();
            let tris = triangles(&self.glb, &prim)?;
            let here = first..first + tris.len() * pieces;
            first = here.end;
            let cooked = here.clone().next().is_some_and(|ti| uvs.contains_key(&(pi, ti)));
            mesh["primitives"][i] = match &back {
                _ if tris.is_empty() => {
                    if prim["material"].as_u64().is_some_and(|m| uvs.keys().any(|&(p, t)| scene.parts[p].tri_mat[t] as usize == self.first_mat + m as usize)) {
                        return Err("strips and fans of triangles cannot be cooked; export it as plain triangles".into());
                    }
                    prim
                }
                Some(back) => {
                    if prim["targets"].is_array() || prim["attributes"]["JOINTS_0"].is_u64() {
                        return Err("`displace` cannot be cooked into a part with a skin or morph targets".into());
                    }
                    let mut v = Fresh::default();
                    for ti in here {
                        for k in 0..3 {
                            let c = 3 * ti + k;
                            let uv = uvs.get(&(pi, ti)).map_or(part.uv[c], |uv| uv[k]);
                            let col = part.col.get(c).copied().filter(|_| !cooked);
                            v.corner(back.point(part.pos[c]), back.normal(part.nrm[c]), [uv[0], 1.0 - uv[1]], col);
                        }
                    }
                    v.write(prim, json, bin)
                }
                None if !cooked => prim,
                None => {
                    let new: Vec<[[f32; 2]; 3]> = here.map(|ti| uvs.get(&(pi, ti)).copied().unwrap_or_default()).collect();
                    self.split(prim, &tris, &new, json, bin)?
                }
            };
        }
        Ok(mesh)
    }

    /// A primitive with each vertex once per place it has in the new image, all else as it was.
    fn split(&self, mut prim: Value, tris: &[[u32; 3]], uvs: &[[[f32; 2]; 3]], json: &mut Value, bin: &mut Vec<u8>) -> Result<Value, String> {
        let mut seen: HashMap<(u32, [u32; 2]), u32> = HashMap::new();
        let (mut from, mut tex, mut idx) = (Vec::new(), Vec::new(), Vec::new());
        for (tri, uv) in tris.iter().zip(uvs) {
            for (&v, t) in tri.iter().zip(uv) {
                idx.push(*seen.entry((v, t.map(f32::to_bits))).or_insert_with(|| {
                    from.push(v as usize);
                    tex.extend([t[0], 1.0 - t[1]]);
                    from.len() as u32 - 1
                }));
            }
        }
        // Engines work the tangents out again; vertex colours are in the image now.
        let copied = |name: &str| !matches!(name, "TEXCOORD_0" | "TANGENT" | "COLOR_0");
        let mut all = |old: &Value| -> Result<Map<String, Value>, String> {
            let mut new = Map::new();
            for (name, a) in old.as_object().into_iter().flatten().filter(|(n, _)| copied(n)) {
                let a = a.as_u64().ok_or_else(|| format!("bad attribute {name}"))? as usize;
                new.insert(name.clone(), self.pick(a, &from, name == "POSITION", json, bin)?.into());
            }
            Ok(new)
        };
        let mut attributes = all(&prim["attributes"])?;
        let targets = prim["targets"].as_array().into_iter().flatten().map(&mut all).collect::<Result<Vec<_>, _>>()?;
        attributes.insert("TEXCOORD_0".into(), floats(&tex, 2, false, json, bin).into());
        prim["attributes"] = attributes.into();
        if prim["targets"].is_array() {
            prim["targets"] = json!(targets);
        }
        prim["indices"] = indices(&idx, json, bin).into();
        Ok(prim)
    }

    /// A new accessor with the elements `from` of accessor `a`.
    fn pick(&self, a: usize, from: &[usize], bounds: bool, json: &mut Value, bin: &mut Vec<u8>) -> Result<usize, String> {
        let old = self.glb.get("accessors", a)?;
        if old["componentType"].as_u64() == Some(5126) {
            let (v, per) = self.glb.floats(a)?;
            let mut out = Vec::with_capacity(from.len() * per);
            for &i in from {
                out.extend(v.get(i * per..(i + 1) * per).ok_or_else(|| format!("accessor {a} is too short"))?);
            }
            return Ok(floats(&out, per, bounds, json, bin));
        }
        // Whole numbers go over byte by byte.
        let per = match old["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            t => return Err(format!("accessor {a}: type {t:?} is not read")),
        };
        let wide = match old["componentType"].as_u64() {
            Some(5120 | 5121) => per,
            Some(5122 | 5123) => 2 * per,
            _ => 4 * per,
        };
        let view = old["bufferView"].as_u64().filter(|_| old["sparse"].is_null()).ok_or_else(|| format!("accessor {a} is sparse, which is not read here"))?;
        let view = self.glb.get("bufferViews", view as usize)?;
        let word = |v: &Value| v.as_u64().unwrap_or(0) as usize;
        let start = word(&view["byteOffset"]) + word(&old["byteOffset"]);
        let stride = view["byteStride"].as_u64().map_or(wide, |s| s as usize);
        // Vertex data keeps to steps of four bytes.
        let step = wide.next_multiple_of(4);
        let mut out = Vec::with_capacity(from.len() * step);
        for &i in from {
            let at = start + i * stride;
            out.extend_from_slice(self.glb.bin.get(at..at + wide).ok_or_else(|| format!("accessor {a} runs past the binary chunk"))?);
            out.resize(out.len().next_multiple_of(4), 0);
        }
        let view = push_view(&out, Some(step), Some(34962), json, bin);
        let mut new = json!({"bufferView": view, "componentType": old["componentType"], "count": from.len(), "type": old["type"]});
        for key in ["normalized", "min", "max"] {
            if !old[key].is_null() {
                new[key] = old[key].clone();
            }
        }
        Ok(push(json, "accessors", new))
    }

    /// From the model's space to that of `node`.
    fn to_node(&self, node: usize) -> Result<Back, String> {
        let m = crate::skin::rest_matrix(&self.glb, node)?;
        let [a, b, c] = [0, 1, 2].map(|k| [m[k][0], m[k][1], m[k][2]]);
        let det = dot(a, cross(b, c));
        if det.abs() < 1e-20 {
            return Err("its node has no size along some axis".into());
        }
        Ok(Back { rows: [cross(b, c), cross(c, a), cross(a, b)].map(|r| scale(r, 1.0 / det)), m })
    }
}

/// The way back from the model's space (Z up) to a node's (Y up).
struct Back {
    rows: [V3; 3],
    m: M4,
}

impl Back {
    fn yup(v: V3) -> V3 {
        [v[0], v[2], -v[1]]
    }

    fn point(&self, p: V3) -> V3 {
        let p = sub(Self::yup(p), [self.m[3][0], self.m[3][1], self.m[3][2]]);
        self.rows.map(|r| dot(r, p))
    }

    /// Normals go the other way round: through the transpose of the node's matrix.
    fn normal(&self, n: V3) -> V3 {
        let n = Self::yup(n);
        norm([0, 1, 2].map(|k| dot([self.m[k][0], self.m[k][1], self.m[k][2]], n)))
    }
}

/// The vertices of a primitive made anew.
#[derive(Default)]
struct Fresh {
    seen: HashMap<[u32; 11], u32>,
    pos: Vec<f32>,
    nrm: Vec<f32>,
    tex: Vec<f32>,
    col: Vec<f32>,
    idx: Vec<u32>,
}

impl Fresh {
    fn corner(&mut self, p: V3, n: V3, t: [f32; 2], c: Option<V3>) {
        let k = c.unwrap_or_default();
        let key = [p[0], p[1], p[2], n[0], n[1], n[2], t[0], t[1], k[0], k[1], k[2]].map(f32::to_bits);
        let next = self.pos.len() as u32 / 3;
        let i = *self.seen.entry(key).or_insert(next);
        if i == next {
            self.pos.extend(p);
            self.nrm.extend(n);
            self.tex.extend(t);
            self.col.extend(c.into_iter().flatten());
        }
        self.idx.push(i);
    }

    fn write(self, mut prim: Value, json: &mut Value, bin: &mut Vec<u8>) -> Value {
        prim["attributes"] = json!({
            "POSITION": floats(&self.pos, 3, true, json, bin),
            "NORMAL": floats(&self.nrm, 3, false, json, bin),
            "TEXCOORD_0": floats(&self.tex, 2, false, json, bin),
        });
        if !self.col.is_empty() {
            prim["attributes"]["COLOR_0"] = floats(&self.col, 3, false, json, bin).into();
        }
        prim["indices"] = indices(&self.idx, json, bin).into();
        prim
    }
}

/// `entry` with what the shot says of the material, and its `baked` images.
fn patch_material(mut entry: Value, mat: &Mat, o: Option<&crate::shot::MatOverride>, baked: Option<&Baked>, json: &mut Value, bin: &mut Vec<u8>) -> Value {
    let mut alpha = entry["pbrMetallicRoughness"]["baseColorFactor"][3].as_f64().unwrap_or(1.0) as f32;
    if let Some(a) = o.and_then(|o| o.alpha) {
        alpha = a;
    }
    if o.is_some_and(|o| o.alpha_mode.is_some() || o.alpha_cutoff.is_some()) || (baked.is_some() && mat.alpha_mode != AlphaMode::Opaque) {
        entry["alphaMode"] = match mat.alpha_mode {
            AlphaMode::Opaque => "OPAQUE",
            AlphaMode::Mask(_) => "MASK",
            AlphaMode::Blend => "BLEND",
        }
        .into();
        if let AlphaMode::Mask(cutoff) = mat.alpha_mode {
            // The scene has it for the image alone.
            entry["alphaCutoff"] = json!(cutoff * alpha);
        }
    }
    if mat.alpha_mode == AlphaMode::Opaque && o.and_then(|o| o.alpha).is_some_and(|a| a < 0.995) {
        entry["alphaMode"] = "BLEND".into();
    }
    if entry["alphaMode"].as_str().unwrap_or("OPAQUE") != "MASK" {
        entry.as_object_mut().map(|e| e.remove("alphaCutoff"));
    }
    let glow = |entry: &mut Value, color: V3, strength: f32| {
        entry["emissiveFactor"] = json!(color);
        if strength != 1.0 {
            entry["extensions"]["KHR_materials_emissive_strength"] = json!({"emissiveStrength": strength});
            uses(json, "KHR_materials_emissive_strength");
        } else if let Some(e) = entry["extensions"].as_object_mut() {
            e.remove("KHR_materials_emissive_strength");
        }
    };
    let plain_glow = |entry: &mut Value, glow: &mut dyn FnMut(&mut Value, V3, f32)| {
        let most = mat.emissive.iter().copied().fold(1.0, f32::max);
        glow(entry, scale(mat.emissive, 1.0 / most), most);
    };
    let mut glow = glow;
    let pbr = &mut entry["pbrMetallicRoughness"];
    let Some(baked) = baked else {
        let Some(o) = o else { return entry };
        if o.color.is_some() || o.alpha.is_some() {
            pbr["baseColorFactor"] = json!([mat.base[0], mat.base[1], mat.base[2], alpha]);
        }
        if let Some(r) = o.roughness {
            pbr["roughnessFactor"] = json!(r);
        }
        if let Some(m) = o.metallic {
            pbr["metallicFactor"] = json!(m);
        }
        if o.emissive.is_some() {
            entry.as_object_mut().map(|e| e.remove("emissiveTexture"));
            plain_glow(&mut entry, &mut glow);
        }
        glass(&mut entry, o, json);
        return entry;
    };
    *pbr = json!({"baseColorFactor": [1, 1, 1, alpha], "metallicFactor": 1, "roughnessFactor": 1});
    if let Some(e) = entry.as_object_mut() {
        for old in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
            e.remove(old);
        }
    }
    // Images of extensions would need the old UVs.
    if let Some(e) = entry["extensions"].as_object_mut() {
        e.retain(|_, v| v.as_object().is_none_or(|v| !v.keys().any(|k| k.ends_with("Texture"))));
    }
    if baked.glow > 0.0 {
        glow(&mut entry, [1.0; 3], baked.glow);
    } else {
        plain_glow(&mut entry, &mut glow);
    }
    if let Some(o) = o {
        glass(&mut entry, o, json);
    }
    let sampler = json!({"magFilter": SAMPLER[0], "minFilter": SAMPLER[1], "wrapS": SAMPLER[2], "wrapT": SAMPLER[3]});
    let sampler = push(json, "samplers", sampler);
    for (what, png) in &baked.images {
        let view = push_view(png, None, None, json, bin);
        let image = push(json, "images", json!({"name": format!("{}_{what}", mat.name), "mimeType": "image/png", "bufferView": view}));
        let texture = json!({"index": push(json, "textures", json!({"source": image, "sampler": sampler}))});
        match *what {
            "basecolor" => entry["pbrMetallicRoughness"]["baseColorTexture"] = texture,
            "normal" => entry["normalTexture"] = texture,
            "emissive" => entry["emissiveTexture"] = texture,
            _ => {
                entry["pbrMetallicRoughness"]["metallicRoughnessTexture"] = texture.clone();
                entry["occlusionTexture"] = texture;
            }
        }
    }
    entry
}

fn glass(entry: &mut Value, o: &crate::shot::MatOverride, json: &mut Value) {
    if let Some(t) = o.transmission {
        entry["extensions"]["KHR_materials_transmission"]["transmissionFactor"] = json!(t);
        uses(json, "KHR_materials_transmission");
    }
    if let Some(i) = o.ior {
        entry["extensions"]["KHR_materials_ior"]["ior"] = json!(i);
        uses(json, "KHR_materials_ior");
    }
}

/// List an extension as used.
fn uses(json: &mut Value, extension: &str) {
    if json["extensionsUsed"].as_array().is_none_or(|a| !a.iter().any(|e| e == extension)) {
        push(json, "extensionsUsed", extension.into());
    }
}

/// Add `item` to the list `kind` and return its place there.
fn push(json: &mut Value, kind: &str, item: Value) -> usize {
    if !json[kind].is_array() {
        json[kind] = json!([]);
    }
    let Some(list) = json[kind].as_array_mut() else { return 0 };
    list.push(item);
    list.len() - 1
}

fn push_view(bytes: &[u8], stride: Option<usize>, target: Option<u32>, json: &mut Value, bin: &mut Vec<u8>) -> usize {
    bin.resize(bin.len().next_multiple_of(4), 0);
    let mut view = json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len()});
    if let Some(s) = stride {
        view["byteStride"] = s.into();
    }
    if let Some(t) = target {
        view["target"] = t.into();
    }
    bin.extend_from_slice(bytes);
    push(json, "bufferViews", view)
}

fn floats(v: &[f32], per: usize, bounds: bool, json: &mut Value, bin: &mut Vec<u8>) -> usize {
    let bytes: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
    let view = push_view(&bytes, None, Some(34962), json, bin);
    let kind = ["SCALAR", "VEC2", "VEC3", "VEC4"][per - 1];
    let mut acc = json!({"bufferView": view, "componentType": 5126, "count": v.len() / per, "type": kind});
    if bounds {
        let over = |f: fn(f32, f32) -> f32, start: f32| (0..per).map(|c| v.iter().skip(c).step_by(per).copied().fold(start, f)).collect::<Vec<_>>();
        acc["min"] = json!(over(f32::min, f32::MAX));
        acc["max"] = json!(over(f32::max, f32::MIN));
    }
    push(json, "accessors", acc)
}

fn indices(idx: &[u32], json: &mut Value, bin: &mut Vec<u8>) -> usize {
    let bytes: Vec<u8> = idx.iter().flat_map(|x| x.to_le_bytes()).collect();
    let view = push_view(&bytes, None, Some(34963), json, bin);
    push(json, "accessors", json!({"bufferView": view, "componentType": 5125, "count": idx.len(), "type": "SCALAR"}))
}

/// Leave out the meshes, images and data that nothing uses any more.
fn prune(json: &mut Value, bin: &mut Vec<u8>) {
    // An extension not known here may name things in ways not known here.
    let known = |e: &Value| e.as_str().is_some_and(|e| e.starts_with("KHR_materials_") || matches!(e, "KHR_texture_transform" | "KHR_mesh_quantization" | "KHR_lights_punctual" | "EXT_mesh_gpu_instancing"));
    if !json["extensionsUsed"].as_array().into_iter().flatten().all(known) {
        return;
    }
    keep_used(json, "meshes", |json, f| each(&mut json["nodes"], &mut |n| f(&mut n["mesh"])));
    keep_used(json, "textures", |json, f| each(&mut json["materials"], &mut |m| texture_uses(m, f)));
    keep_used(json, "samplers", |json, f| each(&mut json["textures"], &mut |t| f(&mut t["sampler"])));
    keep_used(json, "images", |json, f| each(&mut json["textures"], &mut |t| f(&mut t["source"])));
    keep_used(json, "accessors", |json, f| {
        each(&mut json["meshes"], &mut |m| {
            each(&mut m["primitives"], &mut |p| {
                values(&mut p["attributes"], f);
                f(&mut p["indices"]);
                each(&mut p["targets"], &mut |t| values(t, f));
            });
        });
        each(&mut json["skins"], &mut |s| f(&mut s["inverseBindMatrices"]));
        each(&mut json["animations"], &mut |a| {
            each(&mut a["samplers"], &mut |s| {
                f(&mut s["input"]);
                f(&mut s["output"]);
            });
        });
        each(&mut json["nodes"], &mut |n| {
            if let Some(a) = n.pointer_mut("/extensions/EXT_mesh_gpu_instancing/attributes") {
                values(a, f);
            }
        });
    });
    keep_used(json, "bufferViews", |json, f| {
        each(&mut json["images"], &mut |i| f(&mut i["bufferView"]));
        each(&mut json["accessors"], &mut |a| {
            f(&mut a["bufferView"]);
            if a["sparse"].is_object() {
                f(&mut a["sparse"]["indices"]["bufferView"]);
                f(&mut a["sparse"]["values"]["bufferView"]);
            }
        });
    });
    let mut out: Vec<u8> = Vec::with_capacity(bin.len());
    each(&mut json["bufferViews"], &mut |v| {
        let (at, len) = (v["byteOffset"].as_u64().unwrap_or(0) as usize, v["byteLength"].as_u64().unwrap_or(0) as usize);
        out.resize(out.len().next_multiple_of(4), 0);
        v["byteOffset"] = out.len().into();
        out.extend_from_slice(bin.get(at..at + len).unwrap_or_default());
    });
    *bin = out;
}

/// Drop the entries of the list `kind` that no reference `visit` finds, and renumber those.
fn keep_used(json: &mut Value, kind: &str, visit: impl Fn(&mut Value, &mut dyn FnMut(&mut Value))) {
    let Some(old) = json[kind].as_array().cloned() else { return };
    let mut place: Vec<Option<usize>> = vec![None; old.len()];
    visit(json, &mut |r| {
        if let Some(p) = r.as_u64().and_then(|i| place.get_mut(i as usize)) {
            *p = Some(0);
        }
    });
    let mut new = Vec::new();
    for (p, item) in place.iter_mut().zip(old) {
        if p.is_some() {
            *p = Some(new.len());
            new.push(item);
        }
    }
    visit(json, &mut |r| {
        if let Some(p) = r.as_u64().and_then(|i| place.get(i as usize).copied().flatten()) {
            *r = p.into();
        }
    });
    if new.is_empty() {
        json.as_object_mut().map(|j| j.remove(kind));
    } else {
        json[kind] = new.into();
    }
}

fn each(list: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    list.as_array_mut().into_iter().flatten().for_each(f);
}

fn values(map: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    map.as_object_mut().into_iter().flat_map(|m| m.values_mut()).for_each(f);
}

/// Every `...Texture: {index}` in a material and its extensions.
fn texture_uses(v: &mut Value, f: &mut dyn FnMut(&mut Value)) {
    for (key, v) in v.as_object_mut().into_iter().flatten() {
        if key.ends_with("Texture") && v["index"].is_u64() {
            f(&mut v["index"]);
        } else if v.is_object() && key != "extras" {
            texture_uses(v, f);
        }
    }
}

fn to_glb(json: &Value, mut bin: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut json = json.clone();
    tidy(&mut json);
    bin.resize(bin.len().next_multiple_of(4), 0);
    json["buffers"] = json!([{"byteLength": bin.len()}]);
    let mut text = serde_json::to_vec(&json).map_err(|e| e.to_string())?;
    text.resize(text.len().next_multiple_of(4), b' ');
    let total = u32::try_from(28 + text.len() + bin.len()).map_err(|_| "the cooked model is over 4 GB".to_string())?;
    let mut out = Vec::with_capacity(total as usize);
    out.extend(b"glTF");
    for n in [2, total, text.len() as u32] {
        out.extend(n.to_le_bytes());
    }
    out.extend(b"JSON");
    out.extend(text);
    out.extend((bin.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(bin);
    Ok(out)
}

/// Looking a key up to change it leaves a null behind, which glTF does not allow.
fn tidy(v: &mut Value) {
    match v {
        Value::Object(m) => {
            m.retain(|k, v| k == "extras" || !v.is_null());
            m.iter_mut().filter(|(k, _)| *k != "extras").for_each(|(_, v)| tidy(v));
        }
        Value::Array(a) => a.iter_mut().for_each(tidy),
        _ => {}
    }
}
