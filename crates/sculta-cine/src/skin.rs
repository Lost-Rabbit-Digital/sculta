//! Animated models: a `.glb` read with its node tree, skins and one animation
//! clip, so its parts can be re-posed for every frame. Skinned meshes follow
//! their joints; other meshes follow their node.

use crate::math::{self, norm, V3};
use crate::shot::ClipRef;
use crate::{Mat, Part, Scene};
use sculta_core::import::texture_transform;
use serde_json::Value;
use std::sync::Arc;

/// Column-major 4x4, as glTF writes it: `m[col][row]`.
pub(crate) type M4 = [[f32; 4]; 4];

const IDENTITY: M4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

fn mul(a: &M4, b: &M4) -> M4 {
    let mut m = [[0.0; 4]; 4];
    for (c, col) in m.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    m
}

fn point(m: &M4, p: V3) -> V3 {
    [0, 1, 2].map(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
}

fn dir(m: &M4, d: V3) -> V3 {
    [0, 1, 2].map(|r| m[0][r] * d[0] + m[1][r] * d[1] + m[2][r] * d[2])
}

/// Translation, rotation (x, y, z, w) and scale to a matrix.
fn compose(t: V3, q: [f32; 4], s: V3) -> M4 {
    let [x, y, z, w] = q;
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
        [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
        [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    [
        [r[0][0] * s[0], r[0][1] * s[0], r[0][2] * s[0], 0.0],
        [r[1][0] * s[1], r[1][1] * s[1], r[1][2] * s[1], 0.0],
        [r[2][0] * s[2], r[2][1] * s[2], r[2][2] * s[2], 0.0],
        [t[0], t[1], t[2], 1.0],
    ]
}

/// glTF's Y-up to Sculta's Z-up, as the importer does it.
fn zup(v: V3) -> V3 {
    [v[0], -v[2], v[1]]
}

/// The `.glb`'s JSON and binary chunk.
pub(crate) struct Glb<'a> {
    pub json: Value,
    pub bin: &'a [u8],
}

impl<'a> Glb<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let u32_at = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        if bytes.get(0..4) != Some(b"glTF") || u32_at(4) != Some(2) {
            return Err("not a glTF 2.0 binary".into());
        }
        let jlen = u32_at(12).ok_or("truncated .glb")?;
        let json: Value = serde_json::from_slice(bytes.get(20..20 + jlen).ok_or("truncated .glb")?).map_err(|e| e.to_string())?;
        let at = 20 + jlen;
        let bin = match u32_at(at) {
            Some(blen) => bytes.get(at + 8..at + 8 + blen).ok_or("truncated .glb binary chunk")?,
            None => &[][..],
        };
        Ok(Glb { json, bin })
    }

    pub fn get(&self, kind: &str, i: usize) -> Result<&Value, String> {
        self.json[kind].get(i).ok_or_else(|| format!("{kind}[{i}] is missing"))
    }

    /// An accessor's elements as floats (normalised integers scaled to 0..1 or -1..1).
    pub fn floats(&self, i: usize) -> Result<(Vec<f32>, usize), String> {
        let acc = self.get("accessors", i)?;
        let per = match acc["type"].as_str() {
            Some("SCALAR") => 1,
            Some("VEC2") => 2,
            Some("VEC3") => 3,
            Some("VEC4") => 4,
            Some("MAT4") => 16,
            t => return Err(format!("accessor {i}: type {t:?} is not read")),
        };
        let count = acc["count"].as_u64().unwrap_or(0) as usize;
        let ty = acc["componentType"].as_u64().unwrap_or(0);
        let norm = acc["normalized"].as_bool().unwrap_or(false);
        // Without a buffer view the elements are zeros, to which `sparse` may add some.
        let mut out = match acc["bufferView"].as_u64() {
            Some(_) => self.elements(i, acc, count, per, ty, norm)?,
            None => vec![0.0; count * per],
        };
        let sparse = &acc["sparse"];
        if !sparse.is_null() {
            let n = sparse["count"].as_u64().unwrap_or(0) as usize;
            let (at, values) = (&sparse["indices"], &sparse["values"]);
            let places = self.elements(i, at, n, 1, at["componentType"].as_u64().unwrap_or(0), false)?;
            let values = self.elements(i, values, n, per, ty, norm)?;
            for (&place, value) in places.iter().zip(values.chunks_exact(per)) {
                let k = place as usize * per;
                out.get_mut(k..k + per).ok_or_else(|| format!("accessor {i}: a sparse index is past the end"))?.copy_from_slice(value);
            }
        }
        Ok((out, per))
    }

    /// `count` elements of `per` components of type `ty` where `at` (an accessor, or a part
    /// of its `sparse`) says they are, as floats.
    fn elements(&self, i: usize, at: &Value, count: usize, per: usize, ty: u64, norm: bool) -> Result<Vec<f32>, String> {
        let size = match ty {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(format!("accessor {i}: component type {ty} is not read")),
        };
        let vi = at["bufferView"].as_u64().ok_or_else(|| format!("accessor {i}: sparse data without a buffer view"))?;
        let view = self.get("bufferViews", vi as usize)?;
        if view["buffer"].as_u64().unwrap_or(0) != 0 {
            return Err(format!("accessor {i}: only the .glb's own buffer is read"));
        }
        let start = view["byteOffset"].as_u64().unwrap_or(0) as usize + at["byteOffset"].as_u64().unwrap_or(0) as usize;
        let stride = view["byteStride"].as_u64().map_or(per * size, |s| s as usize);
        let mut out = Vec::with_capacity(count * per);
        for e in 0..count {
            for c in 0..per {
                let o = start + e * stride + c * size;
                let b = self.bin.get(o..o + size).ok_or_else(|| format!("accessor {i} runs past the binary chunk"))?;
                let v = match ty {
                    5126 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                    5125 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                    5123 => {
                        let v = u16::from_le_bytes([b[0], b[1]]) as f32;
                        if norm { v / 65535.0 } else { v }
                    }
                    5122 => {
                        let v = i16::from_le_bytes([b[0], b[1]]) as f32;
                        if norm { (v / 32767.0).max(-1.0) } else { v }
                    }
                    5121 => {
                        if norm { b[0] as f32 / 255.0 } else { b[0] as f32 }
                    }
                    _ => {
                        let v = b[0] as i8 as f32;
                        if norm { (v / 127.0).max(-1.0) } else { v }
                    }
                };
                out.push(v);
            }
        }
        Ok(out)
    }

    /// The PNG or JPEG bytes of a material's texture (`baseColorTexture` and so on), with
    /// the image's name; images are cut from the binary chunk once each. Like the importer,
    /// a texture on another UV set than the first is left out.
    fn image(&self, info: &Value, cut: &mut Vec<Option<Option<Arc<[u8]>>>>) -> Option<(Arc<[u8]>, String)> {
        if info.is_null() || info["texCoord"].as_u64().unwrap_or(0) != 0 {
            return None;
        }
        let tex = self.json["textures"].get(info["index"].as_u64()? as usize)?;
        let src = tex["source"].as_u64()? as usize;
        let img = self.json["images"].get(src)?;
        if cut.len() <= src {
            cut.resize(src + 1, None);
        }
        let data = cut[src]
            .get_or_insert_with(|| {
                let view = self.json["bufferViews"].get(img["bufferView"].as_u64()? as usize)?;
                let off = view["byteOffset"].as_u64().unwrap_or(0) as usize;
                let bytes = self.bin.get(off..off.checked_add(view["byteLength"].as_u64()? as usize)?)?;
                (bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xFF, 0xD8, 0xFF])).then(|| Arc::from(bytes))
            })
            .clone()?;
        Some((data, img["name"].as_str().unwrap_or("").to_string()))
    }

    /// Integer indices (exact above 2^24, unlike [`Glb::floats`]).
    pub fn indices(&self, i: usize) -> Result<Vec<u32>, String> {
        let acc = self.get("accessors", i)?;
        if acc["componentType"].as_u64() != Some(5125) {
            return Ok(self.floats(i)?.0.into_iter().map(|v| v as u32).collect());
        }
        let count = acc["count"].as_u64().unwrap_or(0) as usize;
        let vi = acc["bufferView"].as_u64().ok_or_else(|| format!("accessor {i} has no data"))? as usize;
        let view = self.get("bufferViews", vi)?;
        let start = view["byteOffset"].as_u64().unwrap_or(0) as usize + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
        let b = self.bin.get(start..start + 4 * count).ok_or_else(|| format!("accessor {i} runs past the binary chunk"))?;
        Ok(b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect())
    }
}

