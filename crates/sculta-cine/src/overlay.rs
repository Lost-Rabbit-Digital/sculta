//! Lines and labels laid over the finished picture: edges, cuts and paths of a set width in
//! pixels, and text fixed to a point or to the screen. Surfaces in front hide or fade them. Drawn
//! last, so glow, tone mapping, blur and grain leave them as they are.

use crate::keys::Fnv;
use crate::math::{add, cross, dot, lerp, len, norm, scale, sub, Xform, V3};
use crate::shot::{Scalar, Shot, Track};
use crate::{Canvas, Look, Part, Renderer, Scene, Sub, View};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;

/// Most planes one entry of `lines` may cut with.
const MAX_CUTS: usize = 1000;

/// Lines drawn over the picture. Exactly one of `edges`, `section` and `points` says which.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    /// The edges of parts whose name starts with this; `""` is every part.
    #[serde(default)]
    pub edges: Option<String>,
    /// Where parts cross a set of planes.
    #[serde(default)]
    pub section: Option<Section>,
    /// A path through these points, in metres, in `group`'s space if one is given.
    #[serde(default)]
    pub points: Vec<V3>,
    /// Join the last of `points` to the first.
    #[serde(default)]
    pub closed: bool,
    #[serde(default)]
    pub group: Option<String>,
    /// With `edges`: faces that meet at more than this many degrees have an edge.
    #[serde(default = "crease")]
    pub angle: f32,
    /// With `edges`: also draw where a rounded surface turns away from the camera.
    #[serde(default = "yes")]
    pub outline: bool,
    /// Pixels wide at any distance, constant or keyed.
    #[serde(default = "two")]
    pub width: Scalar,
    /// Display sRGB, constant or keyed.
    #[serde(default = "black")]
    pub color: Track,
    /// Opacity, constant or keyed.
    #[serde(default = "full")]
    pub alpha: Scalar,
    /// How much of each line's length is drawn, 0..=1, constant or keyed.
    #[serde(default = "full")]
    pub draw: Scalar,
    /// Pixels drawn and left out by turns; solid without it.
    #[serde(default)]
    pub dash: Option<[f32; 2]>,
    /// What is left of the opacity behind a surface, 0..=1.
    #[serde(default)]
    pub hidden: f32,
}

/// Planes across one axis that parts are cut with.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// Parts whose name starts with this; `""` is every part.
    pub of: String,
    pub axis: String,
    /// Where the planes are, in metres.
    #[serde(default)]
    pub at: Vec<f32>,
    /// Planes at every multiple of this many metres.
    #[serde(default)]
    pub every: Option<f32>,
    /// `object`: planes that turn and move with the model; `world`: planes that stand still.
    #[serde(default = "object")]
    pub space: String,
}

/// Text fixed to a point of the scene (`at`) or of the picture (`screen`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    /// One or more lines.
    pub text: String,
    /// A point in metres, in `group`'s space if one is given; constant or keyed.
    #[serde(default)]
    pub at: Option<Track>,
    #[serde(default)]
    pub group: Option<String>,
    /// A place in the picture: 0, 0 is its top left corner and 1, 1 its bottom right.
    #[serde(default)]
    pub screen: Option<[f32; 2]>,
    /// Pixels right and down from there to the near side of the text.
    #[serde(default)]
    pub offset: [f32; 2],
    /// Pixels per em, constant or keyed.
    #[serde(default = "text_size")]
    pub size: Scalar,
    #[serde(default = "black")]
    pub color: Track,
    #[serde(default = "full")]
    pub alpha: Scalar,
    /// `left`, `center` or `right`: how lines of text line up, and which side of a `screen` label is placed.
    #[serde(default = "left")]
    pub align: String,
    /// Width in pixels of a line from the point to the text; 0 is none.
    #[serde(default)]
    pub leader: f32,
    /// Display sRGB of a box behind the text.
    #[serde(default)]
    pub background: Option<V3>,
    /// What is left of the opacity when a surface is in front of the point, 0..=1.
    #[serde(default = "one")]
    pub hidden: f32,
}

fn crease() -> f32 {
    30.0
}
fn yes() -> bool {
    true
}
fn one() -> f32 {
    1.0
}
fn two() -> Scalar {
    Scalar::Const(2.0)
}
fn full() -> Scalar {
    Scalar::Const(1.0)
}
fn text_size() -> Scalar {
    Scalar::Const(28.0)
}
fn black() -> Track {
    Track::Const([0.0; 3])
}
fn object() -> String {
    "object".into()
}
fn left() -> String {
    "left".into()
}

