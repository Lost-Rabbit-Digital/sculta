//! Characters that talk: a mouth track (`NAME.mouth.json`, as `lrd-voice` writes beside each
//! line) drives a model's face shapes, or else moves its mouth and jaw parts, and the lines are mixed to one sound file.

use crate::math::{self, V3};
use crate::shot::{Shot, Speech};
use crate::{keys, Scene};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Width and height of the mouth in each full shape (`aa`, `ee`, `oo`, `mbp`), times its own at rest.
const SHAPES: [[f32; 2]; 4] = [[0.9, 3.0], [1.3, 1.5], [0.55, 2.2], [1.05, 0.5]];

#[derive(Deserialize)]
struct TrackFile {
    fps: f32,
    frames: Vec<[f32; 4]>,
}

/// A mouth over time, starting at a frame of the shot.
pub struct Talk {
    frames: Vec<[f32; 4]>,
    /// Samples a second.
    rate: f32,
    start: f32,
    /// The file's contents, hashed (for `--changed`).
    pub(crate) hash: u64,
}

impl Talk {
    fn load(path: &Path, start: f32) -> Result<Talk, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("speech track {}: {e}", path.display()))?;
        let t: TrackFile = serde_json::from_slice(&bytes).map_err(|e| format!("speech track {}: {e}", path.display()))?;
        if !(t.fps.is_finite() && t.fps > 0.0) || t.frames.is_empty() {
            return Err(format!("speech track {}: needs fps above 0 and at least one frame", path.display()));
        }
        Ok(Talk { frames: t.frames, rate: t.fps, start, hash: keys::Fnv::default().bytes(&bytes).finish() })
    }

    /// `[aa, ee, oo, mbp]` at frame time `f`; all zero (at rest) before and after the line.
    fn at(&self, f: f32, fps: f32) -> [f32; 4] {
        let t = (f - self.start) / fps.max(1e-3) * self.rate;
        let last = self.frames.len() - 1;
        if t < 0.0 || t > last as f32 + 1.0 {
            return [0.0; 4];
        }
        let i = (t as usize).min(last);
        let (a, b, k) = (self.frames[i], self.frames[(i + 1).min(last)], t.fract());
        [0, 1, 2, 3].map(|c| (a[c] + (b[c] - a[c]) * k).clamp(0.0, 1.0))
    }
}

/// A line that drives a part's morph targets.
#[derive(Clone)]
pub(crate) struct Voice {
    pub(crate) talk: Arc<Talk>,
    /// A morph target, and the column of the track that is its weight.
    drives: Vec<(usize, usize)>,
}

impl Voice {
    /// Raise the targets' weights to what is being said at frame time `f`. A shape the clip
    /// already holds further stays there, so an acted face is not flattened by speech.
    pub(crate) fn speak(&self, weights: &mut [f32], f: f32, fps: f32) {
        let m = self.talk.at(f, fps);
        for &(target, sound) in &self.drives {
            if let Some(w) = weights.get_mut(target).filter(|_| m[sound] > 0.0) {
                *w = w.max(m[sound]);
            }
        }
    }
}

/// What speech does to a part, in the mesh's own glTF space (X right, Y up, the face towards -Z).
#[derive(Clone)]
enum Motion {
    /// Stretched about its middle.
    Mouth { middle: V3 },
    /// Swung about a hinge along X; radians when wide open.
    Jaw { hinge: V3, open: f32 },
}

/// A part that speech moves, and the lines that move it.
#[derive(Clone)]
pub struct Face {
    motion: Motion,
    pub(crate) talks: Vec<Arc<Talk>>,
}

/// A face at one moment: where rest corners and normals go.
pub(crate) enum Bend {
    Stretch { middle: V3, wide: f32, high: f32 },
    Swing { hinge: V3, sin: f32, cos: f32 },
}

impl Face {
    pub(crate) fn at(&self, f: f32, fps: f32) -> Bend {
        let mut m = [0.0f32; 4];
        for t in &self.talks {
            for (m, v) in m.iter_mut().zip(t.at(f, fps)) {
                *m = m.max(v);
            }
        }
        match self.motion {
            Motion::Mouth { middle } => {
                let size = |k: usize| (1.0 + m.iter().zip(SHAPES).map(|(w, s)| w * (s[k] - 1.0)).sum::<f32>()).max(0.2);
                Bend::Stretch { middle, wide: size(0), high: size(1) }
            }
            Motion::Jaw { hinge, open } => {
                let [aa, ee, oo, mbp] = m;
                let (sin, cos) = (-open * ((aa + 0.6 * oo + 0.35 * ee) * (1.0 - mbp)).clamp(0.0, 1.0)).sin_cos();
                Bend::Swing { hinge, sin, cos }
            }
        }
    }
}

