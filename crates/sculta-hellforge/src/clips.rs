//! Clips of the script, moved onto the exact joints, and HellForge's `animations` file.
//!
//! A clip of the rigged model turns joints that have no turn of their own. What it does to the
//! model is the change of each bone's place since rest; the joint of that name makes the same
//! change here, from its own rest.

use crate::glb::{index, read};
use crate::math::{inverse, mul, slerp, Mat4, Trs, IDENTITY};
use crate::skeleton::Skeleton;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// Keys closer to rest than this (metres, or parts of a quaternion or scale) are no movement.
const STILL: f64 = 1e-5;
/// Positions and scales of a clip end here, HellForge packs them into 16 bits.
const REACH: f64 = 10.0;
/// Seconds that a clip takes to replace another, unless the layers say so themselves.
const BLEND: f64 = 0.5;
/// Milliseconds between samples of a curved key track.
const CURVE_STEP: u32 = 33;

/// A joint of the rigged model, parents first.
pub struct Bone {
    pub node: usize,
    pub parent: Option<usize>,
    /// The joint it stands for; none for a helper node.
    pub joint: Option<usize>,
    pub rest: Trs,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Translation,
    Rotation,
    Scale,
}

impl Path {
    pub const fn gltf(self) -> &'static str {
        match self {
            Self::Translation => "translation",
            Self::Rotation => "rotation",
            Self::Scale => "scale",
        }
    }

    fn of(self, trs: &Trs) -> [f64; 4] {
        let wide = |v: [f64; 3]| [v[0], v[1], v[2], 0.0];
        match self {
            Self::Translation => wide(trs.t),
            Self::Rotation => trs.r,
            Self::Scale => wide(trs.s),
        }
    }
}

/// How a clip moves one property of a joint, in the space of its parent. The fourth number counts
/// for rotations only.
pub struct Track {
    pub joint: usize,
    pub path: Path,
    /// Milliseconds and value; one key at 0 holds for the whole clip.
    pub keys: Vec<(u32, [f64; 4])>,
}

pub struct Clip {
    pub name: String,
    pub length: u32,
    pub tracks: Vec<Track>,
}

impl Clip {
    pub fn joints(&self) -> BTreeSet<usize> {
        self.tracks.iter().map(|t| t.joint).collect()
    }
}

/// A key track of the rigged model.
struct Source {
    bone: usize,
    path: Path,
    curve: String,
    times: Vec<f64>,
    values: Vec<f64>,
}

impl Source {
    fn at(&self, time: f64) -> [f64; 4] {
        let width = if self.path == Path::Rotation { 4 } else { 3 };
        let cubic = self.curve == "CUBICSPLINE";
        // A cubic key is a tangent, the value and another tangent.
        let get = |key: usize, group: usize| -> [f64; 4] {
            let start = if cubic { (key * 3 + group) * width } else { key * width };
            std::array::from_fn(|i| if i < width { self.values.get(start + i).copied().unwrap_or(0.0) } else { 0.0 })
        };
        let next = self.times.partition_point(|t| *t <= time);
        if next == 0 || next == self.times.len() || self.curve == "STEP" {
            return get(next.saturating_sub(1), 1);
        }
        let (a, b) = (get(next - 1, 1), get(next, 1));
        let span = self.times[next] - self.times[next - 1];
        let f = (time - self.times[next - 1]) / span;
        if cubic {
            let (leave, arrive) = (get(next - 1, 2), get(next, 0));
            let (f2, f3) = (f * f, f * f * f);
            return std::array::from_fn(|i| {
                (2.0 * f3 - 3.0 * f2 + 1.0) * a[i]
                    + (f3 - 2.0 * f2 + f) * span * leave[i]
                    + (3.0 * f2 - 2.0 * f3) * b[i]
                    + (f3 - f2) * span * arrive[i]
            });
        }
        if self.path == Path::Rotation { slerp(a, b, f) } else { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * f) }
    }
}

/// The clips of the rigged model `json`, on the joints of `skeleton`.
pub fn clips(json: &Value, bin: &[u8], bones: &[Bone], skeleton: &Skeleton) -> Result<Vec<Clip>, String> {
    let all = json["animations"].as_array().into_iter().flatten();
    all.map(|a| clip(json, bin, a, bones, skeleton)).collect()
}