impl Line {
    pub fn check(&self) -> Result<(), String> {
        let kinds = usize::from(self.edges.is_some()) + usize::from(self.section.is_some()) + usize::from(!self.points.is_empty());
        if kinds != 1 {
            return Err("needs exactly one of `edges`, `section` and `points`".into());
        }
        if self.points.len() == 1 {
            return Err("`points` needs two or more".into());
        }
        if self.group.is_some() && self.points.is_empty() {
            return Err("`group` goes with `points`; edges and sections follow their parts".into());
        }
        if self.width.values().any(|w| !(w > 0.0 && w <= 200.0)) {
            return Err("width must be above 0 and at most 200 pixels".into());
        }
        if self.dash.is_some_and(|d| d.iter().any(|&v| !(v >= 1.0 && v.is_finite()))) {
            return Err("dash is [drawn, left out], each 1 pixel or more".into());
        }
        if !(0.0..=1.0).contains(&self.hidden) || !(0.0..=180.0).contains(&self.angle) {
            return Err("hidden must be in 0..=1 and angle in 0..=180".into());
        }
        if let Some(s) = &self.section {
            if axis(&s.axis).is_none() || !matches!(s.space.as_str(), "object" | "world") {
                return Err("section needs an axis x|y|z and a space object|world".into());
            }
            if s.at.is_empty() == s.every.is_none() || s.at.len() > MAX_CUTS || s.every.is_some_and(|e| !(e > 0.0 && e.is_finite())) {
                return Err(format!("section needs either `at` (1 to {MAX_CUTS} places) or `every` (above 0)"));
            }
        }
        Ok(())
    }
}

impl Label {
    pub fn check(&self) -> Result<(), String> {
        if self.text.trim().is_empty() || self.text.chars().count() > 2000 {
            return Err("text must have 1 to 2000 characters".into());
        }
        if self.at.is_some() == self.screen.is_some() {
            return Err("needs either `at` or `screen`".into());
        }
        if self.size.values().any(|s| !(8.0..=1000.0).contains(&s)) {
            return Err("size must be 8 to 1000 pixels".into());
        }
        if !matches!(self.align.as_str(), "left" | "center" | "right") {
            return Err("align must be left|center|right".into());
        }
        if !(0.0..=1.0).contains(&self.hidden) || !(0.0..=200.0).contains(&self.leader) {
            return Err("hidden must be in 0..=1 and leader in 0..=200 pixels".into());
        }
        if cfg!(not(feature = "labels")) {
            return Err("this build of Sculta has no font for labels".into());
        }
        Ok(())
    }

    /// Where the lines of text line up: 0 left, 1 right.
    #[cfg(feature = "labels")]
    fn side(&self) -> f32 {
        match self.align.as_str() {
            "center" => 0.5,
            "right" => 1.0,
            _ => 0.0,
        }
    }
}

pub(crate) fn axis(name: &str) -> Option<usize> {
    ["x", "y", "z"].iter().position(|a| *a == name)
}

/// Each prefix that `lines` names must find a part.
pub(crate) fn check_parts(shot: &Shot, scene: &Scene) -> Result<(), String> {
    for (i, l) in shot.lines.iter().enumerate() {
        if let Some(of) = wanted(l).filter(|of| !scene.parts.iter().any(|p| p.name.starts_with(of))) {
            return Err(format!("lines[{i}]: no part's name starts with `{of}`"));
        }
    }
    Ok(())
}

fn wanted(l: &Line) -> Option<&str> {
    l.edges.as_deref().or(l.section.as_ref().map(|s| s.of.as_str()))
}

/// An edge of a part, with the normals of the faces on both sides.
pub(crate) struct Edge {
    ends: [V3; 2],
    faces: [V3; 2],
    /// Drawn from everywhere, not only where it is the outline.
    sharp: bool,
}

/// Per line, the parts it draws the edges of, with those edges.
pub(crate) type Wires = Vec<Vec<(usize, Arc<Vec<Edge>>)>>;

pub(crate) fn wires(shot: &Shot, scene: &Scene) -> Wires {
    let of = |l: &Line| match &l.edges {
        Some(e) => (0..scene.parts.len()).filter(|&i| scene.parts[i].name.starts_with(e.as_str())).map(|i| (i, Arc::new(part_edges(&scene.parts[i], l.angle)))).collect(),
        None => Vec::new(),
    };
    shot.lines.iter().map(of).collect()
}

