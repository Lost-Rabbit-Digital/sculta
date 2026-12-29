//! 2D drawings at full size: what a model looks like from a side, as lines, and cuts through it.
//!
//! A view holds the outer outline (exact mesh edges), the visible sharp edges, and the visible
//! contours of round surfaces. Contours run where the smoothed surface turns away from the viewer,
//! so a dense sculpt gives a few clean lines and not its triangles.

use crate::math::Vec3;
use crate::mesh::PolyMesh;
use crate::sdf::par_map;
use crate::units::Unit;
use std::collections::HashMap;
use std::fmt::Write as _;

type P2 = [f64; 2];

/// Edges between faces that meet at more than this angle are drawn.
const SHARP_DEG: f64 = 30.0;
/// A mesh with more triangles is taken for a sculpt: its facets are noise and not shape, so the
/// lines come from a depth map.
const DENSE: usize = 50_000;
/// Cells along the longer side of that map.
const MAP: f64 = 1600.0;
/// Views on the `quad` sheet.
const SHEET: [&str; 4] = ["front", "top", "right", "iso"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    Outline,
    Edges,
    Cut,
    Dimensions,
}

impl Layer {
    pub const ALL: [Self; 4] = [Self::Outline, Self::Edges, Self::Cut, Self::Dimensions];