impl Bend {
    pub(crate) fn apply(&self, p: V3, n: V3) -> (V3, V3) {
        match *self {
            Bend::Stretch { middle: m, wide, high } => {
                ([m[0] + (p[0] - m[0]) * wide, m[1] + (p[1] - m[1]) * high, p[2]], math::norm([n[0] / wide, n[1] / high, n[2]]))
            }
            Bend::Swing { hinge, sin, cos } => {
                let turn = |v: V3| [v[0], v[1] * cos - v[2] * sin, v[1] * sin + v[2] * cos];
                (math::add(turn(math::sub(p, hinge)), hinge), turn(n))
            }
        }
    }
}

/// Does `part` belong to a character that `s` speaks for?
fn speaks_for(s: &Speech, group: Option<&str>) -> bool {
    s.group.is_none() || s.group.as_deref() == group
}

/// The name prefixes that speech looks for in models of `group`.
pub(crate) fn prefixes<'a>(shot: &'a Shot, group: Option<&str>) -> Vec<&'a str> {
    shot.speech.iter().filter(|s| speaks_for(s, group)).flat_map(|s| std::iter::once(s.mouth.as_str()).chain(s.jaw.as_ref().map(|j| j.part.as_str()))).collect()
}

/// The names of the face shapes that speech drives in models of `group`.
pub(crate) fn shapes<'a>(shot: &'a Shot, group: Option<&str>) -> Vec<&'a str> {
    shot.speech.iter().filter(|s| speaks_for(s, group)).flat_map(|s| s.shapes.names()).flatten().collect()
}

/// Tie a line to the morph targets it drives. Returns the models that have some.
fn drive(scene: &mut Scene, s: &Speech, talk: &Arc<Talk>) -> Result<Vec<*const crate::skin::Rig>, String> {
    let (names, mut models) = (s.shapes.names(), Vec::new());
    let mut known: Vec<String> = Vec::new();
    for p in &mut scene.posed {
        if !speaks_for(s, scene.parts[p.part].group.as_deref()) {
            continue;
        }
        let find = |(target, own): (usize, &String)| (0..4).filter(|&k| names[k].contains(&own.as_str())).map(|k| (target, k)).collect::<Vec<_>>();
        let drives: Vec<(usize, usize)> = p.shapes().iter().enumerate().flat_map(find).collect();
        known.extend(p.shapes().iter().filter(|n| !known.contains(n)).cloned().collect::<Vec<_>>());
        if !drives.is_empty() {
            models.push(Arc::as_ptr(&p.rig));
            p.voices.push(Voice { talk: Arc::clone(talk), drives });
        }
    }
    if let Some(lost) = s.shapes.given().find(|n| !known.iter().any(|k| k == n)) {
        let near = s.group.as_ref().map_or(String::new(), |g| format!(" in group `{g}`"));
        return Err(format!("speech {}: no model{near} has a face shape `{lost}` (they have {known:?})", s.track));
    }
    Ok(models)
}

/// Read every line's track and tie it to the parts it moves.
pub(crate) fn attach(scene: &mut Scene, shot: &Shot, root: &Path) -> Result<(), String> {
    for s in &shot.speech {
        let talk = Arc::new(Talk::load(&root.join(&s.track), s.start.unwrap_or(shot.frames[0] as f32))?);
        // A face with shapes of its own is not stretched as well.
        let shaped = drive(scene, s, &talk)?;
        let mut moved = shaped.len();
        for (prefix, jaw) in std::iter::once((s.mouth.as_str(), None)).chain(s.jaw.as_ref().map(|j| (j.part.as_str(), Some(j)))) {
            let hits: Vec<usize> = (0..scene.posed.len())
                .filter(|&i| {
                    let p = &scene.parts[scene.posed[i].part];
                    p.name.starts_with(prefix) && speaks_for(s, p.group.as_deref()) && (jaw.is_some() || !shaped.contains(&Arc::as_ptr(&scene.posed[i].rig)))
                })
                .collect();
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for q in hits.iter().flat_map(|&i| &scene.posed[i].pos) {
                for k in 0..3 {
                    lo[k] = lo[k].min(q[k]);
                    hi[k] = hi[k].max(q[k]);
                }
            }
            let motion = match jaw {
                None => Motion::Mouth { middle: math::scale(math::add(lo, hi), 0.5) },
                // By default a jaw hangs from its top edge at the back.
                Some(j) => Motion::Jaw { hinge: j.hinge.map_or([0.5 * (lo[0] + hi[0]), hi[1], hi[2]], |[x, y, z]| [x, z, -y]), open: j.open.to_radians() },
            };
            for &i in &hits {
                scene.posed[i].face.get_or_insert_with(|| Face { motion: motion.clone(), talks: Vec::new() }).talks.push(Arc::clone(&talk));
            }
            moved += hits.len();
        }
        if moved == 0 {
            let near = s.group.as_ref().map_or(String::new(), |g| format!(" in group `{g}`"));
            let jaw = s.jaw.as_ref().map_or(String::new(), |j| format!(" or `{}`", j.part));
            return Err(format!("speech {}: no part{near} has a name starting with `{}`{jaw}, and no face shape is called aa, ee, oo or mbp", s.track, s.mouth));
        }
    }
    Ok(())
}

