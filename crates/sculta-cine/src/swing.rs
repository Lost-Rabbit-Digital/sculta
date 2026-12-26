//! Spring bones: hair, skirts and straps that swing behind a clip.
//!
//! The solver is the one Godot's `SpringBoneSimulator3D` (and VRM) use, so a model moves
//! in a shot as it does in the game: the tip of each bone keeps its speed, less drag, and is
//! pulled back to where the clip has it. It runs once at load over the whole clip, at a
//! fixed step, and leaves plain rotation keys, so any frame can then be drawn alone.

use crate::math::{add, cross, dot, len, norm, scale, sub, V3};
use crate::skin::{Channel, Play, Rig};
use serde::Deserialize;

type Quat = [f32; 4];

/// Steps per second of clip.
const RATE: f32 = 60.0;
/// Seconds held at the first pose before the clip starts, to come to rest.
const SETTLE: f32 = 1.5;

#[derive(Deserialize)]
struct Spring {
    root: String,
    end: String,
    #[serde(default = "stiffness")]
    stiffness: f32,
    #[serde(default = "drag")]
    drag: f32,
    #[serde(default)]
    gravity: f32,
    #[serde(default = "end_length")]
    end_length: f32,
    #[serde(default)]
    end_axis: String,
}

fn stiffness() -> f32 {
    1.2
}
fn drag() -> f32 {
    0.35
}
fn end_length() -> f32 {
    0.05
}