/// One animated property of one node.
pub(crate) struct Channel {
    pub(crate) node: usize,
    /// 0 translation, 1 rotation, 2 scale.
    pub(crate) path: u8,
    pub(crate) times: Vec<f32>,
    pub(crate) values: Vec<[f32; 4]>,
    pub(crate) step: bool,
}

impl Channel {
    fn at(&self, t: f32) -> [f32; 4] {
        let n = self.times.len();
        let k = self.times.partition_point(|&x| x <= t);
        if k == 0 {
            return self.values[0];
        }
        if k >= n || self.step {
            return self.values[k.min(n) - 1];
        }
        let (t0, t1) = (self.times[k - 1], self.times[k]);
        let u = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
        let (a, b) = (self.values[k - 1], self.values[k]);
        if self.path == 1 {
            slerp(a, b, u)
        } else {
            [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * u)
        }
    }
}

/// The animated morph target weights of one node: `per` of them at every key.
struct Weights {
    node: usize,
    times: Vec<f32>,
    values: Vec<f32>,
    per: usize,
    step: bool,
}

impl Weights {
    fn at(&self, t: f32) -> Vec<f32> {
        let n = self.times.len();
        let k = self.times.partition_point(|&x| x <= t);
        let key = |k: usize| &self.values[k * self.per..(k + 1) * self.per];
        if k == 0 {
            return key(0).to_vec();
        }
        if k >= n || self.step {
            return key(k.min(n) - 1).to_vec();
        }
        let (t0, t1) = (self.times[k - 1], self.times[k]);
        let u = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
        key(k - 1).iter().zip(key(k)).map(|(a, b)| a + (b - a) * u).collect()
    }
}

/// What one morph target adds to every corner at full weight (glTF space).
struct Target {
    pos: Vec<V3>,
    /// Zero where the target gives no normals.
    nrm: Vec<V3>,
}

/// The morph targets of a part, with the weights it has when no clip moves them.
#[derive(Clone, Default)]
struct Morph {
    targets: Arc<[Target]>,
    /// The targets' names (`extras.targetNames`), as far as the file gives them.
    names: Arc<[String]>,
    rest: Vec<f32>,
    /// Per triangle: it has no normals of its own, so its face normal follows the morph.
    flat: Vec<bool>,
}

impl Morph {
    /// Rest corners and normals with `weights` of every target added.
    fn apply(&self, pos: &[V3], nrm: &[V3], weights: &[f32]) -> (Vec<V3>, Vec<V3>) {
        let (mut p, mut n) = (pos.to_vec(), nrm.to_vec());
        let mut turned = vec![false; n.len()];
        for (target, &w) in self.targets.iter().zip(weights).filter(|(_, &w)| w != 0.0) {
            for (p, d) in p.iter_mut().zip(&target.pos) {
                *p = math::add(*p, math::scale(*d, w));
            }
            for ((n, d), turned) in n.iter_mut().zip(&target.nrm).zip(&mut turned) {
                if *d != [0.0; 3] {
                    *n = math::add(*n, math::scale(*d, w));
                    *turned = true;
                }
            }
        }
        for (n, _) in n.iter_mut().zip(turned).filter(|(_, turned)| *turned) {
            *n = norm(*n);
        }
        for ((c, n), _) in p.chunks_exact(3).zip(n.chunks_exact_mut(3)).zip(&self.flat).filter(|(_, &flat)| flat) {
            n.fill(norm(math::cross(math::sub(c[1], c[0]), math::sub(c[2], c[0]))));
        }
        (p, n)
    }
}

