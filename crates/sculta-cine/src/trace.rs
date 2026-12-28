//! Rays against a frame's triangles and strands of hair, for the photoreal style: an 8-wide
//! bounding volume hierarchy, split by the surface area heuristic.
//!
//! Boxes and shapes are tested eight at a time in plain loops over arrays, which the
//! compiler turns into vector code: once for any CPU and once for those with AVX2. Both
//! do the same arithmetic, so the pictures do not depend on the machine.

use crate::math::{add, cross, dot, scale, sub, V3};

/// A world-space triangle and the part and triangle it came from.
#[derive(Clone, Copy)]
pub(crate) struct Tri {
    pub v0: V3,
    pub e1: V3,
    pub e2: V3,
    pub part: u32,
    pub tri: u32,
    /// Stops every ray: no alpha, holes or glass to look up.
    pub solid: bool,
}

/// Where a ray meets a triangle, with the weights of its second and third corners.
#[derive(Clone, Copy)]
pub(crate) struct Hit {
    pub t: f32,
    pub b: [f32; 2],
    pub tri: Tri,
}

#[derive(Clone, Copy)]
pub(crate) struct Bounds {
    lo: V3,
    hi: V3,
}

impl Bounds {
    const EMPTY: Bounds = Bounds { lo: [f32::INFINITY; 3], hi: [f32::NEG_INFINITY; 3] };

    fn with(self, o: Bounds) -> Bounds {
        Bounds { lo: [0, 1, 2].map(|k| self.lo[k].min(o.lo[k])), hi: [0, 1, 2].map(|k| self.hi[k].max(o.hi[k])) }
    }

    fn half_area(&self) -> f32 {
        let d = sub(self.hi, self.lo);
        if d[0] < 0.0 { 0.0 } else { d[0] * d[1] + d[1] * d[2] + d[2] * d[0] }
    }

    fn centre(&self) -> V3 {
        scale(add(self.lo, self.hi), 0.5)
    }
}

/// Children per node, and triangles per leaf.
const WIDE: usize = 8;
type Lanes = [f32; WIDE];

/// Children side by side: bounds by axis, then what each is.
#[repr(align(64))]
struct Node {
    lo: [Lanes; 3],
    hi: [Lanes; 3],
    /// A node's place, or with the top bit set a leaf's in `packs`.
    at: [u32; WIDE],
}

const LEAF: u32 = 1 << 31;

/// Something a tree can hold.
pub(crate) trait Shape {
    /// A leaf's shapes side by side, and their places in the list the tree was made from.
    type Pack;
    /// Empty places: nothing hits them.
    fn empty() -> Self::Pack;
    fn put(&self, pack: &mut Self::Pack, lane: usize, index: u32);
    fn places(pack: &Self::Pack) -> &[u32; WIDE];
    fn bounds(&self) -> Bounds;
    fn meet(pack: &Self::Pack, o: V3, d: V3, far: f32) -> Met;
}

/// A leaf's triangles side by side. Empty places have no area, so nothing hits them.
#[repr(align(64))]
pub(crate) struct Pack {
    v0: [Lanes; 3],
    e1: [Lanes; 3],
    e2: [Lanes; 3],
    /// Places in `tris`.
    tri: [u32; WIDE],
}

impl Shape for Tri {
    type Pack = Pack;

    fn empty() -> Pack {
        Pack { v0: [[0.0; WIDE]; 3], e1: [[0.0; WIDE]; 3], e2: [[0.0; WIDE]; 3], tri: [0; WIDE] }
    }

    fn put(&self, pack: &mut Pack, i: usize, index: u32) {
        for k in 0..3 {
            (pack.v0[k][i], pack.e1[k][i], pack.e2[k][i]) = (self.v0[k], self.e1[k], self.e2[k]);
        }
        pack.tri[i] = index;
    }

    #[inline(always)]
    fn places(pack: &Pack) -> &[u32; WIDE] {
        &pack.tri
    }

