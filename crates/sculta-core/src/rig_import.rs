//! Reading the skeleton, skin weights and clips of a skinned `.glb` (`load_rig`), and the rest
//! transforms that let them be written back unchanged.
//!
//! Script bones have no rest rotation. Bones from a file keep theirs in [`Rest`], and clips from a
//! file keep their own keys as [`Channel`]s in the bone's local space.

use crate::math::Vec3;
use crate::mesh::PolyMesh;
use crate::rig::{Bone, Clip, Rig};
use crate::rig_export::yup;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

pub(crate) type Mat4 = [[f64; 4]; 4];

pub(crate) const IDENTITY: Mat4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];

/// How a loaded bone rests, in glTF terms (Y up, metres).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Rest {
    /// Relative to the parent bone, or to the armature for a root: exactly as the file has it.
    pub translation: [f64; 3],
    /// Quaternion x, y, z, w.
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
    /// The whole transform from the bone's space to the scene, row by row.
    pub world: [[f64; 4]; 4],
}

/// The node a loaded skeleton hangs from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Armature {
    pub name: String,
    pub world: [[f64; 4]; 4],
    /// Metres per model unit when it was loaded.
    pub metres: f64,
}

/// Weights of a loaded part: per vertex of `mesh`, pairs of an index into `bones` and a weight.
#[derive(Debug, Clone)]
pub struct LoadedSkin {
    pub bones: Vec<String>,
    pub mesh: Arc<PolyMesh>,
    pub weights: Vec<Vec<(usize, f64)>>,
}

impl PartialEq for LoadedSkin {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.mesh, &other.mesh) && self.bones == other.bones && self.weights == other.weights
    }
}

/// One animation channel of a loaded clip, as the file has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    /// `translation`, `rotation` or `scale`.
    pub path: String,
    /// `LINEAR`, `STEP` or `CUBICSPLINE`.
    pub interpolation: String,
    pub times: Vec<f32>,
    /// 3 or 4 numbers per key, and three such groups per key for a cubic spline.
    pub values: Vec<f32>,
}

impl Channel {
    fn width(&self) -> usize {
        if self.path == "rotation" { 4 } else { 3 }
    }

    /// The value at `time`, held before the first key and after the last.
    fn sample(&self, time: f64) -> Vec<f64> {
        let (n, cubic) = (self.width(), self.interpolation == "CUBICSPLINE");
        let step = if cubic { 3 * n } else { n };
        let key = |i: usize, group: usize| -> Vec<f64> {
            let at = i * step + if cubic { group * n } else { 0 };
            self.values[at..at + n].iter().map(|v| f64::from(*v)).collect()
        };
        let next = self.times.iter().position(|t| f64::from(*t) > time);
        let (i, j) = match next {
            Some(0) => return key(0, 1),
            None => return key(self.times.len() - 1, 1),
            Some(j) => (j - 1, j),
        };
        let (a, mut b) = (key(i, 1), key(j, 1));
        let span = f64::from(self.times[j]) - f64::from(self.times[i]);
        let t = (time - f64::from(self.times[i])) / span;
        let out: Vec<f64> = if self.interpolation == "STEP" {
            a
        } else if cubic {
            let (out_tangent, in_tangent) = (key(i, 2), key(j, 0));
            let (t2, t3) = (t * t, t * t * t);
            (0..n)
                .map(|c| {
                    (2.0 * t3 - 3.0 * t2 + 1.0) * a[c]
                        + (t3 - 2.0 * t2 + t) * span * out_tangent[c]
                        + (3.0 * t2 - 2.0 * t3) * b[c]
                        + (t3 - t2) * span * in_tangent[c]
                })
                .collect()
        } else if n == 4 {
            let mut dot: f64 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
            if dot < 0.0 {
                b.iter_mut().for_each(|c| *c = -*c);
                dot = -dot;
            }
            let angle = dot.min(1.0).acos();
            let (u, v) = if angle < 1e-6 { (1.0 - t, t) } else { (((1.0 - t) * angle).sin(), (t * angle).sin()) };
            a.iter().zip(&b).map(|(x, y)| x * u + y * v).collect()
        } else {
            a.iter().zip(&b).map(|(x, y)| x + (y - x) * t).collect()
        };
        if n == 4 {
            let len = out.iter().map(|c| c * c).sum::<f64>().sqrt().max(1e-12);
            return out.into_iter().map(|c| c / len).collect();
        }
        out
    }
}

