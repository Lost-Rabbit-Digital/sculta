//! Ready-made humanoid motion: clips from any skinned humanoid `.glb`, or from the built-in CC0
//! library, retargeted onto the rig a script defines.
//!
//! A clip is kept as *world deltas*: how far each bone has turned from the rest pose of the figure
//! it was made on, about the model's own axes. Sculta bones carry no rest rotation either, so a
//! delta means the same thing on both, whatever the source called its bones or however it rolled
//! them. What differs is the rest pose (sources stand in a T-pose, Sculta figures usually let
//! their arms hang), so each limb is first turned from its own rest direction onto the source's.
//!
//! Everything is Z-up, facing -Y, the figure's left at +X. Positions are relative to the point
//! between the hip joints and measured in leg lengths (hip joint to ankle), so they scale.

use crate::math::Vec3;
use crate::rig::{Clip, Rig};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The humanoid bones a clip can drive, named as in Godot's `SkeletonProfileHumanoid`.
pub const BONES: [&str; 22] = [
    "Hips", "Spine", "Chest", "UpperChest", "Neck", "Head",
    "LeftShoulder", "LeftUpperArm", "LeftLowerArm", "LeftHand",
    "RightShoulder", "RightUpperArm", "RightLowerArm", "RightHand",
    "LeftUpperLeg", "LeftLowerLeg", "LeftFoot", "LeftToes",
    "RightUpperLeg", "RightLowerLeg", "RightFoot", "RightToes",
];
const N: usize = BONES.len();
const HIPS: usize = 0;
const TORSO: [usize; 3] = [1, 2, 3];
const NECK: usize = 4;
const HEAD: usize = 5;
/// Upper arm, lower arm, hand; left then right.
const ARMS: [[usize; 3]; 2] = [[7, 8, 9], [11, 12, 13]];
/// Upper leg, lower leg, foot; left then right.
const LEGS: [[usize; 3]; 2] = [[14, 15, 16], [18, 19, 20]];

/// Samples per second a clip is read and written at.
const FPS: f64 = 30.0;
/// Longest clip that is read, in seconds.
const MAX_SECONDS: f64 = 120.0;
/// Most a retargeted clip may stray from the source between two keys, in degrees.
const KEY_TOLERANCE_DEG: f64 = 0.5;

type Quat = [f64; 4]; // x, y, z, w
const Q_ID: Quat = [0.0, 0.0, 0.0, 1.0];

fn q_mul(a: Quat, b: Quat) -> Quat {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn q_conj(q: Quat) -> Quat {
    [-q[0], -q[1], -q[2], q[3]]
}

fn q_norm(q: Quat) -> Quat {
    let l = q.iter().map(|v| v * v).sum::<f64>().sqrt();
    if l > 1e-12 { q.map(|v| v / l) } else { Q_ID }
}

fn q_rot(q: Quat, v: Vec3) -> Vec3 {
    let u = Vec3::new(q[0], q[1], q[2]);
    let t = u.cross(v) * 2.0;
    v + t * q[3] + u.cross(t)
}

/// Degrees between two rotations.
fn q_angle(a: Quat, b: Quat) -> f64 {
    let d = q_mul(q_conj(a), b);
    let s = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    2.0 * s.atan2(d[3].abs()).to_degrees()
}

fn q_slerp(a: Quat, b: Quat, u: f64) -> Quat {
    let mut d: f64 = (0..4).map(|i| a[i] * b[i]).sum();
    let sign = if d < 0.0 { -1.0 } else { 1.0 };
    d *= sign;
    let (wa, wb) = if d > 0.9995 {
        (1.0 - u, u)
    } else {
        let th = d.min(1.0).acos();
        (((1.0 - u) * th).sin() / th.sin(), (u * th).sin() / th.sin())
    };
    q_norm(std::array::from_fn(|i| wa * a[i] + wb * sign * b[i]))
}

/// The smallest rotation turning direction `from` onto `to`.
fn q_arc(from: Vec3, to: Vec3) -> Quat {
    let (f, t) = (from.normalized(), to.normalized());
    let c = f.cross(t);
    let w = 1.0 + f.dot(t);
    if w < 1e-9 {
        // Opposite: half a turn about the front axis, so an arm swings out sideways.
        let axis = if f.cross(Vec3::Y).len() > 1e-6 { f.cross(Vec3::Y).cross(f) } else { Vec3::X };
        let a = axis.normalized();
        return [a.x, a.y, a.z, 0.0];
    }
    q_norm([c.x, c.y, c.z, w])
}

fn q_matrix([x, y, z, w]: Quat) -> [[f64; 3]; 3] {
    [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ]
}

fn q_from_euler(e: [f64; 3]) -> Quat {
    let half = e.map(|d| (d.to_radians() * 0.5).sin_cos());
    let q = |i: usize| {
        let mut v = [0.0, 0.0, 0.0, half[i].1];
        v[i] = half[i].0;
        v
    };
    q_mul(q(2), q_mul(q(1), q(0)))
}

/// Euler XYZ degrees (`Rz*Ry*Rx`) for `q`, of all the ways to write it the one nearest `prev`, so
/// that keys interpolated angle by angle take the short way round.
fn euler_near(q: Quat, prev: [f64; 3]) -> [f64; 3] {
    let m = q_matrix(q);
    let sy = (-m[2][0]).clamp(-1.0, 1.0);
    let near = |v: f64, to: f64| v + 360.0 * ((to - v) / 360.0).round();
    if sy.abs() > 1.0 - 1e-9 {
        // Only x - z (or x + z) is defined: leave z where it was.
        let z = prev[2];
        let x = if sy > 0.0 {
            z + m[0][1].atan2(m[0][2]).to_degrees()
        } else {
            (-m[0][1]).atan2(-m[0][2]).to_degrees() - z
        };
        return [near(x, prev[0]), near(90.0 * sy.signum(), prev[1]), z];
    }
    let (x, y, z) = (
        m[2][1].atan2(m[2][2]).to_degrees(),
        sy.asin().to_degrees(),
        m[1][0].atan2(m[0][0]).to_degrees(),
    );
    let pick = |c: [f64; 3]| -> [f64; 3] { std::array::from_fn(|i| near(c[i], prev[i])) };
    let far = |c: &[f64; 3]| (0..3).map(|i| (c[i] - prev[i]).abs()).sum::<f64>();
    let (a, b) = (pick([x, y, z]), pick([x + 180.0, 180.0 - y, z + 180.0]));
    if far(&b) < far(&a) - 1e-9 { b } else { a }
}

/// Which humanoid bone a name stands for: Godot's profile names, and the usual spellings of
/// Mixamo, Unreal, KayKit, Quaternius and Blender rigs (`upperarm.l`, `thigh_r`, `mixamorig:LeftArm`).
pub fn humanoid_bone(name: &str) -> Option<&'static str> {
    slot(name).map(|i| BONES[i])
}

fn slot(name: &str) -> Option<usize> {
    let name = name.rsplit([':', '|']).next().unwrap_or(name);
    if let Some(i) = BONES.iter().position(|b| b.eq_ignore_ascii_case(name)) {
        return Some(i);
    }
    let lower = name.to_ascii_lowercase();
    let mut words: Vec<&str> = lower.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let mut left = None;
    if words.len() > 1 {
        for (side, tags) in [(true, ["l", "left"]), (false, ["r", "right"])] {
            if let Some(i) = words.iter().position(|w| tags.contains(w)) {
                words.remove(i);
                left = Some(side);
                break;
            }
        }
    }
    let joined = words.concat();
    let mut base = joined.strip_prefix("mixamorig").unwrap_or(&joined);
    if left.is_none() {
        for (side, tag) in [(true, "left"), (false, "right")] {
            if let Some(rest) = base.strip_prefix(tag) {
                base = rest;
                left = Some(side);
                break;
            }
        }
    }
    let Some(left) = left else {
        return match base {
            "hips" | "pelvis" => Some(HIPS),
            "spine" | "spine01" => Some(1),
            "chest" | "spine1" | "spine02" => Some(2),
            "upperchest" | "spine2" | "spine03" => Some(3),
            "neck" | "neck01" => Some(NECK),
            "head" => Some(HEAD),
            _ => None,
        };
    };
    let limb = match base {
        "shoulder" | "clavicle" | "collar" => 6,
        "upperarm" | "arm" => 7,
        "lowerarm" | "forearm" => 8,
        "hand" | "wrist" => 9,
        "upperleg" | "upleg" | "thigh" => 14,
        "lowerleg" | "leg" | "calf" | "shin" => 15,
        "foot" | "ankle" => 16,
        "toes" | "toe" | "toebase" | "ball" => 17,
        _ => return None,
    };
    Some(if left { limb } else { limb + 4 })
}

/// One clip, on the skeleton it was made for.
#[derive(Debug, Clone)]
pub struct Motion {
    pub name: String,
    /// Seconds.
    pub length: f64,
    /// Ends in the pose it starts in.
    pub looped: bool,
    /// Rest joint positions, for the bones the source has.
    rest: [Option<Vec3>; N],
    /// World turn from rest, per bone: `(seconds, rotation)`. Empty for a bone the source lacks.
    turns: Vec<Vec<(f64, Quat)>>,
    /// Travel of the point between the hip joints.
    travel: Vec<(f64, Vec3)>,
    /// Poses a second it is laid onto a rig at: 30, or 60 from a file keyed that finely.
    rate: f64,
}

