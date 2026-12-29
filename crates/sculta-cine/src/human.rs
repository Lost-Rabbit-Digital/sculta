//! People for the photoreal style, made from MakeHuman's files: a body shaped by age, build
//! and ancestry, dressed, posed, and given skin, eyes and hair.
//!
//! MakeHuman's meshes, shapes, skins and clothes are in the public domain (CC0). They are not
//! part of Sculta: `tools/makehuman/fetch.sh` downloads them. This reads the files as they are;
//! none of it is MakeHuman's own code.

use crate::eye::{Eye, Look};
use crate::math::{add, cross, dot, len, lerp, norm, scale, smoothstep, sub, Xform, V3};
use crate::shot::compose;
use crate::strands::{self, Groom, Hair, Root};
use crate::{Mat, Part, Scene};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Someone in the shot: `photoreal.humans`. They stand on the origin of their group, facing -Y.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Human {
    /// Their parts are called `NAME.body`, `NAME.eye_l` and so on, their materials `NAME.skin`,
    /// `NAME.eye` and `NAME.` with the name of a piece of clothing.
    pub name: String,
    pub group: Option<String>,
    /// The folder with MakeHuman's files.
    pub assets: String,
    /// From 0, a woman, to 1, a man.
    pub gender: f32,
    /// In years, 18..=90.
    pub age: f32,
    /// From 0 to 1; 0.5 is average.
    pub weight: f32,
    pub muscle: f32,
    pub height: f32,
    pub proportions: f32,
    pub ancestry: Ancestry,
    /// Further shapes from `targets/`, by file name without its ending, and how much of each.
    /// Those in `expression/` move the skin, so it stretches and wrinkles.
    pub targets: BTreeMap<String, f32>,
    /// A folder in `skins/` (default: by age, ancestry and gender).
    pub skin: Option<String>,
    /// Folders in `clothes/`.
    pub clothes: Vec<String>,
    /// How far the arms hang from the body, in degrees.
    pub arms: f32,
    /// How far the legs are apart, each in degrees from straight down.
    pub legs: f32,
    /// Turns of bones of MakeHuman's skeleton in degrees about the X, Y and Z axes, on top of that.
    pub pose: BTreeMap<String, V3>,
    /// Times the meshes are smoothed, each into four times as many faces.
    pub smooth: u32,
    pub eyes: Look,
    /// `null` for none.
    pub hair: Option<Hair>,
    /// A folder in `eyebrows/` that shapes them, or empty for none; and the length of the lashes.
    pub brows: String,
    pub lashes: f32,
}

/// Shares of MakeHuman's three basic heads; they need not add up to one.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Ancestry {
    pub african: f32,
    pub asian: f32,
    pub caucasian: f32,
}

impl Default for Ancestry {
    fn default() -> Self {
        Ancestry { african: 0.0, asian: 0.0, caucasian: 0.0 }
    }
}

impl Ancestry {
    fn shares(&self) -> [(&'static str, f32); 3] {
        let all = [("african", self.african), ("asian", self.asian), ("caucasian", self.caucasian)];
        let sum: f32 = all.iter().map(|a| a.1).sum();
        all.map(|(n, a)| (n, if sum > 0.0 { a / sum } else { 1.0 / 3.0 }))
    }
}

impl Default for Human {
    fn default() -> Self {
        Human {
            name: "human".into(),
            group: None,
            assets: "makehuman".into(),
            gender: 0.5,
            age: 28.0,
            weight: 0.5,
            muscle: 0.5,
            height: 0.5,
            proportions: 0.7,
            ancestry: Ancestry::default(),
            targets: BTreeMap::new(),
            skin: None,
            clothes: vec!["male_casualsuit05".into(), "shoes04".into()],
            arms: 9.0,
            legs: 3.0,
            pose: BTreeMap::new(),
            smooth: 1,
            eyes: Look::default(),
            hair: Some(Hair::default()),
            brows: "eyebrow001".into(),
            lashes: 0.009,
        }
    }
}

impl Human {
    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        if ![self.gender, self.weight, self.muscle, self.height, self.proportions].into_iter().all(unit) {
            return Err(format!("{what}: gender, weight, muscle, height and proportions must be in 0..=1"));
        }
        if !(18.0..=90.0).contains(&self.age) {
            return Err(format!("{what}: age must be in 18..=90"));
        }
        if self.clothes.is_empty() {
            return Err(format!("{what}: clothes needs at least one piece"));
        }
        if [self.ancestry.african, self.ancestry.asian, self.ancestry.caucasian].iter().any(|&a| a < 0.0) {
            return Err(format!("{what}: ancestry must be 0 or more"));
        }
        if self.smooth > 3 || !(0.0..=0.03).contains(&self.lashes) || self.name.is_empty() {
            return Err(format!("{what}: smooth must be in 0..=3, lashes in 0..=0.03 and name not empty"));
        }
        self.eyes.check(&format!("{what} eyes"))?;
        self.hair.as_ref().map_or(Ok(()), |h| h.check(&format!("{what} hair")))
    }

    /// MakeHuman's shape files that make this body, and the share of each.
    fn shapes(&self) -> Vec<(String, f32)> {
        // Young is 25; from there on age mixes in the old body.
        let old = ((self.age - 25.0) / 65.0).clamp(0.0, 1.0);
        let genders = [("female", 1.0 - self.gender), ("male", self.gender)];
        let ages = [("young", 1.0 - old), ("old", old)];
        let around = |v: f32| {
            let (lo, hi) = ((1.0 - 2.0 * v).max(0.0), (2.0 * v - 1.0).max(0.0));
            [("min", lo), ("average", 1.0 - lo - hi), ("max", hi)]
        };
        let ends = |v: f32| [((1.0 - 2.0 * v).max(0.0), 0), ((2.0 * v - 1.0).max(0.0), 1)];
        let mut out = Vec::new();
        for (g, wg) in genders {
            for (a, wa) in ages {
                let w = wg * wa;
                for (r, wr) in self.ancestry.shares() {
                    out.push((format!("macrodetails/{r}-{g}-{a}"), w * wr));
                }
                for (m, wm) in around(self.muscle) {
                    for (f, wf) in around(self.weight) {
                        let (w, body) = (w * wm * wf, format!("{g}-{a}-{m}muscle-{f}weight"));
                        out.push((format!("macrodetails/universal-{body}"), w));
                        for (wh, end) in ends(self.height) {
                            out.push((format!("macrodetails/height/{body}-{}height", ["min", "max"][end]), w * wh));
                        }
                        for (wp, end) in ends(self.proportions) {
                            out.push((format!("macrodetails/proportions/{body}-{}proportions", ["uncommon", "ideal"][end]), w * wp));
                        }
                    }
                }
            }
        }
        out.retain(|s| s.1 > 0.0);
        out
    }

