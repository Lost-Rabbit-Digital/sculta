//! Native rig posing: bones, part binding, named poses, animation clips and forward kinematics.
//!
//! The JSON form is the same spec `tools/lrd/rig_model.py` reads (extra keys such as `springs` are
//! ignored) plus an optional `poses` map. Everything is in Sculta's Z-up model coordinates.
//!
//! A pose maps a bone to `[rx, ry, rz]` degrees (Euler XYZ, `Rz*Ry*Rx`, the same as `rot(...)`),
//! optionally followed by `[ox, oy, oz]` to offset the bone. Rotations turn the bone about its
//! `head` using the model's own axes, so `[0, 0, 90]` is a quarter turn about Z whatever the
//! bone's direction. A child follows its parent: `W(child) = W(parent) * D(child)`.

use crate::instancing::Trs;
use crate::math::Vec3;
use crate::mesh::{Material, PolyMesh};
use crate::primitives::END_RUN_TAG;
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
    /// Rest transform of a bone loaded from a file. Script bones have none: no turn, no scale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rest: Option<crate::rig_import::Rest>,
    /// Give the joint of a script bone a rest turn in the rigged export, so that its +Y runs from
    /// `head` to `tail`. The motion is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub orient: bool,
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
    /// Morph-target weights per shape name: `[time, weight]` keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub shapes: BTreeMap<String, Vec<[f64; 2]>>,
    /// Keys of a clip loaded from a file, per bone. `tracks` win over them for the same bone.
    #[serde(skip)]
    pub loaded: BTreeMap<String, Vec<std::sync::Arc<crate::rig_import::Channel>>>,
}

impl Clip {
    /// Declared length, or the last key time.
    pub fn duration(&self) -> f64 {
        self.length.unwrap_or_else(|| {
            let bones = self.tracks.values().flatten().filter_map(|k| k.first().copied());
            let loaded = self.loaded.values().flatten().filter_map(|c| c.times.last()).map(|t| f64::from(*t));
            bones.chain(self.shapes.values().flatten().map(|k| k[0])).chain(loaded).fold(0.0, f64::max)
        })
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.values().all(Vec::is_empty) && self.shapes.values().all(Vec::is_empty) && self.loaded.is_empty()
    }