    fn bounds(&self) -> Bounds {
        let (b, c) = (add(self.v0, self.e1), add(self.v0, self.e2));
        let mut out = Bounds::EMPTY;
        for p in [self.v0, b, c] {
            out = out.with(Bounds { lo: p, hi: p });
        }
        out
    }

    #[inline(always)]
    fn meet(pack: &Pack, o: V3, d: V3, far: f32) -> Met {
        meet(pack, o, d, far)
    }
}

/// A piece of a strand of hair: a straight, tapering thread between two points.
#[derive(Clone, Copy)]
pub(crate) struct Thread {
    pub a: V3,
    pub b: V3,
    /// Radius at either end.
    pub r: [f32; 2],
}

/// A leaf's threads side by side. Empty places have a radius below 0.
#[repr(align(64))]
pub(crate) struct Skein {
    a: [Lanes; 3],
    e: [Lanes; 3],
    r0: Lanes,
    dr: Lanes,
    place: [u32; WIDE],
}

impl Shape for Thread {
    type Pack = Skein;

    fn empty() -> Skein {
        Skein { a: [[0.0; WIDE]; 3], e: [[0.0; WIDE]; 3], r0: [-1.0; WIDE], dr: [0.0; WIDE], place: [0; WIDE] }
    }

    fn put(&self, pack: &mut Skein, i: usize, index: u32) {
        for k in 0..3 {
            (pack.a[k][i], pack.e[k][i]) = (self.a[k], self.b[k] - self.a[k]);
        }
        (pack.r0[i], pack.dr[i], pack.place[i]) = (self.r[0], self.r[1] - self.r[0], index);
    }

    #[inline(always)]
    fn places(pack: &Skein) -> &[u32; WIDE] {
        &pack.place
    }

    fn bounds(&self) -> Bounds {
        let end = |p: V3, r: f32| Bounds { lo: p.map(|c| c - r), hi: p.map(|c| c + r) };
        end(self.a, self.r[0]).with(end(self.b, self.r[1]))
    }

    /// Where the ray passes nearest to each thread's middle, if that is within its radius: a
    /// flat ribbon that always faces the ray. What light does in the round thread is the
    /// shading's to work out. `u` is how far along the thread.
    #[inline(always)]
    fn meet(p: &Skein, o: V3, d: V3, far: f32) -> Met {
        let (mut t, mut us) = ([f32::INFINITY; WIDE], [0.0; WIDE]);
        for i in 0..WIDE {
            let at = |a: &[Lanes; 3]| [a[0][i], a[1][i], a[2][i]];
            let (w, e) = (sub(at(&p.a), o), at(&p.e));
            let (dw, ew, de, ee) = (dot(d, w), dot(e, w), dot(d, e), dot(e, e));
            let gap = ee - de * de;
            let s = (de * dw - ew) / if gap > 1e-14 { gap } else { 1e-14 };
            let s = if s > 0.0 { s } else { 0.0 };
            let s = if s < 1.0 { s } else { 1.0 };
            let z = dw + s * de;
            let off = sub(add(w, scale(e, s)), scale(d, z));
            let r = p.r0[i] + s * p.dr[i];
            let hit = (r > 0.0) & (dot(off, off) < r * r) & (z > 0.0) & (z < far);
            t[i] = if hit { z } else { f32::INFINITY };
            us[i] = s;
        }
        Met { t, u: us, v: [0.0; WIDE] }
    }
}

const BINS: usize = 16;
/// Levels split by cost; below them ranges are halved, which bounds the depth.
const BY_COST: usize = 16;

pub(crate) struct Tree<S: Shape> {
    nodes: Vec<Node>,
    packs: Vec<S::Pack>,
    /// Bounds of everything.
    pub lo: V3,
    pub hi: V3,
}

/// The triangles of a scene.
pub(crate) struct Bvh {
    tree: Tree<Tri>,
    tris: Vec<Tri>,
    pub lo: V3,
    pub hi: V3,
}

