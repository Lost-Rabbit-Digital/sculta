//! Hair for the photoreal style: strands grown on a part, each a tapering thread of points.
//!
//! A strand starts where its root sits, goes the way it is combed, is pulled down by its
//! weight and slides over whatever is in its way. Neighbours then gather into locks, curl and
//! stray. All of it is worked out once, when the shot is loaded, and moves with the part.

use crate::fibre::{dye, pigment, Fibre};
use crate::math::{add, cross, dot, len, lerp, norm, scale, smoothstep, sub, Xform, V3};
use crate::sky::hash3;
use crate::trace::{Bvh, Thread, Tree};
use crate::Part;
use serde::Deserialize;
use std::sync::Arc;

/// Hair on a part, or one kind of a person's hair. Lengths are in metres.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Hair {
    /// Parts it grows on: all whose name starts with this. Not for a person's hair.
    pub part: String,
    /// Only on this material of theirs.
    pub material: Option<String>,
    /// Only inside these ellipsoids, in the part's own space (default: everywhere).
    #[serde(rename = "where")]
    pub within: Vec<Patch>,
    /// How many strands.
    pub count: usize,
    pub length: f32,
    /// How much shorter some strands are, 0..=1.
    pub uneven: f32,
    /// Thickness of a strand at the root, and what is left of it at the tip.
    pub width: f32,
    pub taper: f32,
    /// Straight pieces per strand.
    pub pieces: usize,
    /// The way it is combed, in the part's space; it lies along the skin that way.
    pub comb: V3,
    /// How far the roots stand up from the skin: 0 flat, 1 straight up.
    pub lift: f32,
    /// How soon a strand hangs down: 0 stands like wire, 1 falls within a few centimetres.
    pub fall: f32,
    /// How far the outer strands lie off the skin.
    pub volume: f32,
    /// Strands in a lock, and how closely they gather at its tip, 0..=1.
    pub lock: usize,
    pub gather: f32,
    /// Radius of the curls, and the length of strand one turn takes.
    pub curl: f32,
    pub turn: f32,
    /// How unruly every strand is, 0..=1, and the share that strays from its lock altogether.
    pub frizz: f32,
    pub stray: f32,
    pub seed: u32,
    /// Pigment, from white (0) over blond (0.3) and brown (0.75) to black (0.98), and how much of it is red.
    pub melanin: f32,
    pub redness: f32,
    /// Dyed: the sRGB colour that thick hair shows, in place of the pigment.
    pub color: Option<V3>,
    /// How much the strands differ in how dark they are, and the share that is white.
    pub vary: f32,
    pub gray: f32,
    /// Roughness along the hair (how long the highlight is) and around it.
    pub roughness: f32,
    pub roughness_around: f32,
    /// Tilt of the hair's scales in degrees, which parts the two highlights.
    pub tilt: f32,
    /// A person's own hair: how far to their left it is parted, and how far it is swept back,
    /// from 0 (over the forehead) to 1.
    pub parting: f32,
    pub swept: f32,
}

/// An ellipsoid that hair grows in, thinning out towards its rim.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub at: V3,
    pub radius: V3,
    /// Share of the radius over which it thins out.
    #[serde(default = "soft")]
    pub soft: f32,
}

fn soft() -> f32 {
    0.2
}

impl Default for Hair {
    fn default() -> Self {
        Hair {
            part: String::new(),
            material: None,
            within: Vec::new(),
            count: 80_000,
            length: 0.32,
            uneven: 0.25,
            width: 0.000_08,
            taper: 0.4,
            pieces: 24,
            comb: [0.0, 0.0, -1.0],
            lift: 0.2,
            fall: 0.8,
            volume: 0.012,
            lock: 60,
            gather: 0.6,
            curl: 0.0,
            turn: 0.05,
            frizz: 0.2,
            stray: 0.03,
            seed: 0,
            melanin: 0.8,
            redness: 0.3,
            color: None,
            vary: 0.15,
            gray: 0.0,
            roughness: 0.25,
            roughness_around: 0.3,
            tilt: 2.5,
            parting: 0.015,
            swept: 0.6,
        }
    }
}