/// The sound beside a track (`halt.mouth.json` goes with `halt.wav`), unless the line names one.
fn sound_path(s: &Speech, root: &Path) -> PathBuf {
    match &s.sound {
        Some(p) => root.join(p),
        None => root.join(format!("{}.wav", s.track.trim_end_matches(".json").trim_end_matches(".mouth"))),
    }
}

/// Mono samples and rate of a 16-bit WAV file.
fn read_wav(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let b = std::fs::read(path).map_err(|e| format!("speech sound {}: {e}", path.display()))?;
    let bad = |what: &str| format!("speech sound {}: {what}", path.display());
    if b.get(0..4) != Some(b"RIFF") || b.get(8..12) != Some(b"WAVE") {
        return Err(bad("not a WAV file"));
    }
    let u16_at = |i: usize| b.get(i..i + 2).map(|v| u16::from_le_bytes([v[0], v[1]]));
    let u32_at = |i: usize| b.get(i..i + 4).map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]));
    let (mut i, mut format) = (12usize, None);
    while let (Some(id), Some(size)) = (b.get(i..i + 4), u32_at(i + 4)) {
        let (from, size) = (i + 8, size as usize);
        if id == b"fmt " {
            format = u16_at(from).zip(u16_at(from + 2)).zip(u32_at(from + 4)).zip(u16_at(from + 14));
        } else if id == b"data" {
            let Some((((1 | 0xfffe, channels), rate), 16)) = format else { return Err(bad("only 16-bit PCM is read")) };
            let body = b.get(from..from.saturating_add(size).min(b.len())).unwrap_or_default();
            let (n, step) = (channels.max(1) as f32, 2 * channels.max(1) as usize);
            let mono = body.chunks_exact(step).map(|c| c.chunks_exact(2).map(|v| i16::from_le_bytes([v[0], v[1]]) as f32 / 32768.0).sum::<f32>() / n).collect();
            return Ok((mono, rate));
        }
        i = from.saturating_add(size).saturating_add(size & 1);
    }
    Err(bad("no sound in it"))
}

/// Mix every line, each at its own frame, into a mono WAV that runs from the start of frame
/// `first` to the end of frame `last`. Returns its length in seconds.
pub fn write_audio(shot: &Shot, root: &Path, first: i32, last: i32, out: &Path) -> Result<f64, String> {
    if shot.speech.is_empty() {
        return Err("--audio: the shot has no speech".into());
    }
    if !shot.edit.is_empty() {
        return Err("--audio: does not follow an edit".into());
    }
    let mut rate = 0;
    let mut mix: Vec<f32> = Vec::new();
    for s in &shot.speech {
        let path = sound_path(s, root);
        let (x, r) = read_wav(&path)?;
        if rate == 0 {
            if r == 0 {
                return Err(format!("speech sound {}: a sample rate of 0", path.display()));
            }
            rate = r;
            mix = vec![0.0; ((last - first + 1).max(0) as f64 / shot.fps as f64 * r as f64).round() as usize];
        } else if r != rate {
            return Err(format!("speech sound {}: {r} Hz, but an earlier line is {rate} Hz; use one rate", path.display()));
        }
        let at = ((s.start.unwrap_or(shot.frames[0] as f32) - first as f32) as f64 / shot.fps as f64 * rate as f64).round() as i64;
        for (k, v) in x.iter().enumerate() {
            if let Some(m) = usize::try_from(at + k as i64).ok().and_then(|i| mix.get_mut(i)) {
                *m += v;
            }
        }
    }
    // People talking over each other may add up to too much: turn the whole mix down, not the peaks.
    let peak = mix.iter().fold(1.0f32, |a, v| a.max(v.abs()));
    let size = (mix.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + mix.len() * 2);
    b.extend(b"RIFF");
    b.extend((36 + size).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
    b.extend([rate, rate * 2].iter().flat_map(|v| v.to_le_bytes()));
    b.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
    b.extend(b"data");
    b.extend(size.to_le_bytes());
    b.extend(mix.iter().flat_map(|v| ((v / peak * 32767.0).round() as i16).to_le_bytes()));
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    std::fs::write(out, b).map_err(|e| format!("write {}: {e}", out.display()))?;
    Ok(mix.len() as f64 / rate as f64)
}
