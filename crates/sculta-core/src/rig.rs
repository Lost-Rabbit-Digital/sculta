//! Native rig posing: bones, part binding, named poses, animation clips and forward kinematics.
//!
//! The JSON form holds the same data (extra keys are
//! ignored) plus an optional `poses` map. Everything is in Sculta's Z-up model coordinates.
//!
//! A pose maps a bone to `[rx, ry, rz]` degrees (Euler XYZ, `Rz*Ry*Rx`, the same as `rot(...)`),
//! optionally followed by `[ox, oy, oz]` to offset the bone. Rotations turn the bone about its
//! `head` using the model's own axes, so `[0, 0, 90]` is a quarter turn about Z whatever the
//! bone's direction. A child follows its parent: `W(child) = W(parent) * D(child)`.

use crate::instancing::Trs;
use crate::math::Vec3;
use crate::mesh::{Material, PolyMesh};
use crate::scene::Scene;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Bone {
    pub name: String,
    #[serde(default)]
    pub parent: String,
    pub head: [f64; 3],
    pub tail: [f64; 3],
}

/// A part follows one bone rigidly, or bends smoothly along several.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Bind {
    One(String),
    Many(Vec<String>),
}

impl Bind {
    pub fn bones(&self) -> &[String] {
        match self {
            Bind::One(b) => std::slice::from_ref(b),
            Bind::Many(v) => v,
        }
    }
}

/// Keys are `[time, rx, ry, rz]` or `[time, rx, ry, rz, ox, oy, oz]`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Clip {
    #[serde(default)]
    pub length: Option<f64>,
    #[serde(default)]
    pub tracks: BTreeMap<String, Vec<Vec<f64>>>,
}

impl Clip {
    /// Declared length, or the last key time.
    pub fn duration(&self) -> f64 {
        self.length.unwrap_or_else(|| {
            self.tracks.values().flatten().filter_map(|k| k.first().copied()).fold(0.0, f64::max)
        })
    }
}

/// Rotation degrees and offset per bone. Bones left out stay at rest.
pub type Pose = BTreeMap<String, [f64; 6]>;

/// How a part bound to several bones shares them out.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Skin {
    /// Exponent of `1 / distance`: higher keeps each vertex closer to one bone.
    pub falloff: f64,
    /// Bones per vertex, 1 to 4.
    pub influences: usize,
}

impl Default for Skin {
    fn default() -> Self {
        Self { falloff: 4.0, influences: 2 }
    }
}

/// A spherical weight brush: vertices of `part` near `center` move their weight to `bone`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Brush {
    pub part: String,
    pub bone: String,
    pub center: [f64; 3],
    pub radius: f64,
    /// How much of the weight moves at the centre, 0 to 1.
    #[serde(default = "full")]
    pub strength: f64,
    /// Share of the radius that gets full strength before fading out, 0 to 1.
    #[serde(default)]
    pub hardness: f64,
}

fn full() -> f64 {
    1.0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Rig {
    #[serde(default)]
    pub bones: Vec<Bone>,
    #[serde(default)]
    pub bind: BTreeMap<String, Bind>,
    #[serde(default)]
    pub poses: BTreeMap<String, BTreeMap<String, Vec<f64>>>,
    #[serde(default)]
    pub anims: BTreeMap<String, Clip>,
    /// Spring-bone settings (`root`, `end`, `stiffness`, ...). glTF cannot carry them, so a rigged
    /// export writes them beside the model for the engine to simulate.
    #[serde(default)]
    pub springs: Vec<serde_json::Value>,
    /// Per-part overrides of how a smooth bind shares weight.
    #[serde(default)]
    pub skin: BTreeMap<String, Skin>,
    /// Weight brushes, applied in order after the automatic weights.
    #[serde(default)]
    pub weights: Vec<Brush>,
}

/// `p' = r * p + t`
#[derive(Clone, Copy)]
struct Affine {
    r: [[f64; 3]; 3],
    t: Vec3,
}

const IDENT: Affine = Affine {
    r: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    t: Vec3 { x: 0.0, y: 0.0, z: 0.0 },
};

fn mat_mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut o = [[0.0; 3]; 3];
    for (i, row) in o.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

impl Affine {
    fn apply(&self, p: Vec3) -> Vec3 {
        p.mul_mat3(&self.r) + self.t
    }
    fn then_local(&self, local: &Affine) -> Affine {
        Affine { r: mat_mul(&self.r, &local.r), t: local.t.mul_mat3(&self.r) + self.t }
    }
}

fn transpose(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| m[j][i]))
}

/// The smallest rotation turning unit vector `from` onto unit vector `to`.
fn shortest_arc(from: Vec3, to: Vec3) -> [[f64; 3]; 3] {
    let cos = from.dot(to).clamp(-1.0, 1.0);
    let cross = from.cross(to);
    let (axis, sin) = if cross.len() > 1e-12 {
        (cross.normalized(), cross.len())
    } else if cos > 0.0 {
        return IDENT.r;
    } else {
        // Opposite directions: any axis across `from` will do.
        let other = if from.x.abs() < 0.9 { Vec3::new(1.0, 0.0, 0.0) } else { Vec3::new(0.0, 1.0, 0.0) };
        (from.cross(other).normalized(), 0.0)
    };
    let (x, y, z, k) = (axis.x, axis.y, axis.z, 1.0 - cos);
    [
        [cos + x * x * k, x * y * k - z * sin, x * z * k + y * sin],
        [y * x * k + z * sin, cos + y * y * k, y * z * k - x * sin],
        [z * x * k - y * sin, z * y * k + x * sin, cos + z * z * k],
    ]
}