impl Hair {
    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        if !(1..=2_000_000).contains(&self.count) || !(2..=128).contains(&self.pieces) || self.count * self.pieces > 40_000_000 {
            return Err(format!("{what}: count must be in 1..=2000000, pieces in 2..=128, and the two multiplied at most 40000000"));
        }
        if !(self.length > 0.0 && self.length <= 5.0) || !(self.width > 0.0 && self.width <= 0.05) || self.volume < 0.0 || self.curl < 0.0 || self.turn <= 0.0 || self.lock == 0 {
            return Err(format!("{what}: length must be in 0..=5, width in 0..=0.05 and turn and lock above 0; volume and curl 0 or more"));
        }
        let shares = [self.uneven, self.taper, self.lift, self.fall, self.gather, self.frizz, self.stray, self.melanin, self.redness, self.vary, self.gray, self.roughness, self.roughness_around, self.swept];
        if !shares.into_iter().all(unit) || self.color.is_some_and(|c| !c.into_iter().all(unit)) {
            return Err(format!("{what}: uneven, taper, lift, fall, gather, frizz, stray, melanin, redness, vary, gray, swept, color and the roughnesses must be in 0..=1"));
        }
        if self.within.iter().any(|p| p.radius.iter().any(|&r| r <= 0.0) || !unit(p.soft)) {
            return Err(format!("{what}: where needs radii above 0 and soft in 0..=1"));
        }
        Ok(())
    }
}

/// Where a strand starts and how it sets off, in the part's space.
#[derive(Clone, Copy)]
pub(crate) struct Root {
    pub p: V3,
    /// The skin's normal.
    pub n: V3,
    /// The triangle of the part it sits on.
    pub tri: u32,
    pub dir: V3,
    /// How the way it goes changes per metre.
    pub pull: V3,
    pub length: f32,
}

/// Hair as grown.
#[derive(Debug)]
pub struct Groom {
    /// The part it moves with.
    pub part: usize,
    /// Points per strand.
    pub each: usize,
    /// Points and radii in the part's space as it was when the shot was loaded.
    points: Vec<[f32; 4]>,
    /// Per strand: the triangle its root sits on.
    roots: Vec<u32>,
    /// That triangle's corners when it was grown.
    held: Vec<[V3; 3]>,
    tree: Arc<Tree<Thread>>,
    pub(crate) fibre: Fibre,
    absorb: V3,
    vary: f32,
    gray: f32,
}

impl std::fmt::Debug for Tree<Thread> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Tree({:?}..{:?})", self.lo, self.hi)
    }
}

/// A repeatable value in 0..1 for strand `i`.
fn chance(i: usize, use_: u32, seed: u32) -> f32 {
    hash3(i as i32, use_ as i32, 71, seed)
}

/// A repeatable, gently changing offset in -1..1 along each axis.
fn sway(p: V3, seed: u32) -> V3 {
    [0, 1, 2].map(|k| 2.0 * crate::sky::fbm(p, 2, seed.wrapping_add(977 * k)) - 1.0)
}

/// A value given at the corners of every triangle, somewhere on triangle `t`.
pub(crate) fn mix(v: &[V3], t: u32, w: [f32; 3]) -> V3 {
    let k = 3 * t as usize;
    add(add(scale(v[k], w[0]), scale(v[k + 1], w[1])), scale(v[k + 2], w[2]))
}