    /// Weight of a shape at `time`: linear between keys, held before the first and after the last.
    pub fn shape_weight(&self, shape: &str, time: f64) -> f64 {
        let mut keys = self.shapes.get(shape).cloned().unwrap_or_default();
        keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let after = keys.iter().position(|k| k[0] > time);
        match (after, keys.last()) {
            (_, None) => 0.0,
            (None, Some(last)) => last[1],
            (Some(0), _) => keys[0][1],
            (Some(i), _) => {
                let (a, b) = (keys[i - 1], keys[i]);
                a[1] + (b[1] - a[1]) * (time - a[0]) / (b[0] - a[0])
            }
        }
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
    /// Surface smoothing passes. Above 0, each vertex starts fully on its nearest bound bone and
    /// the weights are then averaged with neighbouring vertices this many times, so they blend only
    /// where the surface runs from one bone's region to the next (a leg never borrows from the
    /// other leg just because it is close in space). `falloff` is then unused.
    #[serde(skip_serializing_if = "is_zero")]
    pub smooth: usize,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

impl Default for Skin {
    fn default() -> Self {
        Self { falloff: 4.0, influences: 2, smooth: 0 }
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
    /// export writes them beside the model for `tools/lrd/springs.gd`.
    #[serde(default)]
    pub springs: Vec<serde_json::Value>,
    /// Per-part overrides of how a smooth bind shares weight.
    #[serde(default)]
    pub skin: BTreeMap<String, Skin>,
    /// Weight brushes, applied in order after the automatic weights.
    #[serde(default)]
    pub weights: Vec<Brush>,
    /// IK joint limits per bone: `[[min x, y, z], [max x, y, z]]` Euler degrees. `reach`
    /// clamps to them, so a limit wins over the target.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, [[f64; 3]; 2]>,
    /// Parts whose weights are copied from another part's surface: `{"shirt": "body"}` gives each
    /// shirt vertex the weights of the nearest point on the body, so clothes bend with the skin
    /// they cover (a sleeve follows the arm, shorts the thighs) rather than being weighted alone.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transfer: BTreeMap<String, String>,
    /// Named variants of parts, exported as morph targets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shapes: Vec<crate::rig_morph::Shape>,
    /// The node a loaded skeleton hangs from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub armature: Option<crate::rig_import::Armature>,
    /// Weights of loaded parts. A new `bind` of the part drops them.
    #[serde(skip)]
    pub loaded_skins: BTreeMap<String, std::sync::Arc<crate::rig_import::LoadedSkin>>,
}

/// What `reach` does at the end of the limb besides placing its tip.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EndTurn {
    /// Degrees about the solved end bone's own axis.
    pub twist: f64,
    /// World direction of the one bone after the solved chain (a hand's fingers).
    pub aim: Option<[f64; 3]>,
    /// World direction of that bone's upper side (the back of a T-posed hand). That side at rest is
    /// +Z made square to the bone, or -Y (the front) for a bone within 10 degrees of vertical.
    pub up: Option<[f64; 3]>,
}

impl From<f64> for EndTurn {
    fn from(twist: f64) -> Self {
        Self { twist, ..Self::default() }
    }
}

/// A capsule fitted to the vertices one bone owns, in model units (Z up).
#[derive(Debug, Clone, PartialEq)]
pub struct Hitbox {
    pub bone: String,
    pub centre: Vec3,
    /// Unit vector head to tail.
    pub axis: Vec3,
    pub radius: f64,
    /// Total height, caps included (Godot `CapsuleShape3D.height`).
    pub height: f64,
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

/// Rotation of `deg` degrees about unit `axis` (right-handed).
fn axis_angle(axis: Vec3, deg: f64) -> [[f64; 3]; 3] {
    let (sin, cos) = deg.to_radians().sin_cos();
    let (x, y, z, k) = (axis.x, axis.y, axis.z, 1.0 - cos);
    [
        [cos + x * x * k, x * y * k - z * sin, x * z * k + y * sin],
        [y * x * k + z * sin, cos + y * y * k, y * z * k - x * sin],
        [z * x * k - y * sin, z * y * k + x * sin, cos + z * z * k],
    ]
}

/// Columns: `along`, `up` made square to it, and their cross. `None` without a direction or a
/// sideways part of `up`.
fn basis(along: Vec3, up: Vec3) -> Option<[[f64; 3]; 3]> {
    if along.len() < 1e-9 || up.len() < 1e-9 {
        return None;
    }
    let x = along.normalized();
    let up = up.normalized();
    let y = up - x * up.dot(x);
    if y.len() < 1e-6 {
        return None;
    }
    let y = y.normalized();
    let z = x.cross(y);
    Some([[x.x, y.x, z.x], [x.y, y.y, z.y], [x.z, y.z, z.z]])
}

/// The Euler XYZ triple nearest `reference` for the rotation `angles`: whole turns added to each
/// angle, and when `other_triple` is allowed also the other triple of the same rotation. Keys
/// interpolate the angles as written, so this keeps them from spinning the long way round.
/// A limit is written in the first triple, so a limited bone must not take the other.
fn nearest_turn(angles: [f64; 3], reference: [f64; 3], other_triple: bool) -> [f64; 3] {
    let near = |mut a: [f64; 3]| {
        for (angle, last) in a.iter_mut().zip(&reference) {
            *angle += ((last - *angle) / 360.0).round() * 360.0;
        }
        a
    };
    let far = |a: [f64; 3]| a.iter().zip(&reference).map(|(x, y)| (x - y).abs()).sum::<f64>();
    let other = near([angles[0] + 180.0, 180.0 - angles[1], angles[2] + 180.0]);
    let direct = near(angles);
    if other_triple && far(other) < far(direct) {
        other
    } else {
        direct
    }
}

/// Inverse of `Vec3::euler_xyz_deg_matrix` (`Rz*Ry*Rx`).
pub(crate) fn euler_xyz_deg(m: &[[f64; 3]; 3]) -> [f64; 3] {
    let sin_y = (-m[2][0]).clamp(-1.0, 1.0);
    let (x, z) = if sin_y.abs() < 1.0 - 1e-9 {
        (m[2][1].atan2(m[2][2]), m[1][0].atan2(m[0][0]))
    } else {
        // Only x - z (or x + z) is defined here, so put all of it in x.
        ((-m[1][2]).atan2(m[1][1]), 0.0)
    };
    [x.to_degrees(), sin_y.asin().to_degrees(), z.to_degrees()]
}

/// Most keys one `spin` may write (about 277 turns at one key a degree).
const SPIN_MAX_KEYS: f64 = 100_000.0;
/// Most keys one `reach_path` writes to a clip.
const MAX_PATH_KEYS: usize = 1000;

/// Keys for a steady turn of `degrees` about `axis` (any direction) through the bone's head, from
/// `from` at `start` to the end at `start + duration`. Euler keys are linear in each angle, so a
/// slanted axis gets a key every degree, each the Euler triple nearest the key before: the two
/// triples of one rotation flip near a pitch of 90, and a key across that flip would turn the bone
/// the long way.
pub fn spin_keys(axis: [f64; 3], start: f64, duration: f64, from: f64, degrees: f64) -> Result<Vec<Vec<f64>>, String> {
    let len = axis.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !(len.is_finite() && len > 1e-9) {
        return Err("spin axis must be a direction (x, y, z) that is not zero".into());
    }
    let steps = degrees.abs().ceil();
    if steps.is_nan() || steps > SPIN_MAX_KEYS {
        return Err(format!("a turn of {degrees} degrees is over {SPIN_MAX_KEYS} keys"));
    }
    let n = axis.map(|v| v / len);
    let steps = (steps as usize).max(1);
    let mut turn = euler_xyz_deg(&about_axis(n, from));
    let mut keys = vec![vec![start, turn[0], turn[1], turn[2]]];
    for j in 1..=steps {
        let m = about_axis(n, from + degrees * j as f64 / steps as f64);
        turn = nearest_euler(&m, turn);
        keys.push(vec![start + duration * j as f64 / steps as f64, turn[0], turn[1], turn[2]]);
    }
    Ok(keys)
}

/// Rotation by `deg` about the unit vector `n` (Rodrigues), in the same frame as `euler_xyz_deg`.
fn about_axis(n: [f64; 3], deg: f64) -> [[f64; 3]; 3] {
    let (s, c) = deg.to_radians().sin_cos();
    let [x, y, z] = n;
    let k = 1.0 - c;
    [
        [c + x * x * k, x * y * k - z * s, x * z * k + y * s],
        [y * x * k + z * s, c + y * y * k, y * z * k - x * s],
        [z * x * k - y * s, z * y * k + x * s, c + z * z * k],
    ]
}

/// The Euler XYZ triple of `m` nearest `prev`, whole turns added per channel.
fn nearest_euler(m: &[[f64; 3]; 3], prev: [f64; 3]) -> [f64; 3] {
    let d = euler_xyz_deg(m);
    // The same rotation also has the triple (x + 180, 180 - y, z + 180).
    let other = [d[0] + 180.0, 180.0 - d[1], d[2] + 180.0];
    let near = |c: [f64; 3]| std::array::from_fn::<f64, 3, _>(|i| c[i] + 360.0 * ((prev[i] - c[i]) / 360.0).round());
    let cost = |c: [f64; 3]| (0..3).map(|i| (c[i] - prev[i]).abs()).sum::<f64>();
    let (a, b) = (near(d), near(other));
    if cost(a) <= cost(b) {
        a
    } else {
        b
    }
}

fn pose_entry(values: &[f64], ctx: &str) -> Result<[f64; 6], String> {
    if (values.len() != 3 && values.len() != 6) || values.iter().any(|v| !v.is_finite()) {
        return Err(format!("{ctx}: expected [rx, ry, rz] or [rx, ry, rz, ox, oy, oz] degrees/units"));
    }
    let mut out = [0.0; 6];
    out[..values.len()].copy_from_slice(values);
    Ok(out)
}

fn normalise(w: &mut [(usize, f64)]) {
    let total: f64 = w.iter().map(|(_, x)| x).sum();
    if total > 0.0 {
        for (_, x) in w {
            *x /= total;
        }
    }
}

/// How far the surface lies from each bone: the median distance of rays cast from three points
/// along the bone in eight directions square to it. Bones with no hits get the median of the rest.
fn bone_thickness(mesh: &PolyMesh, bones: &[&Bone]) -> Vec<f64> {
    let mut tris: Vec<[Vec3; 3]> = Vec::new();
    for fi in 0..mesh.faces.len() {
        for [a, b, c] in mesh.triangulate_face(fi) {
            tris.push([mesh.verts[a], mesh.verts[b], mesh.verts[c]]);
        }
    }
    let ray = |o: Vec3, d: Vec3| -> Option<f64> {
        let mut best: Option<f64> = None;
        for [p0, p1, p2] in &tris {
            let (e1, e2) = (*p1 - *p0, *p2 - *p0);
            let pv = d.cross(e2);
            let det = e1.dot(pv);
            if det.abs() < 1e-14 {
                continue;
            }
            let inv = 1.0 / det;
            let tv = o - *p0;
            let u = tv.dot(pv) * inv;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let qv = tv.cross(e1);
            let v = d.dot(qv) * inv;
            if v < 0.0 || u + v > 1.0 {
                continue;
            }
            let t = e2.dot(qv) * inv;
            if t > 1e-6 && best.is_none_or(|b| t < b) {
                best = Some(t);
            }
        }
        best
    };
    let raw: Vec<Option<f64>> = bones
        .iter()
        .map(|b| {
            let (a, c) = (Vec3::from_array(b.head), Vec3::from_array(b.tail));
            let axis = (c - a).normalized();
            let side = if axis.cross(Vec3::Z).len_sq() > 1e-6 { axis.cross(Vec3::Z) } else { axis.cross(Vec3::X) };
            let s1 = side.normalized();
            let s2 = axis.cross(s1).normalized();
            let mut hits: Vec<f64> = Vec::new();
            for t in [0.25, 0.5, 0.75] {
                let o = a + (c - a) * t;
                for k in 0..8 {
                    let ang = k as f64 * PI / 4.0;
                    if let Some(h) = ray(o, s1 * ang.cos() + s2 * ang.sin()) {
                        hits.push(h);
                    }
                }
            }
            if hits.len() < 4 {
                return None;
            }
            hits.sort_by(f64::total_cmp);
            Some(hits[hits.len() / 2])
        })
        .collect();
    let mut known: Vec<f64> = raw.iter().flatten().copied().collect();
    known.sort_by(f64::total_cmp);
    let fallback = known.get(known.len() / 2).copied().unwrap_or(1.0);
    let lo = fallback * 0.2;
    raw.into_iter().map(|r| r.unwrap_or(fallback).max(lo).max(1e-6)).collect()
}

/// Distance from `p` to bone `a -> b` for picking the bone that owns a vertex: the part of the
/// offset that runs past either end of the bone counts double. A chubby body's flank sits closer to
/// the top of a thigh than to the spine, but it lies beside the spine and above the thigh.
fn owner_distance(p: Vec3, a: Vec3, b: Vec3) -> f64 {
    let ab = b - a;
    let len = ab.len().max(1e-9);
    let axis = ab * (1.0 / len);
    let t = (p - a).dot(axis);
    let past = if t < 0.0 { -t } else { (t - len).max(0.0) };
    let perp = ((p - a) - axis * t).len();
    (perp * perp + 4.0 * past * past).sqrt()
}

fn segment_distance(p: Vec3, a: Vec3, b: Vec3) -> f64 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.len_sq().max(1e-9)).clamp(0.0, 1.0);
    (p - (a + ab * t)).len()
}

/// Part `name` of `scene` in model space, for a weight transfer's source.
fn scene_part(rig: &Rig, scene: &Scene, name: &str) -> Option<PolyMesh> {
    let mut mesh = scene.placed_nodes().find(|n| n.name == name)?.world_mesh().into_owned();
    rig.drop_end_rings(name, &mut mesh);
    Some(mesh)
}

/// A mesh's triangles in a uniform grid, for finding the nearest point on its surface.
struct Surface<'a> {
    mesh: &'a PolyMesh,
    tris: Vec<[usize; 3]>,
    cells: std::collections::HashMap<[i64; 3], Vec<u32>>,
    cell: f64,
    lo: [i64; 3],
    hi: [i64; 3],
}