/// Whether a mesh with morph targets is shaped away from its base by default weights.
pub(crate) fn has_default_weights(bytes: &[u8]) -> bool {
    let Ok(g) = Glb::parse(bytes) else { return false };
    g.json["nodes"].as_array().into_iter().flatten().any(|node| {
        let Some(mesh) = node["mesh"].as_u64().and_then(|m| g.json["meshes"].get(m as usize)) else { return false };
        target_count(mesh) > 0 && default_weights(node, mesh).iter().any(|&w| w != 0.0)
    })
}

/// How many morph targets the mesh's primitives have.
fn target_count(mesh: &Value) -> usize {
    mesh["primitives"].as_array().into_iter().flatten().filter_map(|p| p["targets"].as_array().map(Vec::len)).max().unwrap_or(0)
}

/// The names of a mesh's morph targets, which glTF keeps by convention in `extras.targetNames`.
fn target_names(mesh: &Value) -> impl Iterator<Item = &str> {
    mesh["extras"]["targetNames"].as_array().into_iter().flatten().map(|n| n.as_str().unwrap_or(""))
}

/// Whether a mesh of the model has a morph target called one of `names`.
pub(crate) fn has_shape(bytes: &[u8], names: &[&str]) -> Result<bool, String> {
    let g = Glb::parse(bytes)?;
    let mut meshes = g.json["meshes"].as_array().into_iter().flatten();
    Ok(meshes.any(|m| target_count(m) > 0 && target_names(m).any(|n| names.contains(&n))))
}

/// The node's own morph weights, or else its mesh's.
fn default_weights(node: &Value, mesh: &Value) -> Vec<f32> {
    let list = node["weights"].as_array().or_else(|| mesh["weights"].as_array());
    list.into_iter().flatten().map(|w| w.as_f64().unwrap_or(0.0) as f32).collect()
}

fn slerp(a: [f32; 4], mut b: [f32; 4], u: f32) -> [f32; 4] {
    let mut d: f32 = (0..4).map(|i| a[i] * b[i]).sum();
    if d < 0.0 {
        b = b.map(|v| -v);
        d = -d;
    }
    let (wa, wb) = if d > 0.9995 {
        (1.0 - u, u)
    } else {
        let th = d.clamp(-1.0, 1.0).acos();
        let s = th.sin();
        (((1.0 - u) * th).sin() / s, (u * th).sin() / s)
    };
    let q = [0, 1, 2, 3].map(|i| wa * a[i] + wb * b[i]);
    let l = q.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-12);
    q.map(|v| v / l)
}

/// A node's own translation, rotation and scale.
pub(crate) type Local = (V3, [f32; 4], V3);

/// One clip a model plays, and what it moves.
pub(crate) struct Play {
    pub(crate) clip: ClipRef,
    /// The frame its time 0 falls on.
    start: f32,
    pub(crate) duration: f32,
    pub(crate) channels: Vec<Channel>,
    weights: Vec<Weights>,
}

impl Play {
    /// Clip seconds at frame time `f`.
    fn time(&self, f: f32, fps: f32) -> f32 {
        let t = (f - self.start) * self.clip.speed / fps.max(1e-3);
        if self.duration <= 0.0 {
            0.0
        } else if self.clip.looped {
            t.rem_euclid(self.duration)
        } else {
            t.clamp(0.0, self.duration)
        }
    }

    /// Every node's own transform at clip time `t`.
    pub(crate) fn locals(&self, rest: &[Local], t: f32) -> Vec<Local> {
        let mut local = rest.to_vec();
        for c in &self.channels {
            let v = c.at(t);
            let l = &mut local[c.node];
            match c.path {
                0 => l.0 = [v[0], v[1], v[2]],
                1 => l.1 = v,
                _ => l.2 = [v[0], v[1], v[2]],
            }
        }
        local
    }
}

/// A model's node tree, skins and chosen clips.
pub struct Rig {
    pub(crate) parent: Vec<Option<usize>>,
    /// Rest translation, rotation and scale per node.
    pub(crate) rest: Vec<Local>,
    /// Nodes given as a matrix, which no clip may move.
    fixed: Vec<Option<M4>>,
    /// Parents before children.
    pub(crate) order: Vec<usize>,
    /// In the order they start.
    plays: Vec<Play>,
    /// Per skin: its joints and their inverse bind matrices.
    skins: Vec<(Vec<usize>, Vec<M4>)>,
    /// The file's contents, hashed (for `--changed`).
    pub hash: u64,
}

impl Rig {
    /// What plays at frame `f`: the last clip that has started and those it still fades from,
    /// oldest first, each with the share it takes over from the ones before it.
    fn mix(&self, f: f32) -> Vec<(&Play, f32)> {
        let last = self.plays.iter().rposition(|p| p.start <= f).unwrap_or(0);
        let mut out = Vec::new();
        for (i, p) in self.plays.iter().enumerate().take(last + 1).rev() {
            let u = if i > 0 && p.clip.blend > 0.0 { ((f - p.start) / p.clip.blend).clamp(0.0, 1.0) } else { 1.0 };
            out.push((p, u * u * (3.0 - 2.0 * u)));
            if u >= 1.0 {
                break;
            }
        }
        out.reverse();
        out
    }

    /// Every node's model-space matrix at frame `f`.
    fn worlds(&self, f: f32, fps: f32) -> Vec<M4> {
        let mut local: Option<Vec<Local>> = None;
        for (p, u) in self.mix(f) {
            let next = p.locals(&self.rest, p.time(f, fps));
            local = Some(match local {
                None => next,
                Some(was) => {
                    let lerp = |a: V3, b: V3| [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * u);
                    was.iter().zip(&next).map(|(a, b)| (lerp(a.0, b.0), slerp(a.1, b.1, u), lerp(a.2, b.2))).collect()
                }
            });
        }
        self.place(local.as_ref().unwrap_or(&self.rest))
    }

