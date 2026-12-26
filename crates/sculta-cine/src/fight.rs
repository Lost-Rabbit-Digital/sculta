//! `fight`: who strikes whom and when, worked out into the group keys and clips that film it.
//!
//! A shot lists beats; between them every fighter stands in their idle clip, walks to where the next
//! beat needs them and turns to face it. A pair of clips made for each other starts on one frame, at
//! the distance they were made for, so the blades meet.

use crate::shot::{ClipRef, Ease, Keys, Shot, Track};
use crate::skin;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

/// Metres between the two figures of a matched pair, for hips this high.
const APART: f32 = 1.8;
const HIPS: f32 = 0.92;
/// Fighters nearer than this stand in each other.
const CLOSE: f32 = 0.6;
/// Nobody covers ground faster than this, metres per second.
const SPRINT: f32 = 8.0;
/// Frames to turn on the spot, at 30 a second.
const TURN: f32 = 12.0;

/// The fighters of a shot and what they do to each other.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fight {
    /// By name, which is also the `group` of the fighter's model.
    pub fighters: BTreeMap<String, Fighter>,
    pub beats: Vec<Beat>,
    /// Frames in which one clip fades into the next (default: a quarter of a second).
    #[serde(default)]
    pub blend: Option<f32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fighter {
    /// Where they stand at first, metres.
    pub at: [f32; 2],
    /// Whom they look at, or degrees (0 looks along -Y, 90 along +X). Default: the first they meet.
    #[serde(default)]
    pub face: Option<Face>,
    /// The clip that loops while nothing happens.
    pub idle: String,
    /// Clips that walk on the spot; the one whose steps go the right way is played, in time with the ground.
    #[serde(default)]
    pub walk: Vec<String>,
    /// Metres per second between beats (default: a little brisker than the walk clip).
    #[serde(default)]
    pub pace: Option<f32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum Face {
    Angle(f32),
    Fighter(String),
}

/// One thing that happens: `who` plays `clip` (on somebody, who may answer), or walks `to` a place.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Beat {
    /// The frame the clip starts on, or the walk.
    pub start: f32,
    pub who: String,
    #[serde(default)]
    pub clip: Option<String>,
    /// Whom it is done to: `who` is beside them, at `distance`, by `start`.
    #[serde(default)]
    pub on: Option<String>,
    /// What `on` plays.
    #[serde(default)]
    pub answer: Option<String>,
    /// Frames from `start` to the answer: 0 for a matched pair, the moment of the blow for a hit.
    #[serde(default)]
    pub after: f32,
    /// Metres between the two (default 1.8 for a figure 1.8 m tall, as the `fight/Duel_` pairs need).
    #[serde(default)]
    pub distance: Option<f32>,
    /// Which side of `on` to come from, degrees as in `face` (default: the side they are on).
    #[serde(default)]
    pub from: Option<f32>,
    /// Where to walk, without a `clip`.
    #[serde(default)]
    pub to: Option<[f32; 2]>,
    /// Clip seconds per second, for both.
    #[serde(default = "one")]
    pub speed: f32,
    /// Names of those who stay as their clip leaves them, out of the fight.
    #[serde(default)]
    pub down: Vec<String>,
    /// Cut short what the two are still doing, instead of failing.
    #[serde(default)]
    pub interrupt: bool,
}

fn one() -> f32 {
    1.0
}

type P2 = [f32; 2];

fn sub(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}

fn len(a: P2) -> f32 {
    a[0].hypot(a[1])
}

/// The heading, in degrees, that looks along `d`.
fn heading(d: P2) -> f32 {
    d[0].atan2(-d[1]).to_degrees()
}

/// The unit direction a heading looks along.
fn ahead(deg: f32) -> P2 {
    let (s, c) = deg.to_radians().sin_cos();
    [s, -c]
}

struct Body<'a> {
    name: &'a str,
    setup: &'a Fighter,
    moves: skin::Moves,
    scale: f32,
    pos: P2,
    yaw: f32,
    /// The frame their last clip ends on.
    free: f32,
    /// Frames before `free` they may already set off: the end of a clip runs into the walk.
    early: f32,
    doing: String,
    down: bool,
    loc: Vec<(f32, [f32; 3], Ease)>,
    rot: Vec<(f32, [f32; 3], Ease)>,
    plays: Vec<ClipRef>,
}

