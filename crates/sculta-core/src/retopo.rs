//! Automatic retopology: rebuild a part to a triangle budget with evenly shaped triangles that lie
//! on the original surface. The pipeline is Botsch and Kobbelt's isotropic remeshing: split long
//! edges, collapse short ones, flip toward valence six, relax along the surface and snap back.
//!
//! Sharp edges, open borders, material borders, UV seams and requested loops are features: they stay
//! lines of the new mesh and their corners do not move. UVs and vertex colours are carried over from
//! the source when every source face has them.

use crate::math::Vec3;
use crate::mesh::{PolyMesh, Tag};
use crate::retopo_clean::{self, Cleaned};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct RetopoOptions {
    /// Target triangle count. A quad counts as two.
    pub faces: usize,
    pub iterations: usize,
    /// Edges folded more than this many degrees are kept sharp.
    pub crease_deg: f64,
    /// Merge triangle pairs into quads where the shape allows.
    pub quads: bool,
    /// Planes `(point, normal)` to run an edge loop along, for joints that have to bend.
    pub loops: Vec<(Vec3, Vec3)>,
    /// Rounds of crease-keeping noise removal before rebuilding, for scans (0 = none).
    pub denoise: usize,
    /// Close open loops of at most this many edges first (0 = none).
    pub fill_holes: usize,
    /// Drop connected pieces with less than this part of the largest one's area (0 = keep all).
    pub min_shell: f64,
    /// Spheres `(centre, radius, scale)`: inside one, edges are `scale` times the normal length. Outside it
    /// the length eases back to normal over one more radius. Overlapping spheres multiply. Empty = one size.
    pub detail: Vec<(Vec3, f64, f64)>,
}