/// The same with the edges of the parts that a clip has posed again.
pub(crate) fn rewire(old: &Wires, shot: &Shot, scene: &Scene) -> Wires {
    let again = |l: &Line, (i, e): &(usize, Arc<Vec<Edge>>)| {
        let posed = scene.posed.iter().any(|p| p.part == *i);
        (*i, if posed { Arc::new(part_edges(&scene.parts[*i], l.angle)) } else { Arc::clone(e) })
    };
    old.iter().zip(&shot.lines).map(|(w, l)| w.iter().map(|p| again(l, p)).collect()).collect()
}

/// A corner by its place, so corners split for their normals count as one.
type Place = [u32; 3];

fn place(p: V3) -> Place {
    p.map(|c| (c + 0.0).to_bits())
}

fn part_edges(part: &Part, angle: f32) -> Vec<Edge> {
    let least = angle.to_radians().cos();
    let mut index: HashMap<[Place; 2], usize> = HashMap::new();
    let mut edges: Vec<(Edge, usize)> = Vec::new();
    for c in part.pos.chunks_exact(3) {
        let n = cross(sub(c[1], c[0]), sub(c[2], c[0]));
        if dot(n, n) <= 0.0 {
            continue;
        }
        let n = norm(n);
        for (a, b) in [(c[0], c[1]), (c[1], c[2]), (c[2], c[0])] {
            let (ka, kb) = (place(a), place(b));
            let key = if ka < kb { [ka, kb] } else { [kb, ka] };
            let i = *index.entry(key).or_insert_with(|| {
                edges.push((Edge { ends: [a, b], faces: [n, n], sharp: true }, 0));
                edges.len() - 1
            });
            let (e, faces) = &mut edges[i];
            *faces += 1;
            // One face, or more than two: always an edge.
            e.sharp = *faces != 2 || dot(e.faces[0], n) < least;
            e.faces[1] = n;
        }
    }
    edges.into_iter().map(|(e, _)| e).collect()
}

/// Join segments end to end into runs, for dashes and drawing on. A run stops where other than two meet.
fn runs(segments: &[[V3; 2]]) -> Vec<Vec<V3>> {
    let mut at: HashMap<Place, Vec<usize>> = HashMap::new();
    for (i, s) in segments.iter().enumerate() {
        for p in s {
            at.entry(place(*p)).or_default().push(i);
        }
    }
    let mut used = vec![false; segments.len()];
    let mut out = Vec::new();
    let mut follow = |i: usize, from: usize, used: &mut Vec<bool>| {
        let mut run = vec![segments[i][from], segments[i][1 - from]];
        used[i] = true;
        while let Some(&end) = run.last() {
            let Some([a, b]) = at.get(&place(end)).map(Vec::as_slice) else { break };
            let Some(&next) = [a, b].into_iter().find(|&&k| !used[k]) else { break };
            used[next] = true;
            let [p, q] = segments[next];
            run.push(if place(p) == place(end) { q } else { p });
        }
        out.push(run);
    };
    let ends = |p: V3| at.get(&place(p)).map_or(0, Vec::len) != 2;
    for i in 0..segments.len() {
        if let Some(from) = (0..2).find(|&k| ends(segments[i][k])).filter(|_| !used[i]) {
            follow(i, from, &mut used);
        }
    }
    // What is left goes round.
    for i in 0..segments.len() {
        if !used[i] {
            follow(i, 0, &mut used);
        }
    }
    out
}

/// Where a part crosses the plane `axis = at`, in the space that `to` puts its corners in.
fn cut(part: &Part, axis: usize, at: f32, to: impl Fn(V3) -> V3, out: &mut Vec<[V3; 2]>) {
    for c in part.pos.chunks_exact(3) {
        let c = [to(c[0]), to(c[1]), to(c[2])];
        let above = c.map(|p| p[axis] >= at);
        if above[0] == above[1] && above[1] == above[2] {
            continue;
        }
        let mut hit = [[0.0; 3]; 2];
        let mut n = 0;
        for k in 0..3 {
            let (i, j) = (k, (k + 1) % 3);
            if above[i] != above[j] && n < 2 {
                // From below to above, so both faces at an edge find the same point.
                let (a, b) = if above[j] { (c[i], c[j]) } else { (c[j], c[i]) };
                hit[n] = lerp(a, b, (at - a[axis]) / (b[axis] - a[axis]));
                hit[n][axis] = at;
                n += 1;
            }
        }
        if place(hit[0]) != place(hit[1]) {
            out.push(hit);
        }
    }
}

