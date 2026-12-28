//! Faults of a model that look right in a still picture: parts that float, faces seen from
//! behind, and faces so close together that they flicker.

use crate::copies::pieces;
use crate::noise::Random;
use crate::tree::{bounds, Tree};
use rayon::prelude::*;
use sculta_core::math::Vec3;
use sculta_core::Scene;
use serde::Serialize;
use std::collections::BTreeMap;

// All lengths are in millimetres.

/// Pieces this close touch.
const TOUCH: f64 = 0.2;
/// Faces this close flicker.
const FLICKER: f64 = 0.25;
/// Faces that flicker look the same way: the cosine between them is higher.
const SAME_WAY: f64 = 0.99;
/// A flicker over less surface than this is left out, in square millimetres.
const SMALL: f64 = 1.0;
/// A face with less room in front of it than this is hidden.
const ROOM: f64 = 20.0;
/// How far above a face its room starts, so that the face it flickers with does not count.
const ABOVE: f64 = FLICKER + 0.15;
/// Distance between the places of a flicker that are looked at, and how many per side at most.
const STEP: f64 = 3.0;
const STEPS: usize = 12;
/// Rays shot at the model from all sides.
const RAYS: usize = 30_000;
/// A ray along a face may meet it from either side.
const ALONG: f64 = 0.02;

/// Pieces that touch each other but not the rest of the model.
#[derive(Debug, Clone, Serialize)]
pub struct Loose {
    pub parts: Vec<String>,
    /// Connected pieces of those parts in this group.
    pub pieces: usize,
    /// A corner of it, in the units and axes of the script, like every `at` here.
    pub at: [f64; 3],
}

/// A part whose faces are seen from behind: a hole, or a face turned the wrong way.
#[derive(Debug, Clone, Serialize)]
pub struct BackFace {
    pub part: String,
    pub rays: usize,
    pub at: [f64; 3],
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BackFaces {
    /// Rays that met the model.
    pub rays: usize,
    pub parts: Vec<BackFace>,
}

/// Two parts with faces in almost the same place that look the same way.
#[derive(Debug, Clone, Serialize)]
pub struct Flicker {
    pub parts: [String; 2],
    /// How much of it shows.
    pub area_mm2: f64,
    pub at: [f64; 3],
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Checks {
    pub loose: Vec<Loose>,
    pub back_faces: BackFaces,
    pub flicker: Vec<Flicker>,
}

struct Triangle {
    corners: [Vec3; 3],
    normal: Vec3,
    /// Number of the connected piece it belongs to.
    piece: usize,
}

struct Model {
    triangles: Vec<Triangle>,
    tree: Tree,
    /// Name of the part of each piece.
    parts: Vec<String>,
    /// Millimetres per unit of the script.
    mm: f64,
}

/// Look for faults in all parts of `scene`, where the script puts them.
pub fn check(scene: &Scene) -> Checks {
    let model = Model::new(scene);
    if model.triangles.is_empty() {
        return Checks::default();
    }
    Checks { loose: model.loose(), back_faces: model.back_faces(), flicker: model.flicker() }
}

impl Model {
    fn new(scene: &Scene) -> Self {
        let mm = scene.unit.meters_per_unit() * 1000.0;
        let (mut triangles, mut parts) = (Vec::new(), Vec::new());
        for node in scene.placed_nodes() {
            let mesh = node.world_mesh();
            for faces in pieces(&mesh) {
                for t in faces.into_iter().flat_map(|f| mesh.triangulate_face(f)) {
                    let corners = t.map(|v| mesh.verts[v] * mm);
                    let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
                    if normal.len() > 1e-9 {
                        triangles.push(Triangle { corners, normal: normal.normalized(), piece: parts.len() });
                    }
                }
                parts.push(node.name.to_string());
            }
        }
        let tree = Tree::new(triangles.iter().map(|t| t.corners).enumerate());
        Self { triangles, tree, parts, mm }
    }

    fn place(&self, p: Vec3) -> [f64; 3] {
        // A micrometre is close enough, and keeps the report short.
        (p * (1.0 / self.mm)).to_array().map(|v| (v * 1e6).round() / 1e6)
    }

    /// Distance and number of the first triangle on the ray.
    fn first(&self, start: Vec3, ray: Vec3) -> Option<(f64, &Triangle)> {
        let mut best = None;
        self.tree.hits(start, ray, f64::INFINITY, |t, id| {
            best = Some((t, &self.triangles[id]));
            t
        });
        best
    }