/// Nodes still to look at. Few rays need more than fit in `near`.
struct Todo {
    near: [(f32, u32); 24],
    n: usize,
    more: Vec<(f32, u32)>,
}

impl Todo {
    #[inline(always)]
    fn push(&mut self, x: (f32, u32)) {
        if self.n < self.near.len() {
            self.near[self.n] = x;
            self.n += 1;
        } else {
            self.more.push(x);
        }
    }

    #[inline(always)]
    fn pop(&mut self) -> Option<(f32, u32)> {
        if self.n == self.near.len() {
            if let Some(x) = self.more.pop() {
                return Some(x);
            }
        }
        self.n = self.n.checked_sub(1)?;
        Some(self.near[self.n])
    }
}

struct Prim {
    bounds: Bounds,
    centre: V3,
    index: u32,
}

impl<S: Shape> Tree<S> {
    pub fn new(shapes: &[S]) -> Self {
        let mut prims: Vec<Prim> = shapes
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let bounds = t.bounds();
                Prim { bounds, centre: bounds.centre(), index: i as u32 }
            })
            .collect();
        let all = prims.iter().fold(Bounds::EMPTY, |b, p| b.with(p.bounds));
        let mut out = Tree { nodes: Vec::with_capacity(shapes.len() / 16 + 1), packs: Vec::with_capacity(shapes.len() / 4 + 1), lo: all.lo, hi: all.hi };
        if !prims.is_empty() {
            out.build(shapes, &mut prims, 0);
        }
        out
    }

    /// Call `leaf` with the leaves near the ray and where it meets their triangles, nearest
    /// first if `SORT`, until it returns false. `leaf` may shorten the ray.
    // The shapes are tested in here: a closure would be compiled without AVX2.
    #[inline(always)]
    fn walk<const SORT: bool>(&self, o: V3, d: V3, far: &mut f32, mut leaf: impl FnMut(&[u32; WIDE], &Met, u32, &mut f32) -> bool) {
        if self.nodes.is_empty() {
            return;
        }
        // A zero component would make 0 * infinity below.
        let inv = d.map(|c| 1.0 / if c.abs() < 1e-18 { 1e-18f32.copysign(c) } else { c });
        let mut todo = Todo { near: [(0.0, 0); 24], n: 0, more: Vec::new() };
        todo.push((0.0, 0));
        while let Some((near, at)) = todo.pop() {
            if near > *far {
                continue;
            }
            if at & LEAF != 0 {
                let pack = &self.packs[(at & !LEAF) as usize];
                let met = S::meet(pack, o, d, *far);
                let hit = mask(&met.t, &[*far; WIDE], |t, far| t < far);
                if hit != 0 && !leaf(S::places(pack), &met, hit, far) {
                    return;
                }
                continue;
            }
            let node = &self.nodes[at as usize];
            let (mut t0, mut t1) = ([0.0f32; WIDE], [*far; WIDE]);
            for k in 0..3 {
                let (a, b) = if inv[k] >= 0.0 { (&node.lo[k], &node.hi[k]) } else { (&node.hi[k], &node.lo[k]) };
                for i in 0..WIDE {
                    let a = (a[i] - o[k]) * inv[k];
                    // Rounded outwards, so a ray along a face is not lost.
                    let b = (b[i] - o[k]) * inv[k] * 1.000_001;
                    t0[i] = if a > t0[i] { a } else { t0[i] };
                    t1[i] = if b < t1[i] { b } else { t1[i] };
                }
            }
            let mut hit = mask(&t0, &t1, |a, b| a <= b);
            if !SORT {
                while hit != 0 {
                    let i = hit.trailing_zeros() as usize % WIDE;
                    hit &= hit - 1;
                    todo.push((t0[i], node.at[i]));
                }
                continue;
            }
            // The nearest goes on top.
            let mut found = [(0.0f32, 0u32); WIDE];
            let mut n = 0;
            while hit != 0 {
                let i = hit.trailing_zeros() as usize % WIDE;
                hit &= hit - 1;
                let mut j = n;
                while j > 0 && found[j - 1].0 < t0[i] {
                    found[j] = found[j - 1];
                    j -= 1;
                }
                found[j] = (t0[i], node.at[i]);
                n += 1;
            }
            for &x in &found[..n] {
                todo.push(x);
            }
        }
    }

    #[inline(always)]
    fn closest_by(&self, o: V3, d: V3, mut far: f32, keep: impl Fn(u32) -> bool) -> Option<(f32, [f32; 2], u32)> {
        let mut best = None;
        self.walk::<true>(o, d, &mut far, |tri, met, _, far| {
            for (i, &tri) in tri.iter().enumerate() {
                if met.t[i] < *far && keep(tri) {
                    *far = met.t[i];
                    best = Some((met.t[i], [met.u[i], met.v[i]], tri));
                }
            }
            true
        });
        best
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn closest_avx2(&self, o: V3, d: V3, far: f32, keep: impl Fn(u32) -> bool) -> Option<(f32, [f32; 2], u32)> {
        self.closest_by(o, d, far, keep)
    }

    /// The nearest shape within `far` along the unit direction `d` among those to `keep`: how
    /// far, where on it, and its place in the list.
    pub fn closest(&self, o: V3, d: V3, far: f32, keep: impl Fn(u32) -> bool) -> Option<(f32, [f32; 2], u32)> {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the CPU has AVX2.
            return unsafe { self.closest_avx2(o, d, far, keep) };
        }
        self.closest_by(o, d, far, keep)
    }

    #[inline(always)]
    fn meets_by(&self, o: V3, d: V3, mut far: f32, mut each: impl FnMut(f32, [f32; 2], u32) -> bool) {
        self.walk::<false>(o, d, &mut far, |tri, met, mut hit, _| {
            while hit != 0 {
                let i = hit.trailing_zeros() as usize % WIDE;
                hit &= hit - 1;
                if !each(met.t[i], [met.u[i], met.v[i]], tri[i]) {
                    return false;
                }
            }
            true
        });
    }

    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    fn meets_avx2(&self, o: V3, d: V3, far: f32, each: impl FnMut(f32, [f32; 2], u32) -> bool) {
        self.meets_by(o, d, far, each);
    }

    /// Call `each` with all that is within `far` along a ray, in any order, until it returns false.
    pub fn meets(&self, o: V3, d: V3, far: f32, each: impl FnMut(f32, [f32; 2], u32) -> bool) {
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: the CPU has AVX2.
            return unsafe { self.meets_avx2(o, d, far, each) };
        }
        self.meets_by(o, d, far, each);
    }

    /// Add the node for `prims`; returns its place.
    fn build(&mut self, shapes: &[S], prims: &mut [Prim], depth: usize) -> u32 {
        let me = self.nodes.len();
        self.nodes.push(Node { lo: [[f32::INFINITY; WIDE]; 3], hi: [[f32::NEG_INFINITY; WIDE]; 3], at: [0; WIDE] });
        let bounds = |p: &[Prim]| p.iter().fold(Bounds::EMPTY, |b, p| b.with(p.bounds));
        // Split the costliest range until there is one per child, or nothing worth splitting.
        let mut ranges = vec![(0, prims.len(), bounds(prims))];
        while ranges.len() < WIDE {
            let cost = |r: &(usize, usize, Bounds)| r.2.half_area() * (r.1 - r.0) as f32;
            let Some(k) = (0..ranges.len()).filter(|&i| ranges[i].1 - ranges[i].0 > WIDE).max_by(|&a, &b| cost(&ranges[a]).total_cmp(&cost(&ranges[b]))) else {
                break;
            };
            let (a, b, _) = ranges.swap_remove(k);
            let mid = a + split(&mut prims[a..b], depth);
            ranges.push((a, mid, bounds(&prims[a..mid])));
            ranges.push((mid, b, bounds(&prims[mid..b])));
        }
        for (i, (a, b, bb)) in ranges.into_iter().enumerate() {
            let at = if b - a <= WIDE { LEAF | self.pack(shapes, &prims[a..b]) } else { self.build(shapes, &mut prims[a..b], depth + 1) };
            let node = &mut self.nodes[me];
            for k in 0..3 {
                node.lo[k][i] = bb.lo[k];
                node.hi[k][i] = bb.hi[k];
            }
            node.at[i] = at;
        }
        me as u32
    }

    fn pack(&mut self, shapes: &[S], prims: &[Prim]) -> u32 {
        let mut out = S::empty();
        for (i, p) in prims.iter().enumerate() {
            shapes[p.index as usize].put(&mut out, i, p.index);
        }
        self.packs.push(out);
        self.packs.len() as u32 - 1
    }
}