/// Interpolate a track at `t`, held outside its ends.
fn track_at<T: Copy>(keys: &[(f64, T)], t: f64, mix: impl Fn(T, T, f64) -> T) -> Option<T> {
    let k = keys.partition_point(|&(x, _)| x <= t);
    let last = keys.last()?;
    if k == 0 {
        return Some(keys[0].1);
    }
    if k == keys.len() {
        return Some(last.1);
    }
    let ((t0, a), (t1, b)) = (keys[k - 1], keys[k]);
    Some(mix(a, b, (t - t0) / (t1 - t0)))
}

impl Motion {
    fn turn(&self, bone: usize, t: f64) -> Option<Quat> {
        track_at(&self.turns[bone], t, q_slerp)
    }

    fn travel_at(&self, t: f64) -> Vec3 {
        track_at(&self.travel, t, |a, b, u| a.lerp(b, u)).unwrap_or(Vec3::ZERO)
    }

    /// The same clip seen in a mirror: the left hand does what the right one did.
    pub fn mirrored(&self) -> Self {
        let swap = |i: usize| match i {
            6..=9 | 14..=17 => i + 4,
            10..=13 | 18..=21 => i - 4,
            _ => i,
        };
        let flip = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
        Self {
            rest: std::array::from_fn(|i| self.rest[swap(i)].map(flip)),
            turns: (0..N)
                .map(|i| self.turns[swap(i)].iter().map(|&(t, q)| (t, [q[0], -q[1], -q[2], q[3]])).collect())
                .collect(),
            travel: self.travel.iter().map(|&(t, v)| (t, flip(v))).collect(),
            ..self.clone()
        }
    }

    /// The same clip by a figure turned `yaw` radians about the vertical.
    fn turned(&self, yaw: f64) -> Self {
        let r = [0.0, 0.0, (yaw * 0.5).sin(), (yaw * 0.5).cos()];
        Self {
            rest: self.rest.map(|v| v.map(|v| q_rot(r, v))),
            turns: self.turns.iter().map(|k| k.iter().map(|&(t, q)| (t, q_mul(q_mul(r, q), q_conj(r)))).collect()).collect(),
            travel: self.travel.iter().map(|&(t, v)| (t, q_rot(r, v))).collect(),
            ..self.clone()
        }
    }

    /// The same clip with its sideways and forward drift taken out: it ends over the spot it started on.
    pub fn in_place(&self) -> Self {
        self.without_drift(0.0, self.length)
    }

    /// [`Self::in_place`] for the stretch `start..end` alone: it starts and ends over the spot
    /// the whole clip starts on.
    fn without_drift(&self, start: f64, end: f64) -> Self {
        let (from, to) = (self.travel_at(start), self.travel_at(end));
        let drift = Vec3::new(to.x - from.x, to.y - from.y, 0.0) / (end - start).max(1e-9);
        let gone = from - self.travel_at(0.0);
        let gone = Vec3::new(gone.x, gone.y, 0.0);
        let travel = self.travel.iter().map(|&(t, v)| (t, v - gone - drift * (t - start))).collect();
        Self { travel, ..self.clone() }
    }

    /// Without the keys between thirtieths of a second.
    fn on_grid(&self) -> Self {
        let fits = |t: f64| self.rate <= FPS || t >= self.length || (t * FPS - (t * FPS).round()).abs() < 0.1;
        Self {
            turns: self.turns.iter().map(|k| k.iter().filter(|k| fits(k.0)).copied().collect()).collect(),
            travel: self.travel.iter().filter(|k| fits(k.0)).copied().collect(),
            rate: FPS,
            ..self.clone()
        }
    }

    /// Sample to a fixed rate and drop the keys interpolation gives back within the tolerance.
    fn thinned(&self, degrees: f64, legs: f64) -> Self {
        fn thin<T: Copy>(keys: &[(f64, T)], tol: f64, mix: &impl Fn(T, T, f64) -> T, off: &impl Fn(T, T) -> f64) -> Vec<(f64, T)> {
            let Some(&first) = keys.first() else { return Vec::new() };
            if keys.iter().all(|k| off(k.1, first.1) <= tol * 0.5) {
                return vec![first];
            }
            let mut keep = vec![false; keys.len()];
            keep[0] = true;
            keep[keys.len() - 1] = true;
            let mut spans = vec![(0, keys.len() - 1)];
            while let Some((a, b)) = spans.pop() {
                let worst = (a + 1..b)
                    .map(|i| {
                        let u = (keys[i].0 - keys[a].0) / (keys[b].0 - keys[a].0);
                        (i, off(mix(keys[a].1, keys[b].1, u), keys[i].1))
                    })
                    .max_by(|x, y| x.1.total_cmp(&y.1));
                if let Some((i, e)) = worst.filter(|w| w.1 > tol) {
                    debug_assert!(e > tol);
                    keep[i] = true;
                    spans.push((a, i));
                    spans.push((i, b));
                }
            }
            keys.iter().zip(keep).filter(|(_, k)| *k).map(|(k, _)| *k).collect()
        }
        Self {
            turns: self.turns.iter().map(|k| thin(k, degrees, &q_slerp, &q_angle)).collect(),
            travel: thin(&self.travel, legs, &|a: Vec3, b: Vec3, u| a.lerp(b, u), &|a: Vec3, b: Vec3| (a - b).len()),
            ..self.clone()
        }
    }

    /// Every clip in a skinned humanoid `.glb`. The file's rest pose must be a standing T-pose or
    /// A-pose. Bone scales are ignored.
    pub fn from_glb(bytes: &[u8]) -> Result<Vec<Self>, String> {
        let glb = Glb::parse(bytes)?;
        let tree = Tree::read(&glb)?;
        let clips = glb.json["animations"].as_array().map_or(&[][..], Vec::as_slice);
        clips
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let name = a["name"].as_str().map_or_else(|| format!("clip{i}"), |n| n.rsplit('|').next().unwrap_or(n).to_string());
                tree.motion(&glb, a, &name).map_err(|e| format!("clip '{name}': {e}"))
            })
            .collect()
    }
}

/// How [`Rig::add_motion`] lays a clip onto a rig.
#[derive(Debug, Clone)]
pub struct MotionOptions {
    /// Where the clip starts on the target clip's timeline, in seconds.
    pub at: f64,
    /// Playback speed (2 is twice as fast).
    pub speed: f64,
    /// The part of the source to use, in source seconds.
    pub start: f64,
    pub end: Option<f64>,
    pub mirror: bool,
    pub in_place: bool,
    /// `all`, `upper`, `lower`, `arms`, `legs`, or bone names. Empty is all.
    pub bones: Vec<String>,
}

impl Default for MotionOptions {
    fn default() -> Self {
        Self { at: 0.0, speed: 1.0, start: 0.0, end: None, mirror: false, in_place: false, bones: Vec::new() }
    }
}

impl MotionOptions {
    /// The clip as asked for, facing the way `rig` does.
    fn applied(&self, m: &Motion, rig: &Rig) -> Motion {
        let m = if self.mirror { m.mirrored() } else { m.clone() };
        let end = self.end.unwrap_or(m.length).min(m.length);
        let m = if self.in_place { m.without_drift(self.start, end) } else { m };
        let yaw = rig.faces();
        if yaw == 0.0 { m } else { m.turned(yaw) }
    }
}

/// The rig's bones as humanoid ones, and how to pose them from a given source.
struct Target<'a> {
    rig: &'a Rig,
    /// Rig bone index for each humanoid bone.
    bones: [Option<usize>; N],
    /// Rig bone indices, parents first.
    order: Vec<usize>,
    /// Turn from the rig's own rest direction to the source's.
    align: [Quat; N],
    /// The source bone each rig bone copies.
    from: [Option<usize>; N],
    last_torso: Option<usize>,
    mid: Vec3,
    leg: f64,
    wanted: BTreeSet<usize>,
}

/// One frame for a rig: per rig bone index, its local turn and offset.
type Frame = Vec<(usize, Quat, Vec3)>;