/// `count` spots spread over the triangles `on` of `part`, more where `density` (0..=1) of a
/// triangle and the weights of its corners is higher: position, normal and triangle.
pub(crate) fn scatter(part: &Part, on: &[u32], count: usize, seed: u32, density: impl Fn(u32, [f32; 3]) -> f32) -> Vec<(V3, V3, u32)> {
    let mut upto = Vec::with_capacity(on.len());
    let mut all = 0.0f64;
    for &t in on {
        let c = &part.pos[3 * t as usize..3 * t as usize + 3];
        all += f64::from(len(cross(sub(c[1], c[0]), sub(c[2], c[0]))));
        upto.push(all);
    }
    let mut out = Vec::with_capacity(count);
    if all <= 0.0 {
        return out;
    }
    // Spots that fall where nothing grows are thrown again, up to a point.
    for i in 0..count.saturating_mul(200) {
        if out.len() == count {
            break;
        }
        let u = |k: u32| hash3(i as i32, k as i32, (i >> 31) as i32, seed);
        let at = (f64::from(u(0)) + f64::from(u(1)) / f64::from(1u32 << 24)) * all;
        let t = on[upto.partition_point(|&a| a <= at).min(on.len() - 1)];
        let r = u(2).sqrt();
        let w = [1.0 - r, r * (1.0 - u(3)), r * u(3)];
        if u(4) < density(t, w) {
            out.push((mix(&part.pos, t, w), norm(mix(&part.nrm, t, w)), t));
        }
    }
    out
}

/// Roots for hair that is combed one way over the skin and falls.
pub(crate) fn combed(set: &Hair, spots: Vec<(V3, V3, u32)>, comb: impl Fn(V3, V3) -> V3) -> Vec<Root> {
    let down = 60.0 * set.fall * set.fall;
    spots
        .into_iter()
        .enumerate()
        .map(|(i, (p, n, tri))| {
            let c = comb(p, n);
            let flat = norm(sub(c, scale(n, dot(c, n))));
            let dir = norm(add(scale(flat, 1.0 - set.lift), scale(n, set.lift)));
            let length = set.length * (1.0 - set.uneven * chance(i, 1, set.seed));
            Root { p, n, tri, dir, pull: [0.0, 0.0, -down], length }
        })
        .collect()
}

impl Groom {
    /// Grow a strand from each root on part number `part`, over the triangles of `body`.
    pub(crate) fn grow(set: &Hair, part: usize, on: &Part, roots: &[Root], body: Option<&Bvh>) -> Groom {
        let each = set.pieces + 1;
        let jobs: Vec<usize> = (0..roots.len()).step_by(512).collect();
        let grown = crate::par_map(&jobs, |&a| {
            let mut out = Vec::with_capacity(512 * each);
            for (i, root) in roots.iter().enumerate().skip(a).take(512) {
                strand(set, root, i, body, &mut out);
            }
            out
        });
        let raw: Vec<V3> = grown.into_iter().flatten().collect();
        let locks = Locks::new(set, roots);
        let shaped = crate::par_map(&jobs, |&a| {
            let mut out = Vec::with_capacity(512 * each);
            for (i, root) in roots.iter().enumerate().skip(a).take(512) {
                shape(set, root, i, &raw, each, &locks, &mut out);
            }
            out
        });
        let points: Vec<[f32; 4]> = shaped.into_iter().flatten().collect();
        let tree = Arc::new(Tree::new(&threads(&points, each)));
        Groom {
            part,
            each,
            points,
            roots: roots.iter().map(|r| r.tri).collect(),
            held: roots.iter().map(|r| corners(on, r.tri)).collect(),
            tree,
            fibre: Fibre::new(set.roughness, set.roughness_around, set.tilt, 1.55),
            absorb: set.color.map_or_else(|| pigment(set.melanin, set.redness), |c| dye(c.map(crate::srgb_to_linear), set.roughness_around)),
            vary: set.vary,
            gray: set.gray,
        }
    }

    /// Light taken out per radius in strand `i`.
    pub(crate) fn absorb(&self, i: usize) -> V3 {
        if chance(i, 11, 5) < self.gray {
            return [0.02, 0.025, 0.04];
        }
        scale(self.absorb, (self.vary * 2.0 * (chance(i, 12, 5) - 0.5) * 2.0).exp())
    }