    /// The folder in `skins/` that fits.
    fn skin(&self) -> String {
        self.skin.clone().unwrap_or_else(|| {
            let age = if self.age < 40.0 { "young" } else if self.age < 65.0 { "middleage" } else { "old" };
            let from = self.ancestry.shares().into_iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or("caucasian", |a| a.0);
            format!("{age}_{from}_{}", if self.gender < 0.5 { "female" } else { "male" })
        })
    }
}

/// MakeHuman's decimetres with Y up, facing Z, to metres with Z up, facing -Y.
fn turned(v: V3) -> V3 {
    [0.1 * v[0], -0.1 * v[2], 0.1 * v[1]]
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e} (`tools/makehuman/fetch.sh` downloads MakeHuman's files)", path.display()))
}

fn numbers<T: std::str::FromStr>(line: &str) -> Vec<T> {
    line.split_whitespace().map_while(|w| w.parse().ok()).collect()
}

/// A face with three or four corners.
#[derive(Clone, Copy)]
struct Face {
    v: [u32; 4],
    uv: [[f32; 2]; 4],
    n: usize,
    shown: bool,
}

/// A mesh as the files have it: corners shared between faces.
#[derive(Default)]
struct Cage {
    /// Where each corner is at rest, and posed.
    rest: Vec<V3>,
    now: Vec<V3>,
    faces: Vec<Face>,
}

/// The corners and faces of an `.obj`, and the corners used in each of its groups.
struct Obj {
    pos: Vec<V3>,
    faces: Vec<Face>,
    groups: HashMap<String, Vec<u32>>,
}

/// Read an `.obj`, keeping the faces of the groups that `keep` wants.
fn obj(path: &Path, keep: impl Fn(&str) -> bool) -> Result<Obj, String> {
    let text = read(path)?;
    let (mut pos, mut uvs, mut faces) = (Vec::new(), Vec::<[f32; 2]>::new(), Vec::new());
    let mut groups: HashMap<String, Vec<u32>> = HashMap::new();
    let mut group = String::new();
    for (nr, line) in text.lines().enumerate() {
        let bad = || format!("{}:{}: not understood", path.display(), nr + 1);
        let Some((word, rest)) = line.trim().split_once(char::is_whitespace) else { continue };
        match word {
            "v" => match numbers::<f32>(rest)[..] {
                [x, y, z, ..] => pos.push([x, y, z]),
                _ => return Err(bad()),
            },
            "vt" => match numbers::<f32>(rest)[..] {
                [u, v, ..] => uvs.push([u, v]),
                _ => return Err(bad()),
            },
            "g" => group = rest.trim().to_string(),
            "f" => {
                let mut f = Face { v: [0; 4], uv: [[0.0; 2]; 4], n: 0, shown: true };
                for c in rest.split_whitespace() {
                    let mut at = c.split('/').map(|i| i.parse::<usize>().ok().and_then(|i| i.checked_sub(1)));
                    let v = at.next().flatten().filter(|&v| v < pos.len()).ok_or_else(bad)?;
                    if f.n == 4 {
                        return Err(bad());
                    }
                    f.v[f.n] = v as u32;
                    f.uv[f.n] = at.next().flatten().and_then(|t| uvs.get(t)).copied().unwrap_or_default();
                    f.n += 1;
                }
                if f.n < 3 {
                    return Err(bad());
                }
                groups.entry(group.clone()).or_default().extend(&f.v[..f.n]);
                if keep(&group) {
                    faces.push(f);
                }
            }
            _ => {}
        }
    }
    for g in groups.values_mut() {
        g.sort_unstable();
        g.dedup();
    }
    Ok(Obj { pos, faces, groups })
}

/// Move the corners `pos` by a share of a shape file.
fn shape(pos: &mut [V3], path: &Path, share: f32) -> Result<(), String> {
    for line in read(path)?.lines().filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty()) {
        let v = numbers::<f32>(line);
        let [i, x, y, z] = v[..] else { return Err(format!("{}: `{line}` is not a corner and its move", path.display())) };
        if let Some(p) = pos.get_mut(i as usize) {
            *p = add(*p, scale([x, y, z], share));
        }
    }
    Ok(())
}

/// Clothing or teeth, fitted to a body: `.mhclo`.
struct Fitted {
    obj: PathBuf,
    material: Option<PathBuf>,
    /// Per corner: three corners of the body, their weights, and the way off them.
    on: Vec<([u32; 3], [f32; 3], V3)>,
    /// Per axis: two corners of the body whose distance the ways off were measured at.
    size: [Option<(usize, usize, f32)>; 3],
    /// Corners of the body that it hides.
    hides: Vec<(u32, u32)>,
}