fn cuts(s: &Section, r: &Renderer, now: &Sub, look: &Look) -> Result<Vec<Run>, String> {
    let Some(axis) = axis(&s.axis) else { return Ok(Vec::new()) };
    let world = s.space == "world";
    let mut out = Vec::new();
    for (pi, part) in r.scene.parts.iter().enumerate().filter(|(pi, p)| p.name.starts_with(&s.of) && now.xf[*pi].scale > 0.0 && look.alpha[*pi] > 0.0) {
        let xf = &now.xf[pi];
        let to = |p: V3| if world { xf.point(p) } else { p };
        let (lo, hi) = if world {
            let reach = part.radius * xf.scale;
            let mid = xf.point(part.center)[axis];
            (mid - reach, mid + reach)
        } else {
            (part.lo[axis], part.hi[axis])
        };
        let planes: Vec<f32> = match s.every {
            Some(e) => (0..=MAX_CUTS).map(|k| ((lo / e).ceil() + k as f32) * e).take_while(|&p| p <= hi).collect(),
            None => s.at.iter().copied().filter(|p| (lo..=hi).contains(p)).collect(),
        };
        // Past the limit the rest would be dropped without a word, so say so instead.
        if planes.len() > MAX_CUTS {
            return Err(format!("section every={} cuts `{}` more than {MAX_CUTS} times; use a larger `every`", s.every.unwrap_or(0.0), part.name));
        }
        for at in planes {
            let mut segments = Vec::new();
            cut(part, axis, at, to, &mut segments);
            let back = |run: Vec<V3>| if world { run } else { run.into_iter().map(|p| xf.point(p)).collect() };
            out.extend(runs(&segments).into_iter().map(|r| (look.alpha[pi], back(r))));
        }
    }
    Ok(out)
}

/// An opacity, and the points of a line in the world.
type Run = (f32, Vec<V3>);

/// How a line is drawn.
struct Pen {
    width: f32,
    dash: Option<[f32; 2]>,
    hidden: f32,
    alpha: f32,
}

/// The finished picture and how far away what it shows is.
struct Picture<'a> {
    w: usize,
    h: usize,
    inv_z: &'a [f32],
    view: &'a View,
}

impl Picture<'_> {
    /// A point of the scene as `[x, y, 1 / depth]`, if it is in front of the camera.
    fn project(&self, p: V3) -> Option<V3> {
        let v = self.view;
        let d = sub(p, v.eye);
        let z = dot(d, v.fwd);
        (z >= v.near).then(|| [v.cx + v.focal * dot(d, v.right) / z, v.cy - v.focal * dot(d, v.up) / z, 1.0 / z])
    }

    /// Whether nothing stands in front of a projected point. The farthest surface within a pixel
    /// counts, so an outline is not lost to the surface it belongs to.
    fn clear(&self, [x, y, iz]: V3) -> bool {
        let (x, y) = (x.floor() as i64, y.floor() as i64);
        let mut far = f32::MAX;
        for j in y - 1..=y + 1 {
            for i in x - 1..=x + 1 {
                if i >= 0 && j >= 0 && i < self.w as i64 && j < self.h as i64 {
                    far = far.min(self.inv_z[j as usize * self.w + i as usize]);
                }
            }
        }
        far == f32::MAX || iz >= far * 0.998
    }
}

/// How much one line covers each pixel, so where it crosses or meets itself it is not laid twice.
struct Mask {
    w: usize,
    h: usize,
    cover: Vec<f32>,
    rows: [usize; 2],
}

impl Mask {
    fn put(&mut self, x: usize, y: usize, c: f32) {
        let o = &mut self.cover[y * self.w + x];
        *o = o.max(c);
        self.rows = [self.rows[0].min(y), self.rows[1].max(y + 1)];
    }

    /// Lay `color` over the covered pixels and start anew.
    fn lay(&mut self, rgb: &mut [u8], color: V3, alpha: f32) {
        for i in self.rows[0].min(self.h) * self.w..self.rows[1] * self.w {
            let a = std::mem::take(&mut self.cover[i]) * alpha;
            if a > 0.0 {
                blend(&mut rgb[3 * i..3 * i + 3], color, a);
            }
        }
        self.rows = [self.h, 0];
    }