    pub fn strands(&self) -> usize {
        self.roots.len()
    }

    /// The hair with its part posed as `now`, and placed in the world by `xf`.
    pub(crate) fn placed(self: &Arc<Self>, now: &Part, xf: Xform) -> Placed {
        let still = Placed { groom: Arc::clone(self), xf, moved: None };
        if self.roots.is_empty() {
            return still;
        }
        let turns: Vec<Xform> = self.roots.iter().zip(&self.held).map(|(&t, was)| carry(was, &corners(now, t))).collect();
        // Where the skin moves in one piece, so does the hair.
        let first = turns[0];
        let apart = |i: usize| {
            let p = self.points[i * self.each];
            let p = [p[0], p[1], p[2]];
            let reach = |d: V3| len(sub(turns[i].point(add(p, d)), first.point(add(p, d))));
            reach([0.0; 3]).max(reach([0.1, 0.0, 0.0])).max(reach([0.0, 0.1, 0.0]))
        };
        if (0..turns.len()).all(|i| apart(i) < 1e-4) {
            return Placed { xf: crate::shot::compose(&xf, &first), ..still };
        }
        let points: Vec<[f32; 4]> = self
            .points
            .iter()
            .enumerate()
            .map(|(k, p)| {
                let q = turns[k / self.each].point([p[0], p[1], p[2]]);
                [q[0], q[1], q[2], p[3]]
            })
            .collect();
        let tree = Arc::new(Tree::new(&threads(&points, self.each)));
        Placed { moved: Some((points, tree)), ..still }
    }
}

fn corners(part: &Part, t: u32) -> [V3; 3] {
    let k = 3 * t as usize;
    [part.pos[k], part.pos[k + 1], part.pos[k + 2]]
}

/// The turn and shift that carry one triangle's frame to another's, without any stretch.
pub(crate) fn carry(was: &[V3; 3], now: &[V3; 3]) -> Xform {
    let frame = |c: &[V3; 3]| {
        let x = norm(sub(c[1], c[0]));
        let z = norm(cross(x, sub(c[2], c[0])));
        [x, cross(z, x), z]
    };
    let (a, b) = (frame(was), frame(now));
    // b * transpose(a), row by row.
    let rot = [0, 1, 2].map(|i| [0, 1, 2].map(|j| (0..3).map(|k| b[k][i] * a[k][j]).sum::<f32>()));
    let turn = Xform { rot, scale: 1.0, t: [0.0; 3] };
    let mid = |c: &[V3; 3]| scale(add(add(c[0], c[1]), c[2]), 1.0 / 3.0);
    Xform { t: sub(mid(now), turn.dir(mid(was))), ..turn }
}

/// One strand as it grows, before locks and curls.
fn strand(set: &Hair, root: &Root, i: usize, body: Option<&Bvh>, out: &mut Vec<V3>) {
    let step = root.length / set.pieces as f32;
    // Hair lies in layers: some next to the skin, some on top.
    let off = set.volume * chance(i, 2, set.seed).powf(0.7);
    let (mut p, mut d, mut n) = (root.p, root.dir, root.n);
    out.push(p);
    for k in 1..=set.pieces {
        d = norm(add(d, scale(root.pull, step)));
        if let Some(body) = body {
            // Off the skin little by little, so that the parting stays flat.
            let clear = off * smoothstep(0.0, 0.05, k as f32 * step) + 2e-4;
            // Slide along whatever is ahead.
            if let Some(h) = body.closest(add(p, scale(n, 1e-4)), d, step + clear) {
                n = outwards(&h, d);
                d = norm(sub(d, scale(n, dot(d, n).min(0.0) * 1.001)));
            }
            let q = add(p, scale(d, step));
            // And stay as far off what is below.
            let above = 0.03;
            p = match body.closest(add(q, scale(n, above)), scale(n, -1.0), above + clear) {
                Some(h) => {
                    let m = outwards(&h, scale(n, -1.0));
                    let up = (clear - (h.t - above)).max(0.0);
                    n = norm(add(n, m));
                    let r = add(q, scale(n, up));
                    d = norm(add(d, scale(norm(sub(r, p)), 0.5)));
                    r
                }
                None => q,
            };
        } else {
            p = add(p, scale(d, step));
        }
        out.push(p);
    }
}