impl Fitted {
    /// The one `.mhclo` in `dir`.
    fn find(dir: &Path) -> Result<Fitted, String> {
        let fail = |e: String| format!("{}: {e} (`tools/makehuman/fetch.sh` downloads MakeHuman's files)", dir.display());
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).map_err(|e| fail(e.to_string()))?.flatten().map(|f| f.path()).collect();
        files.sort();
        let path = files.iter().find(|p| p.extension().is_some_and(|e| e == "mhclo")).ok_or_else(|| fail("no .mhclo file".into()))?;
        let text = read(path)?;
        let mut out = Fitted { obj: PathBuf::new(), material: None, on: Vec::new(), size: [None; 3], hides: Vec::new() };
        let mut hiding = false;
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let Some(word) = words.next().filter(|w| !w.starts_with('#')) else { continue };
            let rest: Vec<&str> = words.collect();
            let axis = ["x_scale", "y_scale", "z_scale"].iter().position(|a| *a == word);
            match (word, axis) {
                ("obj_file", _) => out.obj = dir.join(rest.join(" ")),
                ("material", _) => out.material = Some(dir.join(rest.join(" "))),
                ("delete_verts", _) => hiding = true,
                (_, Some(k)) => {
                    if let [a, b, d] = numbers::<f32>(&rest.join(" "))[..] {
                        out.size[k] = Some((a as usize, b as usize, d));
                    }
                }
                _ if hiding => {
                    let all: Vec<&str> = line.split_whitespace().collect();
                    let mut i = 0;
                    while let Some(a) = all.get(i).and_then(|a| a.parse().ok()) {
                        let to = if all.get(i + 1) == Some(&"-") { all.get(i + 2).and_then(|b| b.parse().ok()) } else { None };
                        out.hides.push((a, to.unwrap_or(a)));
                        i += if to.is_some() { 3 } else { 1 };
                    }
                }
                _ if word.starts_with(|c: char| c.is_ascii_digit()) => match numbers::<f32>(line)[..] {
                    [a, b, c, u, v, w, x, y, z] => out.on.push(([a as u32, b as u32, c as u32], [u, v, w], [x, y, z])),
                    [a] => out.on.push(([a as u32; 3], [1.0, 0.0, 0.0], [0.0; 3])),
                    _ => return Err(format!("{}: `{line}` is not a corner's place", path.display())),
                },
                _ => {}
            }
        }
        Ok(out)
    }

    /// Its corners on a body.
    fn wear(&self, body: &[V3]) -> Result<Vec<V3>, String> {
        let at = |i: usize| body.get(i).copied().ok_or_else(|| format!("{}: made for another body", self.obj.display()));
        let mut size = [1.0; 3];
        for (k, s) in self.size.iter().enumerate() {
            if let Some((a, b, d)) = *s {
                size[k] = (at(a)?[k] - at(b)?[k]).abs() / d.max(1e-6);
            }
        }
        self.on
            .iter()
            .map(|(v, w, off)| {
                let mut p = [off[0] * size[0], off[1] * size[1], off[2] * size[2]];
                for k in 0..3 {
                    p = add(p, scale(at(v[k] as usize)?, w[k]));
                }
                Ok(p)
            })
            .collect()
    }
}

/// What a `.mhmat` says about a material, as a [`Mat`].
fn material(name: String, path: Option<&Path>, looks: &str) -> Result<Mat, String> {
    let mut mat = Mat {
        name,
        base: [1.0; 3],
        alpha: 1.0,
        metallic: 0.0,
        roughness: 0.8,
        emissive: [0.0; 3],
        emissive_strength: 1.0,
        emissive_map: None,
        double_sided: false,
        maps: None,
        procedural: None,
        relief: None,
        tiles: Vec::new(),
        fade: None,
        wear: None, contours: None,
        alpha_mode: crate::AlphaMode::Opaque,
        transmission: 0.0,
        ior: 1.5,
        flesh: None,
        fuzz: None,
    };
    let Some(path) = path else { return Ok(mat) };
    let text = read(path)?;
    let dir = path.parent().unwrap_or(Path::new(""));
    let get = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.trim().split_once(char::is_whitespace)?;
            (k.eq_ignore_ascii_case(key)).then(|| v.trim())
        })
    };
    let cut = get("transparent").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    if let Some(shine) = get("shininess").and_then(|s| s.parse::<f32>().ok()) {
        mat.roughness = 1.0 - 0.7 * shine.clamp(0.0, 1.0);
    }
    let file = |key: &str| get(key).map(|f| dir.join(f)).filter(|p| p.exists());
    if let Some(base) = file("diffuseTexture") {
        let maps = crate::tex::PbrMaps::files(&base, file("normalmapTexture").as_deref(), file("aomapTexture").as_deref(), cut)?;
        if maps.alpha.is_some() {
            mat.alpha_mode = crate::AlphaMode::Mask(0.5);
            mat.double_sided = true;
        }
        mat.maps = Some(Arc::new(maps));
    } else if let Some([r, g, b]) = get("diffuseColor").map(numbers::<f32>).and_then(|c| <[f32; 3]>::try_from(c).ok()) {
        mat.base = [r, g, b].map(crate::srgb_to_linear);
    } else {
        return Err(format!("{}: no colour or image for {looks}", path.display()));
    }
    Ok(mat)
}

/// MakeHuman's skeleton in one body: a turn per bone, and which bones move each corner.
struct Frame {
    moves: Vec<Xform>,
    names: HashMap<String, usize>,
    /// Per corner of the body: bones and their shares.
    held: Vec<Vec<(u16, f32)>>,
}

impl Frame {
    /// The skeleton in the body `pos` (Sculta's axes), with the turn that `pose` gives each bone.
    /// It can ask how many degrees a bone, by name, leans outwards from straight down at rest.
    fn new(assets: &Path, pos: &[V3], pose: impl Fn(&str, &dyn Fn(&str) -> f32) -> V3) -> Result<Frame, String> {
        let json = |name: &str| -> Result<serde_json::Value, String> {
            let path = assets.join("rigs").join(name);
            serde_json::from_str(&read(&path)?).map_err(|e| format!("{}: {e}", path.display()))
        };
        let rig = json("default.mhskel")?;
        let joint = |v: &serde_json::Value| -> V3 {
            let on: Vec<V3> = v.as_str().and_then(|n| rig["joints"][n].as_array()).into_iter().flatten().filter_map(|i| pos.get(i.as_u64()? as usize)).copied().collect();
            scale(on.iter().fold([0.0; 3], |a, &p| add(a, p)), 1.0 / on.len().max(1) as f32)
        };
        let bones: Vec<(&String, &serde_json::Value)> = rig["bones"].as_object().into_iter().flatten().collect();
        let names: HashMap<String, usize> = bones.iter().enumerate().map(|(i, b)| (b.0.clone(), i)).collect();
        let leans = |name: &str| {
            let b = &rig["bones"][name];
            let (head, tail) = (joint(&b["head"]), joint(&b["tail"]));
            ((tail[0] - head[0]) * head[0].signum()).atan2(head[2] - tail[2]).to_degrees()
        };
        let own: Vec<Xform> = bones
            .iter()
            .map(|(name, b)| {
                let head = joint(&b["head"]);
                let turn = Xform::from_euler_deg([0.0; 3], pose(name, &leans), 1.0);
                Xform { t: sub(head, turn.dir(head)), ..turn }
            })
            .collect();
        let moves = (0..bones.len())
            .map(|i| {
                let (mut all, mut at) = (own[i], i);
                // Files are not to be trusted to have no loops.
                for _ in 0..bones.len() {
                    let Some(&up) = bones[at].1["parent"].as_str().and_then(|p| names.get(p)) else { break };
                    all = compose(&own[up], &all);
                    at = up;
                }
                all
            })
            .collect();
        let mut held = vec![Vec::new(); pos.len()];
        for (bone, on) in json("default_weights.mhw")?["weights"].as_object().into_iter().flatten() {
            let Some(&b) = names.get(bone) else { continue };
            for w in on.as_array().into_iter().flatten() {
                if let (Some(v), Some(w)) = (w[0].as_u64(), w[1].as_f64()) {
                    if let Some(h) = held.get_mut(v as usize) {
                        h.push((b as u16, w as f32));
                    }
                }
            }
        }
        Ok(Frame { moves, names, held })
    }