    pub fn name(self) -> &'static str {
        match self {
            Self::Outline => "OUTLINE",
            Self::Edges => "EDGES",
            Self::Cut => "CUT",
            Self::Dimensions => "DIMENSIONS",
        }
    }

    /// AutoCAD colour number: black/white, grey, red, blue.
    fn color(self) -> u8 {
        match self {
            Self::Outline => 7,
            Self::Edges => 8,
            Self::Cut => 1,
            Self::Dimensions => 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path2 {
    pub layer: Layer,
    pub points: Vec<P2>,
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub at: P2,
    pub height: f64,
    /// Degrees counterclockwise.
    pub turn: f64,
    pub text: String,
}

/// Lines and text in model units.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Drawing {
    pub paths: Vec<Path2>,
    pub labels: Vec<Label>,
}

impl Drawing {
    /// Lowest and highest corner of the paths on `layers`.
    pub fn bounds(&self, layers: &[Layer]) -> Option<(P2, P2)> {
        let mut b = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in self.paths.iter().filter(|p| layers.contains(&p.layer)).flat_map(|p| &p.points) {
            for i in 0..2 {
                b.0[i] = b.0[i].min(p[i]);
                b.1[i] = b.1[i].max(p[i]);
            }
        }
        (b.0[0] <= b.1[0]).then_some(b)
    }

    fn add(&mut self, mut other: Self, by: P2) {
        for p in other.paths.iter_mut().flat_map(|p| &mut p.points) {
            *p = [p[0] + by[0], p[1] + by[1]];
        }
        for l in &mut other.labels {
            l.at = [l.at[0] + by[0], l.at[1] + by[1]];
        }
        self.paths.append(&mut other.paths);
        self.labels.append(&mut other.labels);
    }

    /// Overall width below and height to the right, outside the drawing.
    fn dimension(&mut self, unit: Unit) {
        let Some((lo, hi)) = self.bounds(&[Layer::Outline, Layer::Edges, Layer::Cut]) else { return };
        let h = 0.03 * (hi[0] - lo[0]).hypot(hi[1] - lo[1]);
        let mut line = |points: Vec<P2>| self.paths.push(Path2 { layer: Layer::Dimensions, points, closed: false });
        let (y, x) = (lo[1] - 3.0 * h, hi[0] + 3.0 * h);
        line(vec![[lo[0], y], [hi[0], y]]);
        line(vec![[x, lo[1]], [x, hi[1]]]);
        for e in [lo[0], hi[0]] {
            line(vec![[e, lo[1] - h], [e, y - 0.5 * h]]);
            line(vec![[e - 0.4 * h, y - 0.4 * h], [e + 0.4 * h, y + 0.4 * h]]);
        }
        for e in [lo[1], hi[1]] {
            line(vec![[hi[0] + h, e], [x + 0.5 * h, e]]);
            line(vec![[x - 0.4 * h, e - 0.4 * h], [x + 0.4 * h, e + 0.4 * h]]);
        }
        let text = |v: f64| {
            let s = format!("{v:.3}");
            format!("{} {}", s.trim_end_matches('0').trim_end_matches('.'), unit.symbol())
        };
        self.labels.push(Label { at: [0.5 * (lo[0] + hi[0]), y - 1.8 * h], height: h, turn: 0.0, text: text(hi[0] - lo[0]) });
        self.labels.push(Label { at: [x + 1.8 * h, 0.5 * (lo[1] + hi[1])], height: h, turn: 90.0, text: text(hi[1] - lo[1]) });
    }
}

/// Right, up and the direction to the viewer.
fn frame(view: &str) -> Result<[Vec3; 3], String> {
    let v = Vec3::new;
    Ok(match view.trim().to_ascii_lowercase().as_str() {
        "front" => [Vec3::X, Vec3::Z, v(0.0, -1.0, 0.0)],
        "back" => [v(-1.0, 0.0, 0.0), Vec3::Z, Vec3::Y],
        "right" => [Vec3::Y, Vec3::Z, Vec3::X],
        "left" => [v(0.0, -1.0, 0.0), Vec3::Z, v(-1.0, 0.0, 0.0)],
        "top" => [Vec3::X, Vec3::Y, Vec3::Z],
        "bottom" => [Vec3::X, v(0.0, -1.0, 0.0), v(0.0, 0.0, -1.0)],
        "iso" => {
            let eye = v(1.0, -1.0, 0.78).normalized();
            let right = v(1.0, 1.0, 0.0).normalized();
            [right, eye.cross(right), eye]
        }
        other => return Err(format!("unknown view '{other}' (use front, back, left, right, top, bottom, iso, quad, or a list such as front,top)")),
    })
}

/// One view (`"front"`), several (`"front,top"`) or `"quad"`, on one sheet at full size. The top
/// view stands above the front and the side views beside it, lined up with it.
pub fn draw_views(mesh: &PolyMesh, views: &str, unit: Unit) -> Result<Drawing, String> {
    let names: Vec<String> = match views.trim().to_ascii_lowercase().as_str() {
        "quad" | "" => SHEET.map(String::from).to_vec(),
        v => v.split(',').map(|s| s.trim().to_string()).collect(),
    };
    let frames = names.iter().map(|n| frame(n)).collect::<Result<Vec<_>, _>>()?;
    let model = Model::new(mesh)?;
    let mut sheet = Drawing::default();
    let gap = 0.35 * mesh.aabb().size().len();
    // Views next to the front share its height; the rest go to the right, one after another.
    let front = names.iter().any(|n| n == "front");
    let mut next = 0.0;
    let mut order: Vec<usize> = (0..names.len()).collect();
    let rank = |n: &str| ["left", "front", "right", "back"].iter().position(|m| *m == n).unwrap_or(4);
    order.sort_by_key(|&i| rank(&names[i]));
    let mut front_top = None;
    let mut row = None;
    for i in order {
        let mut d = model.view(&frames[i]);
        let Some((lo, hi)) = d.bounds(&[Layer::Outline, Layer::Edges]) else { continue };
        if names[i] != "iso" {
            d.dimension(unit);
        }
        let name = names[i].as_str();
        let vertical = matches!(name, "front" | "back" | "left" | "right");
        let by = match (name, front_top) {
            ("top", Some((x, top))) if front => [x, top + gap - lo[1]],
            // Side views keep their own height, so they line up; others stand on the same floor.
            _ => {
                let y = if vertical { 0.0 } else { row.unwrap_or(0.0) - lo[1] };
                let x = next - lo[0];
                next += hi[0] - lo[0] + gap;
                [x, y]
            }
        };
        if vertical && row.is_none() {
            row = Some(lo[1]);
        }
        if name == "front" {
            front_top = Some((by[0], hi[1] + by[1]));
        }
        sheet.add(d, by);
    }
    if sheet.paths.is_empty() {
        return Err("nothing to draw".into());
    }
    Ok(sheet)
}

struct Edge {
    v: [u32; 2],
    /// Triangles on its sides; `u32::MAX` for none.
    t: [u32; 2],
    sharp: bool,
}

struct Model {
    verts: Vec<Vec3>,
    tris: Vec<[u32; 3]>,
    normals: Vec<Vec3>,
    /// Smoothed normal of each triangle corner; sharp edges are not smoothed over.
    corners: Vec<[Vec3; 3]>,
    edges: Vec<Edge>,
    size: f64,
}

impl Model {
    fn new(mesh: &PolyMesh) -> Result<Self, String> {
        let mut tris: Vec<[u32; 3]> = Vec::new();
        let mut face_of: Vec<u32> = Vec::new();
        for f in 0..mesh.faces.len() {
            for t in mesh.triangulate_face(f) {
                tris.push(t.map(|v| v as u32));
                face_of.push(f as u32);
            }
        }
        if tris.is_empty() {
            return Err("nothing to draw: the model has no faces".into());
        }
        let verts = mesh.verts.clone();
        let at = |v: u32| verts[v as usize];
        // Faces keep one normal, so slivers in a flat face do not make edges.
        let normals: Vec<Vec3> = face_of.iter().map(|&f| mesh.face_normal(f as usize)).collect();
        let mut sides: Vec<(u32, u32, u32)> = Vec::with_capacity(tris.len() * 3);
        for (i, t) in tris.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                sides.push((a.min(b), a.max(b), i as u32));
            }
        }
        sides.sort_unstable();
        let limit = SHARP_DEG.to_radians().cos();
        let mut edges = Vec::new();
        let mut i = 0;
        while i < sides.len() {
            let (a, b, t0) = sides[i];
            let mut j = i + 1;
            while j < sides.len() && (sides[j].0, sides[j].1) == (a, b) {
                j += 1;
            }
            let t1 = if j - i == 2 { sides[i + 1].2 } else { u32::MAX };
            let sharp = t1 == u32::MAX || normals[t0 as usize].dot(normals[t1 as usize]) < limit;
            edges.push(Edge { v: [a, b], t: [t0, t1], sharp });
            i = j;
        }
        // Smooth over the triangles that reach each other around a vertex without crossing a sharp edge.
        let mut group: Vec<u32> = (0..tris.len() as u32 * 3).collect();
        let corner = |t: u32, v: u32| t * 3 + tris[t as usize].iter().position(|&x| x == v).unwrap_or(0) as u32;
        for e in edges.iter().filter(|e| !e.sharp) {
            for v in e.v {
                let (a, b) = (root(&mut group, corner(e.t[0], v)), root(&mut group, corner(e.t[1], v)));
                group[a.max(b) as usize] = a.min(b);
            }
        }
        let mut sum = vec![Vec3::ZERO; group.len()];
        for (i, t) in tris.iter().enumerate() {
            for k in 0..3 {
                let p = at(t[k]);
                let (a, b) = (at(t[(k + 1) % 3]) - p, at(t[(k + 2) % 3]) - p);
                let angle = a.cross(b).len().atan2(a.dot(b));
                let r = root(&mut group, (i * 3 + k) as u32);
                sum[r as usize] += normals[i] * angle;
            }
        }
        let corners = (0..tris.len()).map(|i| [0, 1, 2].map(|k| sum[root(&mut group, (i * 3 + k) as u32) as usize].normalized())).collect();
        let size = mesh.aabb().size().len();
        Ok(Self { verts, tris, normals, corners, edges, size })
    }

    fn view(&self, [right, up, eye]: &[Vec3; 3]) -> Drawing {
        let flat: Vec<[f64; 3]> = self.verts.iter().map(|p| [p.dot(*right), p.dot(*up), p.dot(*eye)]).collect();
        let grid = Cover::new(&flat, &self.tris);
        if self.tris.len() > DENSE {
            return self.sculpt_view(&flat, &grid);
        }
        let facing: Vec<bool> = self.normals.iter().map(|n| n.dot(*eye) > 1e-9).collect();
        let front = |t: u32| t != u32::MAX && facing[t as usize];
        let step = 0.004 * self.size;
        let beside = 1e-5 * self.size;
        let p2 = |p: [f64; 3]| [p[0], p[1]];

        // Mesh edges: the outer outline where nothing lies beyond them, and sharp ones where they show.
        let lines = par_map(&self.edges, |e| {
            let mut out: Vec<(Layer, [P2; 2])> = Vec::new();
            let sides = [front(e.t[0]), front(e.t[1])];
            if !(sides[0] || sides[1] || e.t[1] == u32::MAX) {
                return out;
            }
            let (a, b) = (flat[e.v[0] as usize], flat[e.v[1] as usize]);
            let long = (b[0] - a[0]).hypot(b[1] - a[1]);
            if long < 1e-9 * self.size {
                return out;
            }
            let rim = sides[0] != sides[1] || e.t[1] == u32::MAX;
            let mut taken: Vec<(f64, f64)> = Vec::new();
            if rim {
                // Away from the triangle that faces us.
                let t = self.tris[if sides[1] { e.t[1] } else { e.t[0] } as usize];
                let c = t.iter().copied().find(|v| !e.v.contains(v)).map_or(a, |v| flat[v as usize]);
                let mut n = [(b[1] - a[1]) / long, (a[0] - b[0]) / long];
                if (c[0] - a[0]) * n[0] + (c[1] - a[1]) * n[1] > 0.0 {
                    n = [-n[0], -n[1]];
                }
                taken = runs(long / step, |t| {
                    let p = lerp(a, b, t);
                    !grid.covered(&flat, [p[0] + n[0] * beside, p[1] + n[1] * beside], f64::NEG_INFINITY)
                });
                out.extend(taken.iter().map(|&(s, t)| (Layer::Outline, [p2(lerp(a, b, s)), p2(lerp(a, b, t))])));
            }
            if e.sharp {
                let n0 = self.normals[e.t[0] as usize];
                let n = if e.t[1] == u32::MAX { n0 } else { (n0 + self.normals[e.t[1] as usize]).normalized() };
                let lift = self.lift(n, [right, up, eye]);
                let seen = runs(long / step, |t| {
                    !taken.iter().any(|r| t >= r.0 - 1e-9 && t <= r.1 + 1e-9) && {
                        let p = lerp(a, b, t);
                        !grid.covered(&flat, [p[0] + lift[0], p[1] + lift[1]], p[2] + lift[2])
                    }
                });
                out.extend(seen.iter().map(|&(s, t)| (Layer::Edges, [p2(lerp(a, b, s)), p2(lerp(a, b, t))])));
            }
            out
        });
        let mut on_outline = vec![false; self.verts.len()];
        for (e, l) in self.edges.iter().zip(&lines) {
            if l.iter().any(|l| l.0 == Layer::Outline) {
                e.v.iter().for_each(|&v| on_outline[v as usize] = true);
            }
        }
        // One ring further, because the smoothed surface turns a little before the mesh does.
        let ring: Vec<u32> = self.tris.iter().filter(|t| t.iter().any(|&v| on_outline[v as usize])).flatten().copied().collect();
        ring.into_iter().for_each(|v| on_outline[v as usize] = true);

        let ids: Vec<u32> = (0..self.tris.len() as u32).collect();
        let contours = par_map(&ids, |&i| {
            let t = self.tris[i as usize];
            let n = self.corners[i as usize];
            let g = n.map(|n| n.dot(*eye));
            let pos = g.map(|g| g > 0.0);
            if pos[0] == pos[1] && pos[1] == pos[2] || t.iter().any(|&v| on_outline[v as usize]) {
                return Vec::new();
            }
            let mut ends = Vec::with_capacity(2);
            let mut normal = Vec3::ZERO;
            for k in 0..3 {
                let j = (k + 1) % 3;
                if pos[k] != pos[j] {
                    // The same order from both sides, so neighbours meet in the same point.
                    let (p, q) = if t[k] < t[j] { (k, j) } else { (j, k) };
                    let s = g[p] / (g[p] - g[q]);
                    ends.push(lerp(flat[t[p] as usize], flat[t[q] as usize], s));
                    normal = normal + n[p] + (n[q] - n[p]) * s;
                }
            }
            let [a, b] = [ends[0], ends[1]];
            let lift = self.lift(normal.normalized(), [right, up, eye]);
            let long = (b[0] - a[0]).hypot(b[1] - a[1]);
            let seen = runs(long / step, |t| {
                let p = lerp(a, b, t);
                !grid.covered(&flat, [p[0] + lift[0], p[1] + lift[1]], p[2] + lift[2])
            });
            seen.iter().map(|&(s, t)| (Layer::Edges, [p2(lerp(a, b, s)), p2(lerp(a, b, t))])).collect()
        });

        let mut d = Drawing::default();
        let lines: Vec<(Layer, [P2; 2])> = lines.into_iter().flatten().collect();
        // The contours of a surface do not share points with its edges.
        let edge = |layer| lines.iter().filter(|l| l.0 == layer).map(|l| l.1).collect();
        let bent = contours.into_iter().flatten().map(|l| l.1).collect();
        for (layer, segs, least) in [(Layer::Outline, edge(Layer::Outline), 0.0), (Layer::Edges, edge(Layer::Edges), 0.0), (Layer::Edges, bent, 0.02 * self.size)] {
            let look = Trace { snap: 1e-7 * self.size, tol: 1e-4 * self.size, least, smooth: 0 };
            d.paths.extend(chain(segs, look).into_iter().map(|(points, closed)| Path2 { layer, points, closed }));
        }
        d
    }

    /// The lines of a dense mesh: its outline, and the places where a nearer part covers a farther one.
    fn sculpt_view(&self, flat: &[[f64; 3]], grid: &Cover) -> Drawing {
        let wide = [grid.n[0] as f64 * grid.cell, grid.n[1] as f64 * grid.cell];
        let px = wide[0].max(wide[1]) / MAP;
        // Two empty cells around the model.
        let n = wide.map(|w| (w / px).ceil() as usize + 4);
        let lo = grid.lo.map(|l| l - 1.5 * px);
        let mid = |x: usize, y: usize| [lo[0] + x as f64 * px, lo[1] + y as f64 * px];
        let rows: Vec<usize> = (0..n[1]).collect();
        let map: Vec<f64> = par_map(&rows, |&y| (0..n[0]).map(|x| grid.top(flat, mid(x, y))).collect::<Vec<_>>()).concat();
        let z = |x: usize, y: usize| map[y * n[0] + x];
        let solid = |x: usize, y: usize| z(x, y) > f64::NEG_INFINITY;

        // Outline: marching squares over the cell centres, with every crossing found on the mesh.
        let cross = |a: [usize; 2], b: [usize; 2]| {
            let (mut p, mut q) = if solid(a[0], a[1]) { (mid(a[0], a[1]), mid(b[0], b[1])) } else { (mid(b[0], b[1]), mid(a[0], a[1])) };
            for _ in 0..16 {
                let m = [0.5 * (p[0] + q[0]), 0.5 * (p[1] + q[1])];
                if grid.covered(flat, m, f64::NEG_INFINITY) {
                    p = m;
                } else {
                    q = m;
                }
            }
            p
        };
        let rim: Vec<[P2; 2]> = par_map(&rows[..n[1] - 1], |&y| {
            let mut out = Vec::new();
            for x in 0..n[0] - 1 {
                let c = [[x, y], [x + 1, y], [x + 1, y + 1], [x, y + 1]];
                let on = c.map(|c| solid(c[0], c[1]));
                let ends: Vec<P2> = (0..4).filter(|&i| on[i] != on[(i + 1) % 4]).map(|i| cross(c[i], c[(i + 1) % 4])).collect();
                match (ends.len(), on[0]) {
                    (2, _) => out.push([ends[0], ends[1]]),
                    // Two corners across from each other: keep them apart.
                    (4, true) => out.extend([[ends[3], ends[0]], [ends[1], ends[2]]]),
                    (4, false) => out.extend([[ends[0], ends[1]], [ends[2], ends[3]]]),
                    _ => {}
                }
            }
            out
        })
        .concat();

        // A step in depth that the slopes on both sides do not explain.
        let step = |a: [usize; 2], b: [usize; 2]| {
            let d = [b[0] - a[0], b[1] - a[1]];
            if a[0] < d[0] || a[1] < d[1] || b[0] + d[0] >= n[0] || b[1] + d[1] >= n[1] {
                return false;
            }
            let (za, zb) = (z(a[0], a[1]), z(b[0], b[1]));
            let slope = (za - z(a[0] - d[0], a[1] - d[1])).abs().min((z(b[0] + d[0], b[1] + d[1]) - zb).abs());
            za.is_finite() && zb.is_finite() && (zb - za).abs() > 5.0 * px + 3.0 * if slope.is_finite() { slope } else { 0.0 }
        };
        let steps: Vec<[P2; 2]> = par_map(&rows[..n[1] - 1], |&y| {
            let mut out = Vec::new();
            for x in 0..n[0] - 1 {
                let [cx, cy] = mid(x, y);
                let h = 0.5 * px;
                if step([x, y], [x + 1, y]) {
                    out.push([[cx + h, cy - h], [cx + h, cy + h]]);
                }
                if step([x, y], [x, y + 1]) {
                    out.push([[cx - h, cy + h], [cx + h, cy + h]]);
                }
            }
            out
        })
        .concat();

        let mut d = Drawing::default();
        let passes = [
            (Layer::Outline, rim, Trace { snap: 1e-3 * px, tol: 0.25 * px, least: 8.0 * px, smooth: 0 }),
            (Layer::Edges, steps, Trace { snap: 1e-3 * px, tol: 0.35 * px, least: 25.0 * px, smooth: 4 }),
        ];
        for (layer, segs, look) in passes {
            d.paths.extend(chain(segs, look).into_iter().map(|(points, closed)| Path2 { layer, points, closed }));
        }
        d
    }

    /// A small step off the surface, so a line is not hidden by the faces it lies on.
    fn lift(&self, n: Vec3, [right, up, eye]: [&Vec3; 3]) -> [f64; 3] {
        let s = 0.0015 * self.size;
        [n.dot(*right) * s, n.dot(*up) * s, n.dot(*eye) * s + 0.5 * s]
    }
}