pub(crate) fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|i| a[r][i] * b[i][c]).sum()))
}

pub(crate) fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3])
}

/// Inverse of an affine matrix; `None` when it flattens space.
pub(crate) fn inverse(m: &Mat4) -> Option<Mat4> {
    let col = |c: usize| Vec3::new(m[0][c], m[1][c], m[2][c]);
    let (a, b, c) = (col(0), col(1), col(2));
    let det = a.dot(b.cross(c));
    if !det.is_finite() || det.abs() < 1e-30 {
        return None;
    }
    let rows = [b.cross(c), c.cross(a), a.cross(b)].map(|r| (r * (1.0 / det)).to_array());
    let t = [m[0][3], m[1][3], m[2][3]];
    let mut out = IDENTITY;
    for r in 0..3 {
        out[r][..3].copy_from_slice(&rows[r]);
        out[r][3] = -(0..3).map(|i| rows[r][i] * t[i]).sum::<f64>();
    }
    Some(out)
}

/// Translation, rotation quaternion and scale of an affine matrix without shear.
pub(crate) fn decompose(m: &Mat4) -> ([f64; 3], [f64; 4], [f64; 3]) {
    let col = |c: usize| Vec3::new(m[0][c], m[1][c], m[2][c]);
    let mut s = [0, 1, 2].map(|c| col(c).len().max(1e-300));
    if col(0).dot(col(1).cross(col(2))) < 0.0 {
        s[0] = -s[0];
    }
    let r = |i: usize, j: usize| m[i][j] / s[j];
    let trace = r(0, 0) + r(1, 1) + r(2, 2);
    let q = if trace > 0.0 {
        let w = (trace + 1.0).sqrt() * 2.0;
        [(r(2, 1) - r(1, 2)) / w, (r(0, 2) - r(2, 0)) / w, (r(1, 0) - r(0, 1)) / w, w / 4.0]
    } else {
        let i = (0..3).max_by(|&a, &b| r(a, a).total_cmp(&r(b, b))).unwrap_or(0);
        let (j, k) = ((i + 1) % 3, (i + 2) % 3);
        let w = (1.0 + r(i, i) - r(j, j) - r(k, k)).max(1e-300).sqrt() * 2.0;
        let mut q = [0.0; 4];
        q[i] = w / 4.0;
        q[j] = (r(j, i) + r(i, j)) / w;
        q[k] = (r(k, i) + r(i, k)) / w;
        q[3] = (r(k, j) - r(j, k)) / w;
        q
    };
    ([m[0][3], m[1][3], m[2][3]], q, s)
}

pub(crate) fn compose(t: [f64; 3], q: [f64; 4], s: [f64; 3]) -> Mat4 {
    crate::import::trs_matrix(t, q, s)
}

/// A turn and move in model axes as a glTF matrix (Y up, metres), and back.
pub(crate) fn to_gltf(rotation: &[[f64; 3]; 3], translation: [f64; 3], k: f64) -> Mat4 {
    // Column c of the glTF rotation is where glTF axis c ends up.
    let axis = |v: [f64; 3]| -> [f64; 3] {
        let model = Vec3::new(v[0], -v[2], v[1]);
        yup(model.mul_mat3(rotation).to_array())
    };
    let cols = [axis([1.0, 0.0, 0.0]), axis([0.0, 1.0, 0.0]), axis([0.0, 0.0, 1.0])];
    let t = yup(translation.map(|v| v * k));
    let mut out = IDENTITY;
    for r in 0..3 {
        for c in 0..3 {
            out[r][c] = cols[c][r];
        }
        out[r][3] = t[r];
    }
    out
}

fn model(p: [f64; 3], k: f64) -> [f64; 3] {
    [p[0] / k, -p[2] / k, p[1] / k]
}

impl Rig {
    /// Whether any bone came from a file with a rest transform of its own.
    pub(crate) fn has_rest(&self) -> bool {
        self.bones.iter().any(|b| b.rest.is_some())
    }