    fn bone(&self, name: &str) -> Xform {
        self.names.get(name).map_or(Xform::IDENTITY, |&i| self.moves[i])
    }

    /// `p`, moved by the bones that hold the body's corners `on`, by their weights.
    fn carry(&self, p: V3, on: &[(u32, f32)]) -> V3 {
        let (mut out, mut all) = ([0.0; 3], 0.0);
        for &(v, share) in on {
            for &(b, w) in self.held.get(v as usize).into_iter().flatten() {
                out = add(out, scale(self.moves[b as usize].point(p), w * share));
                all += w * share;
            }
        }
        if all > 1e-6 { scale(out, 1.0 / all) } else { p }
    }
}

/// Smooth a mesh once, into four faces for every one with four corners (Catmull and Clark 1978).
fn smoothed(c: &Cage) -> Cage {
    type Both = [V3; 2];
    let old = c.rest.len();
    let at = |i: u32| -> Both { [c.rest[i as usize], c.now[i as usize]] };
    let plus = |a: Both, b: Both, k: f32| -> Both { [add(a[0], scale(b[0], k)), add(a[1], scale(b[1], k))] };
    let none: Both = [[0.0; 3]; 2];
    let centres: Vec<Both> = c.faces.iter().map(|f| f.v[..f.n].iter().fold(none, |a, &v| plus(a, at(v), 1.0 / f.n as f32))).collect();
    // Edges, each with its faces.
    let mut edges: HashMap<(u32, u32), usize> = HashMap::new();
    let mut ends: Vec<((u32, u32), Vec<usize>)> = Vec::new();
    let key = |a: u32, b: u32| (a.min(b), a.max(b));
    for (fi, f) in c.faces.iter().enumerate() {
        for i in 0..f.n {
            let k = key(f.v[i], f.v[(i + 1) % f.n]);
            let e = *edges.entry(k).or_insert_with(|| {
                ends.push((k, Vec::new()));
                ends.len() - 1
            });
            ends[e].1.push(fi);
        }
    }
    let mids: Vec<Both> = ends
        .iter()
        .map(|((a, b), on)| {
            let half = plus(plus(none, at(*a), 0.5), at(*b), 0.5);
            match on[..] {
                [f, g] => plus(plus(plus(none, half, 0.5), centres[f], 0.25), centres[g], 0.25),
                _ => half,
            }
        })
        .collect();
    // Per old corner: sums over its faces and edges, and over its open edges.
    let mut round = vec![(none, 0.0f32, none, 0.0f32, none, 0.0f32); old];
    for (f, centre) in c.faces.iter().zip(&centres) {
        for &v in &f.v[..f.n] {
            let r = &mut round[v as usize];
            (r.0, r.1) = (plus(r.0, *centre, 1.0), r.1 + 1.0);
        }
    }
    for ((a, b), on) in &ends {
        let half = plus(plus(none, at(*a), 0.5), at(*b), 0.5);
        for v in [*a, *b] {
            let r = &mut round[v as usize];
            (r.2, r.3) = (plus(r.2, half, 1.0), r.3 + 1.0);
            if on.len() != 2 {
                (r.4, r.5) = (plus(r.4, half, 1.0), r.5 + 1.0);
            }
        }
    }
    let moved = round.iter().enumerate().map(|(v, &(faces, nf, edges, ne, open, no))| {
        let p = at(v as u32);
        if nf == 0.0 {
            p
        } else if no == 2.0 {
            plus(plus(none, p, 0.5), open, 0.25)
        } else if no > 0.0 || nf < 3.0 {
            p
        } else {
            plus(plus(plus(none, faces, 1.0 / (nf * nf)), edges, 2.0 / (ne * nf)), p, (nf - 3.0) / nf)
        }
    });
    let all: Vec<Both> = moved.chain(mids).chain(centres.iter().copied()).collect();
    let mut faces = Vec::with_capacity(4 * c.faces.len());
    let first_centre = old + ends.len();
    for (fi, f) in c.faces.iter().enumerate() {
        let n = f.n;
        let half = |a: [f32; 2], b: [f32; 2]| [0.5 * (a[0] + b[0]), 0.5 * (a[1] + b[1])];
        let mid_uv = [0, 1].map(|k| f.uv[..n].iter().map(|t| t[k]).sum::<f32>() / n as f32);
        let edge = |i: usize| (old + edges[&key(f.v[i % n], f.v[(i + 1) % n])]) as u32;
        for i in 0..n {
            let before = (i + n - 1) % n;
            faces.push(Face {
                v: [f.v[i], edge(i), (first_centre + fi) as u32, edge(before)],
                uv: [f.uv[i], half(f.uv[i], f.uv[(i + 1) % n]), mid_uv, half(f.uv[before], f.uv[i])],
                n: 4,
                shown: f.shown,
            });
        }
    }
    Cage { rest: all.iter().map(|b| b[0]).collect(), now: all.iter().map(|b| b[1]).collect(), faces }
}