    fn loose(&self) -> Vec<Loose> {
        let mut groups = Groups((0..self.parts.len()).collect());
        for a in &self.triangles {
            self.tree.near(&bounds(a.corners), TOUCH, |id| {
                let b = &self.triangles[id];
                if groups.root(a.piece) != groups.root(b.piece) && touch(&a.corners, &b.corners) {
                    groups.join(a.piece, b.piece);
                }
            });
        }
        let mut surface = vec![0.0; self.parts.len()];
        let mut corner: Vec<Option<Vec3>> = vec![None; self.parts.len()];
        for t in &self.triangles {
            let [a, b, c] = t.corners;
            surface[t.piece] += (b - a).cross(c - a).len() / 2.0;
            corner[t.piece].get_or_insert(a);
        }
        // What does not cut its surroundings lies inside them as a whole, or outside.
        for (piece, at) in corner.iter().enumerate().filter_map(|(piece, at)| Some((piece, (*at)?))) {
            for around in self.around(at) {
                groups.join(piece, around);
            }
        }
        let mut all: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for piece in (0..self.parts.len()).filter(|&p| corner[p].is_some()) {
            all.entry(groups.root(piece)).or_default().push(piece);
        }
        let size = |group: &[usize]| group.iter().map(|&p| surface[p]).sum::<f64>();
        let main = all.iter().max_by(|a, b| size(a.1).total_cmp(&size(b.1))).map(|(&root, _)| root);
        all.into_iter()
            .filter(|(root, _)| Some(*root) != main)
            .map(|(_, group)| {
                let mut parts: Vec<String> = group.iter().map(|&p| self.parts[p].clone()).collect();
                parts.dedup();
                let at = corner[group[0]].map_or([0.0; 3], |at| self.place(at));
                Loose { parts, pieces: group.len(), at }
            })
            .collect()
    }

    /// The pieces that `at` is inside of. A ray along an edge can miscount, so two of three decide.
    fn around(&self, at: Vec3) -> Vec<usize> {
        let mut votes: BTreeMap<usize, usize> = BTreeMap::new();
        for ray in [Vec3::new(0.301, 0.532, 0.791), Vec3::new(-0.687, 0.219, 0.693), Vec3::new(0.147, -0.923, -0.356)] {
            let mut out: BTreeMap<usize, i64> = BTreeMap::new();
            self.tree.hits(at, ray, f64::INFINITY, |_, id| {
                let t = &self.triangles[id];
                *out.entry(t.piece).or_default() += if t.normal.dot(ray) > 0.0 { 1 } else { -1 };
                f64::INFINITY
            });
            for (piece, _) in out.into_iter().filter(|(_, n)| *n > 0) {
                *votes.entry(piece).or_default() += 1;
            }
        }
        votes.into_iter().filter(|(_, n)| *n >= 2).map(|(piece, _)| piece).collect()
    }

    fn back_faces(&self) -> BackFaces {
        let all = bounds(self.triangles.iter().flat_map(|t| t.corners));
        let (size, far) = (all.size(), all.size().len() + 1.0);
        let met: Vec<(usize, Vec3, bool)> = (0..RAYS as u64)
            .into_par_iter()
            .filter_map(|i| {
                let mut r = Random::new(i);
                let through = all.min + Vec3::new(r.next() * size.x, r.next() * size.y, r.next() * size.z);
                let (up, turn) = (2.0 * r.next() - 1.0, std::f64::consts::TAU * r.next());
                let flat = (1.0 - up * up).sqrt();
                let ray = Vec3::new(flat * turn.cos(), flat * turn.sin(), up);
                let start = through - ray * far;
                let (t, met) = self.first(start, ray)?;
                Some((met.piece, start + ray * t, met.normal.dot(ray) > ALONG))
            })
            .collect();
        let mut parts: Vec<BackFace> = Vec::new();
        for (piece, at, _) in met.iter().filter(|(_, _, back)| *back) {
            let name = &self.parts[*piece];
            match parts.iter_mut().find(|p| p.part == *name) {
                Some(part) => part.rays += 1,
                None => parts.push(BackFace { part: name.clone(), rays: 1, at: self.place(*at) }),
            }
        }
        parts.sort_by_key(|p| std::cmp::Reverse(p.rays));
        BackFaces { rays: met.len(), parts }
    }