impl Bvh {
    /// The part that the first triangle belongs to.
    pub fn part(&self) -> usize {
        self.tris.first().map_or(0, |t| t.part as usize)
    }

    pub fn new(tris: &[Tri]) -> Bvh {
        let tree = Tree::new(tris);
        Bvh { lo: tree.lo, hi: tree.hi, tree, tris: tris.to_vec() }
    }

    /// The nearest triangle within `far` along the unit direction `d`.
    pub fn closest(&self, o: V3, d: V3, far: f32) -> Option<Hit> {
        self.tree.closest(o, d, far, |_| true).map(|(t, b, tri)| Hit { t, b, tri: self.tris[tri as usize] })
    }

    /// `closest`, passing over the triangles not to `keep`.
    pub fn closest_where(&self, o: V3, d: V3, far: f32, keep: impl Fn(&Tri) -> bool) -> Option<Hit> {
        self.tree.closest(o, d, far, |i| keep(&self.tris[i as usize])).map(|(t, b, tri)| Hit { t, b, tri: self.tris[tri as usize] })
    }

    /// The share of light that gets `far` along a ray: 0 behind anything solid, else
    /// the product of `through` over what it crosses.
    pub fn clear(&self, o: V3, d: V3, far: f32, mut through: impl FnMut(&Hit) -> V3) -> V3 {
        let mut left = [1.0f32; 3];
        self.tree.meets(o, d, far, |t, b, tri| {
            let tri = self.tris[tri as usize];
            left = if tri.solid { [0.0; 3] } else { crate::math::mul(left, through(&Hit { t, b, tri })) };
            if left[0] + left[1] + left[2] <= 1e-5 {
                left = [0.0; 3];
                return false;
            }
            true
        });
        left
    }
}