impl<'a> Target<'a> {
    fn new(rig: &'a Rig, m: &Motion, wanted: &[String]) -> Result<Self, String> {
        let mut bones = [None; N];
        for (i, b) in rig.bones.iter().enumerate() {
            if let Some(s) = slot(&b.name) {
                // A rig with both `wrist` and `hand`: the one listed first is nearer the arm.
                bones[s].get_or_insert(i);
            }
        }
        let missing: Vec<&str> = [HIPS, 7, 11].into_iter().filter(|&s| bones[s].is_none()).map(|s| BONES[s]).collect();
        if !missing.is_empty() {
            let have: Vec<&str> = rig.bones.iter().map(|b| b.name.as_str()).collect();
            return Err(format!(
                "the rig needs humanoid bone names; missing {} (have: {}). Name bones {}",
                missing.join(", "),
                if have.is_empty() { "none; define bone(...) first".into() } else { have.join(", ") },
                "Hips, Spine, Head, LeftUpperArm, LeftLowerArm, LeftUpperLeg, LeftLowerLeg ... (`sculta motion mannequin` prints a whole one)"
            ));
        }
        let head = |s: usize| bones[s].map(|i| Vec3::from_array(rig.bones[i].head));
        let tail = |s: usize| bones[s].map(|i: usize| Vec3::from_array(rig.bones[i].tail));

        let mut align = [Q_ID; N];
        for limb in ARMS.iter().chain(&LEGS) {
            for k in 0..2 {
                let (a, b) = (limb[k], limb[k + 1]);
                let own = head(a).zip(head(b).or_else(|| tail(a))).map(|(p, q)| q - p);
                let src = m.rest[a].zip(m.rest[b]).map(|(p, q)| q - p);
                if let (Some(own), Some(src)) = (own, src) {
                    if own.len() > 1e-9 && src.len() > 1e-9 {
                        align[a] = q_arc(own, src);
                    }
                }
            }
        }
        for arm in &ARMS {
            align[arm[2]] = align[arm[1]];
        }

        let has = |s: usize| !m.turns[s].is_empty();
        let mut from: [Option<usize>; N] = std::array::from_fn(|s| has(s).then_some(s));
        // However many spine bones each side has, the top one carries the arms and head.
        let last_torso = TORSO.into_iter().rev().find(|&s| has(s));
        if let Some(top) = TORSO.into_iter().rev().find(|&s| bones[s].is_some()) {
            from[top] = last_torso;
        }

        let hips = head(HIPS).unwrap_or(Vec3::ZERO);
        let mid = match (head(14), head(18)) {
            (Some(l), Some(r)) => (l + r) * 0.5,
            _ => hips,
        };
        let ankles: Vec<f64> = LEGS
            .iter()
            .filter_map(|leg| head(leg[2]).or_else(|| tail(leg[1])).or_else(|| tail(leg[0])))
            .map(|v| v.z)
            .collect();
        let floor = if ankles.is_empty() { mid.z * 0.1 } else { ankles.iter().sum::<f64>() / ankles.len() as f64 };
        let leg = mid.z - floor;
        if leg <= 1e-9 {
            return Err("the rig's feet must be below its hips (Z up, standing)".into());
        }

        let mut set = BTreeSet::new();
        for w in wanted {
            match w.as_str() {
                "all" => set.extend(0..N),
                "upper" => set.extend(1..14),
                "lower" => set.extend([HIPS].into_iter().chain(14..N)),
                "arms" => set.extend(6..14),
                "legs" => set.extend(14..N),
                name => {
                    let found = rig.bone(name).and_then(|b| slot(&b.name));
                    set.insert(found.ok_or_else(|| {
                        format!("bones= takes all, upper, lower, arms, legs or the rig's humanoid bones, not '{name}'")
                    })?);
                }
            }
        }
        if set.is_empty() {
            set.extend(0..N);
        }

        let depth = |mut i: usize| {
            let mut d = 0;
            while let Some(p) = rig.bones.iter().position(|b| b.name == rig.bones[i].parent) {
                i = p;
                d += 1;
                if d > rig.bones.len() {
                    break; // A cycle: `Rig::validate` reports it.
                }
            }
            d
        };
        let mut order: Vec<usize> = (0..rig.bones.len()).collect();
        order.sort_by_key(|&i| depth(i));
        Ok(Self { rig, bones, order, align, from, last_torso, mid, leg, wanted: set })
    }

    /// World turn of humanoid bone `s`, or `None` where it just follows its parent.
    fn world(&self, m: &Motion, s: usize, t: f64) -> Option<Quat> {
        if let Some(src) = self.from[s] {
            return m.turn(src, t).map(|q| q_norm(q_mul(q, self.align[s])));
        }
        // A source with no neck: share the head's turn between neck and head.
        if s == NECK {
            return Some(q_slerp(m.turn(self.last_torso?, t)?, m.turn(HEAD, t)?, 0.5));
        }
        None
    }

    /// Lowest ankle above its rest height, given how each leg bone turned and the hips moved.
    fn lowest_ankle(joint: impl Fn(usize) -> Option<Vec3>, turn: impl Fn(usize) -> Option<Quat>, mid: Vec3, travel: Vec3) -> Option<f64> {
        LEGS.iter()
            .map(|&[u, l, f]| {
                let (ju, jl, jf) = (joint(u)?, joint(l)?, joint(f)?);
                let at = mid + travel + q_rot(turn(HIPS)?, ju - mid) + q_rot(turn(u)?, jl - ju) + q_rot(turn(l)?, jf - jl);
                Some(at.z - jf.z)
            })
            .collect::<Option<Vec<f64>>>()
            .map(|v| v.into_iter().fold(f64::INFINITY, f64::min))
    }

    fn frame(&self, m: &Motion, t: f64) -> Frame {
        let mut world = vec![Q_ID; self.rig.bones.len()];
        let mut out = Vec::new();
        for &i in &self.order {
            let b = &self.rig.bones[i];
            let parent = self.rig.bones.iter().position(|p| p.name == b.parent).map_or(Q_ID, |p| world[p]);
            let s = (0..N).find(|&s| self.bones[s] == Some(i));
            let turn = s.and_then(|s| self.world(m, s, t)).unwrap_or(parent);
            world[i] = turn;
            let Some(s) = s.filter(|s| self.wanted.contains(s) && (*s == HIPS || self.world(m, *s, t).is_some())) else {
                continue;
            };
            let mut offset = Vec3::ZERO;
            if s == HIPS {
                let travel = m.travel_at(t);
                let mut to = self.mid + travel * self.leg;
                // Thigh and shin proportions differ between figures: keep the lower foot as far
                // off the ground, in leg lengths, as it was on the source.
                let own_joint = |s: usize| self.bones[s].map(|i| Vec3::from_array(self.rig.bones[i].head));
                let src = Self::lowest_ankle(|s| m.rest[s], |s| m.turn(s, t), Vec3::ZERO, travel);
                let own = Self::lowest_ankle(own_joint, |s| self.world(m, s, t), self.mid, travel * self.leg);
                if let (Some(src), Some(own)) = (src, own) {
                    to.z += src * self.leg - own;
                }
                let head = Vec3::from_array(b.head);
                offset = to - head - q_rot(turn, self.mid - head);
            }
            out.push((i, q_norm(q_mul(q_conj(parent), turn)), offset));
        }
        out
    }
}

impl Rig {
    /// Which way the figure looks, by where its left arm is: radians from -Y, in quarter turns.
    fn faces(&self) -> f64 {
        let head = |want: usize| self.bones.iter().find(|b| slot(&b.name) == Some(want)).map(|b| b.head);
        let Some((l, r)) = head(7).zip(head(11)) else { return 0.0 };
        let (x, y) = (l[0] - r[0], l[1] - r[1]);
        if x.hypot(y) < 1e-9 {
            return 0.0;
        }
        let quarter = std::f64::consts::FRAC_PI_2;
        (y.atan2(x) / quarter).round() * quarter
    }

    /// Lay `motion` onto this rig as (part of) clip `clip`. Keys the clip already has for the same
    /// bones in the same stretch of time are replaced; everything else in it is kept. Returns the
    /// seconds the clip now lasts.
    pub fn add_motion(&mut self, clip: &str, motion: &Motion, opts: &MotionOptions) -> Result<f64, String> {
        let m = &opts.applied(motion, self);
        let end = opts.end.unwrap_or(m.length).min(m.length);
        let numbers = [opts.at, opts.speed, opts.start, end];
        if numbers.iter().any(|v| !v.is_finite()) || opts.at < 0.0 || opts.speed <= 0.0 || opts.start < 0.0 {
            return Err("at= and start= must be 0 or more and speed= above 0".into());
        }
        if opts.start > end {
            return Err(format!("start= {} is past the end of the source ({end:.3} s)", opts.start));
        }
        let target = Target::new(self, m, &opts.bones)?;
        let steps = ((end - opts.start) * m.rate / opts.speed.min(1.0) - 1e-6).ceil().max(0.0) as usize;
        if steps as f64 > MAX_SECONDS * m.rate * 10.0 {
            return Err("that is too many keys; raise speed= or shorten the clip".into());
        }
        let time = |i: usize| if steps == 0 { opts.start } else { opts.start + (end - opts.start) * i as f64 / steps as f64 };
        let frames: Vec<(f64, Frame)> = (0..=steps).map(|i| (time(i), target.frame(m, time(i)))).collect();
        let on_clip = |t: f64| opts.at + (t - opts.start) / opts.speed;
        let (first, last) = (opts.at, on_clip(end));

        let old = self.anims.get(clip);
        // In a loaded clip a bone's track takes over from all of its loaded keys, so what they
        // did outside the new stretch has to be in the track too.
        let mut kept = old.map(|c| self.loaded_keys(c, &frames[0].1, first, last)).unwrap_or_default();
        let held = old.into_iter().flat_map(|c| c.loaded.values().flatten()).filter_map(|c| c.times.last());
        let held = held.map(|t| f64::from(*t)).fold(0.0, f64::max);
        let mut tracks: Vec<(String, Vec<Vec<f64>>)> = Vec::new();
        for (n, &(bone, _, _)) in frames[0].1.iter().enumerate() {
            let name = &self.bones[bone].name;
            let mut keys: Vec<Vec<f64>> = old
                .and_then(|c| c.tracks.get(name))
                .map(|k| k.iter().filter(|k| !k.is_empty() && (k[0] < first - 1e-9 || k[0] > last + 1e-9)).cloned().collect())
                .unwrap_or_else(|| kept.remove(name).unwrap_or_default());
            // Carry on from the angles the bone was last left at, so a joined clip does not unwind.
            let mut prev = keys
                .iter()
                .filter(|k| k[0] < first && k.len() >= 4)
                .max_by(|a, b| a[0].total_cmp(&b[0]))
                .map_or([0.0; 3], |k| [k[1], k[2], k[3]]);
            let mut push = |t: f64, e: [f64; 3], o: Vec3| {
                let mut k = vec![on_clip(t), e[0], e[1], e[2]];
                if bone_moves(o) || target.bones[HIPS] == Some(bone) {
                    k.extend(o.to_array());
                }
                keys.push(k);
            };
            for (i, (t, frame)) in frames.iter().enumerate() {
                let (_, q, o) = frame[n];
                if i > 0 {
                    let (t0, f0) = &frames[i - 1];
                    let mut between = keys_between((*t0, f0[n].1, prev), (*t, q));
                    prev = between.pop().map_or(prev, |k| k.1);
                    for (tb, eb) in between {
                        push(tb, eb, f0[n].2.lerp(o, (tb - t0) / (t - t0)));
                    }
                } else {
                    prev = euler_near(q, prev);
                }
                push(*t, prev, o);
            }
            keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
            // Every key of a track that offsets its bone carries the offset.
            tracks.push((name.clone(), keys));
        }
        let entry = self.anims.entry(clip.to_string()).or_default();
        entry.tracks.extend(tracks);
        let length = entry.length.unwrap_or(held).max(entry.tracks.values().flatten().map(|k| k[0]).fold(last, f64::max));
        entry.length = Some(length);
        Ok(length)
    }