    fn place(&self, local: &[Local]) -> Vec<M4> {
        let mut world = vec![IDENTITY; self.parent.len()];
        for &n in &self.order {
            let m = self.fixed[n].unwrap_or_else(|| compose(local[n].0, local[n].1, local[n].2));
            world[n] = match self.parent[n] {
                Some(p) => mul(&world[p], &m),
                None => m,
            };
        }
        world
    }

    /// The morph weights of `node` at frame `f`; `rest` where no clip moves them.
    fn morphs(&self, node: usize, rest: &[f32], f: f32, fps: f32) -> Vec<f32> {
        let mut out = rest.to_vec();
        for (i, (p, u)) in self.mix(f).into_iter().enumerate() {
            let next = p.weights.iter().find(|c| c.node == node).map_or_else(|| rest.to_vec(), |c| c.at(p.time(f, fps)));
            out = if i == 0 { next } else { out.iter().zip(&next).map(|(a, b)| a + (b - a) * u).collect() };
        }
        out
    }
}

/// What a fight needs to know of a character's clips.
pub(crate) struct Moves {
    /// How high the hips are at rest, metres.
    pub hips: f32,
    /// The heading the model looks along as it is made, degrees (0 along -Y).
    pub front: f32,
    clips: Vec<(String, f32, [f32; 2])>,
}

impl Moves {
    fn get(&self, name: &str) -> Option<&(String, f32, [f32; 2])> {
        self.clips.iter().find(|c| c.0 == name)
    }

    /// Seconds.
    pub fn duration(&self, name: &str) -> f32 {
        self.get(name).map_or(0.0, |c| c.1)
    }

    /// Metres per second, along the model's X and Y, that hold the foot on the ground still.
    pub fn stride(&self, name: &str) -> [f32; 2] {
        self.get(name).map_or([0.0; 2], |c| c.2)
    }
}

/// Whether the model has animations.
pub(crate) fn has_clips(bytes: &[u8]) -> Result<bool, String> {
    Ok(Glb::parse(bytes)?.json["animations"].as_array().is_some_and(|a| !a.is_empty()))
}

/// How long each of `names` lasts and where its steps would carry the model.
pub(crate) fn moves(bytes: &[u8], names: &[&str]) -> Result<Moves, String> {
    let g = Glb::parse(bytes)?;
    let clips: Vec<ClipRef> = names.iter().map(|n| ClipRef { name: Some((*n).into()), start: None, speed: 1.0, looped: true, blend: 0.0, springs: None }).collect();
    let rig = rig(&g, &clips, 0.0, 0)?;
    let node = |n: &str| g.json["nodes"].as_array().into_iter().flatten().position(|v| v["name"].as_str() == Some(n));
    let origin = |world: &[M4], n: usize| zup([world[n][3][0], world[n][3][1], world[n][3][2]]);
    let still = rig.place(&rig.rest);
    let hips = node("LeftUpperLeg").or_else(|| node("Hips")).map(|n| origin(&still, n)[2]).filter(|h| *h > 0.01).unwrap_or(0.92);
    // Its left side tells which way it looks.
    let front = match (node("LeftUpperLeg"), node("RightUpperLeg")) {
        (Some(l), Some(r)) => {
            let (l, r) = (origin(&still, l), origin(&still, r));
            let left = [l[0] - r[0], l[1] - r[1]];
            if left[0].hypot(left[1]) > 1e-3 { left[1].atan2(left[0]).to_degrees() } else { 0.0 }
        }
        _ => 0.0,
    };
    let feet: Vec<usize> = ["LeftFoot", "RightFoot"].iter().filter_map(|n| node(n)).collect();
    let clips = rig
        .plays
        .iter()
        .zip(names)
        .map(|(p, n)| {
            const STEPS: usize = 60;
            let mut way = [0.0f32; 2];
            if feet.len() == 2 && p.duration > 0.0 {
                let at: Vec<Vec<V3>> = (0..=STEPS)
                    .map(|k| {
                        let world = rig.place(&p.locals(&rig.rest, p.duration * k as f32 / STEPS as f32));
                        feet.iter().map(|&n| origin(&world, n)).collect()
                    })
                    .collect();
                for w in at.windows(2) {
                    // The lower foot carries the weight.
                    let k = usize::from(w[0][1][2] + w[1][1][2] < w[0][0][2] + w[1][0][2]);
                    way = [0, 1].map(|c| way[c] - (w[1][k][c] - w[0][k][c]));
                }
            }
            ((*n).to_string(), p.duration, way.map(|v| v / p.duration.max(1e-3)))
        })
        .collect();
    Ok(Moves { hips, front, clips })
}

/// A part that a rig poses, with its rest data per corner (glTF space).
#[derive(Clone)]
pub struct Posed {
    pub part: usize,
    pub rig: Arc<Rig>,
    node: usize,
    skin: Option<usize>,
    pub(crate) pos: Vec<V3>,
    nrm: Vec<V3>,
    joints: Vec<[u16; 4]>,
    weights: Vec<[f32; 4]>,
    morph: Morph,
    /// How speech moves the part, before its rig does.
    pub face: Option<crate::speech::Face>,
    /// The morph targets that speech drives, on top of the clip.
    pub(crate) voices: Vec<crate::speech::Voice>,
}

impl Posed {
    /// The names of the part's morph targets.
    pub(crate) fn shapes(&self) -> &[String] {
        &self.morph.names
    }
}

/// Whether the model has a node whose name starts with one of `prefixes`.
pub(crate) fn has_node(bytes: &[u8], prefixes: &[&str]) -> Result<bool, String> {
    let g = Glb::parse(bytes)?;
    let names = g.json["nodes"].as_array().into_iter().flatten().filter_map(|n| n["name"].as_str());
    Ok(names.into_iter().any(|n| prefixes.iter().any(|p| n.starts_with(p))))
}