/// A mesh as a part, with smooth normals.
fn part(name: String, group: Option<String>, c: &Cage, mat: u32) -> Part {
    let mut nrm = vec![[0.0; 3]; c.now.len()];
    for f in &c.faces {
        let p = |i: usize| c.now[f.v[i] as usize];
        // The cross product of the diagonals: the normal, as long as the face is large.
        let n = if f.n == 4 { cross(sub(p(2), p(0)), sub(p(3), p(1))) } else { cross(sub(p(1), p(0)), sub(p(2), p(0))) };
        for &v in &f.v[..f.n] {
            nrm[v as usize] = add(nrm[v as usize], n);
        }
    }
    let nrm: Vec<V3> = nrm.into_iter().map(norm).collect();
    let (mut pos, mut corner, mut uv, mut rest) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for f in c.faces.iter().filter(|f| f.shown) {
        for t in [[0, 1, 2], [0, 2, 3]].iter().take(f.n - 2) {
            let v = t.map(|i| f.v[i] as usize);
            if len(cross(sub(c.now[v[1]], c.now[v[0]]), sub(c.now[v[2]], c.now[v[0]]))) < 1e-14 {
                continue;
            }
            for i in t {
                let v = f.v[*i] as usize;
                pos.push(c.now[v]);
                corner.push(nrm[v]);
                rest.push(c.rest[v]);
                uv.push(f.uv[*i]);
            }
        }
    }
    finished(Part { name, group, pos, nrm: corner, uv, rest: Some(Arc::new(rest)), ..Part::default() }, mat)
}

/// Fill in what follows from a part's corners.
fn finished(mut p: Part, mat: u32) -> Part {
    let n = p.pos.len() / 3;
    p.tri_mat = vec![mat; n];
    (p.tan, p.tan_w, p.uv_density) = (vec![[1.0, 0.0, 0.0]; n], vec![1.0; n], vec![0.0; n]);
    crate::refresh(&mut p);
    p
}

/// A ball with its poles along Z.
pub(crate) fn ball(centre: V3, radius: f32) -> (Vec<V3>, Vec<V3>, Vec<[f32; 2]>) {
    const AROUND: usize = 64;
    const DOWN: usize = 32;
    let at = |i: usize, j: usize| {
        let (sa, ca) = (std::f32::consts::TAU * (i % AROUND) as f32 / AROUND as f32).sin_cos();
        let (sb, cb) = (std::f32::consts::PI * j as f32 / DOWN as f32).sin_cos();
        if j == 0 || j == DOWN { [0.0, 0.0, cb] } else { [sb * ca, sb * sa, cb] }
    };
    let (mut pos, mut nrm) = (Vec::new(), Vec::new());
    for j in 0..DOWN {
        for i in 0..AROUND {
            let [a, b, c, d] = [at(i, j), at(i, j + 1), at(i + 1, j + 1), at(i + 1, j)];
            for t in [[a, b, c], [a, c, d]] {
                if len(cross(sub(t[1], t[0]), sub(t[2], t[0]))) > 1e-6 {
                    for n in t {
                        nrm.push(n);
                        pos.push(add(centre, scale(n, radius)));
                    }
                }
            }
        }
    }
    let uv = vec![[0.0; 2]; pos.len()];
    (pos, nrm, uv)
}

/// What is put on a person once all parts have their final places.
pub(crate) struct Finish {
    /// Middle of the head, at rest and posed, and the head's turn.
    head: [V3; 2],
    turn: Xform,
    /// From the middle of the eyes to the crown.
    size: f32,
    /// The middle of each eye.
    eyes: [V3; 2],
    lashes: Vec<Root>,
    brows: Option<(Part, Arc<crate::tex::PbrMaps>)>,
}