fn clip(json: &Value, bin: &[u8], animation: &Value, bones: &[Bone], skeleton: &Skeleton) -> Result<Clip, String> {
    let name = animation["name"].as_str().unwrap_or_default().to_string();
    let sources = sources(json, bin, animation, bones)?;
    let (start, times) = sample_times(&sources);
    let rest = worlds(bones, &bones.iter().map(|b| b.rest).collect::<Vec<_>>());
    let back: Vec<Mat4> = rest.iter().map(|m| inverse(m).ok_or("a bone has no size")).collect::<Result<_, _>>()?;
    let mut poses: Vec<Vec<Trs>> = Vec::with_capacity(times.len());
    for &ms in &times {
        let mut local: Vec<Trs> = bones.iter().map(|b| b.rest).collect();
        for s in &sources {
            let v = s.at(start + f64::from(ms) / 1000.0);
            match s.path {
                Path::Translation => local[s.bone].t = [v[0], v[1], v[2]],
                Path::Rotation => local[s.bone].r = v,
                Path::Scale => local[s.bone].s = [v[0], v[1], v[2]],
            }
        }
        let mut change: Vec<Option<Mat4>> = vec![None; skeleton.joints.len()];
        for ((bone, now), back) in bones.iter().zip(worlds(bones, &local)).zip(&back) {
            if let Some(joint) = bone.joint {
                change[joint] = Some(mul(&now, back));
            }
        }
        poses.push(pose(skeleton, &change).map_err(|joint| {
            format!("clip '{name}' would shear joint '{joint}': it hangs from a joint that is scaled unevenly")
        })?);
    }
    let mut tracks = Vec::new();
    for (joint, j) in skeleton.joints.iter().enumerate() {
        for path in [Path::Translation, Path::Rotation, Path::Scale] {
            let values = poses.iter().map(|p| path.of(&p[joint]));
            let Some(keys) = keys(&times, values, path, path.of(&j.local)) else { continue };
            if path != Path::Rotation {
                if let Some(far) = keys.iter().flat_map(|(_, v)| v).map(|v| v.abs()).reduce(f64::max).filter(|v| *v > REACH) {
                    return Err(format!(
                        "clip '{name}' needs {far:.1} for the {} of joint '{}', and a clip holds {REACH} at most; \
                         give the model a joint scale, or scale a joint above it in the skeleton file",
                        path.gltf(),
                        j.name
                    ));
                }
            }
            tracks.push(Track { joint, path, keys });
        }
    }
    Ok(Clip { name, length: times.last().copied().unwrap_or(0).max(1), tracks })
}

fn sources(json: &Value, bin: &[u8], animation: &Value, bones: &[Bone]) -> Result<Vec<Source>, String> {
    let mut out = Vec::new();
    for channel in animation["channels"].as_array().into_iter().flatten() {
        let path = match channel["target"]["path"].as_str() {
            Some("translation") => Path::Translation,
            Some("rotation") => Path::Rotation,
            Some("scale") => Path::Scale,
            _ => continue,
        };
        let node = index(&channel["target"]["node"]);
        let Some(bone) = bones.iter().position(|b| Some(b.node) == node) else { continue };
        let sampler = &animation["samplers"][index(&channel["sampler"]).ok_or("a clip channel has no sampler")?];
        let (times, values) = (read(json, bin, &sampler["input"])?, read(json, bin, &sampler["output"])?);
        let curve = sampler["interpolation"].as_str().unwrap_or("LINEAR").to_string();
        out.push(Source { bone, path, curve, times, values });
    }
    Ok(out)
}

/// The first key's time, and the times to sample from there on, in whole milliseconds.
fn sample_times(sources: &[Source]) -> (f64, Vec<u32>) {
    let all = || sources.iter().flat_map(|s| &s.times).copied();
    let start = all().reduce(f64::min).unwrap_or(0.0);
    let ms = |t: f64| ((t - start) * 1000.0).round() as u32;
    let mut out: BTreeSet<u32> = all().map(ms).chain([0]).collect();
    for s in sources {
        let ends = s.times.first().zip(s.times.last()).map(|(a, b)| (ms(*a), ms(*b)));
        match (s.curve.as_str(), ends) {
            ("CUBICSPLINE", Some((from, to))) => out.extend((from..to).step_by(CURVE_STEP as usize)),
            // Hold the old value until just before the jump.
            ("STEP", _) => out.extend(s.times.iter().map(|t| ms(*t).saturating_sub(1))),
            _ => {}
        }
    }
    (start, out.into_iter().collect())
}

fn worlds(bones: &[Bone], local: &[Trs]) -> Vec<Mat4> {
    let mut out: Vec<Mat4> = Vec::with_capacity(bones.len());
    for (bone, local) in bones.iter().zip(local) {
        out.push(mul(&bone.parent.map_or(IDENTITY, |p| out[p]), &local.matrix()));
    }
    out
}