fn lerp(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// The parts of 0 to 1 where `on` holds, sampled `steps` times and refined at the changes.
fn runs(steps: f64, on: impl Fn(f64) -> bool) -> Vec<(f64, f64)> {
    let n = (steps.ceil() as usize).clamp(1, 512);
    // Samples inside the pieces, because at an end of the edge other faces begin.
    let hit: Vec<bool> = (0..n).map(|i| on((i as f64 + 0.5) / n as f64)).collect();
    let turn = |i: usize| {
        let (mut a, mut b) = ((i as f64 - 0.5) / n as f64, (i as f64 + 0.5) / n as f64);
        for _ in 0..14 {
            let m = 0.5 * (a + b);
            if on(m) == hit[i - 1] {
                a = m;
            } else {
                b = m;
            }
        }
        0.5 * (a + b)
    };
    let mut out = Vec::new();
    let mut start = hit[0].then_some(0.0);
    for (i, &now) in hit.iter().enumerate().skip(1) {
        match (start, now) {
            (None, true) => start = Some(turn(i)),
            (Some(s), false) => {
                out.push((s, turn(i)));
                start = None;
            }
            _ => {}
        }
    }
    out.extend(start.map(|s| (s, 1.0)));
    out
}

/// Projected triangles in a grid, for asking what covers a point.
struct Cover<'a> {
    tris: &'a [[u32; 3]],
    lo: P2,
    cell: f64,
    n: [usize; 2],
    start: Vec<u32>,
    items: Vec<u32>,
}