    fn flicker(&self) -> Vec<Flicker> {
        let spots: Vec<(usize, usize, f64, Vec3)> = (0..self.triangles.len())
            .into_par_iter()
            .flat_map_iter(|i| {
                let a = &self.triangles[i];
                let mut out = Vec::new();
                self.tree.near(&bounds(a.corners), FLICKER, |id| {
                    let b = &self.triangles[id];
                    if id > i && a.piece != b.piece && a.normal.dot(b.normal) > SAME_WAY {
                        if let Some((area, at)) = self.shown(&overlap(a, b), a.normal) {
                            out.push((a.piece, b.piece, area, at));
                        }
                    }
                });
                out
            })
            .collect();
        // Per pair of parts: the area that shows, and the largest spot of it.
        let mut pairs: BTreeMap<[&str; 2], (f64, f64, Vec3)> = BTreeMap::new();
        for (a, b, area, at) in spots {
            let mut names = [self.parts[a].as_str(), self.parts[b].as_str()];
            names.sort_unstable();
            let (sum, largest, place) = pairs.entry(names).or_insert((0.0, 0.0, at));
            *sum += area;
            if area > *largest {
                (*largest, *place) = (area, at);
            }
        }
        let mut out: Vec<Flicker> = pairs
            .into_iter()
            .filter(|(_, (area, ..))| *area >= SMALL)
            .map(|(names, (area, _, at))| Flicker {
                parts: names.map(String::from),
                area_mm2: (area * 10.0).round() / 10.0,
                at: self.place(at),
            })
            .collect();
        out.sort_by(|a, b| b.area_mm2.total_cmp(&a.area_mm2));
        out
    }

    /// How much of a flat shape can be seen, and a place where it can.
    fn shown(&self, shape: &[Vec3], normal: Vec3) -> Option<(f64, Vec3)> {
        let (&first, rest) = shape.split_first()?;
        let (mut area, mut place) = (0.0, None);
        for side in rest.windows(2) {
            let (p, q) = (side[0] - first, side[1] - first);
            let longest = p.len().max(q.len()).max((p - q).len());
            let steps = ((longest / STEP).ceil() as usize).clamp(1, STEPS);
            let cell = p.cross(q).len() / 2.0 / (steps * steps) as f64;
            if cell < 1e-9 {
                continue;
            }
            for (i, j) in (0..steps).flat_map(|i| (0..steps - i).map(move |j| (i, j))) {
                // Two triangles per square of the grid, but one at the long side.
                for third in [1.0 / 3.0, 2.0 / 3.0].into_iter().take(if i + j + 1 < steps { 2 } else { 1 }) {
                    let along = |k: usize| (k as f64 + third) / steps as f64;
                    let at = first + p * along(i) + q * along(j);
                    if self.open(at, normal) {
                        area += cell;
                        place.get_or_insert(at);
                    }
                }
            }
        }
        place.map(|at| (area, at))
    }