/// The glTF materials of `bytes`.
pub(crate) fn materials(bytes: &[u8]) -> Result<Vec<Value>, String> {
    Ok(Glb::parse(bytes)?.json["materials"].as_array().cloned().unwrap_or_default())
}

/// The normal and metallic-roughness images of a `.glb`'s materials, by material name.
pub(crate) fn relief(bytes: &[u8]) -> Result<Vec<(String, crate::tex::PbrMaps)>, String> {
    let g = Glb::parse(bytes)?;
    let (mut cut, mut out) = (Vec::new(), Vec::new());
    for m in g.json["materials"].as_array().into_iter().flatten() {
        let pbr = &m["pbrMetallicRoughness"];
        // The mesh's UVs went through the transform of the first of these it has.
        let moved = [&pbr["baseColorTexture"], &m["emissiveTexture"]].into_iter().find(|t| !t.is_null());
        let mut read = |info: &Value| {
            (texture_transform(Some(info)) == texture_transform(moved)).then(|| g.image(info, &mut cut)).flatten()
        };
        let name = m["name"].as_str().unwrap_or("default").to_string();
        let (normal, mr) = (read(&m["normalTexture"]), read(&pbr["metallicRoughnessTexture"]));
        if normal.is_none() && mr.is_none() {
            continue;
        }
        let factor = |v: &Value| v.as_f64().unwrap_or(1.0) as f32;
        let maps = crate::tex::PbrMaps::relief(
            normal.as_ref().map(|(d, _)| (&**d, factor(&m["normalTexture"]["scale"]))),
            mr.as_ref().map(|(d, _)| (&**d, factor(&pbr["roughnessFactor"]), factor(&pbr["metallicFactor"]))),
        );
        out.push((name.clone(), maps.map_err(|e| format!("material {name}: {e}"))?));
    }
    Ok(out)
}

fn f3(v: &Value, d: V3) -> V3 {
    v.as_array().map_or(d, |a| [0, 1, 2].map(|k| a.get(k).and_then(Value::as_f64).map_or(d[k], |x| x as f32)))
}

/// The node tree, skins and chosen clips of a model whose bytes hash to `hash`. A clip without a `start` starts at `first`.
fn rig(g: &Glb, clips: &[ClipRef], first: f32, hash: u64) -> Result<Rig, String> {
    let nodes = g.json["nodes"].as_array().map_or(&[][..], Vec::as_slice);
    let n = nodes.len();
    let mut parent = vec![None; n];
    for (i, node) in nodes.iter().enumerate() {
        for c in node["children"].as_array().into_iter().flatten() {
            let c = c.as_u64().unwrap_or(u64::MAX) as usize;
            if c >= n || parent[c].is_some() || c == i {
                return Err(format!("node {i}: bad child {c}"));
            }
            parent[c] = Some(i);
        }
    }
    let rest = nodes
        .iter()
        .map(|nd| {
            let r = nd["rotation"].as_array().map_or([0.0, 0.0, 0.0, 1.0], |a| [0, 1, 2, 3].map(|k| a.get(k).and_then(Value::as_f64).unwrap_or(if k == 3 { 1.0 } else { 0.0 }) as f32));
            (f3(&nd["translation"], [0.0; 3]), r, f3(&nd["scale"], [1.0; 3]))
        })
        .collect();
    let fixed = nodes
        .iter()
        .map(|nd| {
            let a = nd["matrix"].as_array()?;
            let v: Vec<f32> = a.iter().map(|x| x.as_f64().unwrap_or(0.0) as f32).collect();
            (v.len() == 16).then(|| [0, 1, 2, 3].map(|c| [0, 1, 2, 3].map(|r| v[c * 4 + r])))
        })
        .collect();
    // Parents before children; a loop in the tree is an error.
    let mut order = Vec::with_capacity(n);
    let mut depth = vec![usize::MAX; n];
    for i in 0..n {
        let mut chain = vec![i];
        while let Some(p) = parent[*chain.last().unwrap_or(&i)] {
            if chain.len() > n {
                return Err("the node tree has a loop".into());
            }
            chain.push(p);
        }
        depth[i] = chain.len();
    }
    order.extend(0..n);
    order.sort_by_key(|&i| depth[i]);

    let anims = g.json["animations"].as_array().cloned().unwrap_or_default();
    let mut plays = Vec::with_capacity(clips.len());
    for clip in clips {
        let anim = match &clip.name {
            Some(name) => Some(anims.iter().find(|a| a["name"].as_str() == Some(name)).ok_or_else(|| {
                let names: Vec<&str> = anims.iter().filter_map(|a| a["name"].as_str()).collect();
                format!("no animation `{name}` (it has {names:?})")
            })?),
            None => anims.first(),
        };
        let mut channels = Vec::new();
        let mut weight_channels = Vec::new();
        let mut duration = 0.0f32;
        if let Some(a) = anim {
            let samplers = a["samplers"].as_array().cloned().unwrap_or_default();
            for ch in a["channels"].as_array().into_iter().flatten() {
                let Some(node) = ch["target"]["node"].as_u64().map(|v| v as usize).filter(|&v| v < n) else { continue };
                let path = match ch["target"]["path"].as_str() {
                    Some("translation") => 0,
                    Some("rotation") => 1,
                    Some("scale") => 2,
                    Some("weights") => 3,
                    _ => continue,
                };
                let s = samplers.get(ch["sampler"].as_u64().unwrap_or(u64::MAX) as usize).ok_or("animation channel without a sampler")?;
                let (times, _) = g.floats(s["input"].as_u64().ok_or("sampler without input")? as usize)?;
                let (vals, per) = g.floats(s["output"].as_u64().ok_or("sampler without output")? as usize)?;
                let interp = s["interpolation"].as_str().unwrap_or("LINEAR");
                // Cubic splines store in-tangent, value, out-tangent per key: keep the values.
                let (skip, off) = if interp == "CUBICSPLINE" { (3, 1) } else { (1, 0) };
                if path == 3 {
                    // One scalar per morph target at every key.
                    let per = vals.len() / (times.len() * skip).max(1);
                    if per == 0 || times.is_empty() {
                        continue;
                    }
                    let values = (0..times.len()).flat_map(|k| &vals[(k * skip + off) * per..][..per]).copied().collect();
                    duration = duration.max(times[times.len() - 1]);
                    weight_channels.push(Weights { node, times, values, per, step: interp == "STEP" });
                    continue;
                }
                let values: Vec<[f32; 4]> = (0..times.len())
                    .map(|k| {
                        let b = (k * skip + off) * per;
                        [0, 1, 2, 3].map(|c| if c < per { vals.get(b + c).copied().unwrap_or(0.0) } else { 0.0 })
                    })
                    .collect();
                if times.is_empty() || values.len() != times.len() {
                    continue;
                }
                duration = duration.max(times[times.len() - 1]);
                channels.push(Channel { node, path, times, values, step: interp == "STEP" });
            }
        }
        plays.push(Play { clip: clip.clone(), start: clip.start.unwrap_or(first), duration, channels, weights: weight_channels });
    }
    let mut skins = Vec::new();
    for s in g.json["skins"].as_array().into_iter().flatten() {
        let joints: Vec<usize> = s["joints"].as_array().into_iter().flatten().map(|j| j.as_u64().unwrap_or(0) as usize).collect();
        if joints.iter().any(|&j| j >= n) {
            return Err("a skin names a node that is not there".into());
        }
        let inv = match s["inverseBindMatrices"].as_u64() {
            Some(a) => {
                let (v, _) = g.floats(a as usize)?;
                v.chunks_exact(16).map(|m| [0, 1, 2, 3].map(|c| [0, 1, 2, 3].map(|r| m[c * 4 + r]))).collect()
            }
            None => vec![IDENTITY; joints.len()],
        };
        if inv.len() < joints.len() {
            return Err("a skin has fewer inverse bind matrices than joints".into());
        }
        skins.push((joints, inv));
    }
    Ok(Rig {
        parent,
        rest,
        fixed,
        order,
        plays,
        skins,
        hash,
    })
}