    /// The line from `a` to `b`, `start` pixels into its dashes.
    fn stroke(&mut self, pic: &Picture, [a, b]: [V3; 2], start: f32, pen: &Pen) {
        let &Pen { width, dash, hidden, alpha } = pen;
        let d = [b[0] - a[0], b[1] - a[1]];
        let long = d[0].hypot(d[1]);
        let u = if long > 1e-6 { [d[0] / long, d[1] / long] } else { [1.0, 0.0] };
        // Thinner than a pixel, a line gets fainter instead.
        let (half, faint) = (0.5 * width.max(1.0), width.min(1.0) * alpha);
        let r = half + 1.0;
        let clamp = |v: f32, n: usize| v.clamp(0.0, n as f32) as usize;
        for y in clamp(a[1].min(b[1]) - r, self.h)..clamp(a[1].max(b[1]) + r + 1.0, self.h) {
            let cy = y as f32 + 0.5;
            // The piece of the line within reach of this row.
            let (mut t0, mut t1) = (0.0, long);
            if u[1].abs() > 1e-6 {
                let (p, q) = ((cy - r - a[1]) / u[1], (cy + r - a[1]) / u[1]);
                (t0, t1) = (p.min(q).clamp(0.0, long), p.max(q).clamp(0.0, long));
            }
            let (x0, x1) = (a[0] + u[0] * t0, a[0] + u[0] * t1);
            for x in clamp(x0.min(x1) - r, self.w)..clamp(x0.max(x1) + r + 1.0, self.w) {
                let p = [x as f32 + 0.5 - a[0], cy - a[1]];
                let t = (p[0] * u[0] + p[1] * u[1]).clamp(0.0, long);
                let mut c = (half + 0.5 - (p[0] - u[0] * t).hypot(p[1] - u[1] * t)).clamp(0.0, 1.0) * faint;
                if let Some([on, off]) = dash {
                    let s = (start + t).rem_euclid(on + off);
                    // In the gap, the nearer dash.
                    let inside = if s <= on { s.min(on - s) } else { -(s - on).min(on + off - s) };
                    c *= (inside + 0.5).clamp(0.0, 1.0);
                }
                if c <= 0.0 {
                    continue;
                }
                if hidden < 1.0 {
                    let on_line = |t: f32| lerp(a, b, if long > 1e-6 { (t / long).clamp(0.0, 1.0) } else { 0.0 });
                    let clear = [-1.0, 0.0, 1.0].iter().filter(|&&o| pic.clear(on_line(t + o))).count() as f32 / 3.0;
                    c *= hidden + (1.0 - hidden) * clear;
                }
                self.put(x, y, c);
            }
        }
    }
}

fn blend(px: &mut [u8], color: V3, a: f32) {
    for (o, c) in px.iter_mut().zip(color) {
        *o = (f32::from(*o) + (c.clamp(0.0, 1.0) * 255.0 - f32::from(*o)) * a.clamp(0.0, 1.0) + 0.5) as u8;
    }
}

/// The first `share` of a run's length.
fn first_part(run: &mut Vec<V3>, share: f32) {
    let total: f32 = run.windows(2).map(|s| len(sub(s[1], s[0]))).sum();
    let mut left = total * share.max(0.0);
    for i in 1..run.len() {
        let l = len(sub(run[i], run[i - 1]));
        if l >= left {
            run[i] = lerp(run[i - 1], run[i], if l > 0.0 { left / l } else { 0.0 });
            run.truncate(i + 1);
            return;
        }
        left -= l;
    }
}