impl<'a> Surface<'a> {
    fn new(mesh: &'a PolyMesh) -> Self {
        let mut tris = Vec::new();
        for fi in 0..mesh.faces.len() {
            tris.extend(mesh.triangulate_face(fi));
        }
        // Cells about two average edges across.
        let mut edge = 0.0;
        for t in &tris {
            edge += (mesh.verts[t[0]] - mesh.verts[t[1]]).len();
        }
        let cell = (2.0 * edge / tris.len().max(1) as f64).max(1e-6);
        let key = |v: Vec3| [v.x, v.y, v.z].map(|c| (c / cell).floor() as i64);
        let mut cells: std::collections::HashMap<[i64; 3], Vec<u32>> = std::collections::HashMap::new();
        let (mut lo, mut hi) = ([i64::MAX; 3], [i64::MIN; 3]);
        for (ti, t) in tris.iter().enumerate() {
            let ks = t.map(|v| key(mesh.verts[v]));
            let (mut a, mut b) = (ks[0], ks[0]);
            for k in &ks[1..] {
                for i in 0..3 {
                    a[i] = a[i].min(k[i]);
                    b[i] = b[i].max(k[i]);
                }
            }
            for i in 0..3 {
                lo[i] = lo[i].min(a[i]);
                hi[i] = hi[i].max(b[i]);
            }
            for x in a[0]..=b[0] {
                for y in a[1]..=b[1] {
                    for z in a[2]..=b[2] {
                        cells.entry([x, y, z]).or_default().push(ti as u32);
                    }
                }
            }
        }
        Self { mesh, tris, cells, cell, lo, hi }
    }

    /// The triangle nearest `p` and the barycentric weights of the nearest point on it.
    fn nearest(&self, p: Vec3) -> Option<([usize; 3], [f64; 3])> {
        if self.tris.is_empty() {
            return None;
        }
        let k = [p.x, p.y, p.z].map(|c| (c / self.cell).floor() as i64);
        // Rings of cells round `p`, until the next ring lies further off than the best found.
        let reach = (0..3).map(|i| (k[i] - self.lo[i]).abs().max((self.hi[i] - k[i]).abs())).max().unwrap_or(0);
        let mut best: Option<(f64, usize, [f64; 3])> = None;
        for r in 0..=reach.max(0) {
            if let Some((d, _, _)) = best {
                if ((r - 1) as f64 * self.cell).powi(2) > d {
                    break;
                }
            }
            for x in -r..=r {
                for y in -r..=r {
                    for z in -r..=r {
                        if x.abs() != r && y.abs() != r && z.abs() != r {
                            continue;
                        }
                        let Some(list) = self.cells.get(&[k[0] + x, k[1] + y, k[2] + z]) else { continue };
                        for &ti in list {
                            let t = self.tris[ti as usize];
                            let (d, bary) =
                                closest_on_triangle(p, self.mesh.verts[t[0]], self.mesh.verts[t[1]], self.mesh.verts[t[2]]);
                            if best.is_none_or(|b| d < b.0) {
                                best = Some((d, ti as usize, bary));
                            }
                        }
                    }
                }
            }
        }
        best.map(|(_, ti, bary)| (self.tris[ti], bary))
    }
}