/// Make a person and add their parts and materials to the scene.
pub(crate) fn load(scene: &mut Scene, who: &Human, root: &Path) -> Result<Finish, String> {
    let assets = root.join(&who.assets);
    let base = obj(&assets.join("3dobjs/base.obj"), |g| g == "body")?;
    let mut body = base.pos.clone();
    for (name, share) in who.shapes() {
        shape(&mut body, &assets.join(format!("targets/{name}.target")), share)?;
    }
    // Expressions come with the pose: they stretch the skin.
    let mut face = Vec::new();
    for (name, &share) in &who.targets {
        let path = assets.join(format!("targets/{name}.target"));
        if name.starts_with("expression/") {
            face.push((path, share));
        } else {
            shape(&mut body, &path, share)?;
        }
    }
    let mut made_face = body.clone();
    for (path, share) in &face {
        shape(&mut made_face, path, *share)?;
    }
    let rest: Vec<V3> = body.iter().map(|&p| turned(p)).collect();

    let frame = Frame::new(&assets, &rest, |bone, leans| {
        let mut turn = who.pose.get(bone).copied().unwrap_or_default();
        let Some((part, side)) = bone.split_once('.') else { return turn };
        // The files have them stand with arms and legs apart. Let the arms hang, partly from the
        // shoulder, with a slight bend, set the feet closer together and curl the fingers.
        let of = |part: &str| leans(&format!("{part}.{side}"));
        let arm = of("upperarm01") - who.arms;
        let leg = of("upperleg02") - who.legs;
        let inwards = match part {
            "shoulder01" => 0.2 * arm,
            "upperarm01" => 0.8 * arm,
            "lowerarm01" => of("lowerarm01") - of("upperarm01") + 3.0,
            "wrist" => 0.7 * (of("wrist") - of("lowerarm01")),
            "upperleg01" => leg,
            // Feet stay flat on the ground.
            "foot" => -leg,
            _ if part.starts_with("finger") && !part.starts_with("finger1") => 14.0,
            _ => 0.0,
        };
        turn[1] += if side == "L" { inwards } else { -inwards };
        if part == "lowerarm01" {
            turn[0] -= 12.0;
        }
        turn
    })?;
    if let Some(b) = who.pose.keys().find(|b| !frame.names.contains_key(*b)) {
        return Err(format!("pose: MakeHuman's skeleton has no bone `{b}`"));
    }
    let mut now: Vec<V3> = made_face.iter().enumerate().map(|(i, &p)| frame.carry(turned(p), &[(i as u32, 1.0)])).collect();

    // What they wear, and what is in the mouth.
    struct Piece {
        name: String,
        fit: Fitted,
        cage: Cage,
    }
    let mut pieces = Vec::new();
    let worn = who.clothes.iter().map(|c| (c.clone(), assets.join("clothes").join(c)));
    let mouth = [("teeth", "teeth/teeth_base"), ("tongue", "tongue/tongue01")].map(|(n, d)| (n.to_string(), assets.join(d)));
    for (name, dir) in worn.chain(mouth) {
        let fit = Fitted::find(&dir)?;
        let faces = obj(&fit.obj, |_| true)?.faces;
        // Fitted to the body as it stands at rest, and moved as the skin below is.
        let (still, made) = (fit.wear(&body)?, fit.wear(&made_face)?);
        if faces.iter().any(|f| f.v[..f.n].iter().any(|&v| v as usize >= still.len())) {
            return Err(format!("{}: has corners that are not fitted to the body", fit.obj.display()));
        }
        let moved = made.iter().zip(&fit.on).map(|(&p, (v, w, _))| frame.carry(turned(p), &[0, 1, 2].map(|k| (v[k], w[k])))).collect();
        pieces.push(Piece { name, cage: Cage { rest: still.into_iter().map(turned).collect(), now: moved, faces }, fit });
    }

    // Stand on the ground.
    let faces = base.faces.iter().flat_map(|f| f.v[..f.n].iter().map(|&v| now[v as usize][2]));
    let ground = faces.chain(pieces.iter().flat_map(|p| p.cage.now.iter().map(|q| q[2]))).fold(f32::MAX, f32::min);
    for p in now.iter_mut().chain(pieces.iter_mut().flat_map(|p| p.cage.now.iter_mut())) {
        p[2] -= ground;
    }
    let lower = |p: V3| [p[0], p[1], p[2] - ground];
    // The way a bone's surroundings move, from the resting body to the one that stands.
    let on_ground = |bone: &str| {
        let x = frame.bone(bone);
        Xform { t: lower(x.t), ..x }
    };

    // Skin that clothes cover is left out: it would only stick through.
    let mut covered = vec![false; base.pos.len()];
    for p in &pieces {
        for &(a, b) in &p.fit.hides {
            for v in a..=b.min(covered.len() as u32 - 1) {
                covered[v as usize] = true;
            }
        }
    }
    let faces = base.faces.iter().map(|f| Face { shown: !f.v[..f.n].iter().all(|&v| covered[v as usize]), ..*f }).collect();
    let middle = |group: &str, of: &[V3]| {
        let on = base.groups.get(group).ok_or_else(|| format!("3dobjs/base.obj: no group `{group}`"))?;
        Ok::<V3, String>(scale(on.iter().fold([0.0; 3], |a, &v| add(a, of[v as usize])), 1.0 / on.len().max(1) as f32))
    };
    let mut eyes = [([0.0; 3], 0.0); 2];
    for (eye, side) in eyes.iter_mut().zip(["l", "r"]) {
        let on = base.groups.get(&format!("helper-{side}-eye")).ok_or("3dobjs/base.obj: no eyes")?;
        // The model's cornea stands out at the front: its width is the ball's.
        let (lo, hi) = on.iter().fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(rest[v as usize][0]), b.max(rest[v as usize][0])));
        *eye = (middle(&format!("joint-{side}-eye"), &rest)?, 0.5 * (hi - lo));
    }
    let crown = middle("joint-head-2", &rest)?;
    let look = scale(add(eyes[0].0, eyes[1].0), 0.5);
    let size = crown[2] - look[2];
    let centre = [0.0, look[1] + 0.8 * size, look[2] + 0.2 * size];
    let turn = on_ground("head");
    let lashes = lashes(who, &base.groups, &now, eyes.map(|e| turn.point(e.0)));

    let mut add_part = |name: &str, mat: Mat, p: Part| {
        scene.mats.push(mat);
        let mi = scene.mats.len() as u32 - 1;
        scene.parts.push(Arc::new(finished(Part { name: format!("{}.{name}", who.name), group: who.group.clone(), ..p }, mi)));
    };
    let skin = who.skin();
    let dir = assets.join("skins").join(&skin);
    let file = std::fs::read_dir(&dir).ok().into_iter().flatten().flatten().map(|f| f.path()).find(|p| p.extension().is_some_and(|e| e == "mhmat"));
    let file = file.ok_or_else(|| format!("{}: no such skin (`tools/makehuman/fetch.sh` downloads MakeHuman's files)", dir.display()))?;
    let mut mat = material(format!("{}.skin", who.name), Some(&file), "the skin")?;
    mat.flesh = Some(Arc::new(crate::flesh::Flesh::default()));
    let mut cage = Cage { rest, now, faces };
    for _ in 0..who.smooth {
        cage = smoothed(&cage);
    }
    add_part("body", mat, part(String::new(), None, &cage, 0));
    for (side, &(p, r)) in ["eye_l", "eye_r"].iter().zip(&eyes) {
        let mut mat = material(format!("{}.eye", who.name), None, "")?;
        (mat.roughness, mat.ior) = (0.03, who.eyes.ior);
        let (pos, nrm, uv) = ball(turn.point(p), r);
        add_part(side, mat, Part { pos, nrm, uv, ..Part::default() });
    }
    for p in pieces {
        let mat = material(format!("{}.{}", who.name, p.name), p.fit.material.as_deref(), &p.name)?;
        let mut cage = p.cage;
        for _ in 0..who.smooth {
            cage = smoothed(&cage);
        }
        add_part(&p.name, Mat { double_sided: true, ..mat }, part(String::new(), None, &cage, 0));
    }
    let brows = if who.brows.is_empty() {
        None
    } else {
        let fit = Fitted::find(&assets.join("eyebrows").join(&who.brows))?;
        let faces = obj(&fit.obj, |_| true)?.faces;
        let made = fit.wear(&made_face)?;
        let now: Vec<V3> = made.iter().zip(&fit.on).map(|(&p, (v, w, _))| lower(frame.carry(turned(p), &[0, 1, 2].map(|k| (v[k], w[k]))))).collect();
        let mat = material(String::new(), fit.material.as_deref(), "the eyebrows")?;
        mat.maps.map(|m| (part(String::new(), None, &Cage { rest: now.clone(), now, faces }, 0), m))
    };
    Ok(Finish { head: [centre, turn.point(centre)], turn, size, eyes: eyes.map(|e| turn.point(e.0)), lashes, brows })
}