/// The normal of a triangle that was hit, facing back along the ray.
fn outwards(h: &crate::trace::Hit, d: V3) -> V3 {
    let n = norm(cross(h.tri.e1, h.tri.e2));
    if dot(n, d) > 0.0 { scale(n, -1.0) } else { n }
}

/// Which strand leads each strand's lock.
struct Locks {
    leader: Vec<u32>,
}

impl Locks {
    fn new(set: &Hair, roots: &[Root]) -> Locks {
        // Every `lock`th strand leads; the others follow the leader with the nearest root,
        // looked up in a grid of boxes as wide as the leaders are apart.
        let leaders: Vec<usize> = (0..roots.len()).step_by(set.lock).collect();
        if set.lock < 2 || leaders.len() < 2 {
            return Locks { leader: (0..roots.len() as u32).collect() };
        }
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for r in roots {
            for k in 0..3 {
                (lo[k], hi[k]) = (lo[k].min(r.p[k]), hi[k].max(r.p[k]));
            }
        }
        let wide = (len(sub(hi, lo)) / (leaders.len() as f32).sqrt()).max(1e-5);
        let cell = |p: V3| [0, 1, 2].map(|k| ((p[k] - lo[k]) / wide) as i32);
        let mut grid: std::collections::HashMap<[i32; 3], Vec<u32>> = Default::default();
        for &i in &leaders {
            grid.entry(cell(roots[i].p)).or_default().push(i as u32);
        }
        let jobs: Vec<usize> = (0..roots.len()).collect();
        let near = |i: usize| {
            let (p, c) = (roots[i].p, cell(roots[i].p));
            // A little noise, so that locks do not meet along straight lines.
            let p = add(p, scale(sway(scale(p, 1.0 / wide), set.seed ^ 91), 0.35 * wide));
            for reach in 1..8 {
                let mut best = (f32::MAX, i as u32);
                for x in -reach..=reach {
                    for y in -reach..=reach {
                        for z in -reach..=reach {
                            for &j in grid.get(&[c[0] + x, c[1] + y, c[2] + z]).into_iter().flatten() {
                                let d = len(sub(roots[j as usize].p, p));
                                if d < best.0 {
                                    best = (d, j);
                                }
                            }
                        }
                    }
                }
                if best.0 < f32::MAX {
                    return best.1;
                }
            }
            i as u32
        };
        let chunks: Vec<&[usize]> = jobs.chunks(1024).collect();
        Locks { leader: crate::par_map(&chunks, |c| c.iter().map(|&i| near(i)).collect::<Vec<_>>()).into_iter().flatten().collect() }
    }
}