    /// Whether there is room in front of a face at `at`. A back face ahead means that `at` is
    /// inside something.
    fn open(&self, at: Vec3, normal: Vec3) -> bool {
        self.first(at + normal * ABOVE, normal).is_none_or(|(t, ahead)| t > ROOM && ahead.normal.dot(normal) < 0.0)
    }
}

/// Which pieces belong together: each points to another of its group, one to itself.
struct Groups(Vec<usize>);

impl Groups {
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// The part of `a` that lies over or under `b`, no further than [`FLICKER`] from it.
fn overlap(a: &Triangle, b: &Triangle) -> Vec<Vec3> {
    let mut shape = a.corners.to_vec();
    for (i, &corner) in b.corners.iter().enumerate() {
        let inward = b.normal.cross(b.corners[(i + 1) % 3] - corner);
        shape = keep(&shape, |p| (p - corner).dot(inward));
    }
    let height = |p: Vec3| (p - b.corners[0]).dot(b.normal);
    shape = keep(&shape, |p| FLICKER - height(p));
    keep(&shape, |p| FLICKER + height(p))
}

/// The part of a convex shape where `inside`, which changes evenly, is not negative.
fn keep(shape: &[Vec3], inside: impl Fn(Vec3) -> f64) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(shape.len() + 1);
    for (i, &p) in shape.iter().enumerate() {
        let q = shape[(i + 1) % shape.len()];
        let (a, b) = (inside(p), inside(q));
        if a >= 0.0 {
            out.push(p);
        }
        if (a < 0.0) != (b < 0.0) {
            out.push(p.lerp(q, a / (a - b)));
        }
    }
    out
}

/// Whether two triangles cut each other or come within [`TOUCH`].
fn touch(a: &[Vec3; 3], b: &[Vec3; 3]) -> bool {
    let edges = |t: &[Vec3; 3]| [[t[0], t[1]], [t[1], t[2]], [t[2], t[0]]];
    let near = TOUCH * TOUCH;
    a.iter().any(|&p| from_triangle(p, b) <= near)
        || b.iter().any(|&p| from_triangle(p, a) <= near)
        || edges(a).iter().any(|e| edges(b).iter().any(|f| between(e, f) <= near))
        || edges(a).iter().any(|e| pierces(e, b))
        || edges(b).iter().any(|e| pierces(e, a))
}

fn pierces([p, q]: &[Vec3; 2], t: &[Vec3; 3]) -> bool {
    let normal = (t[1] - t[0]).cross(t[2] - t[0]);
    let (a, b) = ((*p - t[0]).dot(normal), (*q - t[0]).dot(normal));
    (a < 0.0) != (b < 0.0) && over(p.lerp(*q, a / (a - b)), t, normal)
}

/// Whether `p`, seen along `normal`, is on the triangle.
fn over(p: Vec3, t: &[Vec3; 3], normal: Vec3) -> bool {
    (0..3).all(|i| normal.cross(t[(i + 1) % 3] - t[i]).dot(p - t[i]) >= 0.0)
}

/// Square of the distance from a point to a triangle.
fn from_triangle(p: Vec3, t: &[Vec3; 3]) -> f64 {
    let normal = (t[1] - t[0]).cross(t[2] - t[0]);
    if over(p, t, normal) {
        let height = (p - t[0]).dot(normal);
        return height * height / normal.len_sq();
    }
    (0..3).map(|i| between(&[p, p], &[t[i], t[(i + 1) % 3]])).fold(f64::INFINITY, f64::min)
}

/// Square of the distance between two lines with ends.
fn between([p, p2]: &[Vec3; 2], [q, q2]: &[Vec3; 2]) -> f64 {
    let (u, v, w) = (*p2 - *p, *q2 - *q, *p - *q);
    let (uu, uv, vv, uw, vw) = (u.dot(u), u.dot(v), v.dot(v), u.dot(w), v.dot(w));
    let part = |over: f64, under: f64| if under > 0.0 { (over / under).clamp(0.0, 1.0) } else { 0.0 };
    let across = uu * vv - uv * uv;
    // Lines side by side are equally far apart all along, so any start will do.
    let s = if across > 1e-12 * uu * vv { part(uv * vw - vv * uw, across) } else { 0.0 };
    let t = part(uv * s + vw, vv);
    let s = part(uv * t - uw, uu);
    (w + u * s - v * t).len_sq()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distance found by trying many places on both.
    fn tried(a: &[Vec3; 2], b: &[Vec3; 2]) -> f64 {
        let along = |l: &[Vec3; 2], i: usize| l[0].lerp(l[1], i as f64 / 200.0);
        (0..=200).flat_map(|i| (0..=200).map(move |j| (i, j))).map(|(i, j)| (along(a, i) - along(b, j)).len()).fold(f64::INFINITY, f64::min)
    }

    #[test]
    fn lines_are_as_far_apart_as_trying_many_places_says() {
        let mut r = Random::new(1);
        let mut point = || Vec3::new(r.next(), r.next(), r.next()) * 10.0;
        for i in 0..200 {
            let a = [point(), point()];
            // Every fourth pair lies side by side.
            let b = if i % 4 == 0 { let by = point(); [a[0] + by, a[1] + by] } else { [point(), point()] };
            let (exact, tried) = (between(&a, &b).sqrt(), tried(&a, &b));
            assert!(exact <= tried + 1e-9 && tried < exact + 0.1, "{exact} {tried}");
        }
    }

    #[test]
    fn a_point_is_measured_to_the_face_the_edge_or_the_corner() {
        let t = [Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0), Vec3::new(0.0, 10.0, 0.0)];
        for (p, distance) in [([2.0, 2.0, -3.0], 3.0), ([5.0, -4.0, 0.0], 4.0), ([-3.0, -4.0, 0.0], 5.0)] {
            assert!((from_triangle(Vec3::from_array(p), &t).sqrt() - distance).abs() < 1e-12, "{p:?}");
        }
    }

    #[test]
    fn triangles_that_cut_each_other_touch_even_far_from_corners_and_edges() {
        let flat = [Vec3::new(-50.0, -50.0, 0.0), Vec3::new(50.0, -50.0, 0.0), Vec3::new(0.0, 50.0, 0.0)];
        let upright = |x: f64| [Vec3::new(x, 0.0, -20.0), Vec3::new(x + 5.0, 0.0, 20.0), Vec3::new(x - 5.0, 0.0, 20.0)];
        assert!(touch(&flat, &upright(0.0)));
        assert!(!touch(&flat, &upright(60.0)));
    }
}