impl<'a> Cover<'a> {
    fn new(flat: &[[f64; 3]], tris: &'a [[u32; 3]]) -> Self {
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for t in tris.iter().flatten() {
            for i in 0..2 {
                lo[i] = lo[i].min(flat[*t as usize][i]);
                hi[i] = hi[i].max(flat[*t as usize][i]);
            }
        }
        let side = (tris.len() as f64).sqrt().clamp(8.0, 1024.0);
        let cell = ((hi[0] - lo[0]).max(hi[1] - lo[1]) / side).max(f64::MIN_POSITIVE);
        let n = [0, 1].map(|i| ((hi[i] - lo[i]) / cell) as usize + 1);
        let mut c = Self { tris, lo, cell, n, start: vec![0; n[0] * n[1] + 1], items: Vec::new() };
        let spans: Vec<[usize; 4]> = tris
            .iter()
            .map(|t| {
                let p = t.map(|v| flat[v as usize]);
                let f = |i: usize, g: fn(f64, f64) -> f64| g(g(p[0][i], p[1][i]), p[2][i]);
                let (a, b) = (c.at([f(0, f64::min), f(1, f64::min)]), c.at([f(0, f64::max), f(1, f64::max)]));
                [a[0], b[0], a[1], b[1]]
            })
            .collect();
        for s in &spans {
            for y in s[2]..=s[3] {
                for x in s[0]..=s[1] {
                    c.start[y * n[0] + x + 1] += 1;
                }
            }
        }
        for i in 1..c.start.len() {
            c.start[i] += c.start[i - 1];
        }
        c.items = vec![0; c.start[c.start.len() - 1] as usize];
        let mut fill = c.start.clone();
        for (i, s) in spans.iter().enumerate() {
            for y in s[2]..=s[3] {
                for x in s[0]..=s[1] {
                    let at = &mut fill[y * n[0] + x];
                    c.items[*at as usize] = i as u32;
                    *at += 1;
                }
            }
        }
        c
    }