/// Eyelashes along the edges of the lids, which the body marks with strips.
fn lashes(who: &Human, groups: &HashMap<String, Vec<u32>>, now: &[V3], eyes: [V3; 2]) -> Vec<Root> {
    let mut out = Vec::new();
    if who.lashes <= 0.0 {
        return out;
    }
    for (side, eye) in ["l", "r"].iter().zip(eyes) {
        for (strip, up, count, share) in [("1", -1.0, 90, 0.5), ("2", 1.0, 170, 1.0)] {
            let Some(on) = groups.get(&format!("helper-{side}-eyelashes-{strip}")) else { continue };
            // By how far along the lid: the strip's near edge is the lid's, its far edge shows the way.
            let mut on: Vec<(f32, f32, V3)> = on
                .iter()
                .map(|&v| {
                    let d = sub(now[v as usize], eye);
                    (d[0].atan2(up * d[2]), len(d), now[v as usize])
                })
                .collect();
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            let near = on.iter().map(|v| v.1).fold(f32::MAX, f32::min);
            let lid: Vec<_> = on.iter().filter(|v| v.1 < 1.09 * near).copied().collect();
            let tips: Vec<_> = on.iter().filter(|v| v.1 > 1.25 * near).copied().collect();
            let along = |line: &[(f32, f32, V3)], a: f32| {
                let i = line.partition_point(|v| v.0 < a).clamp(1, line.len() - 1);
                let (p, q) = (&line[i - 1], &line[i]);
                lerp(p.2, q.2, ((a - p.0) / (q.0 - p.0).max(1e-6)).clamp(0.0, 1.0))
            };
            if lid.len() < 2 || tips.len() < 2 {
                continue;
            }
            let (from, to) = (lid[0].0, lid[lid.len() - 1].0);
            for i in 0..count {
                let u = |k: u32| crate::sky::hash3(i, k as i32, up as i32, 77);
                let t = (i as f32 + 0.8 * u(0)) / count as f32;
                let a = from + (to - from) * (0.03 + 0.94 * t);
                let p = add(along(&lid, a), scale([u(1) - 0.5, u(2) - 0.5, u(3) - 0.5], 0.0006));
                let fan = norm(sub(along(&tips, a), p));
                let dir = norm(add(add(fan, [0.0, -0.5, 0.0]), scale([u(4) - 0.5, 0.0, u(5) - 0.5], 0.35)));
                // Shortest at the inner corner.
                let full = 0.55 + 0.45 * (std::f32::consts::PI * t).sin();
                let length = who.lashes * share * full * (0.7 + 0.3 * u(6));
                out.push(Root { p, n: [0.0, -1.0, 0.0], tri: 0, dir, pull: [0.0, 0.0, up * 0.9 / who.lashes], length });
            }
        }
    }
    out
}

/// How high above the middle of the head the hairline is, in degrees, by how far round from the
/// face it is.
fn hairline(round: f32) -> f32 {
    const LINE: [(f32, f32); 11] = [(0.0, 26.0), (20.0, 27.0), (38.0, 23.0), (50.0, 12.0), (60.0, 0.0), (72.0, -4.0), (88.0, 6.0), (104.0, 2.0), (118.0, -14.0), (140.0, -30.0), (180.0, -36.0)];
    let i = LINE.partition_point(|l| l.0 < round).clamp(1, LINE.len() - 1);
    let ((a, x), (b, y)) = (LINE[i - 1], LINE[i]);
    x + (y - x) * ((round - a) / (b - a)).clamp(0.0, 1.0)
}