    pub(crate) fn armature_world(&self) -> Mat4 {
        self.armature.as_ref().map_or(IDENTITY, |a| a.world)
    }

    /// Rest transform of every bone in glTF terms. A script bone sits at its head, turned and
    /// scaled like the loaded bone it hangs from, so its own local transform is a plain move.
    pub(crate) fn rest_worlds(&self, k: f64) -> Vec<Mat4> {
        self.bones
            .iter()
            .map(|bone| {
                if let Some(rest) = &bone.rest {
                    return rest.world;
                }
                let mut linear = IDENTITY;
                let mut at = self.bone(&bone.parent);
                while let Some(b) = at {
                    if let Some(rest) = &b.rest {
                        linear = rest.world;
                        break;
                    }
                    at = self.bone(&b.parent);
                }
                let head = yup(bone.head.map(|v| v * k));
                for r in 0..3 {
                    linear[r][3] = head[r];
                }
                linear
            })
            .collect()
    }

    /// Give a loaded bone another head and tail. It keeps its turn, scale, children and keys; the
    /// joints around it and the offsets in its clips are moved to match, so nothing else shifts.
    pub fn move_loaded_bone(&mut self, bone: &Bone) -> Result<(), String> {
        let k = self.armature.as_ref().map_or(1.0, |a| a.metres);
        let i = self.bones.iter().position(|b| b.name == bone.name).ok_or("no such bone")?;
        if self.bones[i].parent != bone.parent {
            return Err(format!(
                "bone '{}' hangs from '{}' in the loaded rig; its parent cannot be changed",
                bone.name, self.bones[i].parent
            ));
        }
        if bone.orient {
            return Err(format!("bone '{}' is loaded from a file and keeps its own turn; orient does not apply", bone.name));
        }
        let old = self.rest_worlds(k);
        let mut worlds = old.clone();
        let head = yup(bone.head.map(|v| v * k));
        for r in 0..3 {
            worlds[i][r][3] = head[r];
        }
        self.bones[i].head = bone.head;
        self.bones[i].tail = bone.tail;
        for (j, &rested) in worlds.iter().enumerate() {
            let name = self.bones[j].name.clone();
            if j != i && self.bones[j].parent != bone.name {
                continue;
            }
            let parent = self.bones.iter().position(|b| b.name == self.bones[j].parent);
            let at = |all: &[Mat4]| -> Result<[f64; 3], String> {
                let parent = parent.map_or_else(|| self.armature_world(), |p| all[p]);
                let back = inverse(&parent).ok_or("a bone has no size")?;
                Ok(apply(&back, [0, 1, 2].map(|r| all[j][r][3])))
            };
            let (before, after) = (at(&old)?, at(&worlds)?);
            let shift: [f64; 3] = std::array::from_fn(|c| after[c] - before[c]);
            if let Some(rest) = &mut self.bones[j].rest {
                rest.world = rested;
                rest.translation = std::array::from_fn(|c| rest.translation[c] + shift[c]);
            }
            for clip in self.anims.values_mut() {
                for channel in clip.loaded.get_mut(&name).into_iter().flatten().filter(|c| c.path == "translation") {
                    let cubic = channel.interpolation == "CUBICSPLINE";
                    for (n, group) in Arc::make_mut(channel).values.chunks_mut(3).enumerate() {
                        // A cubic key is tangent, value, tangent; only the value is a place.
                        if !cubic || n % 3 == 1 {
                            group.iter_mut().zip(shift).for_each(|(v, s)| *v = (f64::from(*v) + s) as f32);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// How a loaded clip moves each bone at `time`, as the rotation about the bone's head and the
    /// offset a pose holds. Scale keys are left out.
    pub(crate) fn sample_loaded(&self, clip: &Clip, time: f64) -> BTreeMap<String, [f64; 6]> {
        let k = self.armature.as_ref().map_or(1.0, |a| a.metres);
        let worlds = if clip.loaded.is_empty() { Vec::new() } else { self.rest_worlds(k) };
        let mut out = BTreeMap::new();
        for (name, channels) in &clip.loaded {
            let Some(i) = self.bones.iter().position(|b| b.name == *name) else { continue };
            let Some(d) = self.loaded_motion(i, &worlds, channels, time) else { continue };
            let (_, q, _) = decompose(&d);
            let head = self.bones[i].head;
            let moved = model(apply(&d, yup(head.map(|v| v * k))), k);
            // The same turn about model axes: glTF (x, y, z) is model (x, -z, y).
            let turn = compose([0.0; 3], [q[0], -q[2], q[1], q[3]], [1.0; 3]);
            let m: [[f64; 3]; 3] = std::array::from_fn(|r| std::array::from_fn(|c| turn[r][c]));
            let e = crate::rig::euler_xyz_deg(&m);
            out.insert(name.clone(), [e[0], e[1], e[2], moved[0] - head[0], moved[1] - head[1], moved[2] - head[2]]);
        }
        out
    }

    /// The change a loaded clip makes to bone `i` before its parents move it, in the scene's space.
    pub(crate) fn loaded_motion(&self, i: usize, worlds: &[Mat4], channels: &[Arc<Channel>], time: f64) -> Option<Mat4> {
        let parent = self.bones.iter().position(|b| b.name == self.bones[i].parent);
        let parent = parent.map_or_else(|| self.armature_world(), |p| worlds[p]);
        let (mut t, mut q, mut s) = decompose(&mul(&inverse(&parent)?, &worlds[i]));
        for channel in channels {
            let v = channel.sample(time);
            match channel.path.as_str() {
                "translation" => t.copy_from_slice(&v),
                "rotation" => q.copy_from_slice(&v),
                _ => s.copy_from_slice(&v),
            }
        }
        Some(mul(&mul(&parent, &compose(t, q, s)), &inverse(&worlds[i])?))
    }
}

/// What the mesh reader needs to know about the skins of a file, and what it gives back.
pub(crate) struct SkinReader {
    /// Per mesh node: rig bone and skin matrix (joint times inverse bind) of each joint.
    pub skins: HashMap<usize, Vec<(usize, Mat4)>>,
    /// Mesh nodes without a skin that hang from a bone.
    pub rigid: HashMap<usize, usize>,
    /// Per part read: the node it came from, and its weights when it is skinned.
    pub parts: Vec<(usize, Option<crate::rig_morph::VertexWeights>)>,
    /// Parts whose bind pose is not the pose the file rests in.
    pub rebound: bool,
    /// Whether the file has any mesh.
    pub meshes: bool,
    pub extra_influences: bool,
}

impl SkinReader {
    /// The one matrix that places all vertices of a skinned node, if its joints agree on it.
    pub fn placement(&self, node: usize) -> Option<Mat4> {
        let joints = self.skins.get(&node)?;
        let first = joints.first()?.1;
        let size = first.iter().flatten().fold(1e-9f64, |m, v| m.max(v.abs()));
        let same = |m: &Mat4| m.iter().flatten().zip(first.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-4 * size);
        joints.iter().all(|(_, m)| same(m)).then_some(first)
    }

    /// Weights of every vertex of a primitive: joints of the skin, largest four, summing to one.
    pub fn weights(&mut self, gltf: &Value, bin: &[u8], attributes: &Value, count: usize) -> Result<Vec<Vec<(usize, f64)>>, String> {
        let mut out: Vec<Vec<(usize, f64)>> = vec![Vec::new(); count];
        for set in 0..8 {
            let (Some(j), Some(w)) = (
                attributes[format!("JOINTS_{set}")].as_u64(),
                attributes[format!("WEIGHTS_{set}")].as_u64(),
            ) else {
                break;
            };
            let (joints, weights) = (numbers(gltf, bin, j)?, numbers(gltf, bin, w)?);
            if joints.1 != 4 || weights.1 != 4 || joints.0.len() != count * 4 || weights.0.len() != count * 4 {
                return Err("GLB skin weights do not match their mesh".into());
            }
            for (i, vertex) in out.iter_mut().enumerate() {
                for c in i * 4..i * 4 + 4 {
                    if weights.0[c] > 0.0 {
                        vertex.push((joints.0[c] as usize, weights.0[c]));
                    }
                }
            }
        }
        for vertex in &mut out {
            if vertex.len() > 4 {
                self.extra_influences = true;
                vertex.sort_by(|a, b| b.1.total_cmp(&a.1));
                vertex.truncate(4);
            }
            let total: f64 = vertex.iter().map(|v| v.1).sum();
            if (total - 1.0).abs() > 1e-6 && total > 0.0 {
                vertex.iter_mut().for_each(|v| v.1 /= total);
            }
        }
        Ok(out)
    }
}

/// Any accessor as numbers, with how many make one element. Bounds are checked.
pub(crate) fn numbers(gltf: &Value, bin: &[u8], index: u64) -> Result<(Vec<f64>, usize), String> {
    let bad = || "GLB has a malformed accessor".to_string();
    let int = |v: &Value| v.as_u64().and_then(|v| usize::try_from(v).ok());
    let acc = gltf["accessors"].get(index as usize).ok_or_else(bad)?;
    let count = int(&acc["count"]).ok_or_else(bad)?;
    let width = match acc["type"].as_str() {
        Some("SCALAR") => 1,
        Some("VEC2") => 2,
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        Some("MAT4") => 16,
        _ => return Err(bad()),
    };
    let normalized = acc["normalized"] == true;
    let read = |view: &Value, offset: usize, component: u64, n: usize, width: usize, normalized: bool| -> Result<Vec<f64>, String> {
        let size = match component {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return Err(bad()),
        };
        let view = gltf["bufferViews"].get(int(view).ok_or_else(bad)?).ok_or_else(bad)?;
        let start = int(&view["byteOffset"]).unwrap_or(0).checked_add(offset).ok_or_else(bad)?;
        let stride = int(&view["byteStride"]).unwrap_or(size * width);
        let end = n.saturating_sub(1).checked_mul(stride).and_then(|v| v.checked_add(size * width)).and_then(|v| v.checked_add(start));
        if stride < size * width || (n > 0 && end.is_none_or(|e| e > bin.len())) {
            return Err(bad());
        }
        let mut out = Vec::with_capacity(n * width);
        for i in 0..n * width {
            let b = &bin[start + i / width * stride + i % width * size..];
            let (value, max) = match component {
                5120 => (f64::from(b[0] as i8), 127.0),
                5121 => (f64::from(b[0]), 255.0),
                5122 => (f64::from(i16::from_le_bytes([b[0], b[1]])), 32767.0),
                5123 => (f64::from(u16::from_le_bytes([b[0], b[1]])), 65535.0),
                5125 => (f64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])), 1.0),
                _ => (f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])), 1.0),
            };
            if !value.is_finite() {
                return Err("GLB has a non-finite number".into());
            }
            out.push(if normalized && component != 5126 { (value / max).max(-1.0) } else { value });
        }
        Ok(out)
    };
    let component = |v: &Value| v["componentType"].as_u64().ok_or_else(bad);
    let mut out = if acc["bufferView"].is_null() {
        if count > crate::import::max_import_faces() * 3 {
            return Err(bad());
        }
        vec![0.0; count * width]
    } else {
        read(&acc["bufferView"], int(&acc["byteOffset"]).unwrap_or(0), component(acc)?, count, width, normalized)?
    };
    let sparse = &acc["sparse"];
    if !sparse.is_null() {
        let n = int(&sparse["count"]).ok_or_else(bad)?;
        let (at, values) = (&sparse["indices"], &sparse["values"]);
        let places = read(&at["bufferView"], int(&at["byteOffset"]).unwrap_or(0), component(at)?, n, 1, false)?;
        let values = read(&values["bufferView"], int(&values["byteOffset"]).unwrap_or(0), component(acc)?, n, width, normalized)?;
        for (place, value) in places.iter().zip(values.chunks(width)) {
            let at = *place as usize * width;
            out.get_mut(at..at + width).ok_or_else(bad)?.copy_from_slice(value);
        }
    }
    Ok((out, width))
}