    /// For each bone of `frame` that a loaded clip moves and no track does yet: the loaded motion
    /// as track keys, at 30 fps and at its own key times, outside `first..=last`.
    fn loaded_keys(&self, clip: &Clip, frame: &Frame, first: f64, last: f64) -> BTreeMap<String, Vec<Vec<f64>>> {
        let mut only = Clip::default();
        for &(bone, _, _) in frame {
            let name = &self.bones[bone].name;
            if let Some(channels) = clip.loaded.get(name).filter(|_| !clip.tracks.contains_key(name)) {
                only.loaded.insert(name.clone(), channels.clone());
            }
        }
        let mut times: Vec<f64> = only.loaded.values().flatten().flat_map(|c| c.times.iter().map(|t| f64::from(*t))).collect();
        let end = times.iter().copied().fold(0.0, f64::max).min(MAX_SECONDS * 10.0);
        times.extend((0..(end * FPS).ceil() as usize).map(|i| i as f64 / FPS));
        times.retain(|&t| t >= 0.0 && t <= end && (t < first - 1e-9 || t > last + 1e-9));
        times.sort_by(f64::total_cmp);
        times.dedup_by(|a, b| *a - *b < 1e-4);
        let mut out: BTreeMap<String, Vec<Vec<f64>>> = BTreeMap::new();
        let mut at: BTreeMap<String, (f64, Quat, [f64; 3], Vec3)> = BTreeMap::new();
        for t in times {
            for (name, v) in self.sample_loaded(&only, t) {
                let (q, o) = (q_from_euler([v[0], v[1], v[2]]), Vec3::new(v[3], v[4], v[5]));
                let keys = out.entry(name.clone()).or_default();
                let mut push = |t: f64, e: [f64; 3], o: Vec3| keys.push(vec![t, e[0], e[1], e[2], o.x, o.y, o.z]);
                let e = match at.get(&name) {
                    None => euler_near(q, [0.0; 3]),
                    // The new stretch lies between these two: nothing to fill in.
                    Some(&(t0, _, e0, _)) if t0 < first && t > last => euler_near(q, e0),
                    Some(&(t0, q0, e0, o0)) => {
                        let mut between = keys_between((t0, q0, e0), (t, q));
                        let e = between.pop().map_or(e0, |k| k.1);
                        for (tb, eb) in between {
                            push(tb, eb, o0.lerp(o, (tb - t0) / (t - t0)));
                        }
                        e
                    }
                };
                push(t, e, o);
                at.insert(name, (t, q, e, o));
            }
        }
        out
    }

    /// Store the moment `t` (seconds) of `motion` as named pose `pose`. Bones the pose already has
    /// and the motion does not drive are kept.
    pub fn add_motion_pose(&mut self, pose: &str, motion: &Motion, t: f64, opts: &MotionOptions) -> Result<(), String> {
        if !t.is_finite() || t < 0.0 || t > motion.length + 1e-6 {
            return Err(format!("t= must be 0 to {:.3} (the clip's length in seconds)", motion.length));
        }
        let m = &opts.applied(motion, self);
        let target = Target::new(self, m, &opts.bones)?;
        let set: Vec<(String, Vec<f64>)> = target
            .frame(m, t)
            .into_iter()
            .map(|(i, q, o)| {
                let mut v = euler_near(q, [0.0; 3]).to_vec();
                if bone_moves(o) {
                    v.extend(o.to_array());
                }
                (self.bones[i].name.clone(), v)
            })
            .collect();
        self.poses.entry(pose.to_string()).or_default().extend(set);
        Ok(())
    }
}

/// The keys that take a bone from turn `from` (with the angles written there) to turn `to`: the
/// one at `to`, last, and more before it near a gimbal lock, where the angles run far between two
/// close poses.
fn keys_between(mut from: (f64, Quat, [f64; 3]), to: (f64, Quat)) -> Vec<(f64, [f64; 3])> {
    let mut left = vec![(to.0, to.1, 0)];
    let mut out = Vec::new();
    while let Some(&(tb, qb, depth)) = left.last() {
        let eb = euler_near(qb, from.2);
        let half = q_from_euler(std::array::from_fn(|k| 0.5 * (from.2[k] + eb[k])));
        let want = q_slerp(from.1, qb, 0.5);
        if depth < 6 && q_angle(half, want) > KEY_TOLERANCE_DEG {
            left.push((0.5 * (from.0 + tb), want, depth + 1));
            continue;
        }
        left.pop();
        from = (tb, qb, eb);
        out.push((tb, eb));
    }
    out
}

fn bone_moves(o: Vec3) -> bool {
    o.len() > 1e-12
}

// --- reading a .glb ---

struct Glb<'a> {
    json: Value,
    bin: &'a [u8],
}

impl<'a> Glb<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let word = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        if bytes.get(..4) != Some(b"glTF") || word(4) != Some(2) {
            return Err("not a binary glTF 2.0 file (.glb); export FBX or .gltf files to .glb first".into());
        }
        let json_len = word(12).ok_or("truncated .glb")?;
        let json_end = json_len.checked_add(20).ok_or("truncated .glb")?;
        let json = serde_json::from_slice(bytes.get(20..json_end).ok_or("truncated .glb")?).map_err(|e| format!("glTF JSON: {e}"))?;
        let bin = match word(json_end) {
            Some(len) => bytes.get(json_end + 8..).and_then(|b| b.get(..len)).ok_or("truncated .glb binary chunk")?,
            None => &[],
        };
        Ok(Self { json, bin })
    }

    /// Accessor `i` as numbers, `per` to an element; normalised integers become -1..1 or 0..1.
    fn floats(&self, i: &Value, per: usize) -> Result<Vec<f64>, String> {
        let bad = || "malformed animation accessor".to_string();
        let acc = &self.json["accessors"][i.as_u64().ok_or_else(bad)? as usize];
        if !acc["sparse"].is_null() {
            return Err("sparse accessors are not read".into());
        }
        let kind = match per {
            1 => "SCALAR",
            3 => "VEC3",
            _ => "VEC4",
        };
        if acc["type"].as_str() != Some(kind) {
            return Err(bad());
        }
        let count = acc["count"].as_u64().ok_or_else(bad)? as usize;
        let view = &self.json["bufferViews"][acc["bufferView"].as_u64().ok_or_else(bad)? as usize];
        if view["buffer"].as_u64().unwrap_or(0) != 0 {
            return Err("only the .glb's own buffer is read".into());
        }
        let ty = acc["componentType"].as_u64().ok_or_else(bad)?;
        let size = match ty {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5126 => 4,
            _ => return Err(bad()),
        };
        let start = (view["byteOffset"].as_u64().unwrap_or(0) + acc["byteOffset"].as_u64().unwrap_or(0)) as usize;
        let stride = view["byteStride"].as_u64().map_or(per * size, |s| s as usize);
        if count.checked_mul(per * size).is_none_or(|n| n > self.bin.len()) {
            return Err(bad());
        }
        let mut out = Vec::with_capacity(count * per);
        for e in 0..count {
            for c in 0..per {
                let at = start + e * stride + c * size;
                let b = self.bin.get(at..at + size).ok_or_else(bad)?;
                out.push(match ty {
                    5126 => f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    5123 => f64::from(u16::from_le_bytes([b[0], b[1]])) / 65535.0,
                    5122 => (f64::from(i16::from_le_bytes([b[0], b[1]])) / 32767.0).max(-1.0),
                    5121 => f64::from(b[0]) / 255.0,
                    _ => (f64::from(b[0] as i8) / 127.0).max(-1.0),
                });
            }
        }
        if out.iter().any(|v| !v.is_finite()) {
            return Err(bad());
        }
        Ok(out)
    }
}

#[derive(Clone, Copy)]
struct Local {
    t: Vec3,
    r: Quat,
    s: Vec3,
}

/// The node tree, which nodes are humanoid bones, and how to turn it to face -Y.
struct Tree {
    parent: Vec<Option<usize>>,
    order: Vec<usize>,
    rest: Vec<Local>,
    bones: [Option<usize>; N],
    face: Quat,
}

/// glTF (Y up, facing +Z) to Sculta (Z up, facing -Y).
fn zup(v: Vec3) -> Vec3 {
    Vec3::new(v.x, -v.z, v.y)
}