/// Read `bytes` as an animated model: one part per mesh node, posed at
/// `frame`, and the record to pose them again later. Without `clips` it stays at rest;
/// one without a `start` starts at `first`. `springs` is the model's `.springs.json`, for clips that let them swing.
#[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
pub fn load(scene: &mut Scene, bytes: &[u8], clips: &[ClipRef], springs: Option<&[u8]>, first: f32, group: Option<String>, fps: f32, frame: f32) -> Result<(), String> {
    let g = Glb::parse(bytes)?;
    let nodes = g.json["nodes"].as_array().cloned().unwrap_or_default();
    let mut rig = rig(&g, clips, first, crate::keys::Fnv::default().bytes(bytes).bytes(springs.unwrap_or(&[])).finish())?;
    if let Some(json) = springs {
        let names: Vec<&str> = nodes.iter().map(|n| n["name"].as_str().unwrap_or("")).collect();
        let mut plays = std::mem::take(&mut rig.plays);
        for p in &mut plays {
            crate::swing::bake(&rig, p, &names, json)?;
        }
        rig.plays = plays;
    }
    let rig = Arc::new(rig);

    // Materials, shared by every part of the model.
    let mats = g.json["materials"].as_array().cloned().unwrap_or_default();
    let mat_base = scene.mats.len() as u32;
    let (mut cut, mut images) = (Vec::new(), crate::Embeds::default());
    // What each material's images sample `TEXCOORD_0` through (`KHR_texture_transform`).
    let mut uv_xfs = Vec::with_capacity(mats.len());
    for m in &mats {
        let pbr = &m["pbrMetallicRoughness"];
        let base = pbr["baseColorFactor"].as_array().map_or([1.0; 4], |a| [0, 1, 2, 3].map(|k| a.get(k).and_then(Value::as_f64).unwrap_or(1.0) as f32));
        let strength = m["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"].as_f64().unwrap_or(1.0) as f32;
        let label = m["name"].as_str().unwrap_or("default");
        let maps = g.image(&pbr["baseColorTexture"], &mut cut).and_then(|(d, n)| images.base(label, &n, &d));
        // As static models: the first image kept sets the transform, and an emissive image
        // that needs another one is dropped.
        let base_xf = maps.as_ref().map(|_| texture_transform(Some(&pbr["baseColorTexture"])));
        let emissive_xf = texture_transform(Some(&m["emissiveTexture"]));
        let emissive_map = if base_xf.is_none_or(|xf| xf == emissive_xf) {
            g.image(&m["emissiveTexture"], &mut cut).and_then(|(d, n)| images.emissive(label, &n, &d))
        } else {
            None
        };
        uv_xfs.push(base_xf.unwrap_or(emissive_xf));
        scene.mats.push(Mat {
            name: m["name"].as_str().unwrap_or("default").to_string(),
            base: [base[0], base[1], base[2]],
            alpha: if m["alphaMode"].as_str() == Some("BLEND") { base[3].clamp(0.0, 1.0) } else { 1.0 },
            metallic: pbr["metallicFactor"].as_f64().unwrap_or(1.0) as f32,
            roughness: pbr["roughnessFactor"].as_f64().unwrap_or(1.0) as f32,
            emissive: math::scale(f3(&m["emissiveFactor"], [0.0; 3]), strength),
            emissive_strength: strength.max(0.0),
            double_sided: m["doubleSided"].as_bool().unwrap_or(false),
            maps,
            procedural: None,
            tiles: Vec::new(),
            relief: None,
            fade: None,
            emissive_map,
            wear: None, contours: None,
            alpha_mode: crate::AlphaMode::Opaque,
            transmission: m["extensions"]["KHR_materials_transmission"]["transmissionFactor"].as_f64().map_or(0.0, |t| t.clamp(0.0, 1.0) as f32),
            ior: m["extensions"]["KHR_materials_ior"]["ior"].as_f64().map_or(1.5, |i| i.max(1.0) as f32),
            flesh: None,
            fuzz: None,
        });
    }
    // Primitives without a material, or a model without any, get the default.
    let fallback = mat_base;
    if mats.is_empty() {
        scene.mats.push(Mat {
            name: "default".into(),
            base: [0.6, 0.62, 0.66],
            alpha: 1.0,
            metallic: 0.0,
            roughness: 0.6,
            emissive: [0.0; 3],
            emissive_strength: 1.0,
            double_sided: false,
            maps: None,
            procedural: None,
            tiles: Vec::new(),
            relief: None,
            fade: None,
            emissive_map: None,
            wear: None, contours: None,
            alpha_mode: crate::AlphaMode::Opaque,
            transmission: 0.0,
            ior: 1.5,
            flesh: None,
            fuzz: None,
        });
    }
    let first = scene.posed.len();
    for (ni, node) in nodes.iter().enumerate() {
        let Some(mi) = node["mesh"].as_u64() else { continue };
        let mesh = g.get("meshes", mi as usize)?;
        let skin = node["skin"].as_u64().map(|s| s as usize);
        if skin.is_some_and(|s| s >= rig.skins.len()) {
            return Err(format!("node {ni}: skin is not there"));
        }
        let name = node["name"].as_str().or_else(|| mesh["name"].as_str()).map_or_else(|| format!("node{ni}"), str::to_string);
        let mut posed = Posed { part: scene.parts.len(), rig: Arc::clone(&rig), node: ni, skin, pos: Vec::new(), nrm: Vec::new(), joints: Vec::new(), weights: Vec::new(), morph: Morph::default(), face: None, voices: Vec::new() };
        let count_targets = target_count(mesh);
        let mut targets: Vec<Target> = (0..count_targets).map(|_| Target { pos: Vec::new(), nrm: Vec::new() }).collect();
        let (mut uv, mut col, mut tri_mat) = (Vec::new(), Vec::new(), Vec::new());
        // glTF `COLOR_0` is linear already; a mesh that paints some primitives leaves the rest white.
        let painted = mesh["primitives"].as_array().into_iter().flatten().any(|p| p["mode"].as_u64().unwrap_or(4) == 4 && p["attributes"]["COLOR_0"].is_u64());
        for prim in mesh["primitives"].as_array().into_iter().flatten() {
            if prim["mode"].as_u64().unwrap_or(4) != 4 {
                continue;
            }
            let at = |k: &str| prim["attributes"][k].as_u64().map(|v| v as usize);
            let Some(pa) = at("POSITION") else { continue };
            let (p, _) = g.floats(pa)?;
            let count = p.len() / 3;
            let v3 = |v: &[f32], i: usize| [v[3 * i], v[3 * i + 1], v[3 * i + 2]];
            let nrm = at("NORMAL").map(|a| g.floats(a)).transpose()?.map(|x| x.0);
            let tex = at("TEXCOORD_0").map(|a| g.floats(a)).transpose()?.map(|x| x.0);
            let paint = at("COLOR_0").map(|a| g.floats(a)).transpose()?;
            let (jw, ww) = match (skin, at("JOINTS_0"), at("WEIGHTS_0")) {
                (Some(_), Some(j), Some(w)) => (Some(g.floats(j)?.0), Some(g.floats(w)?.0)),
                _ => (None, None),
            };
            // Per target: what it adds to this primitive's positions and normals.
            let mut moves = Vec::with_capacity(count_targets);
            for k in 0..count_targets {
                let read = |key: &str| -> Result<Option<Vec<f32>>, String> {
                    let Some(a) = prim["targets"][k][key].as_u64() else { return Ok(None) };
                    let (v, per) = g.floats(a as usize)?;
                    if per != 3 || v.len() != 3 * count {
                        return Err(format!("mesh {mi}: morph target {k} does not fit its vertices"));
                    }
                    Ok(Some(v))
                };
                moves.push((read("POSITION")?, read("NORMAL")?));
            }
            let idx = match prim["indices"].as_u64() {
                Some(a) => g.indices(a as usize)?,
                None => (0..count as u32).collect(),
            };
            let pm = prim["material"].as_u64().map_or(fallback, |m| mat_base + (m as u32).min(mats.len().max(1) as u32 - 1));
            let xf = prim["material"].as_u64().and_then(|m| uv_xfs.get(m as usize)).copied().unwrap_or_else(|| texture_transform(None));
            // Sculta's images have V up and glTF's V down, as the static reader converts them.
            let tex = tex.map(|tv| {
                let moved = tv.chunks_exact(2).map(|t| xf.map(|r| (r[0] * f64::from(t[0]) + r[1] * f64::from(t[1]) + r[2]) as f32));
                moved.map(|[u, v]| [u, 1.0 - v]).collect::<Vec<_>>()
            });
            for t in idx.chunks_exact(3) {
                if t.iter().any(|&i| i as usize >= count) {
                    return Err(format!("mesh {mi}: an index is past the end of its vertices"));
                }
                let c = [0, 1, 2].map(|k| v3(&p, t[k] as usize));
                let face = norm(math::cross(math::sub(c[1], c[0]), math::sub(c[2], c[0])));
                if count_targets > 0 {
                    posed.morph.flat.push(nrm.is_none());
                }
                for &i in t {
                    let i = i as usize;
                    for (target, (dp, dn)) in targets.iter_mut().zip(&moves) {
                        target.pos.push(dp.as_ref().map_or([0.0; 3], |v| v3(v, i)));
                        target.nrm.push(dn.as_ref().map_or([0.0; 3], |v| v3(v, i)));
                    }
                    posed.pos.push(v3(&p, i));
                    posed.nrm.push(nrm.as_ref().map_or(face, |nv| norm(v3(nv, i))));
                    uv.push(tex.as_ref().map_or([0.0; 2], |tv| tv[i]));
                    if painted {
                        col.push(paint.as_ref().map_or([1.0; 3], |(cv, per)| [0, 1, 2].map(|k| cv.get(per * i + k).copied().unwrap_or(1.0))));
                    }
                    if let (Some(j), Some(w)) = (&jw, &ww) {
                        posed.joints.push([0, 1, 2, 3].map(|k| j[4 * i + k] as u16));
                        let wt = [0, 1, 2, 3].map(|k| w[4 * i + k]);
                        let sum: f32 = wt.iter().sum();
                        posed.weights.push(if sum > 1e-6 { wt.map(|v| v / sum) } else { [1.0, 0.0, 0.0, 0.0] });
                    }
                }
                tri_mat.push(pm);
            }
        }
        if posed.pos.is_empty() {
            continue;
        }
        if !posed.joints.is_empty() && posed.joints.len() != posed.pos.len() {
            // Some primitives were skinned and some not: follow the node instead.
            posed.joints.clear();
            posed.weights.clear();
            posed.skin = None;
        }
        if posed.joints.is_empty() {
            posed.skin = None;
        }
        if count_targets > 0 {
            posed.morph.targets = targets.into();
            posed.morph.names = target_names(mesh).take(count_targets).map(str::to_string).collect();
            posed.morph.rest = default_weights(node, mesh);
            posed.morph.rest.resize(count_targets, 0.0);
        }
        let ntri = tri_mat.len();
        scene.parts.push(Arc::new(Part {
            name,
            group: group.clone(),
            pos: Vec::new(),
            nrm: Vec::new(),
            uv,
            col,
            tan: vec![[1.0, 0.0, 0.0]; ntri],
            tan_w: vec![1.0; ntri],
            uv_density: vec![0.0; ntri],
            tri_mat,
            center: [0.0; 3],
            radius: 0.0,
            lo: [0.0; 3],
            hi: [0.0; 3],
            rest: None,
            hollow: None,
        }));
        scene.posed.push(posed);
    }
    pose_range(scene, first, fps, frame);
    Ok(())
}