/// Where a ray meets a pack: distances (infinite for a miss) and the weights of the
/// triangles' second and third corners.
pub(crate) struct Met {
    t: Lanes,
    u: Lanes,
    v: Lanes,
}

/// A bit for each lane that passes.
#[inline(always)]
fn mask(a: &Lanes, b: &Lanes, test: impl Fn(f32, f32) -> bool) -> u32 {
    let mut m = 0;
    for i in 0..WIDE {
        m |= u32::from(test(a[i], b[i])) << i;
    }
    m
}

/// Möller-Trumbore, both sides, with a hair of overlap so rays do not slip between neighbours.
#[inline(always)]
fn meet(p: &Pack, o: V3, d: V3, far: f32) -> Met {
    const SLACK: f32 = 1e-6;
    let (mut t, mut us, mut vs) = ([f32::INFINITY; WIDE], [0.0; WIDE], [0.0; WIDE]);
    for i in 0..WIDE {
        let at = |a: &[Lanes; 3]| [a[0][i], a[1][i], a[2][i]];
        let (v0, e1, e2) = (at(&p.v0), at(&p.e1), at(&p.e2));
        let q = cross(d, e2);
        // Edge-on this is infinite, and the comparisons below fail.
        let inv = 1.0 / dot(e1, q);
        let s = sub(o, v0);
        let u = dot(s, q) * inv;
        let r = cross(s, e1);
        let v = dot(d, r) * inv;
        let z = dot(e2, r) * inv;
        let hit = (u >= -SLACK) & (v >= -SLACK) & (u + v <= 1.0 + SLACK) & (z > 0.0) & (z < far);
        t[i] = if hit { z } else { f32::INFINITY };
        us[i] = u;
        vs[i] = v;
    }
    Met { t, u: us, v: vs }
}