/// Inverse of `Vec3::euler_xyz_deg_matrix` (`Rz*Ry*Rx`).
fn euler_xyz_deg(m: &[[f64; 3]; 3]) -> [f64; 3] {
    let sin_y = (-m[2][0]).clamp(-1.0, 1.0);
    let (x, z) = if sin_y.abs() < 1.0 - 1e-9 {
        (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
    } else {
        // Only x - z (or x + z) is defined here, so put all of it in x.
        ((-m[1][2]).atan2(m[1][1]), 0.0)
    };
    [x.to_degrees(), sin_y.asin().to_degrees(), z.to_degrees()]
}

fn pose_entry(values: &[f64], ctx: &str) -> Result<[f64; 6], String> {
    if (values.len() != 3 && values.len() != 6) || values.iter().any(|v| !v.is_finite()) {
        return Err(format!("{ctx}: expected [rx, ry, rz] or [rx, ry, rz, ox, oy, oz] degrees/units"));
    }
    let mut out = [0.0; 6];
    out[..values.len()].copy_from_slice(values);
    Ok(out)
}

fn segment_distance(p: Vec3, a: Vec3, b: Vec3) -> f64 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.len_sq().max(1e-9)).clamp(0.0, 1.0);
    (p - (a + ab * t)).len()
}

impl Rig {
    pub fn is_empty(&self) -> bool {
        self.bones.is_empty()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let rig: Rig = serde_json::from_str(text).map_err(|e| format!("rig JSON: {e}"))?;
        rig.validate()?;
        Ok(rig)
    }

    pub fn bone(&self, name: &str) -> Option<&Bone> {
        self.bones.iter().find(|b| b.name == name)
    }

    /// Checks names, parents (no cycles), bindings and stored poses and clips.
    pub fn validate(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for b in &self.bones {
            if !seen.insert(b.name.as_str()) {
                return Err(format!("rig: duplicate bone '{}'", b.name));
            }
            let all = b.head.iter().chain(&b.tail);
            if all.into_iter().any(|v| !v.is_finite()) {
                return Err(format!("rig: bone '{}' has a non-finite head or tail", b.name));
            }
        }
        for b in &self.bones {
            if !b.parent.is_empty() && !seen.contains(b.parent.as_str()) {
                return Err(format!("rig: bone '{}' has unknown parent '{}'", b.name, b.parent));
            }
            let (mut cur, mut hops) = (b, 0);
            while !cur.parent.is_empty() {
                cur = self.bone(&cur.parent).expect("parents checked above");
                hops += 1;
                if hops > self.bones.len() {
                    return Err(format!("rig: bone '{}' is in a parent cycle", b.name));
                }
            }
        }
        for (part, bind) in &self.bind {
            if bind.bones().is_empty() {
                return Err(format!("rig: part '{part}' is bound to no bone"));
            }
            for bone in bind.bones() {
                if !seen.contains(bone.as_str()) {
                    return Err(format!("rig: part '{part}' is bound to unknown bone '{bone}'"));
                }
            }
        }
        for (name, pose) in &self.poses {
            for (bone, v) in pose {
                if !seen.contains(bone.as_str()) {
                    return Err(format!("rig: pose '{name}' names unknown bone '{bone}'"));
                }
                pose_entry(v, &format!("rig: pose '{name}' bone '{bone}'"))?;
            }
        }
        for (name, clip) in &self.anims {
            for (bone, keys) in &clip.tracks {
                if !seen.contains(bone.as_str()) {
                    return Err(format!("rig: clip '{name}' animates unknown bone '{bone}'"));
                }
                for k in keys {
                    if k.len() != 4 && k.len() != 7 {
                        return Err(format!(
                            "rig: clip '{name}' bone '{bone}': a key is [t, rx, ry, rz] or [t, rx, ry, rz, ox, oy, oz]"
                        ));
                    }
                    pose_entry(&k[1..], &format!("rig: clip '{name}' bone '{bone}'"))?;
                }
            }
        }
        for (part, skin) in &self.skin {
            if !(skin.falloff.is_finite() && skin.falloff > 0.0) || !(1..=4).contains(&skin.influences) {
                return Err(format!("rig: skin of '{part}' needs falloff > 0 and 1 to 4 influences"));
            }
        }
        for brush in &self.weights {
            if !seen.contains(brush.bone.as_str()) {
                return Err(format!("rig: weight brush on '{}' names unknown bone '{}'", brush.part, brush.bone));
            }
            let numbers = brush.center.iter().chain([&brush.radius, &brush.strength, &brush.hardness]);
            if numbers.into_iter().any(|v| !v.is_finite()) || brush.radius <= 0.0 {
                return Err(format!("rig: weight brush on '{}' needs finite numbers and radius > 0", brush.part));
            }
            if !self.bind.contains_key(&brush.part) {
                return Err(format!("rig: weight brush on '{}', which has no bind()", brush.part));
            }
        }
        for spring in &self.springs {
            for key in ["root", "end"] {
                let bone = spring.get(key).and_then(|v| v.as_str()).unwrap_or_default();
                if !seen.contains(bone) {
                    return Err(format!("rig: spring '{key}' names unknown bone '{bone}'"));
                }
            }
        }
        Ok(())
    }