/// Every joint in the space of its parent, after the `change` that the clip makes to the joints
/// it knows. The others stay as they are under their parent. The error is a joint's name.
fn pose<'a>(skeleton: &'a Skeleton, change: &[Option<Mat4>]) -> Result<Vec<Trs>, &'a str> {
    let mut worlds: Vec<Mat4> = Vec::with_capacity(change.len());
    let mut out = Vec::with_capacity(change.len());
    for (joint, change) in skeleton.joints.iter().zip(change) {
        let above = joint.parent.map_or(IDENTITY, |p| worlds[p]);
        let Some(change) = change else {
            worlds.push(mul(&above, &joint.local.matrix()));
            out.push(joint.local);
            continue;
        };
        let world = mul(change, &joint.world);
        let local = inverse(&above).and_then(|back| Trs::from_matrix_like(&mul(&back, &world), &joint.local));
        out.push(local.ok_or(joint.name.as_str())?);
        worlds.push(world);
    }
    Ok(out)
}

/// Keys of one property, or `None` if it stays at rest.
fn keys(times: &[u32], values: impl Iterator<Item = [f64; 4]>, path: Path, rest: [f64; 4]) -> Option<Vec<(u32, [f64; 4])>> {
    let near = |a: &[f64; 4], b: &[f64; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < STILL);
    let mut before = rest;
    let out: Vec<(u32, [f64; 4])> = times
        .iter()
        .copied()
        .zip(values.map(|v| {
            // A quaternion and its opposite are the same turn; neighbours must be on one side.
            let flip = path == Path::Rotation && v.iter().zip(before).map(|(a, b)| a * b).sum::<f64>() < 0.0;
            before = if flip { v.map(|c| -c) } else { v };
            before
        }))
        .collect();
    let first = out.first()?.1;
    if out.iter().any(|(_, v)| !near(v, &first)) {
        return Some(out);
    }
    (!near(&first, &rest)).then(|| vec![(0, first)])
}

/// HellForge's `animations` file: the joints that move, the clips on the game's axes, and what
/// starts them.
pub fn file(clips: &[Clip], skeleton: &Skeleton, loops: &[String], layers: Option<&Value>) -> Result<String, String> {
    let names: Vec<&str> = clips.iter().map(|c| c.name.as_str()).collect();
    if let Some(unknown) = loops.iter().find(|l| !names.contains(&l.as_str())) {
        return Err(format!("no clip '{unknown}' to repeat; the clips are {}", names.join(", ")));
    }
    let moving: BTreeSet<usize> = clips.iter().flat_map(Clip::joints).collect();
    let bones: Vec<&str> = moving.iter().map(|&j| skeleton.joints[j].name.as_str()).collect();
    let mut all = Map::new();
    for clip in clips {
        let mut keys: Map<String, Value> = Map::new();
        for track in &clip.tracks {
            let field = if track.path == Path::Translation { "position" } else { track.path.gltf() };
            let rows: Vec<Vec<f64>> = track.keys.iter().map(|(ms, v)| row(*ms, *v, track.path)).collect();
            let joint = keys.entry(skeleton.joints[track.joint].name.clone()).or_insert_with(|| json!({}));
            joint[field] = json!(rows);
        }
        all.insert(clip.name.clone(), json!({"length": seconds(clip.length), "keys": keys}));
    }
    let layers = layers.cloned().unwrap_or_else(|| {
        let on: Map<String, Value> = names.iter().map(|n| (n.to_string(), json!([n, BLEND]))).collect();
        let repeats = |n: &str| loops.iter().any(|l| l == n);
        let states: Map<String, Value> =
            names.iter().map(|n| (n.to_string(), json!({"clip": n, "loop": repeats(n), "on": on}))).collect();
        let first = names.iter().find(|n| **n == "idle").or_else(|| names.iter().find(|n| repeats(n))).or(names.first());
        json!([{"default": first, "states": states}])
    });
    serde_json::to_string(&json!({"bones": bones, "clips": all, "layers": layers})).map_err(|e| e.to_string())
}

/// A key on the game's axes, where glTF's (x, y, z) is (x, -z, y).
fn row(ms: u32, [x, y, z, w]: [f64; 4], path: Path) -> Vec<f64> {
    let value = match path {
        Path::Translation => vec![x, -z, y],
        Path::Rotation => vec![x, -z, y, w],
        Path::Scale => vec![x, z, y],
    };
    // Six digits, and no "-0.0".
    [f64::from(ms) / 1000.0].into_iter().chain(value.into_iter().map(|v| (v * 1e6).round() / 1e6 + 0.0)).collect()
}

/// HellForge cuts a clip's length to whole milliseconds after a trip through 32 bits. A hair more
/// keeps the last key inside where that trip rounds down.
pub fn seconds(ms: u32) -> f64 {
    let plain = f64::from(ms) / 1000.0;
    if (plain as f32 * 1000.0) as u32 >= ms { plain } else { plain + 0.0002 }
}