    fn at(&self, p: P2) -> [usize; 2] {
        [0, 1].map(|i| (((p[i] - self.lo[i]) / self.cell).max(0.0) as usize).min(self.n[i] - 1))
    }

    /// Whether a triangle lies over `p` nearer to the viewer than `depth`.
    fn covered(&self, flat: &[[f64; 3]], p: P2, depth: f64) -> bool {
        self.over(p).iter().any(|&t| self.height(flat, t, p, depth).is_some_and(|h| h > depth))
    }

    /// The nearest surface at `p`; minus infinity where there is none.
    fn top(&self, flat: &[[f64; 3]], p: P2) -> f64 {
        self.over(p).iter().fold(f64::NEG_INFINITY, |d, &t| self.height(flat, t, p, d).map_or(d, |h| h.max(d)))
    }

    fn over(&self, p: P2) -> &[u32] {
        let [x, y] = self.at(p);
        let c = y * self.n[0] + x;
        &self.items[self.start[c] as usize..self.start[c + 1] as usize]
    }

    /// The height of triangle `t` at `p`, unless it does not reach `p` or lies all below `least`.
    fn height(&self, flat: &[[f64; 3]], t: u32, p: P2, least: f64) -> Option<f64> {
        let [a, b, c] = self.tris[t as usize].map(|v| flat[v as usize]);
        if a[2].max(b[2]).max(c[2]) <= least {
            return None;
        }
        let side = |a: [f64; 3], b: [f64; 3]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        let w = [side(b, c), side(c, a), side(a, b)];
        let all = w[0] + w[1] + w[2];
        if all.abs() < 1e-300 || w.iter().any(|w| w * all < 0.0) {
            return None;
        }
        Some((w[0] * a[2] + w[1] * b[2] + w[2] * c[2]) / all)
    }
}

/// How [`chain`] joins segments.
#[derive(Clone, Copy)]
struct Trace {
    /// Ends closer than this are one point.
    snap: f64,
    /// How far a line may move when points are left out.
    tol: f64,
    /// Connected lines shorter than this in all are dropped.
    least: f64,
    /// Rounds of smoothing, for lines along the cells of a map.
    smooth: usize,
}

/// Join segments that share an end into polylines. Segments drawn twice are kept once.
fn chain(segs: Vec<[P2; 2]>, Trace { snap, tol, least, smooth }: Trace) -> Vec<(Vec<P2>, bool)> {
    let snap = snap.max(f64::MIN_POSITIVE);
    let mut ids: HashMap<[i64; 2], u32> = HashMap::new();
    let mut pts: Vec<P2> = Vec::new();
    let mut id = |p: P2| {
        let k = p.map(|v| (v / snap).round() as i64);
        // Ends that round to neighbouring cells are the same point too.
        for d in [[0, 0], [1, 0], [-1, 0], [0, 1], [0, -1], [1, 1], [1, -1], [-1, 1], [-1, -1]] {
            if let Some(&i) = ids.get(&[k[0] + d[0], k[1] + d[1]]) {
                return i;
            }
        }
        pts.push(p);
        ids.insert(k, pts.len() as u32 - 1);
        pts.len() as u32 - 1
    };
    let mut lines: Vec<[u32; 2]> = segs.iter().map(|s| [id(s[0]), id(s[1])]).filter(|s| s[0] != s[1]).map(|s| [s[0].min(s[1]), s[0].max(s[1])]).collect();
    lines.sort_unstable();
    lines.dedup();
    if least > 0.0 {
        let mut group: Vec<u32> = (0..pts.len() as u32).collect();
        for l in &lines {
            let (a, b) = (root(&mut group, l[0]), root(&mut group, l[1]));
            group[a.max(b) as usize] = a.min(b);
        }
        let mut long = vec![0.0; pts.len()];
        for l in &lines {
            long[root(&mut group, l[0]) as usize] += dist2(pts[l[0] as usize], pts[l[1] as usize]).sqrt();
        }
        lines.retain(|l| long[root(&mut group, l[0]) as usize] >= least);
    }
    let mut touch: Vec<Vec<u32>> = vec![Vec::new(); pts.len()];
    for (i, l) in lines.iter().enumerate() {
        l.iter().for_each(|&v| touch[v as usize].push(i as u32));
    }
    let mut used = vec![false; lines.len()];
    let mut out = Vec::new();
    // Ends and crossings first, then what is left are loops.
    let starts = (0..pts.len()).filter(|&v| touch[v].len() != 2).chain(0..pts.len());
    for v in starts {
        while let Some(&first) = touch[v].iter().find(|&&l| !used[l as usize]) {
            let (mut line, mut at) = (first, v);
            let mut path = vec![pts[v]];
            loop {
                used[line as usize] = true;
                let l = lines[line as usize];
                at = if l[0] as usize == at { l[1] } else { l[0] } as usize;
                path.push(pts[at]);
                if touch[at].len() != 2 {
                    break;
                }
                match touch[at].iter().find(|&&l| !used[l as usize]) {
                    Some(&l) => line = l,
                    None => break,
                }
            }
            let closed = at == v && path.len() > 3;
            for _ in 0..smooth {
                let (old, n) = (path.clone(), path.len());
                let mix = |a: P2, b: P2, c: P2| [0, 1].map(|i| 0.25 * a[i] + 0.5 * b[i] + 0.25 * c[i]);
                for i in 1..n - 1 {
                    path[i] = mix(old[i - 1], old[i], old[i + 1]);
                }
                if closed {
                    path[0] = mix(old[n - 2], old[0], old[1]);
                    path[n - 1] = path[0];
                }
            }
            if closed {
                path.pop();
                // Both halves are simplified on their own, from the point furthest from the start.
                let far = (0..path.len()).max_by(|&a, &b| dist2(path[a], path[0]).total_cmp(&dist2(path[b], path[0]))).unwrap_or(0);
                let mut half = simplify(&path[..=far], tol);
                path.push(path[0]);
                half.pop();
                half.extend(simplify(&path[far..], tol));
                half.pop();
                path = half;
                if path.len() < 3 {
                    continue;
                }
            } else {
                path = simplify(&path, tol);
            }
            out.push((path, closed));
        }
    }
    out
}