impl Renderer<'_> {
    /// Everything one entry of `lines` draws, as runs of points in the world.
    fn runs_of(&self, i: usize, line: &Line, now: &Sub, look: &Look) -> Result<Vec<Run>, String> {
        if let Some(s) = &line.section {
            return cuts(s, self, now, look);
        }
        if !line.points.is_empty() {
            let xf = line.group.as_ref().map_or(Xform::IDENTITY, |g| self.shot.group_xform(g, look.now));
            let mut run: Vec<V3> = line.points.iter().map(|&p| xf.point(p)).collect();
            if line.closed {
                run.push(run[0]);
            }
            return Ok(vec![(line.group.as_ref().map_or(1.0, |g| self.shot.group_alpha(g, look.now)), run)]);
        }
        let mut out = Vec::new();
        for (pi, edges) in self.wires.get(i).into_iter().flatten().filter(|(pi, _)| look.alpha[*pi] > 0.0) {
            let xf = &now.xf[*pi];
            if xf.scale <= 0.0 {
                continue;
            }
            let turned = |e: &Edge| {
                let ray = sub(now.view.eye, xf.point(e.ends[0]));
                (dot(xf.dir(e.faces[0]), ray) > 0.0) != (dot(xf.dir(e.faces[1]), ray) > 0.0)
            };
            let drawn: Vec<[V3; 2]> = edges.iter().filter(|e| e.sharp || line.outline && turned(e)).map(|e| e.ends).collect();
            out.extend(runs(&drawn).into_iter().map(|r| (look.alpha[*pi], r.into_iter().map(|p| xf.point(p)).collect())));
        }
        Ok(out)
    }

    /// Draw the shot's lines and labels over the finished pixels of a frame.
    pub(crate) fn overlay(&self, t: &mut Canvas, now: &Sub, look: &Look) -> Result<(), String> {
        let (shot, f) = (self.shot, look.now);
        if shot.lines.is_empty() && shot.labels.is_empty() {
            return Ok(());
        }
        let pic = Picture { w: t.w, h: t.h, inv_z: &t.inv_z, view: &now.view };
        let mut mask = Mask { w: t.w, h: t.h, cover: vec![0.0; t.w * t.h], rows: [t.h, 0] };
        for (i, line) in shot.lines.iter().enumerate() {
            let (alpha, share, width) = (line.alpha.at(f), line.draw.at(f), line.width.at(f));
            if alpha <= 0.0 || share <= 0.0 {
                continue;
            }
            for (seen, mut run) in self.runs_of(i, line, now, look)? {
                let pen = Pen { width, dash: line.dash, hidden: line.hidden, alpha: seen };
                first_part(&mut run, share);
                let mut along = 0.0;
                for s in run.windows(2) {
                    let Some([a, b]) = clip(&now.view, [s[0], s[1]]) else { continue };
                    let (Some(a), Some(b)) = (pic.project(a), pic.project(b)) else { continue };
                    mask.stroke(&pic, [a, b], along, &pen);
                    along += (b[0] - a[0]).hypot(b[1] - a[1]);
                }
            }
            mask.lay(&mut t.rgb, line.color.at(f), alpha);
        }
        for (i, l) in shot.labels.iter().enumerate() {
            let mut alpha = l.alpha.at(f) * l.group.as_ref().map_or(1.0, |g| shot.group_alpha(g, f));
            let anchor = match (&l.at, l.screen) {
                (Some(at), _) => {
                    let p = at.at(f);
                    let p = l.group.as_ref().map_or(p, |g| shot.group_xform(g, f).point(p));
                    let Some(p) = pic.project(p) else { continue };
                    if !pic.clear(p) {
                        alpha *= l.hidden;
                    }
                    p
                }
                (None, Some([x, y])) => [x * t.w as f32, y * t.h as f32, f32::MAX],
                (None, None) => continue,
            };
            if alpha > 0.0 {
                draw_label(l, anchor, f, alpha, &pic, &mut mask, &mut t.rgb).map_err(|e| format!("labels[{i}]: {e}"))?;
            }
        }
        Ok(())
    }

    /// Add what the lines and labels show at time `f` to a frame's key.
    pub(crate) fn overlay_key(&self, h: &mut Fnv, now: &Sub, look: &Look) {
        let shot = self.shot;
        if !shot.labels.is_empty() {
            h.text(&format!("{:?}", shot.labels));
        }
        for l in &shot.lines {
            h.text(&format!("{l:?}"));
            let Some(of) = wanted(l) else { continue };
            for (pi, _) in self.scene.parts.iter().enumerate().filter(|(_, p)| p.name.starts_with(of)) {
                let x = &now.xf[pi];
                h.u64(self.part_hash[pi]).floats(&[x.rot[0], x.rot[1], x.rot[2], x.t].concat()).floats(&[x.scale]);
                h.floats(&[look.alpha[pi]]);
            }
        }
        let groups = shot.lines.iter().map(|l| &l.group).chain(shot.labels.iter().map(|l| &l.group));
        for g in groups.flatten() {
            let x = shot.group_xform(g, look.now);
            h.floats(&[x.rot[0], x.rot[1], x.rot[2], x.t].concat()).floats(&[x.scale, shot.group_alpha(g, look.now)]);
        }
    }
}