/// Squared distance from `p` to triangle `abc` and the barycentric weights of the nearest point
/// (Ericson, Real-Time Collision Detection 5.1.5).
fn closest_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (f64, [f64; 3]) {
    let at = |u: f64, v: f64, w: f64| ((a * u + b * v + c * w - p).len_sq(), [u, v, w]);
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return at(1.0, 0.0, 0.0);
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return at(0.0, 1.0, 0.0);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return at(1.0 - v, v, 0.0);
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return at(0.0, 0.0, 1.0);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return at(1.0 - w, 0.0, w);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return at(0.0, 1.0 - w, w);
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    at(1.0 - v - w, v, w)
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
            if b.orient && Vec3::from_array(b.head) == Vec3::from_array(b.tail) {
                return Err(format!("rig: bone '{}' has orient but its tail is at its head", b.name));
            }
        }
        if self.has_rest() && self.bones.iter().any(|b| b.orient) {
            return Err("rig: orient is for script rigs; a loaded skeleton keeps its own joint turns".into());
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
        let mut shapes = BTreeSet::new();
        for shape in &self.shapes {
            if !shapes.insert((shape.part.as_str(), shape.name.as_str())) {
                return Err(format!("rig: part '{}' has shape '{}' twice", shape.part, shape.name));
            }
            if shape.offsets.iter().flatten().any(|v| !v.is_finite()) {
                return Err(format!("rig: shape '{}' of part '{}' has a non-finite offset", shape.name, shape.part));
            }
        }
        for (name, clip) in &self.anims {
            for (shape, keys) in &clip.shapes {
                if !self.shapes.iter().any(|s| s.name == *shape) {
                    return Err(format!("rig: clip '{name}' has keys for unknown shape '{shape}'"));
                }
                if keys.iter().flatten().any(|v| !v.is_finite()) || keys.iter().any(|k| k[0] < 0.0) {
                    return Err(format!("rig: clip '{name}' shape '{shape}': a key is [time, weight] with time >= 0"));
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
        for (part, from) in &self.transfer {
            if part == from {
                return Err(format!("rig: part '{part}' cannot take its weights from itself"));
            }
            if !self.bind.contains_key(part) || !self.bind.contains_key(from) {
                return Err(format!("rig: part '{part}' takes its weights from '{from}', but both need a bind()"));
            }
            if self.transfer.contains_key(from) {
                return Err(format!("rig: part '{part}' takes its weights from '{from}', which takes its own from another part"));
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
        let out: Vec<(usize, f64)> = near.iter().zip(w).map(|(&(_, i), wi)| (i, wi / total)).collect();

        self.apply_brushes(part, p, out)
    }

    /// Weight brushes of `part` applied to the weights of point `p`, then the four largest kept.
    fn apply_brushes(&self, part: &str, p: Vec3, mut out: Vec<(usize, f64)>) -> Vec<(usize, f64)> {
        let index = |name: &str| self.bones.iter().position(|b| b.name == name);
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
        normalise(&mut out);
        out
    }

    /// Take the extra rings `tube()` puts near its open ends out of a part that bends. They keep
    /// Booleans robust, but a ring takes its weights from where it lies, which kinks a string
    /// stretched between two bones. A rigid part keeps them, and so does one with shape keys,
    /// whose offsets go by vertex.
    pub(crate) fn drop_end_rings(&self, part: &str, mesh: &mut PolyMesh) {
        let bends = self.bind.get(part).is_some_and(|b| b.bones().len() > 1)
            || self.transfer.contains_key(part)
            || self.weights.iter().any(|b| b.part == part);
        if !bends || self.shapes.iter().any(|s| s.part == part) {
            return;
        }
        // For each vertex: the faces on it, and whether it is on an end run and on the tube beyond.
        let mut faces: Vec<Vec<usize>> = vec![Vec::new(); mesh.verts.len()];
        let mut sides = vec![(false, false); mesh.verts.len()];
        for (fi, f) in mesh.faces.iter().enumerate() {
            let (end, tube) = (f.has_tag(END_RUN_TAG), f.has_tag("tube"));
            for &v in &f.verts {
                faces[v].push(fi);
                sides[v].0 |= end;
                sides[v].1 |= tube && !end;
            }
        }
        let mut dropped = false;
        for v in 0..mesh.verts.len() {
            if sides[v] != (true, true) {
                continue;
            }
            let at = mesh.verts[v];
            // Edge neighbours of `v`, each with whether its edge is on an end run.
            let mut next: Vec<(usize, bool)> = Vec::new();
            for &fi in &faces[v] {
                let f = &mesh.faces[fi];
                let n = f.verts.len();
                let Some(i) = f.verts.iter().position(|&x| x == v) else { continue };
                let end = f.has_tag(END_RUN_TAG);
                next.extend([f.verts[(i + 1) % n], f.verts[(i + n - 1) % n]].map(|u| (u, end)));
            }
            // The ring slides along its straight wall edge onto the end of the tube.
            let toward = |u: usize| (mesh.verts[u] - at).normalized();
            let Some(u) = next.iter().filter(|n| n.1).map(|n| n.0).find(|&u| {
                next.iter().any(|&(w, end)| !end && (toward(u) + toward(w)).len() < 1e-4)
            }) else {
                continue;
            };
            // Every face it moves must stay in its own plane.
            let step = mesh.verts[u] - at;
            if faces[v].iter().any(|&fi| step.dot(mesh.face_normal(fi)).abs() > 1e-6 * step.len()) {
                continue;
            }
            for fi in std::mem::take(&mut faces[v]) {
                let f = &mut mesh.faces[fi];
                let Some(i) = f.verts.iter().position(|&x| x == v) else { continue };
                if f.verts.contains(&u) {
                    // The face has both ends of the edge: it loses the corner.
                    if f.uvs.len() == f.verts.len() {
                        f.uvs.remove(i);
                    }
                    if f.colors.len() == f.verts.len() {
                        f.colors.remove(i);
                    }
                    f.verts.remove(i);
                } else {
                    f.verts[i] = u;
                    faces[u].push(fi);
                }
            }
            dropped = true;
        }
        if dropped {
            mesh.faces.retain(|f| f.verts.len() >= 3);
            mesh.compact_unused_verts();
        }
    }

    /// Skin weights of every vertex of `mesh` (part `part`, model space). With `smooth` passes the
    /// weights are diffused over the surface; otherwise this is [`Rig::skin_weights`] per vertex.
    pub fn mesh_skin_weights(&self, part: &str, mesh: &PolyMesh) -> Vec<Vec<(usize, f64)>> {
        let Some(bind) = self.bind.get(part) else { return vec![Vec::new(); mesh.verts.len()] };
        if let Some(loaded) = self.loaded_skins.get(part) {
            return self.loaded_skin_weights(part, mesh, loaded);
        }
        let skin = self.skin.get(part).copied().unwrap_or_default();
        if skin.smooth == 0 || bind.bones().len() < 2 {
            return mesh.verts.iter().map(|&v| self.skin_weights(part, v)).collect();
        }
        let bones: Vec<usize> =
            bind.bones().iter().filter_map(|n| self.bones.iter().position(|b| &b.name == n)).collect();
        let nb = bones.len();
        // Start hard on the nearest bone, distance measured in units of how thick the body is
        // around each bone: a big head owns its whole surface even where an arm bone runs closer.
        let mut thick = bone_thickness(mesh, &bones.iter().map(|&i| &self.bones[i]).collect::<Vec<_>>());
        // A bone with children is no thicker than its parent: a short bone buried in a chubby body
        // (a clavicle under a big head) would otherwise measure the whole chest and take the arm.
        // Bones are defined parents first, so the cap carries down the chain. Ends (a head, a hand)
        // keep their own size.
        for j in 0..nb {
            let bone = &self.bones[bones[j]];
            let has_child = self.bones.iter().any(|b| b.parent == bone.name);
            if let Some(p) = bones.iter().position(|&i| self.bones[i].name == bone.parent) {
                if has_child {
                    thick[j] = thick[j].min(thick[p]);
                }
            }
        }
        let mut w: Vec<f64> = vec![0.0; mesh.verts.len() * nb];
        for (vi, &p) in mesh.verts.iter().enumerate() {
            let near = bones
                .iter()
                .enumerate()
                .map(|(j, &i)| {
                    let b = &self.bones[i];
                    (owner_distance(p, Vec3::from_array(b.head), Vec3::from_array(b.tail)) / thick[j], j)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map_or(0, |n| n.1);
            w[vi * nb + near] = 1.0;
        }
        // Vertex neighbours along face edges.
        let mut nbrs: Vec<Vec<usize>> = vec![Vec::new(); mesh.verts.len()];
        for f in &mesh.faces {
            let n = f.verts.len();
            for i in 0..n {
                let (a, b) = (f.verts[i], f.verts[(i + 1) % n]);
                if !nbrs[a].contains(&b) {
                    nbrs[a].push(b);
                }
                if !nbrs[b].contains(&a) {
                    nbrs[b].push(a);
                }
            }
        }
        let mut next = w.clone();
        for _ in 0..skin.smooth.min(500) {
            for (vi, nb_list) in nbrs.iter().enumerate() {
                if nb_list.is_empty() {
                    continue;
                }
                let inv = 1.0 / nb_list.len() as f64;
                for j in 0..nb {
                    let avg: f64 = nb_list.iter().map(|&u| w[u * nb + j]).sum::<f64>() * inv;
                    next[vi * nb + j] = 0.5 * w[vi * nb + j] + 0.5 * avg;
                }
            }
            std::mem::swap(&mut w, &mut next);
        }
        let limit = skin.influences.clamp(1, 4);
        mesh.verts
            .iter()
            .enumerate()
            .map(|(vi, &p)| {
                let mut out: Vec<(usize, f64)> =
                    (0..nb).map(|j| (bones[j], w[vi * nb + j])).filter(|x| x.1 > 1e-6).collect();
                out.sort_by(|a, b| b.1.total_cmp(&a.1));
                out.truncate(limit);
                normalise(&mut out);
                self.apply_brushes(part, p, out)
            })
            .collect()
    }

    /// Weights as loaded, vertex for vertex while the part still has the faces it was loaded with.
    /// An edited part takes the weights of the nearest point on the loaded surface.
    fn loaded_skin_weights(
        &self,
        part: &str,
        mesh: &PolyMesh,
        loaded: &crate::rig_import::LoadedSkin,
    ) -> Vec<Vec<(usize, f64)>> {
        let bones: Vec<Option<usize>> =
            loaded.bones.iter().map(|n| self.bones.iter().position(|b| b.name == *n)).collect();
        let weights: Vec<Vec<(usize, f64)>> = loaded
            .weights
            .iter()
            .map(|w| w.iter().filter_map(|(b, w)| Some((bones[*b]?, *w))).collect())
            .collect();
        let same = mesh.verts.len() == loaded.mesh.verts.len()
            && mesh.faces.len() == loaded.mesh.faces.len()
            && mesh.faces.iter().zip(&loaded.mesh.faces).all(|(a, b)| a.verts == b.verts);
        if !same {
            return self.transferred_skin_weights(part, mesh, &loaded.mesh, &weights);
        }
        let near = |p: Vec3| {
            self.weights.iter().any(|b| b.part == part && (p - Vec3::from_array(b.center)).len() < b.radius)
        };
        // Vertices no brush reaches keep their weights to the last bit.
        mesh.verts.iter().zip(weights).map(|(&p, w)| if near(p) { self.apply_brushes(part, p, w) } else { w }).collect()
    }

    /// Skin weights of every vertex of `mesh` (part `part`), following a weight transfer when the
    /// part has one: `source` finds another part's model-space mesh by name.
    pub fn part_skin_weights(
        &self,
        part: &str,
        mesh: &PolyMesh,
        source: &dyn Fn(&str) -> Option<PolyMesh>,
    ) -> Result<Vec<Vec<(usize, f64)>>, String> {
        let Some(from) = self.transfer.get(part) else { return Ok(self.mesh_skin_weights(part, mesh)) };
        let body = source(from).ok_or(format!("rig: part '{part}' takes its weights from '{from}', which is not in the scene"))?;
        let body_weights = self.mesh_skin_weights(from, &body);
        Ok(self.transferred_skin_weights(part, mesh, &body, &body_weights))
    }

    /// Each vertex of `mesh` (part `part`) takes the weights of the nearest point on `body`,
    /// blended across that point's triangle, then `part`'s own brushes.
    pub fn transferred_skin_weights(
        &self,
        part: &str,
        mesh: &PolyMesh,
        body: &PolyMesh,
        body_weights: &[Vec<(usize, f64)>],
    ) -> Vec<Vec<(usize, f64)>> {
        let surface = Surface::new(body);
        mesh.verts
            .iter()
            .map(|&p| {
                let Some(([a, b, c], bary)) = surface.nearest(p) else { return self.skin_weights(part, p) };
                let mut out: Vec<(usize, f64)> = Vec::new();
                for (v, share) in [(a, bary[0]), (b, bary[1]), (c, bary[2])] {
                    for &(bone, w) in &body_weights[v] {
                        match out.iter_mut().find(|(i, _)| *i == bone) {
                            Some((_, x)) => *x += w * share,
                            None => out.push((bone, w * share)),
                        }
                    }
                }
                out.retain(|(_, w)| *w > 1e-6);
                out.sort_by(|a, b| b.1.total_cmp(&a.1));
                out.truncate(4);
                normalise(&mut out);
                self.apply_brushes(part, p, out)
            })
            .collect()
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
            self.drop_end_rings(node.name, &mut mesh);
            let all = self.part_skin_weights(node.name, &mesh, &|name| scene_part(self, scene, name))?;
            let colors: Vec<[f32; 3]> = all
                .into_iter()
                .map(|weights| {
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

    /// One capsule per bone around the vertices that bone mostly owns (weight >= 0.5), in model
    /// units: `(bone, centre, axis unit vector, radius, total height incl. caps)`. Bones that own
    /// no vertices get none. Feeds Godot hitboxes (`<model>.glb.hitboxes.json`).
    pub fn hitboxes(&self, scene: &Scene) -> Result<Vec<Hitbox>, String> {
        self.validate()?;
        let mut owned: Vec<Vec<Vec3>> = vec![Vec::new(); self.bones.len()];
        for node in scene.placed_nodes() {
            if !self.bind.contains_key(node.name) {
                continue;
            }
            let mut mesh = node.world_mesh().into_owned();
            self.drop_end_rings(node.name, &mut mesh);
            let all = self.part_skin_weights(node.name, &mesh, &|name| scene_part(self, scene, name))?;
            for (&v, w) in mesh.verts.iter().zip(all) {
                if let Some(&(i, wt)) = w.iter().max_by(|a, b| a.1.total_cmp(&b.1)) {
                    if wt >= 0.5 {
                        owned[i].push(v);
                    }
                }
            }
        }
        let mut out = Vec::new();
        for (bone, pts) in self.bones.iter().zip(&owned) {
            if pts.len() < 4 {
                continue;
            }
            let head = Vec3::from_array(bone.head);
            let tail = Vec3::from_array(bone.tail);
            let len = (tail - head).len();
            if len <= 1e-12 {
                continue;
            }
            let axis = (tail - head) * (1.0 / len);
            // Vertices well behind the head are the parent's flesh that smooth weights leaked
            // onto (a torso corner owned by the upper arm); leave them out of the fit.
            let ahead: Vec<Vec3> =
                pts.iter().copied().filter(|&p| (p - head).dot(axis) >= -0.25 * len).collect();
            let pts: &[Vec3] = if ahead.len() >= 4 { &ahead } else { pts };
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for &p in pts {
                let t = (p - head).dot(axis);
                lo = lo.min(t);
                hi = hi.max(t);
            }
            // Radius from the perpendicular distances; the 95th percentile ignores stray
            // vertices a neighbour's weight bled onto.
            // Joints blend into neighbours, so measure the radius on the inner 70% of the
            // bone's own segment when that still has enough vertices.
            let (a, b) = (lo.max(0.0), hi.min(len));
            let (a, b) = (a + 0.15 * (b - a), b - 0.15 * (b - a));
            let inner: Vec<Vec3> =
                pts.iter().copied().filter(|&p| (a..=b).contains(&(p - head).dot(axis))).collect();
            // A coarse mesh may have only end rings: fall back to the bone's own segment,
            // just past the head, before taking every owned vertex.
            let segment: Vec<Vec3> = pts
                .iter()
                .copied()
                .filter(|&p| ((0.05 * len)..=len).contains(&(p - head).dot(axis)))
                .collect();
            let sample = if inner.len() >= 8 {
                &inner
            } else if segment.len() >= 4 {
                &segment
            } else {
                pts
            };
            let mut perp: Vec<f64> = sample
                .iter()
                .map(|&p| {
                    let d = p - head;
                    (d - axis * d.dot(axis)).len()
                })
                .collect();
            perp.sort_by(f64::total_cmp);
            let radius = perp[((perp.len() - 1) as f64 * 0.95).round() as usize].max(1e-6);
            // Pull the caps in so the rounded ends sit on the extremes, not past them.
            let span = (hi - lo).max(0.0);
            let height = span.max(2.0 * radius);
            let centre = head + axis * ((lo + hi) * 0.5);
            out.push(Hitbox { bone: bone.name.clone(), centre, axis, radius, height });
        }
        Ok(out)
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
            let mut pose = self.sample_loaded(clip, time);
            pose.extend(Self::sample(clip, time));
            return Ok(pose);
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
        self.solve_reach_twist(pose, end, target, bend, chain, 0.0)
    }

    /// [`Rig::solve_reach`], then `twist` degrees about the end bone's own axis (a forearm
    /// turning the palm; the tip stays put), then the bones' [`Rig::limits`].
    pub fn solve_reach_twist(
        &self,
        pose: &Pose,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
        twist: f64,
    ) -> Result<Vec<(String, [f64; 3])>, String> {
        let mut solved = self.solve_limb(pose, end, target, bend, chain)?;
        if !twist.is_finite() {
            return Err("reach: twist must be a number of degrees".into());
        }
        if twist != 0.0 {
            let bone = self.bone(end).ok_or_else(|| format!("unknown bone '{end}'"))?;
            let axis = (Vec3::from_array(bone.tail) - Vec3::from_array(bone.head)).normalized();
            if let Some(last) = solved.last_mut() {
                let m = Vec3::euler_xyz_deg_matrix(last.1[0], last.1[1], last.1[2]);
                last.1 = euler_xyz_deg(&mat_mul(&m, &axis_angle(axis, twist)));
            }
        }
        for (bone, angles) in &mut solved {
            if let Some([lo, hi]) = self.limits.get(bone.as_str()) {
                for i in 0..3 {
                    angles[i] = angles[i].clamp(lo[i], hi[i]);
                }
            }
        }
        Ok(solved)
    }

    /// Set `bone`'s IK limits, Euler XYZ degrees.
    pub fn set_limit(&mut self, bone: &str, min: [f64; 3], max: [f64; 3]) -> Result<(), String> {
        if self.bone(bone).is_none() {
            return Err(format!("limit: unknown bone '{bone}' (define it with bone() first)"));
        }
        if min.iter().chain(&max).any(|v| !v.is_finite()) || (0..3).any(|i| min[i] > max[i]) {
            return Err("limit: min and max are (x,y,z) degrees with min <= max on every axis".into());
        }
        self.limits.insert(bone.to_string(), [min, max]);
        Ok(())
    }

    fn solve_limb(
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

    /// [`Rig::solve_reach_twist`], then the local angles of the bone after `end` that point it
    /// along `turn.aim` with `turn.up` on top, whatever the limb above it does.
    fn solve_reach_end(
        &self,
        pose: &Pose,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
        turn: EndTurn,
    ) -> Result<Vec<(String, [f64; 3])>, String> {
        let mut solved = self.solve_reach_twist(pose, end, target, bend, chain, turn.twist)?;
        if turn.aim.is_none() && turn.up.is_none() {
            return Ok(solved);
        }
        let children: Vec<&Bone> = self.bones.iter().filter(|b| b.parent == end).collect();
        let hand = match children.as_slice() {
            [hand] => *hand,
            [] => return Err(format!("reach: aim=/up= turn the bone after '{end}', but it has no child bone")),
            many => {
                let names: Vec<&str> = many.iter().map(|b| b.name.as_str()).collect();
                return Err(format!(
                    "reach: aim=/up= turn the bone after '{end}', but it has {} child bones ({}); pose() the one you mean",
                    names.len(),
                    names.join(", ")
                ));
            }
        };
        let along = Vec3::from_array(hand.tail) - Vec3::from_array(hand.head);
        if along.len() < 1e-9 {
            return Err(format!("reach: '{}' has no length, so it cannot be aimed", hand.name));
        }
        let along = along.normalized();
        // Within 10 degrees of vertical, +Z says nothing useful about the bone's sides.
        let top = if along.z.abs() > 0.985 { Vec3::new(0.0, -1.0, 0.0) } else { Vec3::new(0.0, 0.0, 1.0) };
        let rest = basis(along, top).ok_or_else(|| format!("reach: '{}' has no sides to roll", hand.name))?;

        let mut posed = pose.clone();
        for (bone, a) in &solved {
            posed.insert(bone.clone(), [a[0], a[1], a[2], 0.0, 0.0, 0.0]);
        }
        posed.remove(&hand.name);
        // The hand unturned: what it inherits from the limb above.
        let index = self.bones.iter().position(|b| b.name == hand.name).ok_or("reach: no such bone")?;
        let inherited = self.world_transforms(&posed)?[index].r;

        let aim = turn.aim.map(Vec3::from_array);
        if aim.is_some_and(|v| v.len() < 1e-9) {
            return Err("reach: aim= has no length; give a direction like (0,1,0)".into());
        }
        let world = match (aim, turn.up.map(Vec3::from_array)) {
            (_, Some(up)) => {
                if up.len() < 1e-9 {
                    return Err("reach: up= has no length; give a direction like (0,0,1)".into());
                }
                let along = aim.unwrap_or_else(|| along.mul_mat3(&inherited));
                let wanted = basis(along, up).ok_or_else(|| {
                    let what = if aim.is_some() { "aim=".to_string() } else { format!("the direction of '{}'", hand.name) };
                    format!("reach: up= is parallel to {what}; give a sideways direction")
                })?;
                mat_mul(&wanted, &transpose(&rest))
            }
            (Some(aim), None) => {
                mat_mul(&shortest_arc(along.mul_mat3(&inherited), aim.normalized()), &inherited)
            }
            (None, None) => return Ok(solved),
        };
        let mut angles = euler_xyz_deg(&mat_mul(&transpose(&inherited), &world));
        if let Some([lo, hi]) = self.limits.get(&hand.name) {
            for i in 0..3 {
                angles[i] = angles[i].clamp(lo[i], hi[i]);
            }
        }
        solved.push((hand.name.clone(), angles));
        Ok(solved)
    }

    /// `solve_reach` stored in the named pose. `turn` is the twist in degrees, or an [`EndTurn`].
    pub fn reach_pose(
        &mut self,
        name: &str,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
        turn: impl Into<EndTurn>,
    ) -> Result<(), String> {
        let current = if self.poses.contains_key(name) { self.pose_named(name, 0.0)? } else { Pose::new() };
        let solved = self.solve_reach_end(&current, end, target, bend, chain, turn.into())?;
        let pose = self.poses.entry(name.to_string()).or_default();
        for (bone, angles) in solved {
            pose.insert(bone, angles.to_vec());
        }
        Ok(())
    }

    /// `solve_reach` stored as keys of a clip at `time`. The target is met at the key; between
    /// keys the angles are interpolated, so add keys where a hand or foot must stay put.
    #[expect(clippy::too_many_arguments, reason = "mirrors the reach_key(clip, time, bone, target, bend=, chain=, twist=, aim=, up=) script call")]
    pub fn reach_key(
        &mut self,
        clip: &str,
        time: f64,
        end: &str,
        target: [f64; 3],
        bend: Option<[f64; 3]>,
        chain: usize,
        turn: impl Into<EndTurn>,
    ) -> Result<(), String> {
        let turn = turn.into();
        let current = self.anims.contains_key(clip).then(|| self.pose_named(clip, time)).transpose()?.unwrap_or_default();
        let solved = self.solve_reach_end(&current, end, target, bend, chain, turn)?;
        let aimed = turn.aim.is_some() || turn.up.is_some();
        let hand = self.bones.iter().find(|b| aimed && b.parent == end).map(|b| b.name.clone());
        let tracks = &mut self.anims.entry(clip.to_string()).or_default().tracks;
        for (bone, mut angles) in solved {
            let free = hand.as_ref() == Some(&bone) && !self.limits.contains_key(&bone);
            let keys = tracks.entry(bone).or_default();
            // Stay near the key before, so interpolation does not spin the long way round.
            let previous = keys
                .iter()
                .filter(|k| k.len() >= 4 && k[0] < time)
                .max_by(|x, y| x[0].total_cmp(&y[0]));
            if let Some(previous) = previous {
                angles = nearest_turn(angles, [previous[1], previous[2], previous[3]], free);
            }
            keys.retain(|k| k.first() != Some(&time));
            keys.push(vec![time, angles[0], angles[1], angles[2]]);
        }
        Ok(())
    }

    /// `reach_key` at every frame from `t0` to `t1` (`fps` a second, both ends included), so the
    /// end bone's tail walks the straight line from `from` to `to`; `lift` arches the line up in
    /// the height, as a swing does. Each frame is solved against the parents as the clip has them
    /// at that moment, so a moving hip is allowed for. The keys of the limb in `t0..=t1` are
    /// replaced. Nothing is written if any frame cannot be reached.
    #[expect(clippy::too_many_arguments, reason = "mirrors the reach_path(clip, t0, t1, bone, from, to, bend=, fps=, lift=) script call")]
    pub fn reach_path(
        &mut self,
        clip: &str,
        (t0, t1): (f64, f64),
        end: &str,
        from: [f64; 3],
        to: [f64; 3],
        bend: Option<[f64; 3]>,
        fps: f64,
        lift: f64,
    ) -> Result<(), String> {
        if !(t0.is_finite() && t1.is_finite() && t1 > t0) {
            return Err("reach_path: t1 must be later than t0".into());
        }
        if !(fps.is_finite() && fps > 0.0) {
            return Err("reach_path: fps must be above 0".into());
        }
        if !lift.is_finite() || from.iter().chain(&to).any(|v| !v.is_finite()) {
            return Err("reach_path: from, to and lift must be finite".into());
        }
        let steps = ((t1 - t0) * fps).ceil();
        if steps.is_nan() || steps >= MAX_PATH_KEYS as f64 {
            return Err(format!(
                "reach_path: {:.3} s at {fps} fps is more than {MAX_PATH_KEYS} keys; lower fps",
                t1 - t0
            ));
        }
        let steps = (steps as usize).max(1);
        let has_clip = self.anims.contains_key(clip);
        let previous_key = |bone: &str, t: f64| -> Option<[f64; 3]> {
            let keys = self.anims.get(clip)?.tracks.get(bone)?;
            keys.iter()
                .filter(|k| k.len() >= 4 && k[0] < t)
                .max_by(|x, y| x[0].total_cmp(&y[0]))
                .map(|k| [k[1], k[2], k[3]])
        };
        let mut last: BTreeMap<String, [f64; 3]> = BTreeMap::new();
        let mut frames = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let s = i as f64 / steps as f64;
            let time = if i == steps { t1 } else { t0 + (t1 - t0) * s };
            let arch = lift * (PI * s).sin();
            let target = [
                from[0] + (to[0] - from[0]) * s,
                from[1] + (to[1] - from[1]) * s,
                from[2] + (to[2] - from[2]) * s + arch,
            ];
            let current = if has_clip { self.pose_named(clip, time)? } else { Pose::new() };
            let mut solved = self.solve_reach(&current, end, target, bend, 2)?;
            for (bone, angles) in &mut solved {
                // The first frame stays near the key before the span, the rest near the frame before.
                let reference = last.get(bone.as_str()).copied().or_else(|| previous_key(bone, t0));
                if let Some(reference) = reference {
                    *angles = nearest_turn(*angles, reference, !self.limits.contains_key(bone.as_str()));
                }
                last.insert(bone.clone(), *angles);
            }
            frames.push((time, solved));
        }
        let Some((_, first)) = frames.first() else { return Err("reach_path: no frames".into()) };
        let bones: Vec<String> = first.iter().map(|(b, _)| b.clone()).collect();
        let tracks = &mut self.anims.entry(clip.to_string()).or_default().tracks;
        for bone in bones {
            let keys = tracks.entry(bone.clone()).or_default();
            keys.retain(|k| k.first().is_none_or(|t| *t < t0 || *t > t1));
            for (time, solved) in &frames {
                if let Some((_, a)) = solved.iter().find(|(b, _)| *b == bone) {
                    keys.push(vec![*time, a[0], a[1], a[2]]);
                }
            }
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
            self.drop_end_rings(node.name, &mut mesh);
            // An instance binds through its own name, else the part it was spawned from.
            if let Some(bind) = self.bind.get(node.name) {
                seen.insert(node.name.to_string());
                let bones = bind.bones();
                if bones.len() == 1 && !self.weights.iter().any(|b| b.part == node.name) && !self.transfer.contains_key(node.name) && !self.loaded_skins.contains_key(node.name) {
                    let a = world[index[bones[0].as_str()]];
                    for v in &mut mesh.verts {
                        *v = a.apply(*v);
                    }
                } else {
                    let all = self.part_skin_weights(node.name, &mesh, &|name| scene_part(self, scene, name))?;
                    for (v, weights) in mesh.verts.iter_mut().zip(all) {
                        let mut p = Vec3::new(0.0, 0.0, 0.0);
                        for (i, weight) in weights {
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
    /// What every cell is framed on.
    pub frame_to: FrameTo,
}

/// The camera of a posed render: fitted to all cells together, to the rest pose, or to a box.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum FrameTo {
    /// The union of every cell's bounds (the default): nothing is cut off, but one far-flung part
    /// shrinks everything else.
    #[default]
    Union,
    /// The rest pose's bounds, so the model keeps its size; anything that leaves them is cut.
    Rest,
    /// A model-space box `(min, max)`.
    Box([f64; 3], [f64; 3]),
}

impl FrameTo {
    /// `union`, `rest`, or a box `x0,y0,z0,x1,y1,z1`.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.trim().to_ascii_lowercase().as_str() {
            "union" => return Ok(Self::Union),
            "rest" => return Ok(Self::Rest),
            _ => {}
        }
        let nums: Vec<f64> = text
            .trim_matches(|c| c == '(' || c == ')' || c == '[' || c == ']')
            .split(',')
            .map(|v| v.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|_| format!("frame-to '{text}': use rest, union, or a box x0,y0,z0,x1,y1,z1"))?;
        let [x0, y0, z0, x1, y1, z1] = nums[..] else {
            return Err(format!("frame-to '{text}': a box takes six numbers x0,y0,z0,x1,y1,z1"));
        };
        if nums.iter().any(|v| !v.is_finite()) {
            return Err(format!("frame-to '{text}': box numbers must be finite"));
        }
        let (lo, hi) = ([x0.min(x1), y0.min(y1), z0.min(z1)], [x0.max(x1), y0.max(y1), z0.max(z1)]);
        Ok(Self::Box(lo, hi))
    }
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
    use crate::render::{render_camera_png_bytes, render_sheet_png_bytes_framed, render_view_png_bytes};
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
    let frame = match req.frame_to {
        FrameTo::Union => None,
        FrameTo::Rest => {
            let b = rig.posed_mesh(scene, &Pose::new())?.0.aabb();
            Some((b.min, b.max))
        }
        FrameTo::Box(lo, hi) => Some((Vec3::from_array(lo), Vec3::from_array(hi))),
    };
    if frame.is_some() && camera.is_some() {
        return Err("frame-to sets the camera; leave out the camera file, or frame-to".into());
    }
    let bytes = if meshes.len() == 1 && frame.is_none() {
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
        if let Some((lo, hi)) = frame {
            notes.push(format!(
                "frame: every cell framed on [{:.3},{:.3},{:.3}]..[{:.3},{:.3},{:.3}]; parts that leave it are cut at the cell edge",
                lo.x, lo.y, lo.z, hi.x, hi.y, hi.z
            ));
        }
        render_sheet_png_bytes_framed(&meshes, cols, sheet_view, size / cols, frame)?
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
            rig.reach_pose("p", "Elbow", target, Some(bend), 2, 0.0).unwrap();
            let bones = rig.posed_bones(&rig.pose_named("p", 0.0).unwrap()).unwrap();
            assert!(close_to(bones[1].2, target, 1e-6), "{target:?}: {:?}", bones[1].2);
            assert!(bones[1].1.dot(Vec3::from_array(bend)) > 0.0, "elbow {:?} against {bend:?}", bones[1].1);
        }
    }

    #[test]
    fn reach_twist_keeps_the_tip_and_limits_clamp() {
        let arm = r#"{"bones":[{"name":"Upper","head":[0,0,1],"tail":[1,0,1]},
            {"name":"Lower","parent":"Upper","head":[1,0,1],"tail":[2,0,1]}]}"#;
        let mut rig = Rig::from_json(arm).unwrap();
        let target = [1.2, 0.6, 1.4];
        rig.reach_pose("plain", "Lower", target, Some([0.0, 0.0, 1.0]), 2, 0.0).unwrap();
        rig.reach_pose("turned", "Lower", target, Some([0.0, 0.0, 1.0]), 2, 70.0).unwrap();
        let tip = |name: &str| rig.posed_bones(&rig.pose_named(name, 0.0).unwrap()).unwrap()[1].2;
        assert!(close_to(tip("turned"), target, 1e-6), "twist moved the tip: {:?}", tip("turned"));
        assert_ne!(rig.poses["plain"]["Lower"], rig.poses["turned"]["Lower"]);

        rig.set_limit("Upper", [0.0; 3], [0.0; 3]).unwrap();
        rig.reach_pose("held", "Lower", target, Some([0.0, 0.0, 1.0]), 2, 0.0).unwrap();
        assert!(rig.poses["held"]["Upper"].iter().all(|v| v.abs() < 1e-9));
        assert!(rig.set_limit("Nope", [0.0; 3], [1.0; 3]).is_err());
        assert!(rig.set_limit("Upper", [10.0, 0.0, 0.0], [0.0; 3]).is_err());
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
        rig.reach_pose("bow", "Lower", [1.0, -0.5, 0.5], Some([0.0, 0.0, -1.0]), 2, 0.0).unwrap();
        let bones = rig.posed_bones(&rig.pose_named("bow", 0.0).unwrap()).unwrap();
        assert!(close_to(bones[2].2, [1.0, -0.5, 0.5], 1e-6));
        assert!(rig.reach_pose("far", "Lower", [9.0, 0.0, 0.0], Some([0.0, 0.0, 1.0]), 2, 0.0).unwrap_err().contains("reaches"));
        assert!(rig.reach_pose("straight", "Lower", [1.0, 0.0, 1.5], None, 2, 0.0).unwrap_err().contains("bend"));
        assert!(rig.reach_pose("root", "Spine", [0.0, 0.0, 0.5], None, 2, 0.0).unwrap_err().contains("two-bone"));
    }

    #[test]
    fn reach_aims_and_rolls_the_bone_after_the_limb() {
        let mut rig = Rig::from_json(
            r#"{"bones":[{"name":"Spine","head":[0,0,-0.1],"tail":[0,0,0]},
                {"name":"Upper","parent":"Spine","head":[0,0,0],"tail":[0.3,0,0]},
                {"name":"Lower","parent":"Upper","head":[0.3,0,0],"tail":[0.57,0,0]},
                {"name":"Hand","parent":"Lower","head":[0.57,0,0],"tail":[0.66,0,0]}],
              "poses":{"lean":{"Spine":[25,10,-40]}},
              "anims":{"go":{"tracks":{"Spine":[[0,0,0,0],[1,0,30,60]]}}}}"#,
        )
        .unwrap();
        let (target, bend) = ([0.2, 0.3, -0.1], Some([0.0, 0.0, -1.0]));
        // The hand points +X at rest with +Z on top.
        let hand = |rig: &Rig, name: &str, time: f64| {
            let pose = rig.pose_named(name, time).unwrap();
            let w = rig.world_transforms(&pose).unwrap()[3];
            (Vec3::new(1.0, 0.0, 0.0).mul_mat3(&w.r), Vec3::new(0.0, 0.0, 1.0).mul_mat3(&w.r))
        };
        let directions = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [1.0, -2.0, 0.5]];
        for (aim, up) in directions.iter().flat_map(|a| directions.iter().map(move |u| (*a, *u))) {
            let (a, u) = (Vec3::from_array(aim).normalized(), Vec3::from_array(up).normalized());
            let turn = EndTurn { twist: 35.0, aim: Some(aim), up: Some(up) };
            let result = rig.reach_pose("lean", "Lower", target, bend, 2, turn);
            if a.cross(u).len() < 1e-6 {
                let e = result.unwrap_err();
                assert!(e.contains("parallel"), "{aim:?} {up:?}: {e}");
                continue;
            }
            result.unwrap();
            let (fingers, back) = hand(&rig, "lean", 0.0);
            assert!((fingers - a).len() < 1e-6, "aim {aim:?} up {up:?}: {fingers:?}");
            let square = (u - a * u.dot(a)).normalized();
            assert!((back - square).len() < 1e-6, "aim {aim:?} up {up:?}: {back:?}");
            for (time, key) in [(0.0, "go"), (1.0, "go")] {
                rig.reach_key(key, time, "Lower", target, bend, 2, turn).unwrap();
                let (fingers, back) = hand(&rig, key, time);
                assert!((fingers - a).len() < 1e-6 && (back - square).len() < 1e-6, "key {time}: {aim:?} {up:?}");
            }
        }
        let aim_only = EndTurn { aim: Some([0.0, 1.0, 0.0]), ..EndTurn::default() };
        rig.reach_pose("a", "Lower", target, bend, 2, aim_only).unwrap();
        assert!((hand(&rig, "a", 0.0).0 - Vec3::new(0.0, 1.0, 0.0)).len() < 1e-6);
        rig.reach_pose("plain", "Lower", target, bend, 2, 0.0).unwrap();
        let carried = hand(&rig, "plain", 0.0).0;
        let up_only = EndTurn { up: Some([0.0, 0.0, 1.0]), ..EndTurn::default() };
        rig.reach_pose("u", "Lower", target, bend, 2, up_only).unwrap();
        let (fingers, back) = hand(&rig, "u", 0.0);
        let z = Vec3::new(0.0, 0.0, 1.0);
        assert!((fingers - carried).len() < 1e-6);
        assert!((back - (z - fingers * z.dot(fingers)).normalized()).len() < 1e-6);
    }

    #[test]
    fn reach_key_keeps_an_aimed_hand_from_flipping_between_keys() {
        let mut rig = Rig::from_json(
            r#"{"bones":[{"name":"Upper","head":[0,0,0],"tail":[1,0,0]},
                {"name":"Lower","parent":"Upper","head":[1,0,0],"tail":[2,0,0]},
                {"name":"Hand","parent":"Lower","head":[2,0,0],"tail":[2.5,0,0]}]}"#,
        )
        .unwrap();
        // A wrist pitching from 80 to 100 degrees crosses the pole of Euler XYZ.
        for (time, deg) in [(0.0, 80.0_f64), (1.0, 100.0)] {
            let (sin, cos) = deg.to_radians().sin_cos();
            let turn = EndTurn { aim: Some([cos, 0.0, -sin]), up: Some([sin, 0.0, cos]), ..EndTurn::default() };
            rig.reach_key("c", time, "Lower", [2.0, 0.0, 0.0], Some([0.0, 0.0, 1.0]), 2, turn).unwrap();
        }
        let bones = rig.posed_bones(&rig.pose_named("c", 0.5).unwrap()).unwrap();
        assert!(close_to(bones[2].2, [2.0, 0.0, -0.5], 1e-6), "{:?}", bones[2].2);
    }

    #[test]
    fn reach_aim_needs_one_child_and_usable_directions() {
        let mut rig = Rig::from_json(
            r#"{"bones":[{"name":"Upper","head":[0,0,0],"tail":[1,0,0]},
                {"name":"Lower","parent":"Upper","head":[1,0,0],"tail":[2,0,0]},
                {"name":"Hand","parent":"Lower","head":[2,0,0],"tail":[2,0,0]}]}"#,
        )
        .unwrap();
        let fails = |rig: &mut Rig, turn: EndTurn| {
            let e = rig.reach_pose("p", "Lower", [1.0, 1.0, 0.0], Some([0.0, 0.0, 1.0]), 2, turn).unwrap_err();
            assert!(rig.poses.is_empty(), "a failed reach stores nothing");
            e
        };
        let aim = |v| EndTurn { aim: Some(v), ..EndTurn::default() };
        assert!(fails(&mut rig, aim([0.0, 1.0, 0.0])).contains("'Hand' has no length"));
        rig.bones[2].tail = [2.5, 0.0, 0.0];
        assert!(fails(&mut rig, aim([0.0; 3])).contains("aim= has no length"));
        assert!(fails(&mut rig, EndTurn { up: Some([0.0; 3]), ..EndTurn::default() }).contains("up= has no length"));
        let both = EndTurn { aim: Some([0.0, 1.0, 0.0]), up: Some([0.0, -3.0, 0.0]), ..EndTurn::default() };
        assert!(fails(&mut rig, both).contains("parallel to aim="));
        rig.bones.push(Bone { name: "Twist".into(), ..rig.bones[2].clone() });
        assert!(fails(&mut rig, aim([0.0, 1.0, 0.0])).contains("2 child bones (Hand, Twist)"));
        rig.bones.truncate(2);
        assert!(fails(&mut rig, aim([0.0, 1.0, 0.0])).contains("no child bone"));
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
        rig.skin.insert("limb".into(), Skin { falloff: 40.0, influences: 2, smooth: 0 });
        assert!(weight(&rig, 0) > auto);
        rig.skin.insert("limb".into(), Skin { falloff: 4.0, influences: 1, smooth: 0 });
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

    #[test]
    fn owner_distance_counts_overshoot_double() {
        let (a, b) = (Vec3::ZERO, Vec3::new(0.0, 0.0, 1.0));
        assert!((owner_distance(Vec3::new(0.3, 0.0, 0.5), a, b) - 0.3).abs() < 1e-12);
        assert!((owner_distance(Vec3::new(0.0, 0.0, 1.5), a, b) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn smoothed_weights_blend_across_the_joint_and_sum_to_one() {
        let mut limb = crate::primitives::make_cylinder(0.1, 2.0, 24, 1);
        // Subdivide along the length by stacking: a remesh gives an evenly spaced surface.
        limb = crate::remesh::remesh_voxel(&limb, 0.05, 1).expect("remesh");
        limb.translate(Vec3::new(0.0, 0.0, 1.0));
        let mut rig = Rig::default();
        rig.bones.push(Bone { name: "a".into(), parent: String::new(), head: [0.0, 0.0, 0.0], tail: [0.0, 0.0, 1.0], rest: None, orient: false });
        rig.bones.push(Bone { name: "b".into(), parent: "a".into(), head: [0.0, 0.0, 1.0], tail: [0.0, 0.0, 2.0], rest: None, orient: false });
        rig.bind.insert("limb".into(), Bind::Many(vec!["a".into(), "b".into()]));
        rig.skin.insert("limb".into(), Skin { falloff: 4.0, influences: 4, smooth: 10 });
        let w = rig.mesh_skin_weights("limb", &limb);
        let mut mixed = 0;
        for (v, wv) in limb.verts.iter().zip(&w) {
            assert!((wv.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-9);
            let on_b = wv.iter().find(|x| x.0 == 1).map_or(0.0, |x| x.1);
            if v.z < 0.6 {
                assert!(on_b < 0.05, "far from the joint stays on a: {v:?} {wv:?}");
            }
            if v.z > 1.4 {
                assert!(on_b > 0.95, "far side stays on b: {v:?} {wv:?}");
            }
            if (v.z - 1.0).abs() < 0.08 && on_b > 0.2 && on_b < 0.8 {
                mixed += 1;
            }
        }
        assert!(mixed > 0, "the joint blends");
        rig.skin.insert("limb".into(), Skin { falloff: 4.0, influences: 2, smooth: 0 });
        let plain = rig.mesh_skin_weights("limb", &limb);
        assert_eq!(plain[0], rig.skin_weights("limb", limb.verts[0]));
    }

    #[test]
    fn a_shell_takes_the_weights_of_the_surface_under_it() {
        let mut limb = crate::primitives::make_cylinder(0.1, 2.0, 24, 1);
        limb = crate::remesh::remesh_voxel(&limb, 0.05, 1).expect("remesh");
        limb.translate(Vec3::new(0.0, 0.0, 1.0));
        // A sleeve over the joint, a little wider than the limb.
        let mut sleeve = crate::primitives::make_cylinder(0.13, 1.0, 24, 1);
        sleeve = crate::remesh::remesh_voxel(&sleeve, 0.05, 1).expect("remesh");
        sleeve.translate(Vec3::new(0.0, 0.0, 1.0));
        let mut rig = Rig::default();
        rig.bones.push(Bone { name: "a".into(), parent: String::new(), head: [0.0, 0.0, 0.0], tail: [0.0, 0.0, 1.0], rest: None, orient: false });
        rig.bones.push(Bone { name: "b".into(), parent: "a".into(), head: [0.0, 0.0, 1.0], tail: [0.0, 0.0, 2.0], rest: None, orient: false });
        rig.bind.insert("limb".into(), Bind::Many(vec!["a".into(), "b".into()]));
        rig.skin.insert("limb".into(), Skin { falloff: 4.0, influences: 4, smooth: 10 });
        rig.bind.insert("sleeve".into(), Bind::Many(vec!["a".into(), "b".into()]));
        rig.transfer.insert("sleeve".into(), "limb".into());
        rig.validate().expect("valid");
        let body = rig.mesh_skin_weights("limb", &limb);
        let w = rig.part_skin_weights("sleeve", &sleeve, &|n| (n == "limb").then(|| limb.clone())).expect("weights");
        let surface = Surface::new(&limb);
        for (v, wv) in sleeve.verts.iter().zip(&w) {
            assert!((wv.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-9);
            // The same as the limb's nearest vertex, give or take its triangle's spread.
            let (tri, _) = surface.nearest(*v).expect("a surface");
            let on_b = |ws: &[(usize, f64)]| ws.iter().find(|x| x.0 == 1).map_or(0.0, |x| x.1);
            let lo = tri.iter().map(|&i| on_b(&body[i])).fold(f64::INFINITY, f64::min);
            let hi = tri.iter().map(|&i| on_b(&body[i])).fold(f64::NEG_INFINITY, f64::max);
            let here = on_b(wv);
            assert!(here >= lo - 1e-9 && here <= hi + 1e-9, "{v:?}: {here} not in {lo}..{hi}");
        }
        // A part with no source in the scene is an error, and so is a chain of transfers.
        assert!(rig.part_skin_weights("sleeve", &sleeve, &|_| None).is_err());
        rig.transfer.insert("limb".into(), "sleeve".into());
        assert!(rig.validate().is_err());
    }
}