/// The group of `i` in a union-find table.
fn root(g: &mut [u32], mut i: u32) -> u32 {
    while g[i as usize] != i {
        g[i as usize] = g[g[i as usize] as usize];
        i = g[i as usize];
    }
    i
}

fn dist2(a: P2, b: P2) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// Leave out points that lie within `tol` of the line without them (Douglas-Peucker).
fn simplify(p: &[P2], tol: f64) -> Vec<P2> {
    let mut keep = vec![false; p.len()];
    let mut todo = vec![(0, p.len() - 1)];
    (keep[0], keep[p.len() - 1]) = (true, true);
    while let Some((a, b)) = todo.pop() {
        let d = [p[b][0] - p[a][0], p[b][1] - p[a][1]];
        let l2 = d[0] * d[0] + d[1] * d[1];
        let off = |q: P2| {
            let t = if l2 > 0.0 { (((q[0] - p[a][0]) * d[0] + (q[1] - p[a][1]) * d[1]) / l2).clamp(0.0, 1.0) } else { 0.0 };
            dist2(q, [p[a][0] + d[0] * t, p[a][1] + d[1] * t])
        };
        if let Some(m) = (a + 1..b).max_by(|&i, &j| off(p[i]).total_cmp(&off(p[j]))) {
            if off(p[m]) > tol * tol {
                keep[m] = true;
                todo.push((a, m));
                todo.push((m, b));
            }
        }
    }
    p.iter().zip(keep).filter(|k| k.1).map(|k| *k.0).collect()
}

/// The outline of a cut through the model at `at` on axis 0, 1 or 2, seen from the high side.
pub fn cut_outline(mesh: &PolyMesh, axis: usize, at: f64) -> Result<Drawing, String> {
    let names = ["right", "back", "top"];
    let [right, up, eye] = frame(names[axis.min(2)])?;
    let size = mesh.aabb().size().len();
    let h: Vec<f64> = mesh.verts.iter().map(|p| p.dot(eye) - at).collect();
    let mut segs = Vec::new();
    for f in 0..mesh.faces.len() {
        for t in mesh.triangulate_face(f) {
            let above = t.map(|v| h[v] >= 0.0);
            if above[0] == above[1] && above[1] == above[2] {
                continue;
            }
            let mut ends = Vec::with_capacity(2);
            for k in 0..3 {
                let j = (k + 1) % 3;
                if above[k] != above[j] {
                    let (a, b) = (t[k].min(t[j]), t[k].max(t[j]));
                    let p = mesh.verts[a].lerp(mesh.verts[b], h[a] / (h[a] - h[b]));
                    ends.push([p.dot(right), p.dot(up)]);
                }
            }
            segs.push([ends[0], ends[1]]);
        }
    }
    let paths: Vec<Path2> =
        chain(segs, Trace { snap: 1e-9 * size, tol: 1e-6 * size, least: 0.0, smooth: 0 }).into_iter().map(|(points, closed)| Path2 { layer: Layer::Cut, points, closed }).collect();
    if paths.is_empty() {
        let bb = mesh.aabb();
        let (lo, hi) = (bb.min.to_array()[axis.min(2)], bb.max.to_array()[axis.min(2)]);
        return Err(format!("the cut at {}={at} misses the model ({lo:.4} to {hi:.4})", ["x", "y", "z"][axis.min(2)]));
    }
    Ok(Drawing { paths, labels: Vec::new() })
}

/// The drawing as an AutoCAD 2000 text DXF, 1:1, with the unit in the header.
pub fn to_dxf(d: &Drawing, unit: Unit) -> String {
    Dxf::default().write(d, unit)
}

#[derive(Default)]
struct Dxf {
    out: String,
    handle: u32,
}

impl Dxf {
    fn put(&mut self, code: u16, value: impl std::fmt::Display) {
        let _ = writeln!(self.out, "{code}\n{value}");
    }

    fn next(&mut self) -> String {
        self.handle += 1;
        format!("{:X}", self.handle + 0x2F)
    }

    fn table(&mut self, name: &str, handle: &str, count: usize) {
        self.put(0, "TABLE");
        self.put(2, name);
        self.put(5, handle);
        self.put(330, 0);
        self.put(100, "AcDbSymbolTable");
        self.put(70, count);
    }

    /// The start of one row of a table.
    fn row(&mut self, kind: &str, table: &str, class: &str, name: &str) {
        let h = self.next();
        self.put(0, kind);
        self.put(if kind == "DIMSTYLE" { 105 } else { 5 }, h);
        self.put(330, table);
        self.put(100, "AcDbSymbolTableRecord");
        self.put(100, class);
        self.put(2, name);
        if kind != "BLOCK_RECORD" {
            self.put(70, 0);
        }
    }