impl Tree {
    fn read(glb: &Glb<'_>) -> Result<Self, String> {
        let nodes = glb.json["nodes"].as_array().ok_or("the .glb has no nodes")?;
        let n = nodes.len();
        let mut parent = vec![None; n];
        for (i, node) in nodes.iter().enumerate() {
            for c in node["children"].as_array().into_iter().flatten() {
                let c = c.as_u64().map_or(usize::MAX, |c| c as usize);
                if c >= n || c == i || parent[c].is_some() {
                    return Err(format!("node {i} has a bad child"));
                }
                parent[c] = Some(i);
            }
        }
        let mut order: Vec<usize> = (0..n).filter(|&i| parent[i].is_none()).collect();
        let mut k = 0;
        while k < order.len() {
            let i = order[k];
            order.extend((0..n).filter(|&c| parent[c] == Some(i)));
            k += 1;
        }
        let nums = |v: &Value, d: [f64; 4]| -> [f64; 4] {
            std::array::from_fn(|k| v.get(k).and_then(Value::as_f64).unwrap_or(d[k]))
        };
        let rest = nodes
            .iter()
            .map(|nd| {
                if !nd["matrix"].is_null() {
                    return Err("nodes given as a matrix are not read; export translation, rotation and scale".to_string());
                }
                let (t, s) = (nums(&nd["translation"], [0.0; 4]), nums(&nd["scale"], [1.0; 4]));
                Ok(Local { t: Vec3::new(t[0], t[1], t[2]), r: q_norm(nums(&nd["rotation"], Q_ID)), s: Vec3::new(s[0], s[1], s[2]) })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut bones = [None; N];
        // `order` runs from the root out, so of `wrist` and `hand` the one nearer the arm wins.
        for &i in &order {
            if let Some(s) = nodes[i]["name"].as_str().and_then(slot) {
                if nodes[i]["mesh"].is_null() {
                    bones[s].get_or_insert(i);
                }
            }
        }
        let need = [HIPS, HEAD, 7, 8, 11, 12, 14, 15, 16, 18, 19, 20];
        let missing: Vec<&str> = need.into_iter().filter(|&s| bones[s].is_none()).map(|s| BONES[s]).collect();
        if !missing.is_empty() {
            let names: Vec<&str> = nodes.iter().filter_map(|nd| nd["name"].as_str()).take(40).collect();
            return Err(format!("not a humanoid skeleton: no {} among its nodes ({})", missing.join(", "), names.join(", ")));
        }
        let mut tree = Self { parent, order, rest, bones, face: Q_ID };
        let pose = tree.pose(&tree.rest);
        let at = |s: usize| tree.bones[s].map_or(Vec3::ZERO, |i| pose[i].0);
        let left = (at(14) - at(18)) + (at(7) - at(11));
        let yaw = left.y.atan2(left.x);
        if yaw.abs() > 1f64.to_radians() {
            tree.face = [0.0, 0.0, (-yaw * 0.5).sin(), (-yaw * 0.5).cos()];
        }
        Ok(tree)
    }

    /// World position and rotation of every node (Z up).
    fn pose(&self, local: &[Local]) -> Vec<(Vec3, Quat)> {
        let mut world = vec![(Vec3::ZERO, Q_ID, Vec3::splat(1.0)); local.len()];
        for &i in &self.order {
            let l = local[i];
            let (pt, pr, ps) = self.parent[i].map_or((Vec3::ZERO, Q_ID, Vec3::splat(1.0)), |p| world[p]);
            let scaled = Vec3::new(l.t.x * ps.x, l.t.y * ps.y, l.t.z * ps.z);
            let s = Vec3::new(ps.x * l.s.x, ps.y * l.s.y, ps.z * l.s.z);
            world[i] = (pt + q_rot(pr, scaled), q_norm(q_mul(pr, l.r)), s);
        }
        world
            .into_iter()
            .map(|(t, r, _)| {
                let r = [r[0], -r[2], r[1], r[3]];
                (q_rot(self.face, zup(t)), q_mul(q_mul(self.face, r), q_conj(self.face)))
            })
            .collect()
    }

    fn motion(&self, glb: &Glb<'_>, anim: &Value, name: &str) -> Result<Motion, String> {
        struct Channel {
            node: usize,
            path: usize,
            step: bool,
            keys: Vec<(f64, Quat)>,
        }
        let mut channels = Vec::new();
        for c in anim["channels"].as_array().into_iter().flatten() {
            let path = match c["target"]["path"].as_str() {
                Some("translation") => 0,
                Some("rotation") => 1,
                _ => continue,
            };
            let Some(node) = c["target"]["node"].as_u64().map(|n| n as usize).filter(|&n| n < self.rest.len()) else { continue };
            let sampler = &anim["samplers"][c["sampler"].as_u64().ok_or("a channel has no sampler")? as usize];
            let times = glb.floats(&sampler["input"], 1)?;
            let per = if path == 0 { 3 } else { 4 };
            let values = glb.floats(&sampler["output"], per)?;
            // A cubic spline stores in-tangent, value, out-tangent; at 30 fps the values do.
            let cubic = sampler["interpolation"].as_str() == Some("CUBICSPLINE");
            let (skip, stride) = if cubic { (per, per * 3) } else { (0, per) };
            if times.is_empty() || values.len() != times.len() * stride || times.windows(2).any(|w| w[1] <= w[0]) {
                return Err("a channel's keys and times do not match".into());
            }
            let value = |i: usize| -> Quat { std::array::from_fn(|k| if k < per { values[i * stride + skip + k] } else { 0.0 }) };
            let keys = times.iter().enumerate().map(|(i, &t)| (t, if path == 1 { q_norm(value(i)) } else { value(i) })).collect();
            channels.push(Channel { node, path, step: sampler["interpolation"].as_str() == Some("STEP"), keys });
        }
        let ends = channels.iter().flat_map(|c| [c.keys[0].0, c.keys[c.keys.len() - 1].0]);
        let (t0, t1) = ends.fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), t| (a.min(t), b.max(t)));
        if !t0.is_finite() {
            return Err("it moves no bones".into());
        }
        let length = t1 - t0;
        if length > MAX_SECONDS {
            return Err(format!("{length:.0} s is longer than the {MAX_SECONDS:.0} s limit"));
        }

        let bind = self.pose(&self.rest);
        let at = |s: usize, pose: &[(Vec3, Quat)]| self.bones[s].map(|i| pose[i].0);
        let (Some(ul), Some(ur), Some(fl), Some(fr), Some(hips)) =
            (at(14, &bind), at(18, &bind), at(16, &bind), at(20, &bind), self.bones[HIPS])
        else {
            return Err("no hips and legs".into());
        };
        let mid = (ul + ur) * 0.5;
        let leg = mid.z - (fl.z + fr.z) * 0.5;
        if leg <= 1e-9 {
            return Err("its rest pose does not stand upright".into());
        }

        // Fast moves keyed at 60 a second stay that smooth.
        let dense = channels.iter().map(|c| (c.keys.len() - 1) as f64).fold(0.0, f64::max) > length * 45.0 && length > 0.2;
        let rate = if dense { FPS * 2.0 } else { FPS };
        let steps = (length * rate - 1e-3).ceil().max(0.0) as usize;
        let mut turns: Vec<Vec<(f64, Quat)>> = vec![Vec::new(); N];
        let mut travel = Vec::new();
        for i in 0..=steps {
            let t = (i as f64 / rate).min(length);
            let mut local = self.rest.clone();
            for c in &channels {
                let mix = |a: Quat, b: Quat, u: f64| match (c.step, c.path) {
                    (true, _) => a,
                    (_, 1) => q_slerp(a, b, u),
                    _ => std::array::from_fn(|k| a[k] + (b[k] - a[k]) * u),
                };
                if let Some(v) = track_at(&c.keys, t0 + t, mix) {
                    if c.path == 1 {
                        local[c.node].r = v;
                    } else {
                        local[c.node].t = Vec3::new(v[0], v[1], v[2]);
                    }
                }
            }
            let pose = self.pose(&local);
            for s in 0..N {
                if let Some(b) = self.bones[s] {
                    turns[s].push((t, q_norm(q_mul(pose[b].1, q_conj(bind[b].1)))));
                }
            }
            let turn = q_mul(pose[hips].1, q_conj(bind[hips].1));
            let now = pose[hips].0 + q_rot(turn, mid - bind[hips].0);
            travel.push((t, (now - mid) / leg));
        }
        let same = turns.iter().filter(|k| !k.is_empty()).all(|k| q_angle(k[0].1, k[k.len() - 1].1) < 2.0)
            && (travel[0].1 - travel[travel.len() - 1].1).len() < 0.02;
        Ok(Motion {
            rate,
            name: name.to_string(),
            length,
            looped: steps > 0 && same,
            rest: std::array::from_fn(|s| at(s, &bind).map(|p| (p - mid) / leg)),
            turns,
            travel,
        })
    }
}

// --- the built-in library ---

/// Clips packed by `sculta motion pack`; see `tools/lrd/pack_motion.py`. Left out of the browser
/// build, where size matters more.
#[cfg(not(target_arch = "wasm32"))]
const LIBRARY: &[u8] = include_bytes!("../assets/motion.bin");
#[cfg(target_arch = "wasm32")]
const LIBRARY: &[u8] = b"SMOT1\0";

const MAGIC: &[u8] = b"SMOT1";
/// Leg lengths per step of a packed position.
const POS_STEP: f64 = 1.0 / 4096.0;

/// A set of clips that share a skeleton.
#[derive(Debug, Clone)]
pub struct Pack {
    pub name: String,
    /// Who made it and under what licence.
    pub credit: String,
    pub clips: Vec<Motion>,
    /// Degrees a packed turn may be off: [`DETAIL`], or less for moves that must flow and meet. Not kept in the file.
    pub detail: f64,
}

/// Degrees a turn may be off in a packed clip, unless its pack asks for better.
pub const DETAIL: f64 = 1.5;

/// The packs built into this binary: CC0 clips by Quaternius, Kay Lousberg and Lost Rabbit Digital.
pub fn library() -> &'static [Pack] {
    static PACKS: std::sync::OnceLock<Vec<Pack>> = std::sync::OnceLock::new();
    PACKS.get_or_init(|| unpack(LIBRARY).expect("the built-in motion library is valid; a test reads it"))
}