    /// Skin weights of a model-space point of `part`: up to four `(index into self.bones,
    /// weight)` pairs summing to one, or none when the part is not bound.
    pub(crate) fn skin_weights(&self, part: &str, p: Vec3) -> Vec<(usize, f64)> {
        let Some(bind) = self.bind.get(part) else { return Vec::new() };
        let skin = self.skin.get(part).copied().unwrap_or_default();
        let index = |name: &str| self.bones.iter().position(|b| b.name == name);
        let mut near: Vec<(f64, usize)> = bind
            .bones()
            .iter()
            .filter_map(|n| index(n))
            .map(|i| {
                let b = &self.bones[i];
                (segment_distance(p, Vec3::from_array(b.head), Vec3::from_array(b.tail)), i)
            })
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        near.truncate(skin.influences.clamp(1, 4));
        let closest = near.first().map_or(1.0, |n| n.0.max(1e-4));
        // Relative to the closest bone, so a steep falloff cannot underflow to nothing.
        let w: Vec<f64> = near.iter().map(|(d, _)| (closest / d.max(1e-4)).powf(skin.falloff)).collect();
        let total: f64 = w.iter().sum();
        let mut out: Vec<(usize, f64)> = near.iter().zip(w).map(|(&(_, i), wi)| (i, wi / total)).collect();

        for brush in self.weights.iter().filter(|b| b.part == part) {
            let Some(bone) = index(&brush.bone) else { continue };
            let reach = (p - Vec3::from_array(brush.center)).len() / brush.radius;
            if reach >= 1.0 {
                continue;
            }
            let hard = brush.hardness.clamp(0.0, 0.999);
            let fade = ((1.0 - reach) / (1.0 - hard)).min(1.0);
            let amount = brush.strength.clamp(0.0, 1.0) * fade * fade * (3.0 - 2.0 * fade);
            for (_, weight) in &mut out {
                *weight *= 1.0 - amount;
            }
            match out.iter_mut().find(|(i, _)| *i == bone) {
                Some((_, weight)) => *weight += amount,
                None => out.push((bone, amount)),
            }
        }
        out.retain(|(_, w)| *w > 1e-6);
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.truncate(4);
        let total: f64 = out.iter().map(|(_, w)| w).sum();
        for (_, weight) in &mut out {
            *weight /= total;
        }
        out
    }