fn qmul(a: Quat, b: Quat) -> Quat {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn turn(q: Quat, v: V3) -> V3 {
    let u = [q[0], q[1], q[2]];
    let t = scale(cross(u, v), 2.0);
    add(add(v, scale(t, q[3])), cross(u, t))
}

fn undo(q: Quat) -> Quat {
    [-q[0], -q[1], -q[2], q[3]]
}

/// The shortest turn from unit `a` to unit `b`.
fn between(a: V3, b: V3) -> Quat {
    let (c, w) = (cross(a, b), 1.0 + dot(a, b));
    if w < 1e-5 {
        // Straight back: half a turn about anything square to it.
        let side = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let n = norm(cross(a, side));
        return [n[0], n[1], n[2], 0.0];
    }
    let l = (dot(c, c) + w * w).sqrt();
    [c[0] / l, c[1] / l, c[2] / l, w / l]
}

/// One swinging bone.
struct Joint {
    node: usize,
    /// Its tip, in its own space.
    tip: V3,
    spring: usize,
    now: V3,
    before: V3,
    keys: Vec<Quat>,
}

/// Move `p` out of the ball of `radius` round the nearest point of `a..b`; how far it went.
fn push(p: V3, a: V3, b: V3, radius: f32) -> V3 {
    let ab = sub(b, a);
    let t = (dot(sub(p, a), ab) / dot(ab, ab).max(1e-9)).clamp(0.0, 1.0);
    let d = sub(p, add(a, scale(ab, t)));
    let l = len(d);
    if l >= radius || l < 1e-6 {
        return [0.0; 3];
    }
    scale(d, (radius - l) / l)
}

/// Swing the bones that `json` lists along the clip `play`, if it lets them, and put the result in its channels.
pub(crate) fn bake(rig: &Rig, play: &mut Play, names: &[&str], json: &[u8]) -> Result<(), String> {
    let Some(set) = play.clip.springs.clone() else { return Ok(()) };
    let looped = play.clip.looped;
    let springs: Vec<Spring> = serde_json::from_slice(json).map_err(|e| format!("springs: {e}"))?;
    let find = |name: &str| names.iter().position(|n| *n == name).ok_or_else(|| format!("springs: no bone `{name}`"));
    let mut joints: Vec<Joint> = Vec::new();
    for (si, s) in springs.iter().enumerate() {
        let (root, end) = (find(&s.root)?, find(&s.end)?);
        let mut chain = vec![end];
        while chain[chain.len() - 1] != root {
            let Some(up) = rig.parent[chain[chain.len() - 1]] else {
                return Err(format!("springs: `{}` is not above `{}`", s.root, s.end));
            };
            chain.push(up);
        }
        chain.reverse();
        for (i, &node) in chain.iter().enumerate() {
            let tip = match chain.get(i + 1) {
                Some(&next) => rig.rest[next].0,
                None => {
                    let axis = match s.end_axis.as_str() {
                        "+X" => [1.0, 0.0, 0.0],
                        "-X" => [-1.0, 0.0, 0.0],
                        "+Y" => [0.0, 1.0, 0.0],
                        "+Z" => [0.0, 0.0, 1.0],
                        "-Z" => [0.0, 0.0, -1.0],
                        _ => [0.0, -1.0, 0.0],
                    };
                    scale(axis, s.end_length.max(1e-3))
                }
            };
            if len(tip) > 1e-6 {
                joints.push(Joint { node, tip, spring: si, now: [0.0; 3], before: [0.0; 3], keys: Vec::new() });
            }
        }
    }
    if joints.is_empty() {
        return Ok(());
    }
    let mut solid = Vec::new();
    for c in &set.colliders {
        let a = find(&c.bone)?;
        solid.push((a, c.to.as_deref().map(find).transpose()?.unwrap_or(a), c.radius));
    }
    // To glTF's Y up.
    let wind = [set.wind[0], set.wind[2], -set.wind[1]];
    let dt = 1.0 / RATE;
    let steps = (play.duration * RATE).ceil() as i32;
    // A loop goes round once first, so its end flows into its start.
    let first = if looped { -steps } else { -(SETTLE * RATE) as i32 };
    let mut started = false;
    let n = rig.parent.len();
    let (mut at, mut rot) = (vec![[0.0f32; 3]; n], vec![[0.0, 0.0, 0.0, 1.0f32]; n]);
    let mut size = vec![1.0f32; n];
    for k in first..=steps {
        let t = if looped { (k as f32 * dt).rem_euclid(play.duration.max(1e-6)) } else { k.max(0) as f32 * dt };
        let t = if k == steps { play.duration } else { t };
        let mut local = play.locals(&rig.rest, t);
        // Where the bones of the clip are; the swinging ones follow below, parents first.
        let place = |node: usize, local: &[(V3, Quat, V3)], at: &mut [V3], rot: &mut [Quat], size: &mut [f32]| {
            let (p, q, s) = local[node];
            let (pp, pq, ps) = rig.parent[node].map_or(([0.0; 3], [0.0, 0.0, 0.0, 1.0], 1.0), |u| (at[u], rot[u], size[u]));
            at[node] = add(pp, turn(pq, scale(p, ps)));
            rot[node] = qmul(pq, q);
            size[node] = ps * s[0];
        };
        for &node in &rig.order {
            place(node, &local, &mut at, &mut rot, &mut size);
        }
        let clock = k as f32 * dt;
        for j in &mut joints {
            let node = j.node;
            // Its parent may just have swung.
            place(node, &local, &mut at, &mut rot, &mut size);
            let s = &springs[j.spring];
            let (head, reach) = (at[node], len(j.tip) * size[node]);
            let aim = norm(turn(rot[node], j.tip));
            if !started {
                j.now = add(head, scale(aim, reach));
                j.before = j.now;
            }
            // Gusts of a few unrelated periods, a little apart from bone to bone.
            let g = clock + 0.13 * j.spring as f32;
            let gust = 1.0 - set.gust * (0.5 + 0.25 * ((2.1 * g).sin() + (5.3 * g + 1.0).sin()));
            let mut next = add(j.now, scale(sub(j.now, j.before), 1.0 - s.drag.clamp(0.0, 1.0)));
            next = add(next, scale(aim, s.stiffness * dt));
            next = add(next, scale(add([0.0, -s.gravity, 0.0], scale(wind, gust)), dt));
            let hold = |p: V3| add(head, scale(norm(sub(p, head)), reach));
            next = hold(next);
            for _ in 0..2 {
                for &(a, b, r) in &solid {
                    next = add(next, push(next, at[a], at[b], r));
                    // The middle of the bone keeps out, too: its tip moves twice as far.
                    let middle = scale(add(head, next), 0.5);
                    next = add(next, scale(push(middle, at[a], at[b], r), 2.0));
                }
                if let Some(f) = set.floor {
                    next[1] = next[1].max(f);
                }
                next = hold(next);
            }
            (j.before, j.now) = (j.now, next);
            let swung = qmul(between(aim, norm(sub(next, head))), rot[node]);
            let up = rig.parent[node].map_or([0.0, 0.0, 0.0, 1.0], |u| rot[u]);
            local[node].1 = qmul(undo(up), swung);
            rot[node] = swung;
            if k >= 0 {
                j.keys.push(local[node].1);
            }
        }
        started = true;
    }
    let times: Vec<f32> = (0..=steps).map(|k| (k as f32 * dt).min(play.duration)).collect();
    play.channels.retain(|c| c.path != 1 || !joints.iter().any(|j| j.node == c.node));
    for j in joints {
        play.channels.push(Channel { node: j.node, path: 1, times: times.clone(), values: j.keys, step: false });
    }
    Ok(())
}