fn plain(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

/// The built-in clip called `pack/Clip`, or just `Clip` (first pack that has it). Case and
/// underscores do not matter. The error lists clips with similar names.
pub fn find(name: &str) -> Result<&'static Motion, String> {
    let (pack, clip) = name.split_once('/').map_or((None, name), |(p, c)| (Some(plain(p)), c));
    let want = plain(clip);
    let packs = || library().iter().filter(|p| pack.as_ref().is_none_or(|w| *w == plain(&p.name)));
    if let Some(m) = packs().flat_map(|p| &p.clips).find(|m| plain(&m.name) == want) {
        return Ok(m);
    }
    if library().is_empty() {
        return Err("this build has no motion library; give the path of a humanoid .glb, or use native sculta".into());
    }
    let words: Vec<String> = clip.split(|c: char| !c.is_ascii_alphanumeric()).map(plain).filter(|w| w.len() > 2).collect();
    let mut near: Vec<(usize, String)> = library()
        .iter()
        .flat_map(|p| p.clips.iter().map(move |m| (plain(&m.name), format!("{}/{}", p.name, m.name))))
        .map(|(key, full)| (words.iter().filter(|w| key.contains(w.as_str())).count(), full))
        .filter(|(hits, _)| *hits > 0)
        .collect();
    near.sort_by_key(|n| std::cmp::Reverse(n.0));
    let near: Vec<String> = near.into_iter().take(12).map(|(_, n)| n).collect();
    let hint = if near.is_empty() { "see `sculta motion list` or `sculta spec --topic motion`".into() } else { format!("close: {}", near.join(", ")) };
    Err(format!("no built-in motion '{name}'; {hint}"))
}

/// Pick clip `clip` out of a file's clips; with no name the file must hold just one.
pub fn pick(mut clips: Vec<Motion>, clip: Option<&str>) -> Result<Motion, String> {
    let names = |c: &[Motion]| c.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
    match clip {
        Some(want) => match clips.iter().position(|m| m.name == want).or_else(|| clips.iter().position(|m| plain(&m.name) == plain(want))) {
            Some(i) => Ok(clips.swap_remove(i)),
            None => Err(format!("no clip '{want}' in that file (have: {})", names(&clips))),
        },
        None if clips.len() == 1 => Ok(clips.remove(0)),
        None if clips.is_empty() => Err("that file has no animation clips".into()),
        None => Err(format!("that file has {} clips; choose one with from= (have: {})", clips.len(), names(&clips))),
    }
}

/// Pack clips into the built-in library's format. Bones hold to about 1.5 degrees.
pub fn pack(packs: &[Pack]) -> Result<Vec<u8>, String> {
    fn text(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
        out.push(u8::try_from(s.len()).map_err(|_| format!("'{s}' is too long"))?);
        out.extend_from_slice(s.as_bytes());
        Ok(())
    }
    fn frames(out: &mut Vec<u8>, times: impl ExactSizeIterator<Item = f64>) -> Result<(), String> {
        out.extend_from_slice(&u16::try_from(times.len()).map_err(|_| "too many keys")?.to_le_bytes());
        // Frames since the key before.
        let mut last = 0;
        for t in times {
            let frame = (t * FPS).round() as usize;
            out.push(u8::try_from(frame - last).map_err(|_| "two keys are over 8 s apart")?);
            last = frame;
        }
        Ok(())
    }
    let mut out = MAGIC.to_vec();
    out.push(u8::try_from(packs.len()).map_err(|_| "too many packs")?);
    for p in packs {
        text(&mut out, &p.name)?;
        text(&mut out, &p.credit)?;
        let rest = p.clips.first().ok_or("an empty pack")?.rest;
        let mask = (0..N).filter(|&s| rest[s].is_some()).fold(0u32, |m, s| m | 1 << s);
        out.extend_from_slice(&mask.to_le_bytes());
        for v in rest.iter().flatten() {
            v.to_array().iter().for_each(|c| out.extend_from_slice(&(*c as f32).to_le_bytes()));
        }
        out.extend_from_slice(&(p.clips.len() as u16).to_le_bytes());
        for m in &p.clips {
            let differs = (0..N).any(|s| match (rest[s], m.rest[s]) {
                (Some(a), Some(b)) => (a - b).len() > 0.01,
                (a, b) => a.is_some() != b.is_some(),
            });
            if differs {
                return Err(format!("pack '{}': clip '{}' is on a different skeleton", p.name, m.name));
            }
            // The file holds 30 poses a second.
            let m = m.on_grid().thinned(p.detail, p.detail / 300.0);
            text(&mut out, &m.name)?;
            out.push(u8::from(m.looped));
            out.extend_from_slice(&(m.length as f32).to_le_bytes());
            for s in (0..N).filter(|&s| rest[s].is_some()) {
                frames(&mut out, m.turns[s].iter().map(|k| k.0))?;
                for (_, q) in &m.turns[s] {
                    // The largest of the four follows from the others: store which, and three.
                    let big = (0..4).max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs())).unwrap_or(3);
                    let sign = if q[big] < 0.0 { -1.0 } else { 1.0 };
                    let mut bits = big as u64;
                    for v in (0..4).filter(|&k| k != big).map(|k| q[k] * sign * std::f64::consts::SQRT_2) {
                        bits = bits << 15 | ((v.clamp(-1.0, 1.0) + 1.0) * 16383.0).round() as u64;
                    }
                    out.extend_from_slice(&bits.to_le_bytes()[..6]);
                }
            }
            frames(&mut out, m.travel.iter().map(|k| k.0))?;
            for (_, v) in &m.travel {
                for c in v.to_array() {
                    out.extend_from_slice(&((c / POS_STEP).round() as i16).to_le_bytes());
                }
            }
        }
    }
    Ok(out)
}

/// `old`, a packed library, with `packs` added to it or put in place of those of the same name.
/// The others stay as they are, byte for byte: their sources are not needed.
pub fn pack_onto(old: &[u8], packs: &[Pack]) -> Result<Vec<u8>, String> {
    let kept: Vec<_> = unpack_spans(old)?.into_iter().filter(|(p, _)| packs.iter().all(|n| n.name != p.name)).collect();
    let mut out = pack(packs)?;
    out[MAGIC.len()] = u8::try_from(kept.len() + packs.len()).map_err(|_| "too many packs")?;
    let at = MAGIC.len() + 1;
    out.splice(at..at, kept.iter().flat_map(|(_, span)| old[span.clone()].iter().copied()));
    Ok(out)
}

fn unpack(bytes: &[u8]) -> Result<Vec<Pack>, String> {
    Ok(unpack_spans(bytes)?.into_iter().map(|(p, _)| p).collect())
}

/// Each pack with the bytes it takes up.
fn unpack_spans(bytes: &[u8]) -> Result<Vec<(Pack, std::ops::Range<usize>)>, String> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
            if self.0.len() < n {
                return Err("truncated motion library".into());
            }
            let (a, b) = self.0.split_at(n);
            self.0 = b;
            Ok(a)
        }
        fn byte(&mut self) -> Result<u8, String> {
            Ok(self.take(1)?[0])
        }
        fn short(&mut self) -> Result<u16, String> {
            let b = self.take(2)?;
            Ok(u16::from_le_bytes([b[0], b[1]]))
        }
        fn float(&mut self) -> Result<f64, String> {
            let b = self.take(4)?;
            Ok(f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        }
        fn text(&mut self) -> Result<String, String> {
            let n = self.byte()? as usize;
            String::from_utf8(self.take(n)?.to_vec()).map_err(|e| e.to_string())
        }
        fn times(&mut self, length: f64) -> Result<Vec<f64>, String> {
            let n = self.short()?;
            let mut frame = 0;
            (0..n)
                .map(|_| {
                    frame += u32::from(self.byte()?);
                    Ok((f64::from(frame) / FPS).min(length))
                })
                .collect()
        }
    }
    if !bytes.starts_with(MAGIC) {
        return Err("not a motion library".into());
    }
    let mut r = Reader(&bytes[MAGIC.len()..]);
    let mut packs = Vec::new();
    for _ in 0..r.byte()? {
        let from = bytes.len() - r.0.len();
        let (name, credit) = (r.text()?, r.text()?);
        let b = r.take(4)?;
        let mask = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let mut rest = [None; N];
        for (s, joint) in rest.iter_mut().enumerate() {
            if mask >> s & 1 == 1 {
                *joint = Some(Vec3::new(r.float()?, r.float()?, r.float()?));
            }
        }
        let mut clips = Vec::new();
        for _ in 0..r.short()? {
            let (name, looped, length) = (r.text()?, r.byte()? == 1, r.float()?);
            let mut turns = vec![Vec::new(); N];
            for s in (0..N).filter(|&s| rest[s].is_some()) {
                for t in r.times(length)? {
                    let b = r.take(6)?;
                    let bits = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], 0, 0]);
                    let big = (bits >> 45 & 3) as usize;
                    let mut q = [0.0; 4];
                    for (n, k) in (0..4).filter(|&k| k != big).enumerate() {
                        let v = (bits >> (30 - 15 * n) & 0x7fff) as f64;
                        q[k] = (v / 16383.0 - 1.0) * std::f64::consts::FRAC_1_SQRT_2;
                    }
                    q[big] = (1.0 - q.iter().map(|v| v * v).sum::<f64>()).max(0.0).sqrt();
                    turns[s].push((t, q_norm(q)));
                }
            }
            let mut travel = Vec::new();
            for t in r.times(length)? {
                let mut v = [0.0; 3];
                for c in &mut v {
                    *c = f64::from(r.short()? as i16) * POS_STEP;
                }
                travel.push((t, Vec3::from_array(v)));
            }
            clips.push(Motion { name, length, looped, rest, turns, travel, rate: FPS });
        }
        packs.push((Pack { name, credit, clips, detail: DETAIL }, from..bytes.len() - r.0.len()));
    }
    Ok(packs)
}