impl Body<'_> {
    fn play(&mut self, name: &str, start: f32, speed: f32, looped: bool, blend: f32) -> f32 {
        // What would have begun later never does, and what begins now is replaced.
        while self.plays.last().and_then(|p| p.start).is_some_and(|s| s >= start - 1e-3) {
            self.plays.pop();
        }
        self.plays.push(ClipRef { name: Some(name.into()), start: Some(start), speed, looped, blend, swell: None });
        self.moves.duration(name) / speed
    }

    /// Walk to `goal` and turn to `yaw`, there by frame `by`; or, with `from`, leaving then. The frame of arrival.
    fn go(&mut self, goal: P2, yaw: f32, by: f32, from: Option<f32>, fps: f32, blend: f32) -> Result<f32, String> {
        let yaw = self.yaw + (yaw - self.yaw + 180.0).rem_euclid(360.0) - 180.0;
        let way = sub(goal, self.pos);
        let far = len(way);
        let turn = if (yaw - self.yaw).abs() > 0.5 { TURN * fps / 30.0 } else { 0.0 };
        if far < 0.02 && turn == 0.0 {
            return Ok(from.unwrap_or(by));
        }
        // The way to go, as the fighter sees it once turned: their steps are along the model's axes.
        let front = self.moves.front;
        let (s, c) = (front - yaw).to_radians().sin_cos();
        let seen = [(way[0] * c - way[1] * s) / far.max(1e-6), (way[0] * s + way[1] * c) / far.max(1e-6)];
        let steps = |n: &String| self.moves.stride(n).map(|v| v * self.scale);
        let walk = self.setup.walk.iter().map(|n| (n, steps(n))).max_by(|a, b| {
            let along = |v: P2| (v[0] * seen[0] + v[1] * seen[1]) / len(v).max(1e-6);
            along(a.1).total_cmp(&along(b.1))
        });
        let stride = walk.map_or(0.0, |w| len(w.1));
        let pace = self.setup.pace.unwrap_or(if stride > 0.05 { stride * 1.3 } else { 1.0 });
        // They set off and stop gently, so the middle of the way is quicker than `pace`.
        let need = (far / pace * fps * 1.25).max(turn);
        let (leave, arrive) = match from {
            Some(f) => (f, f + need),
            None => ((by - need).max(self.free - self.early).min(by), by),
        };
        let time = arrive - leave;
        if far > SPRINT * time / fps + 0.05 {
            return Err(format!("{} has {far:.1} m to go before frame {by} but is busy with {} until frame {:.0}: start this beat later", self.name, self.doing, self.free));
        }
        if far >= 0.02 {
            self.loc.push((leave, [self.pos[0], self.pos[1], 0.0], Ease::Ease));
            self.loc.push((arrive, [goal[0], goal[1], 0.0], Ease::Linear));
            if let Some((name, _)) = walk {
                let speed = if stride > 0.05 { (far / time.max(1e-3) * fps / stride).clamp(0.2, 6.0) } else { 1.0 };
                let name = name.clone();
                self.play(&name, leave, speed, true, blend);
                if let Some(p) = self.plays.last_mut() {
                    p.swell = Some(time);
                }
            }
        }
        if turn > 0.0 {
            self.rot.push(((arrive - time.min(turn * 1.5)).max(leave), [0.0, 0.0, self.yaw - front], Ease::Ease));
            self.rot.push((arrive, [0.0, 0.0, yaw - front], Ease::Linear));
        }
        (self.pos, self.yaw) = (goal, yaw);
        Ok(arrive)
    }

    /// Ready for a beat at `start`, or why not.
    fn ready(&mut self, start: f32, interrupt: bool) -> Result<(), String> {
        if self.down {
            return Err(format!("{} is out of the fight since {}", self.name, self.doing));
        }
        if interrupt && self.free > start {
            // Stopped where they are, even on the way somewhere.
            let cut = |keys: &mut Vec<(f32, [f32; 3], Ease)>| {
                let now = Keys { keys: keys.clone() }.at(start).unwrap_or_default();
                keys.retain(|k| k.0 < start);
                keys.push((start, now, Ease::Linear));
                now
            };
            let (p, r) = (cut(&mut self.loc), cut(&mut self.rot));
            (self.pos, self.yaw, self.free, self.early) = ([p[0], p[1]], r[2] + self.moves.front, start, 0.0);
        }
        if self.free > start + 0.5 {
            return Err(format!("{} is busy with {} until frame {:.0} (give \"interrupt\": true to cut it short)", self.name, self.doing, self.free));
        }
        Ok(())
    }

    /// Play a beat's clip once, then idle or stay down.
    fn act(&mut self, clip: &str, start: f32, speed: f32, down: bool, fps: f32, blend: f32) {
        let long = self.play(clip, start, speed, false, blend) * fps;
        (self.free, self.early) = (start + long, blend.min(long * 0.25));
        (self.doing, self.down) = (format!("`{clip}`"), down);
        if !down {
            let idle = self.setup.idle.clone();
            self.play(&idle, self.free, 1.0, true, blend);
        }
    }
}