    /// The scene coloured by skin weight, one colour per bone, for checking a bind. Unbound
    /// parts are grey. Returns the bone colours as a legend.
    pub fn weight_mesh(&self, scene: &Scene) -> Result<(PolyMesh, String), String> {
        self.validate()?;
        const PALETTE: [(&str, [f32; 3]); 8] = [
            ("red", [0.90, 0.20, 0.20]),
            ("green", [0.20, 0.75, 0.25]),
            ("blue", [0.20, 0.40, 0.95]),
            ("yellow", [0.95, 0.85, 0.15]),
            ("magenta", [0.85, 0.25, 0.85]),
            ("cyan", [0.15, 0.85, 0.85]),
            ("orange", [0.95, 0.55, 0.10]),
            ("white", [0.95, 0.95, 0.95]),
        ];
        let mut out: Option<PolyMesh> = None;
        for node in scene.placed_nodes() {
            let mut mesh = node.world_mesh().into_owned();
            let colors: Vec<[f32; 3]> = mesh
                .verts
                .iter()
                .map(|&v| {
                    let weights = self.skin_weights(node.name, v);
                    if weights.is_empty() {
                        return [0.45; 3];
                    }
                    std::array::from_fn(|c| {
                        weights.iter().map(|&(i, w)| PALETTE[i % PALETTE.len()].1[c] * w as f32).sum()
                    })
                })
                .collect();
            let mut materials: Vec<Material> = Vec::new();
            let mut seen: BTreeMap<[u8; 3], u16> = BTreeMap::new();
            for face in &mut mesh.faces {
                let n = face.verts.len().max(1) as f32;
                let mean: [f32; 3] =
                    std::array::from_fn(|c| face.verts.iter().map(|&v| colors[v][c]).sum::<f32>() / n);
                // Coarse steps keep the material list short.
                let key = mean.map(|c| (c * 24.0).round() as u8);
                face.mat_id = *seen.entry(key).or_insert_with(|| {
                    let material = Material {
                        name: format!("w{}", materials.len()),
                        color: [mean[0], mean[1], mean[2], 1.0],
                        ..Material::default()
                    };
                    materials.push(material);
                    (materials.len() - 1) as u16
                });
            }
            mesh.materials = materials;
            match &mut out {
                None => out = Some(mesh),
                Some(acc) => acc.append_mesh(&mesh),
            }
        }
        let legend = self
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| format!("{}={}", b.name, PALETTE[i % PALETTE.len()].0))
            .collect::<Vec<_>>()
            .join(" ");
        Ok((out.ok_or("scene has no parts")?, format!("weights: {legend}")))
    }

    /// Add a spring-bone chain; `settings` are `(name, value)` pairs such as `("drag", 0.3)`.
    pub fn add_spring(&mut self, root: &str, end: &str, settings: &[(&str, f64)]) {
        let mut spring = serde_json::Map::new();
        spring.insert("root".into(), root.into());
        spring.insert("end".into(), end.into());
        for &(key, value) in settings {
            spring.insert(key.into(), value.into());
        }
        self.springs.push(spring.into());
    }

    /// Names of poses and clips, for error messages.
    pub fn pose_names(&self) -> Vec<String> {
        let mut names = vec!["rest".to_string()];
        names.extend(self.poses.keys().cloned());
        names.extend(self.anims.keys().map(|a| format!("{a} (clip)")));
        names
    }

    /// `rest`, a stored pose, or a stored clip sampled at `time` (seconds).
    pub fn pose_named(&self, name: &str, time: f64) -> Result<Pose, String> {
        if name == "rest" {
            return Ok(Pose::new());
        }
        if let Some(p) = self.poses.get(name) {
            return p
                .iter()
                .map(|(b, v)| Ok((b.clone(), pose_entry(v, &format!("pose '{name}' bone '{b}'"))?)))
                .collect();
        }
        if let Some(clip) = self.anims.get(name) {
            return Ok(Self::sample(clip, time));
        }
        Err(format!("unknown pose or clip '{name}' (have: {})", self.pose_names().join(", ")))
    }

    /// Linear interpolation of each track, held before the first key and after the last.
    pub fn sample(clip: &Clip, time: f64) -> Pose {
        let mut pose = Pose::new();
        for (bone, keys) in &clip.tracks {
            let mut keys: Vec<[f64; 7]> = keys
                .iter()
                .filter(|k| k.len() == 4 || k.len() == 7)
                .map(|k| {
                    let mut a = [0.0; 7];
                    a[..k.len()].copy_from_slice(k);
                    a
                })
                .collect();
            keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let (Some(first), Some(last)) = (keys.first(), keys.last()) else { continue };
            let v = if time <= first[0] {
                *first
            } else if time >= last[0] {
                *last
            } else {
                let i = keys.iter().rposition(|k| k[0] <= time).unwrap_or(0);
                let (a, b) = (keys[i], keys[(i + 1).min(keys.len() - 1)]);
                let f = if b[0] > a[0] { (time - a[0]) / (b[0] - a[0]) } else { 0.0 };
                let mut o = [0.0; 7];
                for j in 0..7 {
                    o[j] = a[j] + (b[j] - a[j]) * f;
                }
                o
            };
            pose.insert(bone.clone(), [v[1], v[2], v[3], v[4], v[5], v[6]]);
        }
        pose
    }

    /// Two-bone inverse kinematics: the rotations that put `end`'s tail on `target`, turning `end`
    /// (the forearm or shin) and its parent. `bend` is the direction the elbow or knee should
    /// point; a limb that is already bent at rest keeps its own side without it. Ancestors are
    /// taken as `pose` has them, and the target is in model coordinates.
    ///
    /// Returns `(upper bone, angles)` and `(end bone, angles)` as Euler XYZ degrees.
    pub fn solve_reach(
        &self,
        pose: &Pose,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
    ) -> Result<Vec<(String, [f64; 3])>, String> {
        if chain != 2 {
            return self.solve_chain(pose, end, target, bend, chain);
        }
        let lower = self.bone(end).ok_or_else(|| format!("unknown bone '{end}'"))?;
        let upper = self
            .bone(&lower.parent)
            .ok_or_else(|| format!("reach needs a two-bone limb: '{end}' has no parent bone"))?;
        let (root, joint, tip) = (
            Vec3::from_array(upper.head),
            Vec3::from_array(lower.head),
            Vec3::from_array(lower.tail),
        );
        let (a, b) = (joint - root, tip - joint);
        let (la, lb) = (a.len(), b.len());
        if la < 1e-9 || lb < 1e-9 {
            return Err(format!("reach: '{end}' or its parent has no length"));
        }
        // Undo what the bones above the limb already do, then solve as if the limb hung at rest.
        let mut above = pose.clone();
        above.remove(&upper.name);
        above.remove(&lower.name);
        let frame = match self.bones.iter().position(|x| x.name == upper.parent) {
            Some(i) => self.world_transforms(&above)?[i],
            None => IDENT,
        };
        let back = transpose(&frame.r);
        let goal = (Vec3::from_array(target) - frame.t).mul_mat3(&back);
        let to = goal - root;
        let dist = to.len();
        let (shortest, longest) = ((la - lb).abs(), la + lb);
        let slack = longest * 1e-6;
        if dist > longest + slack || dist < shortest - slack || dist < 1e-9 {
            return Err(format!(
                "reach: target is {dist:.4} from the head of '{}', but the limb reaches {shortest:.4} to {longest:.4}",
                upper.name
            ));
        }
        let dist = dist.clamp(shortest.max(1e-9), longest);
        let along = to * (1.0 / to.len());

        let side = |v: Vec3, axis: Vec3| v - axis * v.dot(axis);
        let wanted = match bend {
            Some(v) => Vec3::from_array(v).mul_mat3(&back),
            None => {
                let line = (tip - root).normalized();
                let elbow = side(a, line);
                if elbow.len() < la * 1e-3 {
                    return Err(format!("reach: '{end}' is straight at rest, so say which way it bends: bend=(x,y,z)"));
                }
                elbow
            }
        };
        let pole = side(wanted, along);
        if pole.len() < 1e-9 {
            return Err("reach: 'bend' points along the line to the target; give a sideways direction".into());
        }
        let pole = pole.normalized();
        let cos = ((la * la + dist * dist - lb * lb) / (2.0 * la * dist)).clamp(-1.0, 1.0);
        let elbow = (along * cos + pole * (1.0 - cos * cos).sqrt()) * la;
        let first = shortest_arc(a.normalized(), elbow.normalized());
        let forearm = (along * dist - elbow).mul_mat3(&transpose(&first));
        let second = shortest_arc(b.normalized(), forearm.normalized());
        Ok(vec![
            (upper.name.clone(), euler_xyz_deg(&first)),
            (lower.name.clone(), euler_xyz_deg(&second)),
        ])
    }

    /// Longer limbs (tails, tentacles, spines): `end` and its `count - 1` ancestors, solved by
    /// FABRIK. `bend` says which way the middle arches.
    fn solve_chain(
        &self,
        pose: &Pose,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        count: usize,
    ) -> Result<Vec<(String, [f64; 3])>, String> {
        if !(3..=32).contains(&count) {
            return Err("reach: chain is 2 to 32 bones".into());
        }
        let mut bones = vec![self.bone(end).ok_or_else(|| format!("unknown bone '{end}'"))?];
        while bones.len() < count {
            let child = bones[bones.len() - 1];
            bones.push(self.bone(&child.parent).ok_or_else(|| format!("reach: '{end}' has fewer than {count} bones above it"))?);
        }
        bones.reverse();
        let mut rest: Vec<Vec3> = bones.iter().map(|b| Vec3::from_array(b.head)).collect();
        rest.push(Vec3::from_array(bones[count - 1].tail));
        let lengths: Vec<f64> = rest.windows(2).map(|w| (w[1] - w[0]).len()).collect();
        if lengths.iter().any(|&l| l < 1e-9) {
            return Err(format!("reach: a bone in the chain of '{end}' has no length"));
        }

        let mut above = pose.clone();
        for b in &bones {
            above.remove(&b.name);
        }
        let frame = match self.bones.iter().position(|x| x.name == bones[0].parent) {
            Some(i) => self.world_transforms(&above)?[i],
            None => IDENT,
        };
        let back = transpose(&frame.r);
        let goal = (Vec3::from_array(target) - frame.t).mul_mat3(&back);
        let root = rest[0];
        let total: f64 = lengths.iter().sum();
        let longest_one = lengths.iter().copied().fold(0.0, f64::max);
        let shortest = (2.0 * longest_one - total).max(0.0);
        let dist = (goal - root).len();
        if dist > total * (1.0 + 1e-6) || dist < shortest - total * 1e-6 {
            return Err(format!(
                "reach: target is {dist:.4} from the head of '{}', but the chain reaches {shortest:.4} to {total:.4}",
                bones[0].name
            ));
        }

        let mut points = rest.clone();
        if let Some(v) = bend {
            let side = Vec3::from_array(v).mul_mat3(&back).normalized();
            for (i, p) in points.iter_mut().enumerate().skip(1) {
                *p += side * (total * 0.25 * (PI * i as f64 / count as f64).sin());
            }
        }
        let toward = |from: Vec3, to: Vec3, length: f64| {
            let d = to - from;
            let d = if d.len() < 1e-12 { Vec3::new(0.0, 0.0, 1.0) } else { d.normalized() };
            from + d * length
        };
        for _ in 0..200 {
            points[count] = goal;
            for i in (0..count).rev() {
                points[i] = toward(points[i + 1], points[i], lengths[i]);
            }
            points[0] = root;
            for i in 0..count {
                points[i + 1] = toward(points[i], points[i + 1], lengths[i]);
            }
            if (points[count] - goal).len() < total * 1e-6 {
                break;
            }
        }
        if (points[count] - goal).len() > total * 0.01 {
            return Err("reach: could not bend the chain onto the target; give bend= a sideways direction".into());
        }

        // Each bone's turn is relative to what the ones above it already did.
        let mut turned = IDENT.r;
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let want = (points[i + 1] - points[i]).mul_mat3(&transpose(&turned));
            let local = shortest_arc((rest[i + 1] - rest[i]).normalized(), want.normalized());
            turned = mat_mul(&turned, &local);
            out.push((bones[i].name.clone(), euler_xyz_deg(&local)));
        }
        Ok(out)
    }

    /// `solve_reach` stored in the named pose.
    pub fn reach_pose(
        &mut self,
        name: &str,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
    ) -> Result<(), String> {
        let current = if self.poses.contains_key(name) { self.pose_named(name, 0.0)? } else { Pose::new() };
        let solved = self.solve_reach(&current, end, target, bend, chain)?;
        let pose = self.poses.entry(name.to_string()).or_default();
        for (bone, angles) in solved {
            pose.insert(bone, angles.to_vec());
        }
        Ok(())
    }

    /// `solve_reach` stored as keys of a clip at `time`. The target is met at the key; between
    /// keys the angles are interpolated, so add keys where a hand or foot must stay put.
    pub fn reach_key(
        &mut self,
        clip: &str,
        time: f64,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
    ) -> Result<(), String> {
        let current = self.anims.get(clip).map(|c| Self::sample(c, time)).unwrap_or_default();
        let solved = self.solve_reach(&current, end, target, bend, chain)?;
        let tracks = &mut self.anims.entry(clip.to_string()).or_default().tracks;
        for (bone, mut angles) in solved {
            let keys = tracks.entry(bone).or_default();
            // Stay near the key before, so interpolation does not spin the long way round.
            let previous = keys
                .iter()
                .filter(|k| k.len() >= 4 && k[0] < time)
                .max_by(|x, y| x[0].total_cmp(&y[0]));
            if let Some(previous) = previous {
                for (angle, last) in angles.iter_mut().zip(&previous[1..4]) {
                    *angle += ((last - *angle) / 360.0).round() * 360.0;
                }
            }
            keys.retain(|k| k.first() != Some(&time));
            keys.push(vec![time, angles[0], angles[1], angles[2]]);
        }
        Ok(())
    }

    /// Pose delta of every bone, parents first.
    fn world_transforms(&self, pose: &Pose) -> Result<Vec<Affine>, String> {
        for bone in pose.keys() {
            if self.bone(bone).is_none() {
                return Err(format!("pose names unknown bone '{bone}'"));
            }
        }
        let mut out: Vec<Option<Affine>> = vec![None; self.bones.len()];
        fn solve(rig: &Rig, pose: &Pose, i: usize, out: &mut Vec<Option<Affine>>) -> Affine {
            if let Some(a) = out[i] {
                return a;
            }
            let b = &rig.bones[i];
            let parent = if b.parent.is_empty() {
                IDENT
            } else {
                let pi = rig.bones.iter().position(|x| x.name == b.parent).expect("validated");
                solve(rig, pose, pi, out)
            };
            let p = pose.get(&b.name).copied().unwrap_or([0.0; 6]);
            let r = Vec3::euler_xyz_deg_matrix(p[0], p[1], p[2]);
            let head = Vec3::from_array(b.head);
            let t = head + Vec3::new(p[3], p[4], p[5]) - head.mul_mat3(&r);
            let w = parent.then_local(&Affine { r, t });
            out[i] = Some(w);
            w
        }
        for i in 0..self.bones.len() {
            solve(self, pose, i, &mut out);
        }
        Ok(out.into_iter().map(|a| a.expect("solved")).collect())
    }

    /// World position of each bone's head and tail under `pose`: `(name, head, tail)`.
    pub fn posed_bones(&self, pose: &Pose) -> Result<Vec<(String, Vec3, Vec3)>, String> {
        let w = self.world_transforms(pose)?;
        Ok(self
            .bones
            .iter()
            .zip(&w)
            .map(|(b, a)| (b.name.clone(), a.apply(Vec3::from_array(b.head)), a.apply(Vec3::from_array(b.tail))))
            .collect())
    }

    /// The whole scene as one mesh with every bound part moved by `pose`. Parts nobody binds
    /// stay where they are; their names come back so the caller can say so.
    pub fn posed_mesh(&self, scene: &Scene, pose: &Pose) -> Result<(PolyMesh, Vec<String>), String> {
        self.validate()?;
        let world = self.world_transforms(pose)?;
        let index: BTreeMap<&str, usize> =
            self.bones.iter().enumerate().map(|(i, b)| (b.name.as_str(), i)).collect();
        let mut out: Option<PolyMesh> = None;
        let mut unbound = Vec::new();
        let mut seen = BTreeSet::new();
        for node in scene.placed_nodes() {
            let mut mesh = node.world_mesh().into_owned();
            // An instance binds through its own name, else the part it was spawned from.
            if let Some(bind) = self.bind.get(node.name) {
                seen.insert(node.name.to_string());
                let bones = bind.bones();
                if bones.len() == 1 && !self.weights.iter().any(|b| b.part == node.name) {
                    let a = world[index[bones[0].as_str()]];
                    for v in &mut mesh.verts {
                        *v = a.apply(*v);
                    }
                } else {
                    for v in &mut mesh.verts {
                        let mut p = Vec3::new(0.0, 0.0, 0.0);
                        for (i, weight) in self.skin_weights(node.name, *v) {
                            p += world[i].apply(*v) * weight;
                        }
                        *v = p;
                    }
                }
            } else {
                unbound.push(node.name.to_string());
            }
            match &mut out {
                None => out = Some(mesh),
                Some(acc) => acc.append_mesh(&mesh),
            }
        }
        if let Some(missing) = self.bind.keys().find(|p| !seen.contains(*p)) {
            return Err(format!("rig binds part '{missing}', which is not in the scene"));
        }
        Ok((out.ok_or("scene has no parts to pose")?, unbound))
    }
}