/// The names of every built-in clip, one pack to a line, `*` marking those that loop.
pub fn library_index() -> String {
    library()
        .iter()
        .map(|p| {
            let names: Vec<String> = p.clips.iter().map(|m| format!("{}{}", m.name, if m.looped { "*" } else { "" })).collect();
            format!("- `{}/` ({}): {}", p.name, p.credit, names.join(" "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A plain 1.8 m figure on the full humanoid skeleton: a starting point, and what
/// `sculta motion show` puts the clips on.
pub const MANNEQUIN: &str = include_str!("../assets/mannequin.sculta");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::Bone;

    /// Arms hanging, 1.8 m, the bones a clip drives.
    fn figure(scale: f64) -> Rig {
        let mut rig = Rig::default();
        let mut bone = |name: &str, parent: &str, h: [f64; 3], t: [f64; 3]| {
            rig.bones.push(Bone { name: name.into(), parent: parent.into(), head: h.map(|v| v * scale), tail: t.map(|v| v * scale), rest: None, orient: false });
        };
        bone("Hips", "", [0.0, 0.0, 0.95], [0.0, 0.0, 1.05]);
        bone("Spine", "Hips", [0.0, 0.0, 1.05], [0.0, 0.0, 1.45]);
        bone("Head", "Spine", [0.0, 0.0, 1.5], [0.0, 0.0, 1.8]);
        for (side, x) in [("Left", 1.0), ("Right", -1.0)] {
            let n = |b: &str| format!("{side}{b}");
            bone(&n("UpperArm"), "Spine", [0.2 * x, 0.0, 1.45], [0.2 * x, 0.0, 1.17]);
            bone(&n("LowerArm"), &n("UpperArm"), [0.2 * x, 0.0, 1.17], [0.2 * x, 0.0, 0.9]);
            bone(&n("UpperLeg"), "Hips", [0.1 * x, 0.0, 0.92], [0.1 * x, 0.0, 0.5]);
            bone(&n("LowerLeg"), &n("UpperLeg"), [0.1 * x, 0.0, 0.5], [0.1 * x, 0.0, 0.09]);
            bone(&n("Foot"), &n("LowerLeg"), [0.1 * x, 0.0, 0.09], [0.1 * x, -0.2, 0.0]);
        }
        rig
    }

    fn at(rig: &Rig, clip: &str, t: f64, bone: &str) -> (Vec3, Vec3) {
        let pose = rig.pose_named(clip, t).expect("clip");
        let all = rig.posed_bones(&pose).expect("bones");
        let b = all.into_iter().find(|b| b.0 == bone).expect("bone");
        (b.1, b.2)
    }

    #[test]
    fn names_of_common_rigs_are_understood() {
        for (name, want) in [
            ("LeftUpperArm", "LeftUpperArm"),
            ("upperarm.l", "LeftUpperArm"),
            ("upperarm_r", "RightUpperArm"),
            ("mixamorig:LeftArm", "LeftUpperArm"),
            ("mixamorig_LeftForeArm", "LeftLowerArm"),
            ("mixamorig:RightLeg", "RightLowerLeg"),
            ("mixamorig:LeftUpLeg", "LeftUpperLeg"),
            ("mixamorig:Spine2", "UpperChest"),
            ("spine_02", "Chest"),
            ("pelvis", "Hips"),
            ("clavicle_l", "LeftShoulder"),
            ("ball_r", "RightToes"),
            ("Armature|thigh.R", "RightUpperLeg"),
            ("wrist.l", "LeftHand"),
        ] {
            assert_eq!(humanoid_bone(name), Some(want), "{name}");
        }
        for name in ["index_01_l", "handslot.r", "Tail1", "Prop", "l", "root"] {
            assert_eq!(humanoid_bone(name), None, "{name}");
        }
    }

    #[test]
    fn nearest_euler_angles_give_the_same_rotation() {
        let mut prev = [0.0; 3];
        for i in 0..400 {
            let t = f64::from(i) * 0.05;
            let q = q_norm([t.sin(), (1.3 * t).cos(), (0.7 * t).sin(), (0.2 * t).cos()]);
            let e = euler_near(q, prev);
            assert!(q_angle(q_from_euler(e), q) < 1e-4, "{e:?}");
            assert!((0..3).all(|k| (e[k] - prev[k]).abs() <= 360.0));
            prev = e;
        }
        for y in [90.0, -90.0] {
            let q = q_from_euler([30.0, y, 50.0]);
            assert!(q_angle(q_from_euler(euler_near(q, [0.0, 0.0, 20.0])), q) < 1e-3);
        }
    }

    #[test]
    fn packing_keeps_a_clip_within_tolerance() {
        let m = find("ual1/Jog_Fwd").expect("clip").clone();
        let bytes = pack(&[Pack { name: "p".into(), credit: "c".into(), clips: vec![m.clone()], detail: DETAIL }]).expect("pack");
        let back = &unpack(&bytes).expect("unpack")[0].clips[0];
        assert_eq!((back.name.as_str(), back.looped), ("Jog_Fwd", true));
        for i in 0..=20 {
            let t = m.length * f64::from(i) / 20.0;
            for s in 0..N {
                if let (Some(a), Some(b)) = (m.turn(s, t), back.turn(s, t)) {
                    assert!(q_angle(a, b) < 2.5);
                }
            }
            assert!((m.travel_at(t) - back.travel_at(t)).len() < 0.01);
        }
        assert!(unpack(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn the_library_reads_and_every_clip_fits_a_rig() {
        let packs = library();
        assert!(packs.iter().map(|p| p.clips.len()).sum::<usize>() > 200);
        for p in packs {
            assert!(p.credit.contains("CC0"), "{}", p.name);
            for m in &p.clips {
                let mut rig = figure(1.0);
                rig.add_motion("x", m, &MotionOptions::default()).unwrap_or_else(|e| panic!("{}/{}: {e}", p.name, m.name));
                rig.validate().expect("valid");
            }
        }
    }

    #[test]
    fn a_walk_swings_the_legs_and_keeps_a_foot_down_at_any_size() {
        for scale in [1.0, 0.3, 40.0] {
            for name in ["ual1/Walk", "kaykit/Walking_A"] {
                let m = find(name).expect("clip");
                let mut rig = figure(scale);
                rig.add_motion("walk", m, &MotionOptions::default()).expect("motion");
                let (mut reach, mut low, mut high) = (0.0f64, f64::INFINITY, f64::NEG_INFINITY);
                for i in 0..=24 {
                    let t = m.length * f64::from(i) / 24.0;
                    let (l, r) = (at(&rig, "walk", t, "LeftFoot").0 / scale, at(&rig, "walk", t, "RightFoot").0 / scale);
                    reach = reach.max((l.y - r.y).abs());
                    let floor = l.z.min(r.z);
                    (low, high) = (low.min(floor), high.max(floor));
                    let elbow = at(&rig, "walk", t, "LeftLowerArm").0 / scale;
                    assert!(elbow.z < 1.35, "{name}: the arms hang, elbow at {elbow:?}");
                    assert!(elbow.x > 0.1, "{name}: the left arm stays on the left");
                }
                assert!(reach > 0.25, "{name}: a stride of {reach}");
                assert!(low > 0.03 && high < 0.2, "{name}: lower ankle {low}..{high}");
            }
        }
    }

    #[test]
    fn retargeted_limbs_point_where_the_source_did() {
        let m = find("kaykit/Throw").expect("clip");
        let mut rig = figure(1.0);
        rig.add_motion("throw", m, &MotionOptions::default()).expect("motion");
        for i in 0..=40 {
            let t = m.length * f64::from(i) / 40.0;
            for &[a, b, _] in ARMS.iter().chain(&LEGS) {
                let rest = m.rest[a].zip(m.rest[b]).map(|(p, q)| q - p).expect("joints");
                let want = q_rot(m.turn(a, t).expect("turn"), rest).normalized();
                let (h, e) = at(&rig, "throw", t, BONES[a]);
                let off = (e - h).normalized().dot(want).clamp(-1.0, 1.0).acos().to_degrees();
                assert!(off < 1.5, "{} at {t:.2}: {off:.2} degrees off", BONES[a]);
            }
        }
    }

    #[test]
    fn options_layer_mirror_and_join() {
        let walk = find("ual1/Walk").expect("clip");
        let mut rig = figure(1.0);
        let only = |b: &str| MotionOptions { bones: vec![b.into()], ..Default::default() };
        rig.add_motion("mix", walk, &only("lower")).expect("legs");
        assert!(!rig.anims["mix"].tracks.contains_key("LeftUpperArm"));
        rig.add_motion("mix", find("kaykit/Throw").expect("clip"), &only("upper")).expect("arms");
        assert!(rig.anims["mix"].tracks.contains_key("LeftUpperArm"));

        let quarter = walk.length * 0.25;
        rig.add_motion("w", walk, &MotionOptions::default()).expect("walk");
        rig.add_motion("m", walk, &MotionOptions { mirror: true, ..Default::default() }).expect("mirror");
        let (a, b) = (at(&rig, "w", quarter, "LeftFoot").0, at(&rig, "m", quarter, "RightFoot").0);
        assert!((a - Vec3::new(-b.x, b.y, b.z)).len() < 0.01, "{a:?} {b:?}");

        let keys = rig.anims["w"].tracks["LeftFoot"].len();
        rig.add_motion("w", walk, &MotionOptions::default()).expect("again");
        assert_eq!(rig.anims["w"].tracks["LeftFoot"].len(), keys, "laying a clip twice replaces it");
        let twice = rig.add_motion("w", walk, &MotionOptions { at: walk.length, speed: 2.0, ..Default::default() }).expect("join");
        assert!((twice - walk.length * 1.5).abs() < 1e-6);

        rig.add_motion_pose("mid", walk, quarter, &MotionOptions::default()).expect("pose");
        assert!((at(&rig, "mid", 0.0, "LeftFoot").0 - a).len() < 0.01);
    }

    #[test]
    fn a_loaded_clip_keeps_its_keys_outside_the_new_stretch() {
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let swing = crate::rig_import::Channel {
            path: "rotation".into(),
            interpolation: "LINEAR".into(),
            times: vec![0.0, 1.0, 2.0],
            values: vec![0.0, 0.0, 0.0, 1.0, half, 0.0, 0.0, half, 0.0, 0.0, 0.0, 1.0],
        };
        let mut rig = figure(1.0);
        let mut clip = crate::rig::Clip::default();
        clip.loaded.insert("LeftUpperArm".into(), vec![std::sync::Arc::new(swing)]);
        rig.anims.insert("swing".into(), clip);
        let old = rig.clone();
        let walk = find("ual1/Walk").expect("clip");
        let part = MotionOptions { at: 0.5, end: Some(0.5), bones: vec!["LeftUpperArm".into()], ..Default::default() };
        let length = rig.add_motion("swing", walk, &part).expect("walk");
        assert!((length - 2.0).abs() < 1e-6, "{length}");
        for t in [0.0, 0.25, 0.45, 1.05, 1.5, 2.0] {
            let (a, b) = (at(&old, "swing", t, "LeftUpperArm").1, at(&rig, "swing", t, "LeftUpperArm").1);
            assert!((a - b).len() < 2e-3, "t={t}: {a:?} {b:?}");
        }
    }

    #[test]
    fn a_rig_may_face_the_other_way() {
        let cut = find("fight/Longsword_Cut_Right").expect("clip");
        let mut rig = figure(1.0);
        let mut back = figure(1.0);
        for b in &mut back.bones {
            b.head = [-b.head[0], -b.head[1], b.head[2]];
            b.tail = [-b.tail[0], -b.tail[1], b.tail[2]];
        }
        rig.add_motion("cut", cut, &MotionOptions::default()).expect("cut");
        back.add_motion("cut", cut, &MotionOptions::default()).expect("cut");
        for t in [0.0, 0.3, 0.5, 0.8] {
            for bone in ["LeftLowerArm", "RightLowerArm", "RightFoot", "Head"] {
                let (a, b) = (at(&rig, "cut", t, bone).1, at(&back, "cut", t, bone).1);
                assert!((a - Vec3::new(-b.x, -b.y, b.z)).len() < 1e-3, "{bone} at {t}: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn adding_a_pack_leaves_the_others_alone() {
        let old = LIBRARY;
        let pack = |name: &str, clip: &str| Pack { name: name.into(), credit: "me".into(), clips: vec![find(clip).expect("clip").clone()], detail: DETAIL };
        let grown = pack_onto(old, &[pack("extra", "ual1/Walk")]).expect("pack");
        assert_eq!(grown[MAGIC.len()], old[MAGIC.len()] + 1);
        assert_eq!(&grown[MAGIC.len() + 1..old.len()], &old[MAGIC.len() + 1..]);
        assert_eq!(unpack(&grown).expect("reads").last().map(|p| p.name.as_str()), Some("extra"));
        // One of the same name takes its place.
        let again = pack_onto(&grown, &[pack("extra", "ual1/Idle")]).expect("pack");
        let packs = unpack(&again).expect("reads");
        assert_eq!(packs.len(), library().len() + 1);
        assert_eq!(packs[packs.len() - 1].clips[0].name, "Idle");
        assert!(pack_onto(b"SMOT1", &[]).is_err());
    }

    #[test]
    fn fine_keys_stay_fine() {
        let slow = find("fight/Longsword_Cut_Down").expect("clip");
        let fast = Motion { rate: 60.0, ..slow.clone() };
        let keys = |m: &Motion| {
            let mut rig = figure(1.0);
            rig.add_motion("m", m, &MotionOptions::default()).expect("fits");
            rig.anims["m"].tracks["Hips"].len()
        };
        assert!(keys(&fast) >= keys(slow) * 2 - 2, "{} {}", keys(&fast), keys(slow));
        // Packed, there is one key at most for each thirtieth of a second.
        let mut fine = fast;
        fine.travel = (0..=60).map(|i| (f64::from(i) / 60.0, Vec3::new(f64::from(i * i) * 1e-3, 0.0, 0.0))).collect();
        fine.length = 1.0;
        let back = unpack(&pack(&[Pack { name: "p".into(), credit: "c".into(), clips: vec![fine], detail: 0.01 }]).expect("packs")).expect("reads");
        assert_eq!(back[0].clips[0].travel.len(), 31);
    }

    /// Both hands stay on a two-handed weapon, and the swords of a duel meet, after packing.
    #[test]
    fn weapons_stay_in_hand_and_duels_meet() {
        // The fist's middle and the way the weapon points, in the hanging hand of `figure`.
        let grip = |rig: &Rig, clip: &str, t: f64, side: &str| {
            let (wrist, end) = at(rig, clip, t, &format!("{side}Hand"));
            wrist + (end - wrist).normalized() * 0.085
        };
        let mut rig = figure(1.0);
        for (side, x) in [("Left", 1.0), ("Right", -1.0)] {
            rig.bones.push(Bone { name: format!("{side}Shoulder"), parent: "Spine".into(), head: [0.04 * x, 0.0, 1.42], tail: [0.2 * x, 0.0, 1.42], rest: None, orient: false });
            rig.bones.push(Bone { name: format!("{side}Hand"), parent: format!("{side}LowerArm"), head: [0.2 * x, 0.0, 0.9], tail: [0.2 * x, 0.0, 0.73], rest: None, orient: false });
            for b in rig.bones.iter_mut().filter(|b| b.name == format!("{side}UpperArm")) {
                (b.parent, b.head[2], b.tail[2]) = (format!("{side}Shoulder"), 1.42, 1.15);
            }
            for b in rig.bones.iter_mut().filter(|b| b.name == format!("{side}LowerArm")) {
                b.head[2] = 1.15;
            }
        }
        let fight = library().iter().find(|p| p.name == "fight").expect("the fight pack");
        for m in fight.clips.iter().filter(|m| m.name.starts_with("Longsword") || m.name.starts_with("Duel")) {
            rig.add_motion(&m.name, m, &MotionOptions::default()).expect("motion");
            for k in 0..=20 {
                let t = m.length * f64::from(k) / 20.0;
                let gap = (grip(&rig, &m.name, t, "Left") - grip(&rig, &m.name, t, "Right")).len();
                assert!((gap - 0.17).abs() < 0.07, "{} at {t:.2} s: hands {gap:.2} m apart", m.name);
            }
        }
        // Each hilt to tip as the line from the left fist through the right one.
        for pair in ["Right", "Left", "High"] {
            let blade = |who: &str, across: bool| {
                let clip = format!("Duel_{pair}_{who}");
                let turn = |v: Vec3| if across { Vec3::new(-v.x, -1.8 - v.y, v.z) } else { v };
                let (l, r) = (turn(grip(&rig, &clip, 0.5, "Left")), turn(grip(&rig, &clip, 0.5, "Right")));
                (r, (r - l).normalized())
            };
            let ((p, d), (q, e)) = (blade("A", false), blade("B", true));
            let near = (0..=110)
                .flat_map(|i| (0..=110).map(move |j| (i, j)))
                .map(|(i, j)| (p + d * (f64::from(i) * 0.01) - q - e * (f64::from(j) * 0.01)).len())
                .fold(f64::INFINITY, f64::min);
            assert!(near < 0.12, "Duel_{pair}: the blades pass {near:.2} m apart");
        }
    }

    #[test]
    fn in_place_holds_for_part_of_a_clip() {
        let dodge = find("kaykit/Dodge_Forward").expect("clip");
        let cut = MotionOptions { start: dodge.length * 0.7, in_place: true, ..Default::default() };
        let mut rig = figure(1.0);
        let length = rig.add_motion("d", dodge, &cut).expect("dodge");
        rig.add_motion("whole", dodge, &MotionOptions::default()).expect("dodge");
        let spot = at(&rig, "whole", 0.0, "Hips").0;
        for t in [0.0, length] {
            let hips = at(&rig, "d", t, "Hips").0;
            assert!((hips.x - spot.x).hypot(hips.y - spot.y) < 0.02, "t={t}: {hips:?} {spot:?}");
        }
    }

    #[test]
    fn mistakes_are_explained() {
        let walk = find("walk").expect("bare names work");
        let e = Rig::default().add_motion("w", walk, &MotionOptions::default()).expect_err("no bones");
        assert!(e.contains("missing Hips"), "{e}");
        let e = figure(1.0).add_motion("w", walk, &MotionOptions { bones: vec!["Tail".into()], ..Default::default() }).expect_err("bone");
        assert!(e.contains("not 'Tail'"), "{e}");
        let e = find("kaykit/Walking").expect_err("near miss");
        assert!(e.contains("kaykit/Walking_A"), "{e}");
        assert!(Motion::from_glb(b"FBX").expect_err("not glb").contains(".glb"));
    }
}