/// Turn the shot's `fight` into `groups` keys and `clips`, reading the fighters' models from `root`.
/// Returns what is worth knowing about it, such as two fighters who stand in each other.
pub fn stage(shot: &mut Shot, root: &Path) -> Result<Vec<String>, String> {
    let Some(fight) = shot.fight.take() else { return Ok(Vec::new()) };
    let r = stage_as(&fight, shot, root).map_err(|e| format!("fight: {e}"));
    shot.fight = Some(fight);
    r
}

fn stage_as(fight: &Fight, shot: &mut Shot, root: &Path) -> Result<Vec<String>, String> {
    let (fps, first, blend) = (shot.fps.max(1e-3), shot.frames[0] as f32, fight.blend.unwrap_or(shot.fps * 0.25));
    if !(blend.is_finite() && blend >= 0.0) {
        return Err("blend must be 0 or more frames".into());
    }
    let mut bodies: Vec<Body> = Vec::new();
    for (name, f) in &fight.fighters {
        // Every clip the fighter could play.
        let mut clips: Vec<&str> = vec![&f.idle];
        clips.extend(f.walk.iter().map(String::as_str));
        clips.extend(fight.beats.iter().filter(|b| b.who == *name).filter_map(|b| b.clip.as_deref()));
        clips.extend(fight.beats.iter().filter(|b| b.on.as_deref() == Some(name)).filter_map(|b| b.answer.as_deref()));
        clips.sort_unstable();
        clips.dedup();
        let mut moves = None;
        for m in shot.models.iter().filter(|m| m.group.as_deref() == Some(name)) {
            let path = root.join(&m.glb);
            let fail = |e: String| format!("{}: {e}", path.display());
            let bytes = std::fs::read(&path).map_err(|e| fail(e.to_string()))?;
            if skin::has_clips(&bytes).map_err(fail)? {
                if m.clip.is_some() || !m.clips.is_empty() {
                    return Err(format!("{name}: the fight says what the model plays, so leave out its `clip`"));
                }
                moves = Some(skin::moves(&bytes, &clips).map_err(fail)?);
            }
        }
        let moves = moves.ok_or_else(|| format!("{name}: no model with animations has \"group\": \"{name}\""))?;
        let group = shot.groups.entry(name.clone()).or_default();
        if group.loc.is_some() || group.rot.is_some() {
            return Err(format!("{name}: the fight moves this group, so leave out its `loc` and `rot`"));
        }
        if f.pace.is_some_and(|p| !(p.is_finite() && p > 0.0)) {
            return Err(format!("{name}: pace must be above 0"));
        }
        let scale = group.scale.as_ref().map_or(1.0, |s| s.at(first));
        bodies.push(Body {
            name, setup: f, moves, scale, pos: f.at, yaw: 0.0, free: first, early: 0.0, doing: "nothing".into(), down: false,
            loc: Vec::new(), rot: Vec::new(),
            plays: vec![ClipRef { name: Some(f.idle.clone()), start: Some(first), speed: 1.0, looped: true, blend: 0.0, swell: None }],
        });
    }
    let find = |n: &str| fight.fighters.keys().position(|k| k == n).ok_or_else(|| format!("no fighter `{n}` (there are {:?})", fight.fighters.keys().collect::<Vec<_>>()));
    for i in 0..bodies.len() {
        let name = bodies[i].name;
        let met = fight.beats.iter().find_map(|b| match &b.on {
            Some(on) if b.who == name => Some(on.clone()),
            Some(on) if on == name => Some(b.who.clone()),
            _ => None,
        });
        bodies[i].yaw = match bodies[i].setup.face.clone().or(met.map(Face::Fighter)) {
            Some(Face::Angle(a)) => a,
            Some(Face::Fighter(n)) => heading(sub(bodies[find(&n)?].pos, bodies[i].pos)),
            None => 0.0,
        };
        let (p, yaw) = (bodies[i].pos, bodies[i].yaw - bodies[i].moves.front);
        bodies[i].loc.push((first, [p[0], p[1], 0.0], Ease::Linear));
        bodies[i].rot.push((first, [0.0, 0.0, yaw], Ease::Linear));
    }

    let mut order: Vec<&Beat> = fight.beats.iter().collect();
    order.sort_by(|a, b| a.start.total_cmp(&b.start));
    for b in order {
        let fail = |e: String| format!("beat at frame {}: {e}", b.start);
        if !(b.start.is_finite() && b.speed.is_finite() && b.speed > 0.0 && b.after.is_finite() && b.after >= 0.0) {
            return Err(fail("speed must be above 0 and after 0 or more".into()));
        }
        if b.start < first {
            return Err(fail(format!("the shot starts at frame {first}")));
        }
        let w = find(&b.who).map_err(fail)?;
        let t = b.on.as_deref().map(find).transpose().map_err(fail)?;
        if t == Some(w) {
            return Err(fail(format!("{} cannot fight themself", b.who)));
        }
        if let Some(n) = b.down.iter().find(|n| **n != b.who && (b.on.as_ref() != Some(*n) || b.answer.is_none())) {
            return Err(fail(format!("`down` names {n}, who plays no clip here")));
        }
        if b.clip.is_some() == b.to.is_some() {
            return Err(fail("give either a `clip` or a place to walk `to`".into()));
        }
        if b.answer.is_some() && (t.is_none() || b.clip.is_none()) {
            return Err(fail("an `answer` needs `clip` and `on`".into()));
        }
        bodies[w].ready(b.start, b.interrupt).map_err(fail)?;
        let is_down = |n: &str| b.down.iter().any(|d| d == n);

        let Some(clip) = &b.clip else {
            let to = b.to.unwrap_or_default();
            let look = t.map_or(to, |t| bodies[t].pos);
            let way = sub(look, if t.is_some() { to } else { bodies[w].pos });
            let yaw = if len(way) > 1e-3 { heading(way) } else { bodies[w].yaw };
            let there = bodies[w].go(to, yaw, b.start, Some(b.start), fps, blend).map_err(fail)?;
            let idle = bodies[w].setup.idle.clone();
            bodies[w].play(&idle, there, 1.0, true, blend);
            (bodies[w].free, bodies[w].early, bodies[w].doing) = (there, 0.0, "walking".into());
            continue;
        };
        if let Some(t) = t {
            let apart = match b.distance {
                Some(d) if d.is_finite() && d > 0.0 => d,
                Some(_) => return Err(fail("distance must be above 0".into())),
                None => APART / HIPS * 0.5 * (bodies[w].moves.hips * bodies[w].scale + bodies[t].moves.hips * bodies[t].scale),
            };
            let away = sub(bodies[w].pos, bodies[t].pos);
            let side = match b.from {
                Some(deg) => ahead(deg),
                None if len(away) > 1e-3 => away.map(|v| v / len(away)),
                None => ahead(bodies[t].yaw),
            };
            let goal = [bodies[t].pos[0] + side[0] * apart, bodies[t].pos[1] + side[1] * apart];
            bodies[w].go(goal, heading(side.map(|v| -v)), b.start, None, fps, blend).map_err(fail)?;
            if let Some(answer) = &b.answer {
                let (at, pos) = (b.start + b.after, bodies[t].pos);
                bodies[t].ready(at, b.interrupt).map_err(fail)?;
                // A pair faces each other from the start; a blow from elsewhere is met as it comes.
                bodies[t].go(pos, heading(side), at, None, fps, blend).map_err(fail)?;
                let down = is_down(bodies[t].name);
                bodies[t].act(answer, at, b.speed, down, fps, blend);
            }
        }
        let down = is_down(bodies[w].name);
        bodies[w].act(clip, b.start, b.speed, down, fps, blend);
    }

    let notes = crowded(&bodies, shot.frames);
    for b in bodies {
        if let Some(g) = shot.groups.get_mut(b.name) {
            g.loc = Some(Track::Keys(Keys { keys: b.loc }));
            g.rot = Some(Track::Keys(Keys { keys: b.rot }));
        }
        for m in shot.models.iter_mut().filter(|m| m.group.as_deref() == Some(b.name)) {
            let bytes = std::fs::read(root.join(&m.glb)).map_err(|e| format!("{}: {e}", m.glb))?;
            if skin::has_clips(&bytes)? {
                m.clips.clone_from(&b.plays);
            }
        }
    }
    Ok(notes)
}

/// Pairs of fighters who come too near each other, with the first frame.
fn crowded(bodies: &[Body], frames: [i32; 2]) -> Vec<String> {
    let at = |b: &Body, f: f32| Keys { keys: b.loc.clone() }.at(f).unwrap_or_default();
    let mut out = Vec::new();
    for (i, a) in bodies.iter().enumerate() {
        for b in &bodies[i + 1..] {
            let near = (frames[0]..=frames[1]).step_by(3).find(|&f| {
                let (p, q) = (at(a, f as f32), at(b, f as f32));
                len([p[0] - q[0], p[1] - q[1]]) < CLOSE * 0.5 * (a.scale + b.scale)
            });
            if let Some(f) = near {
                out.push(format!("fight: {} and {} stand in each other at frame {f}; use `from`, `to` or `at` to spread them out", a.name, b.name));
            }
        }
    }
    out
}