/// What to draw: each pose (or clip) at each time becomes one cell.
#[derive(Debug, Clone, Default)]
pub struct PoseRequest {
    /// Names of poses or clips in the rig; empty means `rest`.
    pub poses: Vec<String>,
    pub times: Vec<f64>,
    /// Evenly spaced samples from the start of a clip to its end.
    pub frames: Option<usize>,
    pub cols: Option<usize>,
}

/// Render the rigged scene as a PNG: one view for one cell, a contact sheet for several.
/// `size` is the image width. Returns the PNG and notes for the caller to show.
pub fn render_posed_png(
    scene: &Scene,
    rig: &Rig,
    req: &PoseRequest,
    size: usize,
    view: &str,
    camera: Option<&crate::render::Camera>,
) -> Result<(Vec<u8>, Vec<String>), String> {
    use crate::render::{render_camera_png_bytes, render_sheet_png_bytes, render_view_png_bytes};
    if rig.is_empty() {
        return Err("no rig: define bones with bone(...) in the script or pass a rig JSON".into());
    }
    rig.validate()?;
    if req.poses == ["weights"] && !rig.poses.contains_key("weights") && !rig.anims.contains_key("weights") {
        let (mesh, legend) = rig.weight_mesh(scene)?;
        let bytes = match camera {
            Some(cam) => render_camera_png_bytes(&mesh, cam)?,
            None => render_view_png_bytes(&mesh, size, view)?,
        };
        return Ok((bytes, vec![legend]));
    }
    let poses = if req.poses.is_empty() { vec!["rest".to_string()] } else { req.poses.clone() };
    let mut cells: Vec<(String, Pose)> = Vec::new();
    for spec in &poses {
        let times: Vec<f64> = match (req.frames, req.times.as_slice()) {
            (Some(_), [_, ..]) => return Err("use time or frames, not both".into()),
            (Some(n), []) => {
                let length = rig
                    .anims
                    .get(spec)
                    .map(Clip::duration)
                    .ok_or_else(|| format!("frames needs an animation clip, but '{spec}' is not one"))?;
                (0..n).map(|i| if n < 2 { 0.0 } else { length * i as f64 / (n - 1) as f64 }).collect()
            }
            (None, []) => vec![0.0],
            (None, t) => t.to_vec(),
        };
        for t in times {
            let label = if rig.anims.contains_key(spec) { format!("{spec}@{t:.3}s") } else { spec.clone() };
            cells.push((label, rig.pose_named(spec, t)?));
        }
    }
    let mut meshes = Vec::with_capacity(cells.len());
    let mut unbound = Vec::new();
    for (_, pose) in &cells {
        let (mesh, missing) = rig.posed_mesh(scene, pose)?;
        unbound = missing;
        meshes.push(mesh);
    }
    let mut notes = Vec::new();
    if !unbound.is_empty() {
        notes.push(format!("note: parts with no bind() stay fixed: {}", unbound.join(", ")));
    }
    let bytes = if meshes.len() == 1 {
        match camera {
            Some(cam) => render_camera_png_bytes(&meshes[0], cam)?,
            None => render_view_png_bytes(&meshes[0], size, view)?,
        }
    } else {
        if camera.is_some() {
            return Err("a camera frame cannot be combined with a contact sheet (several poses or times); use a view".into());
        }
        let cols = req.cols.unwrap_or(meshes.len().min(4)).clamp(1, meshes.len());
        // The view is one cell; a quad request falls back to front.
        let sheet_view = if view.eq_ignore_ascii_case("quad") { "front" } else { view };
        notes.push(format!(
            "sheet: {} cells, {cols} per row (left to right, then down): {}",
            meshes.len(),
            cells.iter().enumerate().map(|(i, c)| format!("{}={}", i + 1, c.0)).collect::<Vec<_>>().join(" ")
        ));
        render_sheet_png_bytes(&meshes, cols, sheet_view, size / cols)?
    };
    Ok((bytes, notes))
}