/// The JSON and binary chunk of a GLB.
pub(crate) fn chunks(glb: &[u8]) -> Result<(Value, &[u8]), String> {
    let word = |at: usize| glb.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    if glb.get(..4) != Some(b"glTF") {
        return Err("not a .glb file".into());
    }
    let len = word(12).ok_or("GLB too short")?;
    let text = glb.get(20..len.checked_add(20).ok_or("GLB too short")?).ok_or("GLB too short")?;
    let json = serde_json::from_slice(text).map_err(|e| format!("GLB JSON parse: {e}"))?;
    let bin = match word(20 + len) {
        Some(n) => glb.get(28 + len..(28 + len).saturating_add(n)).ok_or("GLB too short")?,
        None => &[],
    };
    Ok((json, bin))
}

/// The skeleton and clips of a skinned `.glb`, with what the mesh reader needs for its weights and
/// lines about what was left out. `k` is metres per model unit.
pub(crate) fn read_rig(glb: &[u8], k: f64) -> Result<(Rig, SkinReader, Vec<String>), String> {
    let (gltf, bin) = chunks(glb)?;
    let empty = Vec::new();
    let list = |key: &str| gltf[key].as_array().unwrap_or(&empty);
    let nodes = list("nodes");
    let index = |v: &Value| v.as_u64().map(|v| v as usize).filter(|&v| v < nodes.len());
    let mut notes = Vec::new();

    let mut parent: Vec<Option<usize>> = vec![None; nodes.len()];
    for (i, node) in nodes.iter().enumerate() {
        for child in node["children"].as_array().into_iter().flatten().filter_map(index) {
            if parent[child].replace(i).is_some() {
                return Err("GLB node has two parents".into());
            }
        }
    }
    let locals: Vec<Mat4> = nodes.iter().map(crate::import::node_local_matrix).collect();
    let mut worlds: Vec<Mat4> = Vec::with_capacity(nodes.len());
    for i in 0..nodes.len() {
        let (mut m, mut at, mut hops) = (locals[i], i, 0);
        while let Some(p) = parent[at] {
            m = mul(&locals[p], &m);
            at = p;
            hops += 1;
            if hops > nodes.len() {
                return Err("GLB nodes form a cycle".into());
            }
        }
        worlds.push(m);
    }

    // Joints of every skin, in the order of the first, plus plain nodes that lie between them.
    let mut joints: Vec<usize> = Vec::new();
    for joint in list("skins").iter().filter_map(|s| s["joints"].as_array()).flatten() {
        let joint = index(joint).ok_or("GLB skin names a missing node")?;
        if !joints.contains(&joint) {
            joints.push(joint);
        }
    }
    if joints.is_empty() {
        return Err("the file has no skin; use load_scene for a model without a skeleton".into());
    }
    let listed = joints.len();
    for i in 0..listed {
        let mut between = Vec::new();
        let mut at = parent[joints[i]];
        while let Some(p) = at {
            if joints.contains(&p) {
                joints.append(&mut between);
                break;
            }
            between.push(p);
            at = parent[p];
        }
    }
    if joints.len() > listed {
        notes.push(format!("{} plain nodes between bones became bones", joints.len() - listed));
    }

    let mut names: Vec<String> = Vec::new();
    for &j in &joints {
        let base = nodes[j]["name"].as_str().filter(|n| !n.is_empty()).map_or(format!("joint_{j}"), str::to_string);
        let mut name = base.clone();
        let mut n = 2;
        while names.contains(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        names.push(name);
    }
    let bone_of: HashMap<usize, usize> = joints.iter().enumerate().map(|(i, &j)| (j, i)).collect();

    // Roots hang from the armature node: the parent of the first root.
    let root_parent = joints.iter().find(|j| parent[**j].is_none_or(|p| !bone_of.contains_key(&p))).and_then(|j| parent[*j]);
    let armature = Armature {
        name: root_parent.and_then(|p| nodes[p]["name"].as_str()).unwrap_or("Skeleton").to_string(),
        world: root_parent.map_or(IDENTITY, |p| worlds[p]),
        metres: k,
    };
    let back = inverse(&armature.world).ok_or("the skeleton's parent node has no size")?;
    let heads: Vec<[f64; 3]> = joints.iter().map(|&j| model([0, 1, 2].map(|r| worlds[j][r][3]), k)).collect();
    let mut rig = Rig::default();
    let mut mirrored = 0;
    for (i, &j) in joints.iter().enumerate() {
        let up = parent[j].and_then(|p| bone_of.get(&p).copied());
        inverse(&worlds[j]).ok_or_else(|| format!("bone '{}' has no size", names[i]))?;
        let plain = nodes[j]["matrix"].is_null() && (up.is_some() || parent[j] == root_parent);
        let local = if up.is_some() || parent[j] == root_parent { locals[j] } else { mul(&back, &worlds[j]) };
        let (mut translation, mut rotation, mut scale) = decompose(&local);
        if scale[0] < 0.0 {
            mirrored += 1;
        }
        if plain {
            let get = |key: &str, into: &mut [f64], default: f64| {
                for (c, v) in into.iter_mut().enumerate() {
                    *v = nodes[j][key][c].as_f64().unwrap_or(if key == "rotation" && c == 3 { 1.0 } else { default });
                }
            };
            get("translation", &mut translation, 0.0);
            get("rotation", &mut rotation, 0.0);
            get("scale", &mut scale, 1.0);
        }
        // The tail only steers IK, hitboxes and previews: the middle of the children, or on along
        // the parent's line for a bone that ends the chain.
        let children: Vec<[f64; 3]> =
            joints.iter().zip(&heads).filter(|(c, _)| parent[**c] == Some(j)).map(|(_, h)| *h).collect();
        let head = Vec3::from_array(heads[i]);
        let mean = children.iter().fold(Vec3::ZERO, |s, h| s + Vec3::from_array(*h)) * (1.0 / children.len().max(1) as f64);
        let from = up.map_or(head, |p| Vec3::from_array(heads[p]));
        let tail = if !children.is_empty() && (mean - head).len() > 1e-6 {
            mean
        } else if (head - from).len() > 1e-6 {
            head + (head - from) * 0.5
        } else {
            head + Vec3::new(0.0, 0.0, 0.1 / k)
        };
        rig.bones.push(Bone {
            name: names[i].clone(),
            parent: up.map_or(String::new(), |p| names[p].clone()),
            head: heads[i],
            tail: tail.to_array(),
            rest: Some(Rest { translation, rotation, scale, world: worlds[j] }),
            orient: false,
        });
    }
    if mirrored > 0 {
        notes.push(format!("{mirrored} bones are mirrored (negative scale); they are written back as they are, but keys added to them may turn the wrong way"));
    }
    rig.armature = Some(armature);

    let mut reader = SkinReader {
        skins: HashMap::new(),
        rigid: HashMap::new(),
        parts: Vec::new(),
        rebound: false,
        meshes: nodes.iter().any(|n| !n["mesh"].is_null()),
        extra_influences: false,
    };
    for (i, node) in nodes.iter().enumerate().filter(|(_, n)| !n["mesh"].is_null()) {
        if let Some(skin) = node["skin"].as_u64() {
            let skin = list("skins").get(skin as usize).ok_or("GLB node names a missing skin")?;
            let own: Vec<usize> = skin["joints"].as_array().into_iter().flatten().filter_map(index).collect();
            let binds = match skin["inverseBindMatrices"].as_u64() {
                Some(a) => numbers(&gltf, bin, a)?.0,
                None => Vec::new(),
            };
            let matrices = own
                .iter()
                .enumerate()
                .map(|(n, j)| {
                    let bind = match binds.get(n * 16..n * 16 + 16) {
                        Some(m) => std::array::from_fn(|r| std::array::from_fn(|c| m[c * 4 + r])),
                        None => IDENTITY,
                    };
                    (bone_of[j], mul(&worlds[*j], &bind))
                })
                .collect();
            reader.skins.insert(i, matrices);
        } else {
            let mut at = parent[i];
            while let Some(p) = at {
                if let Some(&bone) = bone_of.get(&p) {
                    reader.rigid.insert(i, bone);
                    break;
                }
                at = parent[p];
            }
        }
    }

    let (mut other, mut morphs) = (0, 0);
    for (n, animation) in list("animations").iter().enumerate() {
        let base = animation["name"].as_str().filter(|n| !n.is_empty()).map_or(format!("clip_{}", n + 1), str::to_string);
        let mut name = base.clone();
        let mut n = 2;
        while rig.anims.contains_key(&name) {
            name = format!("{base}_{n}");
            n += 1;
        }
        let mut clip = Clip::default();
        for channel in animation["channels"].as_array().into_iter().flatten() {
            let path = channel["target"]["path"].as_str().unwrap_or_default();
            if path == "weights" {
                morphs += 1;
                continue;
            }
            let Some(&bone) = index(&channel["target"]["node"]).and_then(|j| bone_of.get(&j)) else {
                other += 1;
                continue;
            };
            if !matches!(path, "translation" | "rotation" | "scale") {
                continue;
            }
            let sampler = &animation["samplers"][channel["sampler"].as_u64().unwrap_or(u64::MAX) as usize];
            let read = |key: &str| numbers(&gltf, bin, sampler[key].as_u64().ok_or("GLB clip without keys")?);
            let float = |v: Vec<f64>| v.into_iter().map(|v| v as f32).collect::<Vec<f32>>();
            let loaded = Channel {
                path: path.into(),
                interpolation: sampler["interpolation"].as_str().unwrap_or("LINEAR").into(),
                times: float(read("input")?.0),
                values: float(read("output")?.0),
            };
            let per_key = loaded.width() * if loaded.interpolation == "CUBICSPLINE" { 3 } else { 1 };
            if loaded.times.is_empty() || loaded.values.len() != loaded.times.len() * per_key || loaded.times.windows(2).any(|t| t[0] >= t[1]) {
                return Err(format!("clip '{name}' has malformed keys for bone '{}'", names[bone]));
            }
            clip.loaded.entry(names[bone].clone()).or_default().push(Arc::new(loaded));
        }
        if !clip.loaded.is_empty() {
            rig.anims.insert(name, clip);
        }
    }
    if other > 0 {
        notes.push(format!("{other} animation channels of nodes that are not bones were left out"));
    }
    if morphs > 0 || list("meshes").iter().any(|m| m["primitives"].as_array().is_some_and(|p| p.iter().any(|p| !p["targets"].is_null()))) {
        notes.push("morph targets were left out".into());
    }
    Ok((rig, reader, notes))
}

/// Joint nodes, armature and inverse bind matrices for a rig with loaded bones: the nodes in rig
/// order, the armature without children, and the matrices column by column.
pub(crate) fn joint_nodes(rig: &Rig, k: f64) -> Result<(Vec<Value>, Value, Vec<f64>), String> {
    let worlds = rig.rest_worlds(k);
    let armature = rig.armature_world();
    let f32s = |v: &[f64]| json!(v.iter().map(|v| *v as f32).collect::<Vec<f32>>());
    let mut nodes = Vec::new();
    let mut binds = Vec::new();
    for (i, bone) in rig.bones.iter().enumerate() {
        let mut node = json!({"name": bone.name});
        let (t, q, s) = match &bone.rest {
            Some(rest) => (rest.translation, rest.rotation, rest.scale),
            None => {
                let parent = rig.bones.iter().position(|b| b.name == bone.parent).map_or(armature, |p| worlds[p]);
                let local = mul(&inverse(&parent).ok_or("a bone has no size")?, &worlds[i]);
                let (t, mut q, mut s) = decompose(&local);
                if q[3].abs() > 1.0 - 1e-12 {
                    q = [0.0, 0.0, 0.0, 1.0];
                }
                if s.iter().all(|v| (v - 1.0).abs() < 1e-9) {
                    s = [1.0; 3];
                }
                (t, q, s)
            }
        };
        node["translation"] = f32s(&t);
        if q != [0.0, 0.0, 0.0, 1.0] {
            node["rotation"] = f32s(&q);
        }
        if s != [1.0; 3] {
            node["scale"] = f32s(&s);
        }
        nodes.push(node);
        let bind = inverse(&worlds[i]).ok_or("a bone has no size")?;
        binds.extend((0..16).map(|n| bind[n % 4][n / 4]));
    }
    let mut root = json!({"name": rig.armature.as_ref().map_or("Skeleton", |a| a.name.as_str())});
    if armature != IDENTITY {
        root["matrix"] = json!((0..16).map(|n| armature[n % 4][n / 4]).collect::<Vec<f64>>());
    }
    Ok((nodes, root, binds))
}