/// Order `prims` into two groups and return where the second starts.
fn split(prims: &mut [Prim], depth: usize) -> usize {
    let c = prims.iter().fold(Bounds::EMPTY, |b, p| b.with(Bounds { lo: p.centre, hi: p.centre }));
    let size = sub(c.hi, c.lo);
    let bin = |p: &Prim, k: usize| (((p.centre[k] - c.lo[k]) / size[k] * BINS as f32) as usize).min(BINS - 1);
    let mut best: Option<(f32, usize, usize)> = None;
    for k in (0..3).filter(|&k| size[k] > 0.0 && depth < BY_COST) {
        let mut bins = [(Bounds::EMPTY, 0usize); BINS];
        for p in prims.iter() {
            let b = &mut bins[bin(p, k)];
            *b = (b.0.with(p.bounds), b.1 + 1);
        }
        let mut right = [0.0f32; BINS];
        let mut acc = (Bounds::EMPTY, 0usize);
        for i in (1..BINS).rev() {
            acc = (acc.0.with(bins[i].0), acc.1 + bins[i].1);
            right[i] = acc.0.half_area() * acc.1 as f32;
        }
        let mut acc = (Bounds::EMPTY, 0usize);
        for i in 1..BINS {
            acc = (acc.0.with(bins[i - 1].0), acc.1 + bins[i - 1].1);
            let cost = acc.0.half_area() * acc.1 as f32 + right[i];
            if acc.1 > 0 && acc.1 < prims.len() && best.is_none_or(|b| cost < b.0) {
                best = Some((cost, k, i));
            }
        }
    }
    if let Some((_, k, at)) = best {
        let mut n = 0;
        for i in 0..prims.len() {
            if bin(&prims[i], k) < at {
                prims.swap(i, n);
                n += 1;
            }
        }
        return n;
    }
    let k = if size[0] >= size[1] && size[0] >= size[2] { 0 } else if size[1] >= size[2] { 1 } else { 2 };
    let mid = prims.len() / 2;
    prims.select_nth_unstable_by(mid, |a, b| a.centre[k].total_cmp(&b.centre[k]));
    mid
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::norm;

    /// A repeatable value in 0..1.
    fn r(i: u32) -> f32 {
        let mut x = i.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995;
        x = (x ^ (x >> 15)).wrapping_mul(0x2c1b_3c6d);
        x = (x ^ (x >> 12)).wrapping_mul(0x297a_2d39);
        ((x ^ (x >> 15)) >> 8) as f32 / (1u32 << 24) as f32
    }

    fn soup(n: u32) -> Vec<Tri> {
        (0..n)
            .map(|i| {
                let v = |k: u32, s: f32| [0, 1, 2].map(|a| (r(i * 9 + k * 3 + a) - 0.5) * s);
                Tri { v0: v(0, 10.0), e1: v(1, 2.0), e2: v(2, 2.0), part: 0, tri: i, solid: i % 3 != 0 }
            })
            .collect()
    }

    #[test]
    fn the_tree_finds_what_testing_every_triangle_finds() {
        let tris = soup(3000);
        let bvh = Bvh::new(&tris);
        let alone = |t: &Tri, o: V3, d: V3, far: f32| {
            let mut p = Tri::empty();
            t.put(&mut p, 0, 0);
            let hit = meet(&p, o, d, far).t;
            assert!(hit[1..].iter().all(|t| *t == f32::INFINITY), "empty places are never hit");
            hit[0]
        };
        let mut hits = 0;
        for i in 0..2000 {
            let v = |k: u32, s: f32| [0, 1, 2].map(|a| (r(900_000 + i * 6 + k * 3 + a) - 0.5) * s);
            // Some rays run along an axis.
            let d = if i % 10 == 0 { [0.0, 0.0, 1.0] } else { norm(v(1, 1.0)) };
            let o = v(0, 12.0);
            let brute = tris.iter().map(|t| (alone(t, o, d, f32::INFINITY), t.tri)).min_by(|a, b| a.0.total_cmp(&b.0)).filter(|h| h.0 < f32::INFINITY);
            let got = bvh.closest(o, d, f32::INFINITY).map(|h| (h.t, h.tri.tri));
            assert_eq!(got, brute, "ray {i}");
            assert_eq!(bvh.tree.closest_by(o, d, f32::INFINITY, |_| true).map(|h| (h.0, h.2)), brute, "ray {i} without AVX2");
            let blocked = tris.iter().any(|t| t.solid && alone(t, o, d, 4.0) < 4.0);
            assert_eq!(bvh.clear(o, d, 4.0, |_| [1.0; 3]) == [0.0; 3], blocked, "shadow ray {i}");
            hits += u32::from(brute.is_some());
        }
        assert!(hits > 500, "the test's rays hit something: {hits}");
    }

    #[test]
    fn a_ray_meets_the_hair_it_passes_within_a_radius_of() {
        let hairs: Vec<Thread> = (0..2000)
            .map(|i| {
                let v = |k: u32, s: f32| [0, 1, 2].map(|a| (r(i * 9 + k * 3 + a) - 0.5) * s);
                let a = v(0, 4.0);
                Thread { a, b: add(a, v(1, 1.0)), r: [0.02, 0.01] }
            })
            .collect();
        let tree = Tree::new(&hairs);
        // Nearest approach by walking along the thread in small steps.
        let near = |h: &Thread, o: V3, d: V3| {
            (0..=400)
                .map(|k| {
                    let s = k as f32 / 400.0;
                    let q = sub(add(h.a, scale(sub(h.b, h.a), s)), o);
                    let t = dot(q, d);
                    (crate::math::len(sub(q, scale(d, t))) / (0.02 - 0.01 * s), t)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .expect("steps")
        };
        let mut hits = 0;
        for i in 0..400 {
            let v = |k: u32, s: f32| [0, 1, 2].map(|a| (r(700_000 + i * 6 + k * 3 + a) - 0.5) * s);
            let (o, d) = (v(0, 6.0), norm(v(1, 1.0)));
            let got = tree.closest(o, d, f32::INFINITY, |_| true);
            if let Some((t, _, k)) = got {
                let (off, at) = near(&hairs[k as usize], o, d);
                assert!(off < 1.02 && (at - t).abs() < 0.02, "ray {i}: {off} radii off at {at}, not {t}");
                let next = tree.closest(o, d, f32::INFINITY, |j| j != k);
                assert!(next.is_none_or(|n| n.0 >= t && n.2 != k), "a hair can be left out");
                hits += 1;
            }
            let clearly = hairs.iter().map(|h| near(h, o, d)).filter(|h| h.0 < 0.97 && h.1 > 0.0).map(|h| h.1).fold(f32::INFINITY, f32::min);
            assert!(got.map_or(f32::INFINITY, |g| g.0) <= clearly + 0.02, "ray {i} misses the hair at {clearly}");
        }
        assert!(hits > 60, "the rays meet hair: {hits}");
    }

    #[test]
    fn triangles_all_in_one_place_still_make_a_tree() {
        let one = Tri { v0: [0.0; 3], e1: [1.0, 0.0, 0.0], e2: [0.0, 1.0, 0.0], part: 0, tri: 0, solid: true };
        let bvh = Bvh::new(&vec![one; 1000]);
        assert!(bvh.closest([0.2, 0.2, 1.0], [0.0, 0.0, -1.0], 10.0).is_some_and(|h| (h.t - 1.0).abs() < 1e-6));
        assert!(Bvh::new(&[]).closest([0.0; 3], [0.0, 0.0, 1.0], 1.0).is_none());
    }
}