/// Translate a mesh copy; used to lay frames out in a contact sheet.
pub fn translated(mesh: &PolyMesh, delta: Vec3) -> PolyMesh {
    Trs::from_translation(delta).transform_mesh(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm() -> Rig {
        Rig::from_json(
            r#"{"bones":[
                {"name":"Shoulder","parent":"","head":[0,0,0],"tail":[1,0,0]},
                {"name":"Elbow","parent":"Shoulder","head":[1,0,0],"tail":[2,0,0]}],
              "bind":{"upper":"Shoulder","lower":"Elbow"},
              "poses":{"up":{"Shoulder":[0,0,90]}},
              "anims":{"wave":{"length":1,"tracks":{"Elbow":[[0,0,0,0],[1,0,0,90]]}}},
              "springs":[]}"#,
        )
        .unwrap()
    }

    fn close(a: Vec3, b: [f64; 3]) -> bool {
        (a - Vec3::from_array(b)).len() < 1e-9
    }

    fn close_to(a: Vec3, b: [f64; 3], tolerance: f64) -> bool {
        (a - Vec3::from_array(b)).len() < tolerance
    }

    #[test]
    fn rest_pose_keeps_every_bone_in_place() {
        let rig = arm();
        let bones = rig.posed_bones(&Pose::new()).unwrap();
        assert!(close(bones[1].1, [1.0, 0.0, 0.0]) && close(bones[1].2, [2.0, 0.0, 0.0]));
    }

    #[test]
    fn child_follows_parent_rotation() {
        let rig = arm();
        let pose = rig.pose_named("up", 0.0).unwrap();
        let bones = rig.posed_bones(&pose).unwrap();
        assert!(close(bones[0].2, [0.0, 1.0, 0.0]));
        assert!(close(bones[1].1, [0.0, 1.0, 0.0]));
        assert!(close(bones[1].2, [0.0, 2.0, 0.0]));
    }

    #[test]
    fn child_rotates_about_its_own_head_after_the_parent_moves() {
        let rig = arm();
        let mut pose = rig.pose_named("up", 0.0).unwrap();
        pose.insert("Elbow".into(), [0.0, 0.0, 90.0, 0.0, 0.0, 0.0]);
        let bones = rig.posed_bones(&pose).unwrap();
        // Parent turns the forearm to +Y, the elbow's own 90 degrees then points it at -X.
        assert!(close(bones[1].1, [0.0, 1.0, 0.0]));
        assert!(close(bones[1].2, [-1.0, 1.0, 0.0]));
    }

    #[test]
    fn clip_is_interpolated_and_held_outside_its_keys() {
        let rig = arm();
        assert_eq!(rig.pose_named("wave", 0.5).unwrap()["Elbow"][2], 45.0);
        assert_eq!(rig.pose_named("wave", -3.0).unwrap()["Elbow"][2], 0.0);
        assert_eq!(rig.pose_named("wave", 9.0).unwrap()["Elbow"][2], 90.0);
    }

    #[test]
    fn reach_puts_the_hand_on_the_target_with_the_elbow_on_the_bend_side() {
        let mut rig = arm();
        for (target, bend) in [([1.2, 0.8, 0.0], [0.0, 0.0, 1.0]), ([-0.5, 0.0, -1.4], [0.0, 1.0, 0.0]), ([0.0, -1.99, 0.0], [1.0, 0.0, 0.0])] {
            rig.reach_pose("p", "Elbow", target, Some(bend), 2).unwrap();
            let bones = rig.posed_bones(&rig.pose_named("p", 0.0).unwrap()).unwrap();
            assert!(close_to(bones[1].2, target, 1e-6), "{target:?}: {:?}", bones[1].2);
            assert!(bones[1].1.dot(Vec3::from_array(bend)) > 0.0, "elbow {:?} against {bend:?}", bones[1].1);
        }
    }

    #[test]
    fn reach_follows_a_posed_ancestor_and_reports_what_it_cannot_do() {
        let mut rig = Rig::from_json(
            r#"{"bones":[{"name":"Spine","head":[0,0,0],"tail":[0,0,1]},
                {"name":"Upper","parent":"Spine","head":[0,0,1],"tail":[1,0,1]},
                {"name":"Lower","parent":"Upper","head":[1,0,1],"tail":[2,0,1]}],
              "poses":{"bow":{"Spine":[30,0,0]}}}"#,
        )
        .unwrap();
        rig.reach_pose("bow", "Lower", [1.0, -0.5, 0.5], Some([0.0, 0.0, -1.0]), 2).unwrap();
        let bones = rig.posed_bones(&rig.pose_named("bow", 0.0).unwrap()).unwrap();
        assert!(close_to(bones[2].2, [1.0, -0.5, 0.5], 1e-6));
        assert!(rig.reach_pose("far", "Lower", [9.0, 0.0, 0.0], Some([0.0, 0.0, 1.0]), 2).unwrap_err().contains("reaches"));
        assert!(rig.reach_pose("straight", "Lower", [1.0, 0.0, 1.5], None, 2).unwrap_err().contains("bend"));
        assert!(rig.reach_pose("root", "Spine", [0.0, 0.0, 0.5], None, 2).unwrap_err().contains("two-bone"));
    }

    #[test]
    fn brushes_and_skin_settings_change_the_weights() {
        let mut rig = arm();
        rig.bind.insert("limb".into(), Bind::Many(vec!["Shoulder".into(), "Elbow".into()]));
        let at = Vec3::new(0.8, 0.3, 0.0);
        let weight = |rig: &Rig, bone: usize| {
            rig.skin_weights("limb", at).iter().find(|w| w.0 == bone).map_or(0.0, |w| w.1)
        };
        let auto = weight(&rig, 0);
        assert!(auto > 0.5 && auto < 1.0, "{auto}");
        rig.skin.insert("limb".into(), Skin { falloff: 40.0, influences: 2 });
        assert!(weight(&rig, 0) > auto);
        rig.skin.insert("limb".into(), Skin { falloff: 4.0, influences: 1 });
        assert_eq!(weight(&rig, 0), 1.0);
        rig.weights.push(Brush { part: "limb".into(), bone: "Elbow".into(), center: [0.8, 0.3, 0.0], radius: 0.5, strength: 1.0, hardness: 0.0 });
        assert_eq!(weight(&rig, 1), 1.0);
        rig.weights[0].strength = 0.25;
        assert!((weight(&rig, 1) - 0.25).abs() < 1e-9);
        rig.weights[0].center = [5.0, 0.0, 0.0];
        assert_eq!(weight(&rig, 0), 1.0);
        rig.weights[0].bone = "zz".into();
        assert!(rig.validate().unwrap_err().contains("unknown bone 'zz'"));
    }

    #[test]
    fn bad_specs_are_rejected_with_a_reason() {
        let cyc = r#"{"bones":[{"name":"a","parent":"b","head":[0,0,0],"tail":[1,0,0]},
                              {"name":"b","parent":"a","head":[0,0,0],"tail":[1,0,0]}]}"#;
        assert!(Rig::from_json(cyc).unwrap_err().contains("cycle"));
        let unknown = r#"{"bones":[{"name":"a","head":[0,0,0],"tail":[1,0,0]}],"bind":{"p":"zz"}}"#;
        assert!(Rig::from_json(unknown).unwrap_err().contains("unknown bone 'zz'"));
        assert!(arm().pose_named("nope", 0.0).unwrap_err().contains("wave (clip)"));
    }
}