/// The piece of a segment in front of the camera's near plane.
fn clip(view: &View, [a, b]: [V3; 2]) -> Option<[V3; 2]> {
    let near = view.near * 1.0001;
    let depth = |p: V3| dot(sub(p, view.eye), view.fwd) - near;
    let (da, db) = (depth(a), depth(b));
    let meet = || add(a, scale(sub(b, a), da / (da - db)));
    match (da >= 0.0, db >= 0.0) {
        (true, true) => Some([a, b]),
        (true, false) => Some([a, meet()]),
        (false, true) => Some([meet(), b]),
        (false, false) => None,
    }
}

#[cfg(not(feature = "labels"))]
fn draw_label(_: &Label, _: V3, _: f32, _: f32, _: &Picture, _: &mut Mask, _: &mut [u8]) -> Result<(), String> {
    Err("this build of Sculta has no font for labels".into())
}

#[cfg(feature = "labels")]
fn draw_label(l: &Label, anchor: V3, f: f32, alpha: f32, pic: &Picture, mask: &mut Mask, rgb: &mut [u8]) -> Result<(), String> {
    let text = sculta_core::lettering::text_image(&l.text, l.size.at(f), l.side())?;
    let (w, h) = (text.width as f32, text.height as f32);
    let near = [anchor[0] + l.offset[0], anchor[1] + l.offset[1]];
    // On a point, the side that faces it goes there; on the screen, the one it is aligned to.
    let (sx, sy) = match l.offset {
        _ if l.screen.is_some() => (l.side(), 0.0),
        [x, _] if x != 0.0 => (if x > 0.0 { 0.0 } else { 1.0 }, 0.5),
        [_, y] => (0.5, if y > 0.0 { 0.0 } else if y < 0.0 { 1.0 } else { 0.5 }),
    };
    let (left, top) = (near[0] - w * sx, near[1] - h * sy);
    let color = l.color.at(f);
    if l.leader > 0.0 {
        let pen = |width| Pen { width, dash: None, hidden: 1.0, alpha: 1.0 };
        let end = [near[0], near[1], f32::MAX];
        mask.stroke(pic, [[anchor[0], anchor[1], f32::MAX], end], 0.0, &pen(l.leader));
        let dot = [[anchor[0], anchor[1], f32::MAX]; 2];
        mask.stroke(pic, dot, 0.0, &pen(3.0 * l.leader));
        mask.lay(rgb, color, alpha);
    }
    let at = |x: i64, y: i64| if x < 0 || y < 0 || x >= i64::from(text.width) || y >= i64::from(text.height) { 0.0 } else { f32::from(text.coverage[y as usize * text.width as usize + x as usize]) / 255.0 };
    // Room around the text in its box.
    let room = if l.background.is_some() { 0.35 * l.size.at(f) } else { 0.0 };
    let (x0, x1, y0, y1) = (left - room, left + w + room, top - room, top + h + room);
    let rows = y0.floor().max(0.0) as usize..(y1.ceil().max(0.0) as usize).min(pic.h);
    let cols = x0.floor().max(0.0) as usize..(x1.ceil().max(0.0) as usize).min(pic.w);
    // Overlap of a pixel with a span: smooth sides on the box while it moves.
    let over = |p: usize, a: f32, b: f32| ((p as f32 + 1.0).min(b) - (p as f32).max(a)).clamp(0.0, 1.0);
    for y in rows {
        for x in cols.clone() {
            let px = &mut rgb[3 * (y * pic.w + x)..][..3];
            if let Some(back) = l.background {
                blend(px, back, alpha * over(x, x0, x1) * over(y, y0, y1));
            }
            // Between texels, so text on a moving point glides.
            let (u, v) = (x as f32 - left, y as f32 - top);
            let (i, j) = (u.floor(), v.floor());
            let (fu, fv, i, j) = (u - i, v - j, i as i64, j as i64);
            let c = (at(i, j) * (1.0 - fu) + at(i + 1, j) * fu) * (1.0 - fv) + (at(i, j + 1) * (1.0 - fu) + at(i + 1, j + 1) * fu) * fv;
            if c > 0.0 {
                blend(px, color, c * alpha);
            }
        }
    }
    Ok(())
}