/// Give a person their eyes and hair.
pub(crate) fn finish(scene: &mut Scene, who: &Human, f: &Finish) {
    let of = |name: &str| scene.parts.iter().position(|p| p.group == who.group && p.name == format!("{}.{name}", who.name));
    let eyes: Vec<Eye> = ["eye_l", "eye_r"]
        .iter()
        .zip(&f.eyes)
        .filter_map(|(n, &centre)| {
            let pi = of(n)?;
            let look = Look { forward: f.turn.dir(who.eyes.forward), ..who.eyes.clone() };
            Some(Eye::new(pi, &scene.parts[pi], &look, centre))
        })
        .collect();
    let Some(pi) = of("body") else {
        scene.eyes.extend(eyes);
        return;
    };
    let own = format!("{}.", who.name);
    let around = strands::body(&scene.parts, |p| p.group == who.group && p.name.starts_with(&own));
    let skin = Arc::clone(&scene.parts[pi]);
    let mut grooms = Vec::new();
    let tint = who.hair.clone().unwrap_or_default();
    if let Some(set) = &who.hair {
        let rest = skin.rest.as_deref().unwrap_or(&skin.pos);
        // 0 below the hairline, 1 well above it.
        let depth = |p: V3| {
            let d = scale(sub(p, f.head[0]), 1.0 / f.size);
            let round = d[0].abs().atan2(-d[1]).to_degrees();
            let ragged = 5.0 * (crate::sky::fbm(scale(p, 90.0), 2, 5) - 0.5);
            d[2].atan2(d[0].hypot(d[1])).to_degrees() - hairline(round) + ragged
        };
        let on: Vec<u32> = (0..skin.tri_mat.len() as u32).filter(|&t| len(sub(rest[3 * t as usize], f.head[0])) < 2.0 * f.size).collect();
        let spots = strands::scatter(&skin, &on, set.count, set.seed ^ 0x51ed, |t, w| smoothstep(-1.0, 6.0, depth(strands::mix(rest, t, w))));
        let comb = |p: V3, _: V3| {
            let v = f.turn.undo_dir(sub(p, f.head[1]));
            let side = ((v[0] - set.parting) / 0.006).clamp(-1.0, 1.0);
            let back = smoothstep(-0.02, 0.07, v[1]);
            f.turn.dir(lerp([side, 0.3 + 1.5 * set.swept, 0.0], [0.5 * side, 0.2, -1.0], back))
        };
        let mut roots = strands::combed(set, spots, comb);
        // Cut level: hair from lower down is shorter, as it has less far to hang.
        let top = f.head[1][2] + f.size;
        for r in &mut roots {
            r.length = (r.length - 0.85 * (top - r.p[2])).max(0.3 * r.length);
        }
        grooms.push(Groom::grow(set, pi, &skin, &roots, Some(&around)));
    }
    let small = Hair { pieces: 8, lock: 1, gather: 0.0, stray: 0.0, frizz: 0.03, curl: 0.0, uneven: 0.0, count: 1, width: 0.000_09, taper: 0.15, ..tint };
    if !f.lashes.is_empty() {
        let set = Hair { melanin: small.melanin.max(0.9), color: None, ..small.clone() };
        grooms.push(Groom::grow(&set, pi, &skin, &f.lashes, None));
    }
    if let Some((card, maps)) = &f.brows {
        let all: Vec<u32> = (0..card.tri_mat.len() as u32).collect();
        let density = |t: u32, w: [f32; 3]| {
            let k = 3 * t as usize;
            let uv = crate::mix_uv([card.uv[k], card.uv[k + 1], card.uv[k + 2]], w);
            maps.alpha.as_ref().map_or(1.0, |a| a.sample(uv, 0.0)[0])
        };
        let spots = strands::scatter(card, &all, 1500, 9, density);
        let far = card.hi[0] - f.head[1][0];
        let roots: Vec<Root> = spots
            .iter()
            .enumerate()
            .filter_map(|(i, &(p, _, _))| {
                // Onto the skin right behind.
                let back = f.turn.dir([0.0, 1.0, 0.0]);
                let from = sub(p, scale(back, 0.01));
                let h = around.closest(from, back, 0.03)?;
                let n = norm(scale(cross(h.tri.e1, h.tri.e2), 1.0));
                let n = if dot(n, back) > 0.0 { scale(n, -1.0) } else { n };
                let v = f.turn.undo_dir(sub(p, f.head[1]));
                let out = (v[0].abs() / far.max(1e-3)).clamp(0.0, 1.0);
                let u = |k: i32| crate::sky::hash3(i as i32, k, 3, 91) - 0.5;
                // Upwards by the nose, then outwards, then slightly down.
                let up = 1.5 * (1.0 - smoothstep(0.15, 0.45, out)) + 0.35 - 0.6 * smoothstep(0.55, 0.95, out);
                let way = f.turn.dir([v[0].signum() + 0.3 * u(0), 0.0, up + 0.4 * u(1)]);
                let flat = norm(sub(way, scale(n, dot(way, n))));
                let length = (0.0085 - 0.003 * out) * (0.8 + 0.4 * u(2));
                Some(Root { p: add(from, scale(back, h.t)), n, tri: 0, dir: norm(add(flat, scale(n, 0.28))), pull: scale(n, -40.0), length })
            })
            .collect();
        grooms.push(Groom::grow(&Hair { width: 0.000_07, ..small }, pi, &skin, &roots, None));
    }
    scene.eyes.extend(eyes);
    scene.grooms.extend(grooms.into_iter().map(Arc::new));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_is_mixed_from_shapes_that_add_up() {
        let who = Human { gender: 0.3, age: 50.0, weight: 0.8, muscle: 0.2, height: 0.9, ..Human::default() };
        let sum = |start: &str| who.shapes().iter().filter(|s| s.0.starts_with(start)).map(|s| s.1).sum::<f32>();
        assert!((sum("macrodetails/universal-") - 1.0).abs() < 1e-5);
        let heads: f32 = ["african", "asian", "caucasian"].iter().map(|r| sum(&format!("macrodetails/{r}"))).sum();
        assert!((heads - 1.0).abs() < 1e-5);
        assert!((sum("macrodetails/height/") - 0.8).abs() < 1e-5);
    }

    #[test]
    fn people_are_grown_up_and_dressed() {
        assert!(Human::default().check("x").is_ok());
        assert!(Human { age: 17.0, ..Human::default() }.check("x").is_err());
        assert!(Human { clothes: Vec::new(), ..Human::default() }.check("x").is_err());
    }

    #[test]
    fn a_smoothed_cube_is_rounder_and_closed() {
        let rest: Vec<V3> = (0..8).map(|i| [0, 1, 2].map(|k| if i >> k & 1 == 1 { 1.0 } else { -1.0 })).collect();
        let quads = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        let faces = quads.iter().map(|&v| Face { v, uv: [[0.0; 2]; 4], n: 4, shown: true }).collect();
        let c = smoothed(&Cage { now: rest.clone(), rest, faces });
        // 8 corners, 12 edges and 6 faces.
        assert_eq!((c.now.len(), c.faces.len()), (26, 24));
        assert!((len(c.now[0]) - 5.0 / 9.0 * 3f32.sqrt()).abs() < 1e-5, "{:?}", c.now[0]);
        let p = part("cube".into(), None, &c, 0);
        assert!(p.pos.iter().zip(&p.nrm).all(|(&p, &n)| dot(p, n) > 0.0), "normals point outwards");
    }

    #[test]
    fn clothes_follow_the_body_they_are_fitted_to() {
        let dir = std::env::temp_dir().join(format!("sculta_mhclo_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let file = "# cloth\nobj_file a.obj\nx_scale 0 1 2.0\nverts 0\n0 1 2 0.5 0.5 0 1.0 0 0.1\n2\n\ndelete_verts\n0 - 1 2\n";
        std::fs::write(dir.join("a.mhclo"), file).expect("written");
        let fit = Fitted::find(&dir);
        std::fs::remove_dir_all(&dir).expect("removed");
        let fit = fit.expect("it is read");
        assert_eq!(fit.hides, [(0, 1), (2, 2)]);
        // Twice as wide as the body it was made for, so the way off it is too.
        let on = fit.wear(&[[0.0; 3], [4.0, 0.0, 0.0], [0.0, 1.0, 0.0]]).expect("it fits");
        assert_eq!(on, [[4.0, 0.0, 0.1], [0.0, 1.0, 0.0]]);
    }
}