impl Default for RetopoOptions {
    fn default() -> Self {
        Self {
            faces: 2000,
            iterations: 6,
            crease_deg: 40.0,
            quads: false,
            loops: Vec::new(),
            denoise: 0,
            fill_holes: 0,
            min_shell: 0.0,
            detail: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RetopoReport {
    pub triangles: usize,
    pub quads: usize,
    pub source_triangles: usize,
    /// Largest distance between the two surfaces, sampled both ways, in model units.
    pub max_deviation: f64,
    pub mean_deviation: f64,
    /// What the clean-up options did. Deviations are measured from the cleaned surface.
    pub cleaned: Cleaned,
}

type Edge = (usize, usize);

fn edge(a: usize, b: usize) -> Edge {
    (a.min(b), a.max(b))
}

/// Closest point on triangle `abc` to `p` (Ericson, Real-Time Collision Detection 5.1.5).
fn closest_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(ap), ac.dot(ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(bp), ac.dot(bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(cp), ac.dot(cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let denom = 1.0 / (va + vb + vc);
    a + ab * (vb * denom) + ac * (vc * denom)
}

/// A bounding-volume tree over triangles for closest-point queries.
struct Surface {
    tris: Vec<[Vec3; 3]>,
    /// Index of each triangle as given, since building the tree reorders them.
    ids: Vec<usize>,
    nodes: Vec<Node>,
    /// Unit normal of each triangle, by its index as given.
    normals: Vec<Vec3>,
}

struct Node {
    min: Vec3,
    max: Vec3,
    /// Triangle range for a leaf, else the two children.
    span: (usize, usize),
    leaf: bool,
}

impl Surface {
    fn new(tris: Vec<[Vec3; 3]>) -> Self {
        let normals = tris.iter().map(|t| normal(t[0], t[1], t[2]).normalized()).collect();
        let mut nodes = Vec::new();
        let mut tagged: Vec<(usize, [Vec3; 3])> = tris.into_iter().enumerate().collect();
        let n = tagged.len();
        Self::build(&mut tagged, &mut nodes, 0, n);
        let (ids, tris) = tagged.into_iter().unzip();
        Self { tris, ids, nodes, normals }
    }

    /// Closest point on a triangle facing the same way as `n` (within 90 degrees). On a wall thinner
    /// than an edge the plain closest point can be on the far side; snapping there folds the shell
    /// through itself. Falls back to any triangle when none faces that way.
    fn closest_facing(&self, p: Vec3, n: Vec3) -> (Vec3, f64, usize) {
        let found = self.closest_where(p, |t| self.normals[t].dot(n) > 0.0);
        if found.1.is_finite() {
            found
        } else {
            self.closest_where(p, |_| true)
        }
    }

    fn build(tris: &mut [(usize, [Vec3; 3])], nodes: &mut Vec<Node>, start: usize, end: usize) -> usize {
        let mut min = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for p in tris[start..end].iter().flat_map(|t| &t.1) {
            min = min.min(*p);
            max = max.max(*p);
        }
        let id = nodes.len();
        nodes.push(Node { min, max, span: (start, end), leaf: true });
        if end - start > 4 {
            let size = max - min;
            let key = |t: &(usize, [Vec3; 3])| {
                let c = t.1[0] + t.1[1] + t.1[2];
                if size.x >= size.y && size.x >= size.z {
                    c.x
                } else if size.y >= size.z {
                    c.y
                } else {
                    c.z
                }
            };
            let mid = (end - start) / 2;
            tris[start..end].select_nth_unstable_by(mid, |a, b| key(a).total_cmp(&key(b)));
            let left = Self::build(tris, nodes, start, start + mid);
            let right = Self::build(tris, nodes, start + mid, end);
            nodes[id].span = (left, right);
            nodes[id].leaf = false;
        }
        id
    }

    fn closest(&self, p: Vec3) -> (Vec3, f64) {
        let (point, distance, _) = self.closest_where(p, |_| true);
        (point, distance)
    }

    /// Closest point, distance and triangle index among the triangles `wanted` accepts.
    fn closest_where(&self, p: Vec3, wanted: impl Fn(usize) -> bool) -> (Vec3, f64, usize) {
        let away = |n: &Node| (n.min - p).max(p - n.max).max(Vec3::new(0.0, 0.0, 0.0)).len_sq();
        let mut best = (p, f64::INFINITY, 0);
        let mut stack = vec![0usize];
        while let Some(i) = stack.pop() {
            let node = &self.nodes[i];
            if away(node) >= best.1 {
                continue;
            }
            if node.leaf {
                for (t, &id) in self.tris[node.span.0..node.span.1].iter().zip(&self.ids[node.span.0..node.span.1]) {
                    if !wanted(id) {
                        continue;
                    }
                    let q = closest_on_triangle(p, t[0], t[1], t[2]);
                    let d = (q - p).len_sq();
                    if d < best.1 {
                        best = (q, d, id);
                    }
                }
            } else {
                let (a, b) = node.span;
                // Nearer child on top, so it tightens the bound first.
                if away(&self.nodes[a]) < away(&self.nodes[b]) {
                    stack.extend([b, a]);
                } else {
                    stack.extend([a, b]);
                }
            }
        }
        (best.0, best.1.sqrt(), best.2)
    }
}

#[derive(Clone)]
struct Tri {
    v: [usize; 3],
    mat: u16,
    tags: smallvec::SmallVec<[Tag; 2]>,
    op_id: u32,
}

struct Work {
    pos: Vec<Vec3>,
    tris: Vec<Option<Tri>>,
    around: Vec<Vec<usize>>,
    features: BTreeSet<Edge>,
    live: usize,
}

/// A feature edge to slide along: its two ends and the (unnormalised) normal of the faces beside it.
type Crease = (Vec3, Vec3, Vec3);

fn normal(a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    (b - a).cross(c - a)
}

impl Work {
    fn tri(&self, t: usize) -> &Tri {
        self.tris[t].as_ref().expect("live triangle")
    }

    fn face_normal(&self, t: usize) -> Vec3 {
        let v = self.tri(t).v;
        normal(self.pos[v[0]], self.pos[v[1]], self.pos[v[2]]).normalized()
    }

    fn sharing(&self, a: usize, b: usize) -> Vec<usize> {
        self.around[a].iter().copied().filter(|&t| self.tri(t).v.contains(&b)).collect()
    }

    /// Area-weighted normal of the triangles around `v`.
    fn vertex_normal(&self, v: usize) -> Vec3 {
        self.around[v].iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &t| a + {
            let p = self.tri(t).v.map(|i| self.pos[i]);
            normal(p[0], p[1], p[2])
        })
    }

    fn neighbours(&self, v: usize) -> BTreeSet<usize> {
        self.around[v].iter().flat_map(|&t| self.tri(t).v).filter(|&u| u != v).collect()
    }

    fn feature_neighbours(&self, v: usize) -> Vec<usize> {
        self.neighbours(v).into_iter().filter(|&u| self.features.contains(&edge(u, v))).collect()
    }

    fn is_border(&self, v: usize) -> bool {
        self.neighbours(v).iter().any(|&u| self.sharing(v, u).len() == 1)
    }

    fn edges(&self) -> BTreeSet<Edge> {
        self.tris
            .iter()
            .flatten()
            .flat_map(|t| [edge(t.v[0], t.v[1]), edge(t.v[1], t.v[2]), edge(t.v[2], t.v[0])])
            .collect()
    }

    fn length(&self, (a, b): Edge) -> f64 {
        (self.pos[a] - self.pos[b]).len()
    }

    fn middle(&self, (a, b): Edge) -> Vec3 {
        (self.pos[a] + self.pos[b]) * 0.5
    }

    fn add(&mut self, tri: Tri) {
        let id = self.tris.len();
        for v in tri.v {
            self.around[v].push(id);
        }
        self.tris.push(Some(tri));
        self.live += 1;
    }

    fn remove(&mut self, t: usize) -> Tri {
        let tri = self.tris[t].take().expect("live triangle");
        for v in tri.v {
            self.around[v].retain(|&x| x != t);
        }
        self.live -= 1;
        tri
    }

    /// Cut the surface along a plane and keep the cut as a feature line.
    fn cut(&mut self, point: Vec3, normal: Vec3, snap: f64) {
        let side = |p: Vec3| (p - point).dot(normal);
        for v in 0..self.pos.len() {
            let d = side(self.pos[v]);
            if d.abs() < snap {
                self.pos[v] = self.pos[v] - normal * d;
            }
        }
        let on = snap * 1e-6;
        for (a, b) in self.edges() {
            let (da, db) = (side(self.pos[a]), side(self.pos[b]));
            if da.abs() > on && db.abs() > on && (da > 0.0) != (db > 0.0) {
                let at = self.pos[a] + (self.pos[b] - self.pos[a]) * (da / (da - db));
                self.split_at((a, b), at);
            }
        }
        for (a, b) in self.edges() {
            if side(self.pos[a]).abs() <= on && side(self.pos[b]).abs() <= on {
                self.features.insert((a, b));
            }
        }
    }

    fn split(&mut self, (a, b): Edge) {
        self.split_at((a, b), (self.pos[a] + self.pos[b]) * 0.5);
    }

    fn split_at(&mut self, (a, b): Edge, at: Vec3) {
        let shared = self.sharing(a, b);
        if shared.is_empty() {
            return;
        }
        let m = self.pos.len();
        self.pos.push(at);
        self.around.push(Vec::new());
        for t in shared {
            let tri = self.remove(t);
            // Replace each end of the edge by the midpoint in turn; winding is kept.
            for end in [a, b] {
                let mut half = tri.clone();
                for v in &mut half.v {
                    if *v == end {
                        *v = m;
                    }
                }
                self.add(half);
            }
        }
        if self.features.remove(&edge(a, b)) {
            self.features.insert(edge(a, m));
            self.features.insert(edge(m, b));
        }
    }

    /// Move `a` onto `b`, if that keeps the surface a manifold with no folded triangle.
    fn collapse(&mut self, a: usize, b: usize, longest: &dyn Fn(Vec3) -> f64) -> bool {
        let shared = self.sharing(a, b);
        if shared.is_empty() || shared.len() > 2 {
            return false;
        }
        let on_feature = self.features.contains(&edge(a, b));
        let lines = self.feature_neighbours(a).len();
        // A corner stays; a vertex on a feature line may only slide along it.
        if lines > 0 && (lines != 2 || !on_feature) {
            return false;
        }
        // Joining two borders across the inside would pinch the surface.
        if shared.len() == 2 && self.is_border(a) && self.is_border(b) {
            return false;
        }
        // Link condition: the only shared neighbours are the corners opposite the edge.
        let common = self.neighbours(a).intersection(&self.neighbours(b)).count();
        if common != shared.len() {
            return false;
        }
        let keep: Vec<usize> = self.around[a].iter().copied().filter(|t| !shared.contains(t)).collect();
        if keep.is_empty() || self.neighbours(a).union(&self.neighbours(b)).count() < 5 {
            return false;
        }
        for &t in &keep {
            let v = self.tri(t).v;
            let before = v.map(|i| self.pos[i]);
            let after = v.map(|i| self.pos[if i == a { b } else { i }]);
            let (n0, n1) = (normal(before[0], before[1], before[2]), normal(after[0], after[1], after[2]));
            if n1.len() < 1e-12 || n0.normalized().dot(n1.normalized()) < 0.6 {
                return false;
            }
            if after.iter().zip(after.iter().cycle().skip(1)).any(|(p, q)| (*p - *q).len() > longest((*p + *q) * 0.5)) {
                return false;
            }
        }
        for n in self.feature_neighbours(a) {
            self.features.remove(&edge(a, n));
            if n != b {
                self.features.insert(edge(b, n));
            }
        }
        for t in shared {
            self.remove(t);
        }
        for t in keep {
            let mut tri = self.remove(t);
            for v in &mut tri.v {
                if *v == a {
                    *v = b;
                }
            }
            self.add(tri);
        }
        true
    }

    /// Swap the diagonal of the two triangles on `ab` when that evens out vertex valence.
    fn flip(&mut self, (a, b): Edge) {
        let shared = self.sharing(a, b);
        if shared.len() != 2 || self.features.contains(&edge(a, b)) {
            return;
        }
        let opposite = |t: usize| self.tri(t).v.into_iter().find(|&v| v != a && v != b);
        // `first` runs a -> b.
        let runs_ab = |t: usize| {
            let v = self.tri(t).v;
            (0..3).any(|i| v[i] == a && v[(i + 1) % 3] == b)
        };
        let (first, second) = if runs_ab(shared[0]) { (shared[0], shared[1]) } else { (shared[1], shared[0]) };
        let (Some(c), Some(d)) = (opposite(first), opposite(second)) else { return };
        if c == d || !self.sharing(c, d).is_empty() {
            return;
        }
        let want = |v: usize| if self.is_border(v) { 4_i64 } else { 6 };
        let valence = |v: usize| self.neighbours(v).len() as i64;
        let cost = |d_a: i64, d_c: i64| {
            [(a, d_a), (b, d_a), (c, d_c), (d, d_c)]
                .iter()
                .map(|&(v, delta)| (valence(v) + delta - want(v)).pow(2))
                .sum::<i64>()
        };
        if cost(-1, 1) >= cost(0, 0) {
            return;
        }
        let old = self.face_normal(first) + self.face_normal(second);
        let p = |v: usize| self.pos[v];
        for tri in [[c, a, d], [d, b, c]] {
            let n = normal(p(tri[0]), p(tri[1]), p(tri[2]));
            if n.len() < 1e-12 || n.normalized().dot(old.normalized()) < 0.7 {
                return;
            }
        }
        let template = self.remove(first);
        self.remove(second);
        for v in [[c, a, d], [d, b, c]] {
            self.add(Tri { v, ..template.clone() });
        }
    }

    /// Even out the spacing along the surface, then put every vertex back on the source.
    fn relax(&mut self, source: &Surface, creases: &[Crease]) {
        // One at a time, so each move is checked against where its neighbours now are.
        for v in 0..self.pos.len() {
            if self.around[v].is_empty() {
                continue;
            }
            let p = self.pos[v];
            let lines = self.feature_neighbours(v);
            if lines.len() == 2 {
                let mid = (self.pos[lines[0]] + self.pos[lines[1]]) * 0.5;
                let target = p + (mid - p) * 0.5;
                // within 60 degrees: the inner and outer rim of a thin lip both face partly up, so "not
                // opposite" is not enough to tell them apart
                let facing = self.vertex_normal(v).normalized();
                let own = |c: &Crease| c.2.normalized().dot(facing) > 0.5;
                let any_own = creases.iter().any(own);
                let snapped = creases
                    .iter()
                    .filter(|c| !any_own || own(c))
                    .map(|&(a, b, _)| {
                        let ab = b - a;
                        a + ab * ((target - a).dot(ab) / ab.len_sq().max(1e-18)).clamp(0.0, 1.0)
                    })
                    .min_by(|x, y| (*x - target).len_sq().total_cmp(&(*y - target).len_sq()))
                    .unwrap_or(p);
                self.try_move(v, snapped);
            } else if lines.is_empty() {
                let ring = self.neighbours(v);
                let centre = ring.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &u| a + self.pos[u]) * (1.0 / ring.len() as f64);
                let n = self.around[v]
                    .iter()
                    .fold(Vec3::new(0.0, 0.0, 0.0), |a, &t| a + self.face_normal(t))
                    .normalized();
                let step = centre - p;
                let along = step - n * n.dot(step);
                self.try_move(v, source.closest_facing(p + along, n).0);
            }
        }
    }

    /// Move `v`, unless that folds or flattens one of its triangles. Snapping to the closest point
    /// can otherwise jump across a narrow groove onto the next ridge.
    fn try_move(&mut self, v: usize, to: Vec3) {
        let ok = self.around[v].iter().all(|&t| {
            let ids = self.tri(t).v;
            let before = ids.map(|i| self.pos[i]);
            let after = ids.map(|i| if i == v { to } else { self.pos[i] });
            let (a, b) = (normal(before[0], before[1], before[2]), normal(after[0], after[1], after[2]));
            b.len() > 1e-12 && a.normalized().dot(b.normalized()) > 0.8
        });
        if ok {
            self.pos[v] = to;
        }
    }

    fn by_length(&self, longest_first: bool) -> Vec<Edge> {
        let mut edges: Vec<Edge> = self.edges().into_iter().collect();
        edges.sort_by(|&x, &y| {
            let order = self.length(x).total_cmp(&self.length(y));
            if longest_first { order.reverse() } else { order }
        });
        edges
    }
}

/// Signed area times two of the worst angle in a quad `q`, as the largest deviation from 90 degrees.
fn quad_skew(q: [Vec3; 4]) -> f64 {
    (0..4)
        .map(|i| {
            let a = (q[(i + 3) % 4] - q[i]).normalized();
            let b = (q[(i + 1) % 4] - q[i]).normalized();
            (a.dot(b).clamp(-1.0, 1.0).acos().to_degrees() - 90.0).abs()
        })
        .fold(0.0, f64::max)
}

/// UVs and colours of the source, sampled for a rebuilt face from one UV island, so a face never
/// straddles a seam.
struct Attributes {
    uvs: Vec<[[f32; 2]; 3]>,
    colors: Vec<[[f32; 4]; 3]>,
    island: Vec<usize>,
}

impl Attributes {
    fn new(mesh: &PolyMesh, tris: &[[usize; 3]], corners: &[(usize, [usize; 3])]) -> Self {
        let has_uv = mesh.faces.iter().all(|f| f.uvs.len() == f.verts.len());
        let has_color = mesh.faces.iter().all(|f| f.colors.len() == f.verts.len());
        let uvs: Vec<[[f32; 2]; 3]> =
            if has_uv { corners.iter().map(|&(f, c)| c.map(|k| mesh.faces[f].uvs[k])).collect() } else { Vec::new() };
        let colors = if has_color {
            corners.iter().map(|&(f, c)| c.map(|k| mesh.faces[f].colors[k])).collect()
        } else {
            Vec::new()
        };
        // Union triangles across edges whose UVs agree.
        let mut parent: Vec<usize> = (0..tris.len()).collect();
        fn root(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut seen: BTreeMap<Edge, usize> = BTreeMap::new();
        for (t, v) in tris.iter().enumerate() {
            for i in 0..3 {
                let key = edge(v[i], v[(i + 1) % 3]);
                if let Some(&other) = seen.get(&key) {
                    if uvs.is_empty() || !Self::seam(&uvs, tris, t, other, key) {
                        let (a, b) = (root(&mut parent, t), root(&mut parent, other));
                        parent[a] = b;
                    }
                } else {
                    seen.insert(key, t);
                }
            }
        }
        let island = (0..tris.len()).map(|t| root(&mut parent, t)).collect();
        Self { uvs, colors, island }
    }

    fn seam(uvs: &[[[f32; 2]; 3]], tris: &[[usize; 3]], s: usize, t: usize, (a, b): Edge) -> bool {
        [a, b].iter().any(|&v| {
            let at = |tri: usize| tris[tri].iter().position(|&x| x == v).map(|k| uvs[tri][k]);
            match (at(s), at(t)) {
                (Some(p), Some(q)) => (p[0] - q[0]).abs() > 1e-5 || (p[1] - q[1]).abs() > 1e-5,
                _ => false,
            }
        })
    }

    fn apply(&self, out: &mut PolyMesh, surface: &Surface, source: &[[Vec3; 3]]) {
        if self.uvs.is_empty() && self.colors.is_empty() {
            return;
        }
        for fi in 0..out.faces.len() {
            let points: Vec<Vec3> = out.faces[fi].verts.iter().map(|&v| out.verts[v]).collect();
            let middle = points.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &p| a + p) * (1.0 / points.len() as f64);
            let home = self.island[surface.closest_where(middle, |_| true).2];
            let picks: Vec<(usize, [f32; 3])> = points
                .iter()
                .map(|&p| {
                    // Pulled a little inward so a corner on a seam picks this side of it.
                    let (q, _, t) = surface.closest_where(p + (middle - p) * 1e-3, |t| self.island[t] == home);
                    let q = q + (p - (p + (middle - p) * 1e-3));
                    let [a, b, c] = source[t];
                    let n = normal(a, b, c);
                    let area = n.len_sq().max(1e-30);
                    let w0 = normal(q, b, c).dot(n) / area;
                    let w1 = normal(a, q, c).dot(n) / area;
                    (t, [w0 as f32, w1 as f32, (1.0 - w0 - w1) as f32])
                })
                .collect();
            let face = &mut out.faces[fi];
            if !self.uvs.is_empty() {
                face.uvs = picks
                    .iter()
                    .map(|&(t, w)| std::array::from_fn(|i| (0..3).map(|k| self.uvs[t][k][i] * w[k]).sum()))
                    .collect();
            }
            if !self.colors.is_empty() {
                face.colors = picks
                    .iter()
                    .map(|&(t, w)| std::array::from_fn(|i| (0..3).map(|k| self.colors[t][k][i] * w[k]).sum::<f32>().clamp(0.0, 1.0)))
                    .collect();
            }
        }
    }
}

/// A scan's triangles are too uneven to filter, so even them out first, with no creases to hold them.
fn regularise(mesh: &PolyMesh, faces: usize) -> Result<PolyMesh, String> {
    // Four times the budget, so the pre-pass keeps more detail than the result can.
    let even = RetopoOptions {
        faces: (faces.max(2000) * 4).min(200_000),
        iterations: 8,
        crease_deg: 180.0,
        ..RetopoOptions::default()
    };
    Ok(retopo(mesh, &even)?.0)
}

/// Rebuild `mesh` to about `opts.faces` triangles.
pub fn retopo(mesh: &PolyMesh, opts: &RetopoOptions) -> Result<(PolyMesh, RetopoReport), String> {
    if !(8..=200_000).contains(&opts.faces) {
        return Err("retopo: faces must be 8 to 200000".into());
    }
    if !(1..=30).contains(&opts.iterations) || !(opts.crease_deg > 0.0 && opts.crease_deg <= 180.0) {
        return Err("retopo: iterations must be 1 to 30 and crease above 0 up to 180 degrees".into());
    }
    if opts.denoise > 20 || !(0.0..1.0).contains(&opts.min_shell) {
        return Err("retopo: denoise must be 0 to 20 and min_shell 0 up to below 1".into());
    }
    for &(c, radius, scale) in &opts.detail {
        let finite = [c.x, c.y, c.z, radius, scale].iter().all(|v| v.is_finite());
        if !finite || radius <= 0.0 || !(0.1..=10.0).contains(&scale) {
            return Err("retopo: detail is (x, y, z, radius, scale) with a radius above 0 and a scale from 0.1 to 10".into());
        }
    }
    // Report the triangles that came in, not what the clean-up made of them.
    let given: usize = mesh.faces.iter().map(|f| f.verts.len().saturating_sub(2)).sum();
    let tidied;
    let mut cleaned = Cleaned::default();
    let tidied_input = opts.denoise > 0 || opts.fill_holes > 0 || opts.min_shell > 0.0;
    let mesh = if tidied_input {
        let (mut ready, done) = retopo_clean::clean(mesh, opts.fill_holes, opts.min_shell);
        cleaned = done;
        if opts.denoise > 0 {
            ready = regularise(&ready, opts.faces)?;
            retopo_clean::denoise(&mut ready, opts.denoise);
        }
        tidied = ready;
        &tidied
    } else {
        mesh
    };
    let mut work = Work {
        pos: mesh.verts.clone(),
        tris: Vec::new(),
        around: vec![Vec::new(); mesh.verts.len()],
        features: BTreeSet::new(),
        live: 0,
    };
    let mut corner_of: Vec<(usize, [usize; 3])> = Vec::new();
    for (fi, face) in mesh.faces.iter().enumerate() {
        for corners in mesh.triangulate_face_corners(fi) {
            let v = corners.map(|k| face.verts[k]);
            if v[0] != v[1] && v[1] != v[2] && v[2] != v[0] {
                corner_of.push((fi, corners));
                work.add(Tri { v, mat: face.mat_id, tags: face.tags.clone(), op_id: face.op_id });
            }
        }
    }
    if work.live == 0 {
        return Err("retopo: empty mesh".into());
    }
    let source_triangles = work.live;
    let source: Vec<[Vec3; 3]> = work.tris.iter().flatten().map(|t| t.v.map(|i| work.pos[i])).collect();
    let area: f64 = source.iter().map(|t| normal(t[0], t[1], t[2]).len() * 0.5).sum();
    // Edge length factor at a point: `scale` inside a detail sphere, easing to 1 over one more radius.
    let size = |p: Vec3| -> f64 {
        opts.detail.iter().fold(1.0, |s, &(c, r, k)| {
            let d = (p - c).len();
            let w = if d <= r {
                1.0
            } else if d < 2.0 * r {
                0.5 * (1.0 + (std::f64::consts::PI * (d - r) / r).cos())
            } else {
                0.0
            };
            s * (1.0 + (k - 1.0) * w)
        })
    };

    let source_ids: Vec<[usize; 3]> = work.tris.iter().flatten().map(|t| t.v).collect();
    let attributes = Attributes::new(mesh, &source_ids, &corner_of);
    let sharp = opts.crease_deg.to_radians().cos();
    for (a, b) in work.edges() {
        let shared = work.sharing(a, b);
        let is_feature = match shared[..] {
            [s, t] => {
                work.tri(s).mat != work.tri(t).mat
                    || work.face_normal(s).dot(work.face_normal(t)) < sharp
                    || (!attributes.uvs.is_empty() && Attributes::seam(&attributes.uvs, &source_ids, s, t, (a, b)))
            }
            _ => true,
        };
        if is_feature {
            work.features.insert((a, b));
        }
    }
    let surface = Surface::new(source.clone());
    // Edge length of equilateral triangles that would cover the area with the budget. With detail, a
    // triangle at a point costs `size` squared less area, so the area is weighted by 1 / size^2.
    let target = if opts.detail.is_empty() {
        (4.0 * area / (3.0_f64.sqrt() * opts.faces as f64)).sqrt()
    } else {
        let weighted: f64 = source
            .iter()
            .map(|t| {
                let s = size((t[0] + t[1] + t[2]) * (1.0 / 3.0));
                normal(t[0], t[1], t[2]).len() * 0.5 / (s * s)
            })
            .sum();
        (4.0 * weighted / (3.0_f64.sqrt() * opts.faces as f64)).sqrt()
    };
    for &(point, along) in &opts.loops {
        if along.len_sq() < 1e-18 {
            return Err("retopo: a loop needs a direction".into());
        }
        work.cut(point, along.normalized(), target * 0.15);
    }
    // Each crease segment keeps the mean normal of the faces on either side, so a vertex only slides
    // along a crease on its own side of a thin wall (the inner and outer rim of a cup are close and parallel).
    let creases: Vec<Crease> = work
        .features
        .iter()
        .map(|&(a, b)| {
            let n = work.sharing(a, b).iter().fold(Vec3::new(0.0, 0.0, 0.0), |acc, &t| acc + work.face_normal(t));
            (work.pos[a], work.pos[b], n)
        })
        .collect();
    let short_at = |p: Vec3| target * size(p) * 0.8;
    let long_at = |p: Vec3| target * size(p) * 4.0 / 3.0;
    // Curvature below `crease` (shallow ribs, a rounded edge) is not a feature line, but an
    // even mesh would step straight over it. When meeting the face budget, edges are dropped
    // flattest first (weighted by how far the source turns between their ends), so ribs keep
    // vertices along their crests.
    let source_normals: Vec<Vec3> = source.iter().map(|t| normal(t[0], t[1], t[2]).normalized()).collect();
    // Source normal under each vertex, valid until `relax` moves vertices (then cleared).
    let normal_cache: std::cell::RefCell<Vec<Option<Vec3>>> = std::cell::RefCell::new(Vec::new());
    let turn = |work: &Work, (a, b): Edge| -> f64 {
        let mut cache = normal_cache.borrow_mut();
        if cache.len() < work.pos.len() {
            cache.resize(work.pos.len(), None);
        }
        let mut n = |v: usize| {
            *cache[v].get_or_insert_with(|| source_normals[surface.closest_facing(work.pos[v], work.vertex_normal(v)).2])
        };
        n(a).dot(n(b)).clamp(-1.0, 1.0).acos().to_degrees()
    };
    const MAX_TURN: f64 = 9.0;
    for _ in 0..opts.iterations {
        for _pass in 0..16 {
            let too_long: Vec<Edge> =
                work.by_length(true).into_iter().filter(|&e| work.length(e) > long_at(work.middle(e))).collect();
            if too_long.is_empty() || work.live > opts.faces * 8 {
                break;
            }
            for e in too_long {
                if work.length(e) > long_at(work.middle(e)) {
                    work.split(e);
                }
            }
        }
        for (a, b) in work.by_length(false) {
            let short_enough = work.length((a, b)) < short_at(work.middle((a, b)));
            if !work.sharing(a, b).is_empty() && short_enough && !work.collapse(a, b, &long_at) {
                work.collapse(b, a, &long_at);
            }
        }
        for e in work.edges() {
            work.flip(e);
        }
        work.relax(&surface, &creases);
        normal_cache.borrow_mut().clear();
    }
    // Meet the budget: drop the shortest edges until there is no more than asked.
    for _pass in 0..8 {
        if work.live <= opts.faces {
            break;
        }
        // Flat stretches give up their edges before curved ones.
        let mut order: Vec<(f64, Edge)> =
            work.edges().into_iter().map(|e| (work.length(e) / size(work.middle(e)) * (1.0 + turn(&work, e) / (2.0 * MAX_TURN)), e)).collect();
        order.sort_by(|x, y| x.0.total_cmp(&y.0));
        for (_, (a, b)) in order {
            if work.live <= opts.faces {
                break;
            }
            if !work.sharing(a, b).is_empty() && !work.collapse(a, b, &|_: Vec3| f64::INFINITY) {
                work.collapse(b, a, &|_: Vec3| f64::INFINITY);
            }
        }
        for e in work.edges() {
            work.flip(e);
        }
        work.relax(&surface, &creases);
        normal_cache.borrow_mut().clear();
    }

    // Distances both ways: the new surface from the old, and detail the new one lost.
    let samples = |tris: &[[Vec3; 3]]| -> Vec<Vec3> {
        tris.iter().flat_map(|t| [t[0], t[1], t[2], (t[0] + t[1] + t[2]) * (1.0 / 3.0)]).collect()
    };
    let result: Vec<[Vec3; 3]> = work.tris.iter().flatten().map(|t| t.v.map(|i| work.pos[i])).collect();
    let rebuilt = Surface::new(result.clone());
    let distances: Vec<f64> = samples(&result)
        .iter()
        .map(|&p| surface.closest(p).1)
        .chain(samples(&source).iter().map(|&p| rebuilt.closest(p).1))
        .collect();

    // Pair triangles into quads, best shaped first.
    let mut partner: BTreeMap<usize, [usize; 4]> = BTreeMap::new();
    let mut used = BTreeSet::new();
    if opts.quads {
        let mut pairs: Vec<(f64, usize, usize, [usize; 4])> = Vec::new();
        for (a, b) in work.edges() {
            let shared = work.sharing(a, b);
            if shared.len() != 2 || work.features.contains(&(a, b)) {
                continue;
            }
            let (s, t) = (shared[0], shared[1]);
            if work.face_normal(s).dot(work.face_normal(t)) < 0.9 {
                continue;
            }
            // Walk triangle `s`, putting the far corner of `t` in the middle of the shared edge.
            let v = work.tri(s).v;
            let Some(start) = (0..3).find(|&i| edge(v[i], v[(i + 1) % 3]) == (a, b)) else { continue };
            let Some(d) = work.tri(t).v.into_iter().find(|&x| x != a && x != b) else { continue };
            let quad = [v[start], d, v[(start + 1) % 3], v[(start + 2) % 3]];
            let skew = quad_skew(quad.map(|i| work.pos[i]));
            if skew < 55.0 {
                pairs.push((skew, s, t, quad));
            }
        }
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        for (_, s, t, quad) in pairs {
            if !used.contains(&s) && !used.contains(&t) {
                used.extend([s, t]);
                partner.insert(s, quad);
            }
        }
    }

    let mut out = PolyMesh::new();
    out.materials = mesh.materials.clone();
    out.smooth_angle_deg = mesh.smooth_angle_deg;
    out.weighted_normals = mesh.weighted_normals;
    out.pivot = mesh.pivot;
    let mut index = vec![usize::MAX; work.pos.len()];
    for (t, tri) in work.tris.iter().enumerate() {
        let Some(tri) = tri else { continue };
        let corners: smallvec::SmallVec<[usize; 4]> = match partner.get(&t) {
            Some(quad) => quad.iter().copied().collect(),
            None if used.contains(&t) => continue,
            None => tri.v.iter().copied().collect(),
        };
        let mapped: smallvec::SmallVec<[usize; 4]> = corners
            .into_iter()
            .map(|v| {
                if index[v] == usize::MAX {
                    index[v] = out.verts.len();
                    out.verts.push(work.pos[v]);
                }
                index[v]
            })
            .collect();
        let face = out.add_face_with_tags(mapped, tri.op_id, None, &tri.tags);
        out.faces[face].mat_id = tri.mat;
    }
    attributes.apply(&mut out, &surface, &source);
    let report = RetopoReport {
        triangles: work.live,
        quads: partner.len(),
        source_triangles: if tidied_input { given } else { source_triangles },
        max_deviation: distances.iter().copied().fold(0.0, f64::max),
        mean_deviation: distances.iter().sum::<f64>() / distances.len().max(1) as f64,
        cleaned,
    };
    Ok((out, report))
}