/// Gather strand `i` into its lock, curl it, ruffle it, and give it its thickness.
fn shape(set: &Hair, root: &Root, i: usize, raw: &[V3], each: usize, locks: &Locks, out: &mut Vec<[f32; 4]>) {
    let mine = &raw[i * each..(i + 1) * each];
    let boss = locks.leader[i] as usize;
    let lead = &raw[boss * each..(boss + 1) * each];
    let strays = chance(i, 3, set.seed) < set.stray;
    // Where hair is so sparse that the leader is far off, it keeps to itself.
    let near = 1.0 - smoothstep(0.01, 0.03, len(sub(lead[0], mine[0])));
    let tight = if strays { 0.0 } else { near * set.gather * (0.6 + 0.4 * chance(boss, 4, set.seed)) };
    let step = root.length / set.pieces as f32;
    let start = std::f32::consts::TAU * chance(boss, 5, set.seed);
    let own = std::f32::consts::TAU * chance(i, 6, set.seed);
    let wild = set.frizz * if strays { 3.0 } else { 0.5 + chance(i, 7, set.seed) };
    let seed = set.seed ^ (i as u32).wrapping_mul(0x9e37_79b9);
    let last = each - 1;
    for k in 0..each {
        let t = k as f32 / last as f32;
        // Loose at the root, close at the tip.
        let mut p = lerp(mine[k], lead[k], tight * smoothstep(0.0, 0.75, t));
        let way = norm(sub(mine[(k + 1).min(last)], mine[k.max(1) - 1]));
        let far = k as f32 * step;
        if set.curl > 0.0 {
            let side = norm(cross(way, if way[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
            let up = cross(side, way);
            let a = start + 0.15 * own + std::f32::consts::TAU * far / set.turn;
            let r = set.curl * smoothstep(0.0, 0.5 * set.turn, far);
            p = add(p, add(scale(side, r * (a.cos() - start.cos())), scale(up, r * (a.sin() - start.sin()))));
        }
        if wild > 0.0 {
            // Wavers over a couple of centimetres, more towards the tip.
            let q = sway([far * 45.0, chance(i, 8, set.seed) * 50.0, 0.5], seed);
            p = add(p, scale(q, wild * 0.012 * smoothstep(0.0, 0.08, far) * (0.4 + 0.6 * t)));
        }
        let r = 0.5 * set.width * (0.8 + 0.4 * chance(i, 9, set.seed)) * (1.0 - (1.0 - set.taper) * t * t);
        out.push([p[0], p[1], p[2], r]);
    }
}

fn threads(points: &[[f32; 4]], each: usize) -> Vec<Thread> {
    let mut out = Vec::with_capacity(points.len());
    for s in points.chunks_exact(each) {
        for w in s.windows(2) {
            let at = |p: &[f32; 4]| [p[0], p[1], p[2]];
            out.push(Thread { a: at(&w[0]), b: at(&w[1]), r: [w[0][3], w[1][3]] });
        }
    }
    out
}

/// A groom's points and the tree over them.
type Moved = (Vec<[f32; 4]>, Arc<Tree<Thread>>);

/// A [`Groom`] at one moment of a frame.
pub(crate) struct Placed {
    pub groom: Arc<Groom>,
    /// From the hair's space to the world.
    xf: Xform,
    /// Its points and tree where the skin under it changes shape.
    moved: Option<Moved>,
}

/// Where a ray meets a strand.
#[derive(Clone, Copy)]
pub(crate) struct Strand {
    pub t: f32,
    /// Which groom, which strand, which piece of it, and how far along.
    pub groom: u32,
    pub strand: u32,
    piece: u32,
    s: f32,
}

impl Placed {
    fn tree(&self) -> &Tree<Thread> {
        self.moved.as_ref().map_or(&*self.groom.tree, |m| &*m.1)
    }

    /// A ray in the hair's space, and how much longer distances are in the world.
    fn inside(&self, o: V3, d: V3) -> (V3, V3, f32) {
        let s = self.xf.scale.max(1e-9);
        (scale(self.xf.undo_dir(sub(o, self.xf.t)), 1.0 / s), self.xf.undo_dir(d), s)
    }

    /// The nearest strand within `far`, leaving out strand `skip`.
    pub fn closest(&self, me: u32, o: V3, d: V3, far: f32, skip: u32) -> Option<Strand> {
        let (o, d, s) = self.inside(o, d);
        let pieces = self.groom.each as u32 - 1;
        self.tree()
            .closest(o, d, far / s, |k| k / pieces != skip)
            .map(|(t, u, k)| Strand { t: t * s, groom: me, strand: k / pieces, piece: k % pieces, s: u[0] })
    }

    pub fn blocks(&self, o: V3, d: V3, far: f32, skip: u32) -> bool {
        let (o, d, s) = self.inside(o, d);
        let pieces = self.groom.each as u32 - 1;
        let mut hit = false;
        self.tree().meets(o, d, far / s, |_, _, k| {
            hit = k / pieces != skip;
            !hit
        });
        hit
    }

    /// The way the strand runs at a hit, and how many radii the point `p` on the ray is to
    /// the side of its middle, counted along `cross(v, way)` for a viewer towards `v`.
    pub fn at(&self, h: &Strand, p: V3, v: V3) -> (V3, f32) {
        let points = self.moved.as_ref().map_or(&self.groom.points, |m| &m.0);
        let each = self.groom.each;
        let of = &points[h.strand as usize * each..(h.strand as usize + 1) * each];
        let at = |k: usize| [of[k][0], of[k][1], of[k][2]];
        let k = h.piece as usize;
        // Bend smoothly from piece to piece.
        let run = |k: usize| norm(sub(at((k + 1).min(each - 1)), at(k.max(1) - 1)));
        let way = norm(self.xf.dir(lerp(run(k), run(k + 1), h.s)));
        let mid = self.xf.point(lerp(at(k), at(k + 1), h.s));
        let r = (of[k][3] + (of[k + 1][3] - of[k][3]) * h.s) * self.xf.scale;
        let side = norm(cross(v, way));
        (way, (dot(sub(p, mid), side) / r.max(1e-9)).clamp(-1.0, 1.0))
    }
}

/// Grow what a shot's `photoreal.hair` asks for.
pub(crate) fn grow_all(scene: &mut crate::Scene, sets: &[Hair]) -> Result<(), String> {
    for (i, set) in sets.iter().enumerate() {
        let what = format!("photoreal.hair {i}");
        set.check(&what)?;
        let mut found = false;
        for pi in 0..scene.parts.len() {
            let part = Arc::clone(&scene.parts[pi]);
            if set.part.is_empty() || !part.name.starts_with(&set.part) {
                continue;
            }
            let on: Vec<u32> = (0..part.tri_mat.len() as u32)
                .filter(|&t| set.material.as_ref().is_none_or(|m| scene.mats[part.tri_mat[t as usize] as usize].name == *m))
                .collect();
            let density = |t: u32, w: [f32; 3]| {
                if set.within.is_empty() {
                    return 1.0;
                }
                let p = mix(&part.pos, t, w);
                let inside = |w: &Patch| {
                    let q = sub(p, w.at);
                    let r = len([q[0] / w.radius[0], q[1] / w.radius[1], q[2] / w.radius[2]]);
                    1.0 - smoothstep(1.0 - w.soft.max(1e-3), 1.0, r)
                };
                set.within.iter().map(inside).fold(0.0, f32::max)
            };
            let spots = scatter(&part, &on, set.count, set.seed ^ 0x51ed, density);
            if spots.is_empty() {
                continue;
            }
            found = true;
            let roots = combed(set, spots, |_, _| set.comb);
            let body = body(&scene.parts, |p| p.group == part.group);
            scene.grooms.push(Arc::new(Groom::grow(set, pi, &part, &roots, Some(&body))));
        }
        if !found {
            return Err(format!("{what}: nothing to grow on: no part whose name starts with `{}` has that material in that place", set.part));
        }
    }
    Ok(())
}

/// The triangles of the parts to `keep`, in their own space, for hair to slide over.
pub(crate) fn body(parts: &[Arc<Part>], keep: impl Fn(&Part) -> bool) -> Bvh {
    let mut tris = Vec::new();
    for (pi, p) in parts.iter().enumerate().filter(|(_, p)| keep(p)) {
        for (ti, c) in p.pos.chunks_exact(3).enumerate() {
            let (e1, e2) = (sub(c[1], c[0]), sub(c[2], c[0]));
            if cross(e1, e2) != [0.0; 3] {
                tris.push(crate::trace::Tri { v0: c[0], e1, e2, part: pi as u32, tri: ti as u32, solid: true });
            }
        }
    }
    Bvh::new(&tris)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render_rgb_on, srgb_to_linear, Scene};

    /// A ball 10 cm wide under an even sky, looked at from in front.
    fn ball(even: f32) -> (Scene, crate::shot::Shot) {
        let mut s = Scene::new();
        s.sky = crate::sky::Sky::flat([even; 3]);
        s.add_mesh("ball", None, &sculta_core::primitives::make_sphere(0.05, 48, 32, 0));
        s.mats[0].base = [1.0; 3];
        s.mats[0].roughness = 1.0;
        let shot = r#"{"width": 32, "height": 32, "frames": [1, 1], "models": [], "style": "photoreal",
            "cameras": [{"start": 1, "lens": 60, "eye": [0, -0.3, 0], "target": [0, 0, 0]}],
            "photoreal": {"samples": 128, "denoise": false, "clamp": 0, "cache": false, "bounces": 48}}"#;
        (s, crate::parse_shot(shot, None).expect("the shot parses"))
    }

    fn middle(img: &[u8]) -> V3 {
        let mut sum = [0.0; 3];
        for y in 8..24 {
            for x in 8..24 {
                sum = add(sum, [0, 1, 2].map(|k| srgb_to_linear(f32::from(img[3 * (y * 32 + x) + k]) / 255.0)));
            }
        }
        scale(sum, 1.0 / 256.0)
    }

    #[test]
    fn hair_grows_outside_its_part_and_hangs_down() {
        let (mut s, _) = ball(0.5);
        grow_all(&mut s, &[Hair { part: "ball".into(), count: 2000, length: 0.1, frizz: 0.0, ..Hair::default() }]).expect("it grows");
        let g = &s.grooms[0];
        assert_eq!(g.strands(), 2000);
        let at = |p: &[f32; 4]| [p[0], p[1], p[2]];
        let deepest = g.points.iter().map(|p| len(at(p))).fold(f32::MAX, f32::min);
        assert!(deepest > 0.047, "a strand goes {deepest} deep");
        let low = g.points.chunks_exact(g.each).filter(|s| s[g.each - 1][2] < s[0][2]).count();
        assert!(low > 1900, "{low} of 2000 hang");
        assert!(grow_all(&mut s, &[Hair { part: "nothing".into(), ..Hair::default() }]).is_err());
    }

    #[test]
    fn white_hair_in_even_light_cannot_be_seen_and_black_hair_can() {
        let look = |melanin: f32| {
            let (mut s, shot) = ball(0.5);
            grow_all(&mut s, &[Hair { part: "ball".into(), count: 3000, length: 0.03, width: 0.0005, melanin, vary: 0.0, ..Hair::default() }]).expect("it grows");
            middle(&render_rgb_on(&shot, &s, 1, 4))
        };
        let (white, black) = (look(0.0), look(0.98));
        assert!(white.iter().all(|c| (c / 0.5 - 1.0).abs() < 0.04), "{white:?}");
        assert!(black.iter().all(|&c| c < 0.3), "{black:?}");
    }

    #[test]
    fn skin_in_even_light_shows_its_colour() {
        let (mut s, shot) = ball(0.5);
        s.mats[0].base = [0.7, 0.4, 0.3];
        s.mats[0].ior = 1.0;
        let set = crate::flesh::Flesh { flush: 0.0, pore_depth: 0.0, oil: 0.0, ior: 1.0, ..Default::default() };
        let name = s.mats[0].name.clone();
        crate::flesh::attach(&mut s, &[(name, set)].into()).expect("the ball has a material");
        let got = middle(&render_rgb_on(&shot, &s, 1, 4));
        for k in 0..3 {
            let want = 0.5 * [0.7, 0.4, 0.3][k];
            assert!((got[k] / want - 1.0).abs() < 0.12, "{got:?}, channel {k} expected {want}");
        }
    }
}