    fn write(mut self, d: &Drawing, unit: Unit) -> String {
        let (code, metric) = match unit {
            Unit::Inch => (1, 0),
            Unit::Foot => (2, 0),
            Unit::Millimeter => (4, 1),
            Unit::Centimeter => (5, 1),
            Unit::Meter => (6, 1),
            Unit::Micrometer => (13, 1),
        };
        let (lo, hi) = d.bounds(&Layer::ALL).unwrap_or(([0.0; 2], [1.0; 2]));
        let mid = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
        let used: Vec<Layer> = Layer::ALL.into_iter().filter(|l| d.paths.iter().any(|p| p.layer == *l)).collect();

        self.put(0, "SECTION");
        self.put(2, "HEADER");
        self.put(9, "$ACADVER");
        self.put(1, "AC1015");
        self.put(9, "$DWGCODEPAGE");
        self.put(3, "ANSI_1252");
        self.put(9, "$HANDSEED");
        self.put(5, "FFFFFF");
        self.put(9, "$INSUNITS");
        self.put(70, code);
        self.put(9, "$MEASUREMENT");
        self.put(70, metric);
        for (name, p) in [("$EXTMIN", lo), ("$EXTMAX", hi)] {
            self.put(9, name);
            self.put(10, p[0]);
            self.put(20, p[1]);
            self.put(30, "0.0");
        }
        self.put(0, "ENDSEC");

        self.put(0, "SECTION");
        self.put(2, "TABLES");
        self.table("VPORT", "8", 1);
        self.row("VPORT", "8", "AcDbViewportTableRecord", "*Active");
        for (c, v) in [(10, 0.0), (20, 0.0), (11, 1.0), (21, 1.0), (12, mid[0]), (22, mid[1]), (16, 0.0), (26, 0.0), (36, 1.0), (17, 0.0), (27, 0.0), (37, 0.0), (40, 1.1 * (hi[1] - lo[1]).max(0.6 * (hi[0] - lo[0]))), (41, 1.6)] {
            self.put(c, v);
        }
        self.put(0, "ENDTAB");
        self.table("LTYPE", "5", 3);
        for name in ["ByBlock", "ByLayer", "Continuous"] {
            self.row("LTYPE", "5", "AcDbLinetypeTableRecord", name);
            self.put(3, "");
            self.put(72, 65);
            self.put(73, 0);
            self.put(40, "0.0");
        }
        self.put(0, "ENDTAB");
        self.table("LAYER", "2", used.len() + 1);
        for (name, color) in std::iter::once(("0", 7)).chain(used.iter().map(|l| (l.name(), l.color()))) {
            self.row("LAYER", "2", "AcDbLayerTableRecord", name);
            self.put(62, color);
            self.put(6, "Continuous");
            self.put(390, "F");
        }
        self.put(0, "ENDTAB");
        self.table("STYLE", "3", 1);
        self.row("STYLE", "3", "AcDbTextStyleTableRecord", "Standard");
        for (c, v) in [(40, "0.0"), (41, "1.0"), (50, "0.0"), (71, "0"), (42, "1.0"), (3, "txt"), (4, "")] {
            self.put(c, v);
        }
        self.put(0, "ENDTAB");
        for (name, h) in [("VIEW", "6"), ("UCS", "7")] {
            self.table(name, h, 0);
            self.put(0, "ENDTAB");
        }
        self.table("APPID", "9", 1);
        self.row("APPID", "9", "AcDbRegAppTableRecord", "ACAD");
        self.put(0, "ENDTAB");
        self.table("DIMSTYLE", "A", 1);
        self.put(100, "AcDbDimStyleTable");
        self.row("DIMSTYLE", "A", "AcDbDimStyleTableRecord", "Standard");
        self.put(0, "ENDTAB");
        self.table("BLOCK_RECORD", "1", 2);
        for (name, h) in [("*Model_Space", "1F"), ("*Paper_Space", "1B")] {
            self.put(0, "BLOCK_RECORD");
            self.put(5, h);
            self.put(330, 1);
            self.put(100, "AcDbSymbolTableRecord");
            self.put(100, "AcDbBlockTableRecord");
            self.put(2, name);
        }
        self.put(0, "ENDTAB");
        self.put(0, "ENDSEC");

        self.put(0, "SECTION");
        self.put(2, "BLOCKS");
        for (name, h) in [("*Model_Space", "1F"), ("*Paper_Space", "1B")] {
            let (a, b) = (self.next(), self.next());
            self.put(0, "BLOCK");
            self.put(5, a);
            self.put(330, h);
            self.put(100, "AcDbEntity");
            self.put(8, 0);
            self.put(100, "AcDbBlockBegin");
            self.put(2, name);
            self.put(70, 0);
            for c in [10, 20, 30] {
                self.put(c, "0.0");
            }
            self.put(3, name);
            self.put(1, "");
            self.put(0, "ENDBLK");
            self.put(5, b);
            self.put(330, h);
            self.put(100, "AcDbEntity");
            self.put(8, 0);
            self.put(100, "AcDbBlockEnd");
        }
        self.put(0, "ENDSEC");

        self.put(0, "SECTION");
        self.put(2, "ENTITIES");
        for p in &d.paths {
            let h = self.next();
            self.put(0, "LWPOLYLINE");
            self.put(5, h);
            self.put(330, "1F");
            self.put(100, "AcDbEntity");
            self.put(8, p.layer.name());
            self.put(100, "AcDbPolyline");
            self.put(90, p.points.len());
            self.put(70, u8::from(p.closed));
            for q in &p.points {
                self.put(10, q[0]);
                self.put(20, q[1]);
            }
        }
        for l in &d.labels {
            let h = self.next();
            self.put(0, "TEXT");
            self.put(5, h);
            self.put(330, "1F");
            self.put(100, "AcDbEntity");
            self.put(8, Layer::Dimensions.name());
            self.put(100, "AcDbText");
            for (c, v) in [(10, l.at[0]), (20, l.at[1]), (30, 0.0), (40, l.height)] {
                self.put(c, v);
            }
            self.put(1, &l.text);
            self.put(50, l.turn);
            // Centred on its point.
            self.put(72, 1);
            for (c, v) in [(11, l.at[0]), (21, l.at[1]), (31, 0.0)] {
                self.put(c, v);
            }
            self.put(100, "AcDbText");
            self.put(73, 2);
        }
        self.put(0, "ENDSEC");

        self.put(0, "SECTION");
        self.put(2, "OBJECTS");
        self.put(0, "DICTIONARY");
        self.put(5, "C");
        self.put(330, 0);
        self.put(100, "AcDbDictionary");
        self.put(281, 1);
        self.put(3, "ACAD_GROUP");
        self.put(350, "D");
        self.put(3, "ACAD_PLOTSTYLENAME");
        self.put(350, "E");
        self.put(0, "DICTIONARY");
        self.put(5, "D");
        self.put(330, "C");
        self.put(100, "AcDbDictionary");
        self.put(281, 1);
        self.put(0, "ACDBDICTIONARYWDFLT");
        self.put(5, "E");
        self.put(330, "C");
        self.put(100, "AcDbDictionary");
        self.put(281, 1);
        self.put(3, "Normal");
        self.put(350, "F");
        self.put(100, "AcDbDictionaryWithDefault");
        self.put(340, "F");
        self.put(0, "ACDBPLACEHOLDER");
        self.put(5, "F");
        self.put(330, "E");
        self.put(0, "ENDSEC");
        self.put(0, "EOF");
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boolean::{boolean_op, BoolOp};
    use crate::primitives::{make_box, make_cylinder, make_sphere};

    fn on(d: &Drawing, l: Layer) -> Vec<&Path2> {
        d.paths.iter().filter(|p| p.layer == l).collect()
    }

    fn length(p: &[&Path2]) -> f64 {
        p.iter()
            .map(|p| {
                let last = if p.closed { p.points.len() } else { p.points.len() - 1 };
                (0..last).map(|i| dist2(p.points[i], p.points[(i + 1) % p.points.len()]).sqrt()).sum::<f64>()
            })
            .sum()
    }

    fn view(m: &PolyMesh, name: &str) -> Drawing {
        Model::new(m).expect("model").view(&frame(name).expect("view"))
    }

    #[test]
    fn a_box_is_four_lines() {
        let d = view(&make_box(3.0, 2.0, 1.0, 1), "front");
        assert_eq!(d.paths.len(), 1);
        assert!(d.paths[0].closed && d.paths[0].points.len() == 4);
        assert!((length(&on(&d, Layer::Outline)) - 8.0).abs() < 1e-9);
    }

    #[test]
    fn a_drilled_plate_shows_the_hole_from_above_only() {
        let plate = boolean_op(&make_box(10.0, 10.0, 2.0, 1), &make_cylinder(2.0, 5.0, 64, 1), BoolOp::Difference, None, 1).expect("cut");
        let top = view(&plate, "top");
        // Light comes through the hole, so its rim is an outline too.
        assert_eq!(on(&top, Layer::Outline).len(), 2, "{:?}", top.paths);
        assert!(on(&top, Layer::Edges).is_empty(), "{:?}", top.paths);
        let around = std::f64::consts::TAU * 2.0;
        assert!((length(&on(&top, Layer::Outline)) - 40.0 - around).abs() < 0.02);
        assert!(on(&view(&plate, "front"), Layer::Edges).is_empty(), "the hole is hidden from the front");
    }

    #[test]
    fn a_box_hides_what_stands_behind_it() {
        let mut m = make_box(4.0, 1.0, 4.0, 1);
        let mut rear = make_box(6.0, 1.0, 1.0, 1);
        rear.translate(Vec3::new(0.0, 3.0, 0.0));
        m.append_mesh(&rear);
        let d = view(&m, "front");
        assert_eq!(on(&d, Layer::Outline).len(), 1, "one outline around both: {:?}", d.paths);
        // Where the bar goes behind the block, the block's own sides show.
        assert!((length(&on(&d, Layer::Edges)) - 2.0).abs() < 1e-3, "{:?}", d.paths);
        let back = view(&m, "back");
        assert!((length(&on(&back, Layer::Edges)) - 8.0).abs() < 1e-3, "{:?}", back.paths);
    }

    #[test]
    fn round_things_give_contours_and_not_triangles() {
        let d = view(&make_sphere(1.0, 64, 32, 1), "front");
        assert_eq!(d.paths.len(), 1, "{:?}", d.paths);
        assert!((length(&on(&d, Layer::Outline)) - std::f64::consts::TAU).abs() < 0.02);
        // A ball in front of a wall: its contour is not on the outline.
        let mut m = make_box(4.0, 1.0, 4.0, 1);
        let mut ball = make_sphere(1.0, 64, 32, 1);
        ball.translate(Vec3::new(0.0, -3.0, 0.0));
        m.append_mesh(&ball);
        let d = view(&m, "front");
        let inner = on(&d, Layer::Edges);
        assert_eq!(inner.len(), 1, "{inner:?}");
        assert!(inner[0].closed && (length(&inner) - std::f64::consts::TAU).abs() < 0.05, "{}", length(&inner));
    }

    #[test]
    fn a_dense_sculpt_gives_a_few_whole_lines() {
        let mut m = make_sphere(1.0, 128, 64, 1);
        // Hidden inside, only there to make the mesh dense.
        for i in 0..40 {
            m.append_mesh(&make_sphere(0.9 - 0.01 * f64::from(i), 64, 32, 1));
        }
        let mut near = make_sphere(0.4, 64, 32, 1);
        near.translate(Vec3::new(0.0, -2.0, 0.0));
        m.append_mesh(&near);
        assert!(Model::new(&m).expect("model").tris.len() > DENSE);
        let d = view(&m, "front");
        let (rim, inner) = (on(&d, Layer::Outline), on(&d, Layer::Edges));
        assert!(rim.len() == 1 && rim[0].closed && inner.len() == 1 && inner[0].closed, "{} {}", rim.len(), inner.len());
        assert!((length(&rim) - std::f64::consts::TAU).abs() < 0.01, "{}", length(&rim));
        assert!(rim[0].points.iter().all(|p| (p[0].hypot(p[1]) - 1.0).abs() < 1e-3), "outline points lie on the mesh");
        assert!((length(&inner) - 0.4 * std::f64::consts::TAU).abs() < 0.03, "{}", length(&inner));
    }

    #[test]
    fn the_sheet_lines_up_the_views() {
        let m = make_box(30.0, 20.0, 10.0, 1);
        let d = draw_views(&m, "quad", Unit::Millimeter).expect("sheet");
        let boxes: Vec<_> = on(&d, Layer::Outline).iter().filter(|p| p.points.len() == 4).map(|p| (p.points.iter().fold(f64::INFINITY, |a, q| a.min(q[0])), p.points.iter().fold(f64::INFINITY, |a, q| a.min(q[1])))).collect();
        assert_eq!(boxes.len(), 3);
        assert!((boxes[0].1 - boxes[1].1).abs() < 1e-9, "front and right share a height: {boxes:?}");
        assert!((boxes[0].0 - boxes[2].0).abs() < 1e-9, "top stands over the front: {boxes:?}");
        assert!(d.labels.iter().any(|l| l.text == "30 mm") && d.labels.iter().any(|l| l.text == "20 mm"));
        assert!(draw_views(&m, "sideways", Unit::Meter).is_err());
    }

    #[test]
    fn a_cut_gives_closed_loops() {
        let tube = boolean_op(&make_cylinder(3.0, 5.0, 64, 1), &make_cylinder(2.0, 9.0, 64, 1), BoolOp::Difference, None, 1).expect("tube");
        let d = cut_outline(&tube, 2, 0.5).expect("cut");
        assert_eq!(d.paths.len(), 2);
        assert!(d.paths.iter().all(|p| p.closed));
        assert_eq!(cut_outline(&tube, 0, 0.0).expect("cut").paths.len(), 2);
        assert!(cut_outline(&tube, 2, 9.0).is_err());
    }

    #[test]
    fn dxf_names_its_unit_and_layers() {
        let d = draw_views(&make_box(30.0, 20.0, 10.0, 1), "front", Unit::Millimeter).expect("view");
        let s = to_dxf(&d, Unit::Millimeter);
        assert!(s.contains("$INSUNITS\n70\n4\n") && s.contains("OUTLINE") && s.contains("30 mm") && s.ends_with("0\nEOF\n"));
    }
}