/// The matrix of node `ni` at rest, in the model's space (Y up).
#[cfg(feature = "cook")]
pub(crate) fn rest_matrix(g: &Glb, ni: usize) -> Result<M4, String> {
    let rig = rig(g, &[], 0.0, 0)?;
    rig.place(&rig.rest).get(ni).copied().ok_or_else(|| format!("nodes[{ni}] is missing"))
}

/// The corners of a posed part as its mesh has them, sized as the part is now.
pub(crate) fn resting(p: &Posed, now: &Part) -> Vec<V3> {
    let size = |v: &[V3]| v.chunks_exact(3).map(|c| f64::from(math::len(math::cross(math::sub(c[1], c[0]), math::sub(c[2], c[0]))))).sum::<f64>();
    let k = (size(&now.pos) / size(&p.pos).max(1e-30)).sqrt() as f32;
    p.pos.iter().map(|&q| math::scale(zup(q), k)).collect()
}

/// Pose every animated part for frame time `f`.
pub fn pose(scene: &mut Scene, fps: f32, f: f32) {
    pose_range(scene, 0, fps, f);
}

fn pose_range(scene: &mut Scene, from: usize, fps: f32, f: f32) {
    pose_parts(&scene.posed[from..], &mut scene.parts, fps, f);
}

/// Pose the parts that `posed` names, in `parts`, for frame time `f`.
pub(crate) fn pose_parts(posed: &[Posed], parts: &mut [Arc<Part>], fps: f32, f: f32) {
    let mut cache: Vec<(*const Rig, Vec<M4>)> = Vec::new();
    for p in posed {
        let key = Arc::as_ptr(&p.rig);
        let wi = match cache.iter().position(|(r, ..)| *r == key) {
            Some(i) => i,
            None => {
                cache.push((key, p.rig.worlds(f, fps)));
                cache.len() - 1
            }
        };
        let world = &cache[wi].1;
        // Copy-on-write: a copy of the scene re-poses its own parts only.
        let part = Arc::make_mut(&mut parts[p.part]);
        part.pos.clear();
        part.nrm.clear();
        let bend = p.face.as_ref().map(|s| s.at(f, fps));
        // Morph targets shape the rest mesh, which speech and then the rig move.
        let morphed = (!p.morph.targets.is_empty()).then(|| {
            let mut weights = p.rig.morphs(p.node, &p.morph.rest, f, fps);
            for v in &p.voices {
                v.speak(&mut weights, f, fps);
            }
            p.morph.apply(&p.pos, &p.nrm, &weights)
        });
        let (pos, nrm) = morphed.as_ref().map_or((&p.pos, &p.nrm), |(pos, nrm)| (pos, nrm));
        let corners = pos.iter().zip(nrm).map(|(&q, &n)| bend.as_ref().map_or((q, n), |b| b.apply(q, n)));
        match p.skin {
            Some(s) => {
                let (joints, inv) = &p.rig.skins[s];
                let mats: Vec<M4> = joints.iter().zip(inv).map(|(&j, ib)| mul(&world[j], ib)).collect();
                for ((rp, rn), (j, w)) in corners.zip(p.joints.iter().zip(&p.weights)) {
                    let (mut q, mut n) = ([0.0; 3], [0.0; 3]);
                    for c in 0..4 {
                        if w[c] <= 0.0 {
                            continue;
                        }
                        let Some(m) = mats.get(j[c] as usize) else { continue };
                        q = math::add(q, math::scale(point(m, rp), w[c]));
                        n = math::add(n, math::scale(dir(m, rn), w[c]));
                    }
                    part.pos.push(zup(q));
                    part.nrm.push(zup(norm(n)));
                }
            }
            None => {
                let m = &world[p.node];
                for (rp, rn) in corners {
                    part.pos.push(zup(point(m, rp)));
                    part.nrm.push(zup(norm(dir(m, rn))));
                }
            }
        }
        crate::refresh(part);
    }
}
