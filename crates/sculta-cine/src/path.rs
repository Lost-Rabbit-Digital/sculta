//! The photoreal style's light transport: paths traced from the camera, bouncing
//! between surfaces and in the air until they leave or fade.
//!
//! At every bounce the path looks for light twice, by aiming at the lights and by
//! where it happens to go next, and weighs the two (multiple importance sampling).
//! Units are the rasteriser's, which are Blender's: a sun's energy is irradiance and
//! a lamp's is power. Lamps and suns are not seen themselves; glowing surfaces are.

use crate::math::{add, cross, dot, len, lerp, mul, norm, scale, sub, V3};
use crate::cache::{Cache, Spot};
use crate::eye::Ball;
use crate::flesh::Strain;
use crate::photoreal::Photoreal;
use crate::sky::Glow;
use crate::strands::{Placed, Strand};
use crate::timing::Stage;
use crate::trace::{Bvh, Hit, Tri};
use crate::{denoise, light, Canvas, Look, Renderer, Sub, Target, View};
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;
use std::time::Instant;

/// Poses that moving parts are traced in over the shutter.
const POSES: usize = 8;
/// Camera positions over the shutter.
const VIEWS: usize = 32;
/// Glass smoother than this is clear: light aimed at a lamp goes through it.
const CLEAR: f32 = 0.1;
/// Surfaces a path may pass through without bouncing.
const PASSES: usize = 32;
/// Least roughness after a dull bounce: glints found that way are mostly noise. From there on
/// a path may also end in the cache.
const SOFT: f32 = 0.3;
/// Strands of hair a path may bounce between, and turns it may take under the skin.
const STRANDS: usize = 64;
const TURNS: usize = 256;
/// How far red, green and blue light wander in the white of an eye.
const SCLERA: V3 = [0.0014, 0.0009, 0.0007];

fn sum(c: V3) -> f32 {
    c[0] + c[1] + c[2]
}

fn most(c: V3) -> f32 {
    c[0].max(c[1]).max(c[2])
}

/// `a / b`, and 0 where `b` is.
fn share(a: V3, b: V3) -> V3 {
    [0, 1, 2].map(|k| if b[k] > 0.0 { a[k] / b[k] } else { 0.0 })
}

/// Two unit vectors square to the unit `n` and each other.
fn basis(n: V3) -> (V3, V3) {
    let s = 1f32.copysign(n[2]);
    let a = -1.0 / (s + n[2]);
    let b = n[0] * n[1] * a;
    ([1.0 + s * n[0] * n[0] * a, s * b, -s * n[0]], [b, s + n[1] * n[1] * a, -n[1]])
}

/// An even spot on the unit disc.
fn disc([a, b]: [f32; 2]) -> [f32; 2] {
    let (s, c) = (TAU * b).sin_cos();
    [a.sqrt() * c, a.sqrt() * s]
}

// ---- Random numbers ----

fn mix(mut x: u32) -> u32 {
    x = (x ^ (x >> 16)).wrapping_mul(0x7feb_352d);
    x = (x ^ (x >> 15)).wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// Owen's scrambling by hash (Laine and Karras, constants by Burley) of a number whose
/// bits come in reverse order: keeps a set of points well spread.
fn scramble(mut x: u32, seed: u32) -> u32 {
    x = x.wrapping_add(seed);
    x ^= x.wrapping_mul(0x6c50_b47c);
    x ^= x.wrapping_mul(0xb82f_1e52);
    x ^= x.wrapping_mul(0xc7af_e638);
    x ^= x.wrapping_mul(0x8d22_f6e6);
    x.reverse_bits()
}

/// The second Sobol dimension of point `i`, its bits in reverse order: each bit is the
/// parity of the bits of `i` at the places that contain its own.
fn sobol(mut i: u32) -> u32 {
    i ^= i >> 16;
    i ^= (i >> 8) & 0x00ff_00ff;
    i ^= (i >> 4) & 0x0f0f_0f0f;
    i ^= (i >> 2) & 0x3333_3333;
    i ^ ((i >> 1) & 0x5555_5555)
}

fn unit(x: u32) -> f32 {
    (x >> 8) as f32 / (1u32 << 24) as f32
}

/// One path's random numbers: scrambled Sobol points, shuffled anew for each use, so
/// a pixel's paths spread evenly in every pair of numbers they draw.
struct Dice {
    index: u32,
    seed: u32,
    uses: u32,
}

impl Dice {
    /// The path's place in a fresh shuffle, and the shuffle's seed.
    fn next(&mut self) -> (u32, u32) {
        self.uses += 1;
        let seed = mix(self.seed ^ self.uses.wrapping_mul(0x9e37_79b9));
        (scramble(self.index.reverse_bits(), seed), seed)
    }

    fn two(&mut self) -> [f32; 2] {
        let (i, seed) = self.next();
        [unit(scramble(i, mix(seed ^ 1))), unit(scramble(sobol(i), mix(seed ^ 2)))]
    }

    fn one(&mut self) -> f32 {
        let (i, seed) = self.next();
        unit(scramble(i, mix(seed ^ 1)))
    }
}

// ---- Surfaces ----

/// Reflectance of a rough mirror seen at a slant, as `f0 * A + B`: a table of `[A, B]`.
const FITS: usize = 32;

fn fits() -> &'static [[f32; 2]] {
    static TABLE: OnceLock<Vec<[f32; 2]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        const N: u32 = 512;
        (0..FITS * FITS)
            .map(|i| {
                let [rough, nv] = [i / FITS, i % FITS].map(|k| (k as f32 / (FITS - 1) as f32).max(1e-3));
                let (a, v) = (alpha(rough), [(1.0 - nv * nv).sqrt(), 0.0, nv]);
                let mut out = [0.0f32; 2];
                for k in 0..N {
                    let h = facet(v, a, [(k as f32 + 0.5) / N as f32, unit(k.reverse_bits())]);
                    let vh = dot(v, h).max(0.0);
                    let nl = 2.0 * vh * h[2] - nv;
                    if nl > 0.0 {
                        let g = beyond(nv, nl, a) / seen(nv, a);
                        let f = (1.0 - vh).powi(5);
                        out = [out[0] + g * (1.0 - f), out[1] + g * f];
                    }
                }
                out.map(|c| c / N as f32)
            })
            .collect()
    })
}

fn fit(rough: f32, nv: f32) -> [f32; 2] {
    let table = fits();
    let at = |v: f32| (v * (FITS - 1) as f32).clamp(0.0, FITS as f32 - 1.001);
    let (y, x) = (at(rough), at(nv));
    let (j, i) = (y as usize, x as usize);
    let (fy, fx) = (y - j as f32, x - i as f32);
    [0, 1].map(|c| {
        let row = |j: usize| table[j * FITS + i][c] * (1.0 - fx) + table[j * FITS + i + 1][c] * fx;
        row(j) * (1.0 - fy) + row(j + 1) * fy
    })
}

fn alpha(rough: f32) -> f32 {
    (rough * rough).max(0.002)
}

/// GGX: the share of facets seen from cosine `c` (Smith).
fn seen(c: f32, a: f32) -> f32 {
    let a2 = a * a;
    2.0 * c / (c + (a2 + (1.0 - a2) * c * c).sqrt())
}

/// The share seen from both `nv` and `nl`, heights correlated.
fn beyond(nv: f32, nl: f32, a: f32) -> f32 {
    let a2 = a * a;
    let half = |x: f32, y: f32| x * (a2 + (1.0 - a2) * y * y).sqrt();
    2.0 * nv * nl / (half(nl, nv) + half(nv, nl))
}

fn spread(nh: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = nh * nh * (a2 - 1.0) + 1.0;
    a2 / (PI * d * d)
}

/// A facet normal among those seen from `v` (local space, Z up; Dupuy and Benyoub).
fn facet(v: V3, a: f32, [r, s]: [f32; 2]) -> V3 {
    let w = norm([v[0] * a, v[1] * a, v[2]]);
    let z = (1.0 - s) * (1.0 + w[2]) - w[2];
    let q = (1.0 - z * z).max(0.0).sqrt();
    let (sp, cp) = (TAU * r).sin_cos();
    let h = add([q * cp, q * sp, z], w);
    norm([h[0] * a, h[1] * a, h[2].max(1e-6)])
}

/// An opaque surface seen from `v`: a diffuse base under a rough reflection.
struct Skin {
    n: V3,
    /// The triangle's own normal, on the viewer's side.
    face: V3,
    frame: (V3, V3),
    v: V3,
    nv: f32,
    a: f32,
    f0: V3,
    /// Makes up for light lost between facets (Turquin).
    gain: V3,
    /// Share of light that is mirrored, whatever the way.
    mirrored: V3,
    /// Share of light that reaches the diffuse base and comes back out, colour aside.
    under: V3,
    base: V3,
    /// Chance of following the reflection.
    p: f32,
    /// Light wanders below the surface rather than coming back where it went in.
    deep: bool,
    /// An eye: the normal of what lies under the cornea, and how that gathers light.
    under_glass: Option<(V3, V3)>,
}

impl Skin {
    fn new(surf: &light::Surface, ior: f32, n: V3, face: V3, v: V3, least_rough: f32) -> Skin {
        let rough = surf.roughness.clamp(0.0, 1.0).max(least_rough);
        let (base, metal) = (surf.base.map(|c| c.clamp(0.0, 1.0)), surf.metallic.clamp(0.0, 1.0));
        let plain = ((ior - 1.0) / (ior + 1.0)).powi(2);
        let f0 = lerp([plain; 3], base, metal);
        let nv = dot(n, v).max(1e-3);
        let [a, b] = fit(rough, nv);
        let gain = f0.map(|f| 1.0 + f * (1.0 / (a + b) - 1.0));
        let mirrored = [0, 1, 2].map(|k| (f0[k] * a + b) * gain[k]);
        // Only the part that is not metal has a base, under a reflection of its own strength.
        let coat = (plain * a + b) * (1.0 + plain * (1.0 / (a + b) - 1.0));
        let under = [(1.0 - coat).max(0.0) * (1.0 - metal); 3];
        let (s, d) = (sum(mirrored), sum(mul(under, base)));
        let p = if d <= 0.0 { 1.0 } else { (s / (s + d)).clamp(0.1, 0.9) };
        Skin { n, face, frame: basis(n), v, nv, a: alpha(rough), f0, gain, mirrored, under, base, p, deep: false, under_glass: None }
    }

    /// Light sent on from direction `l`, times its cosine: diffuse without the base
    /// colour, reflected, and the density with which [`Skin::pick`] picks `l`.
    fn send(&self, l: V3) -> (V3, V3, f32) {
        let nl = dot(self.n, l);
        if nl <= 0.0 || dot(self.face, l) <= 0.0 {
            return ([0.0; 3], [0.0; 3], 0.0);
        }
        let h = norm(add(self.v, l));
        let (nh, vh) = (dot(self.n, h).clamp(0.0, 1.0), dot(self.v, h).clamp(0.0, 1.0));
        let d = spread(nh, self.a);
        let f = (1.0 - vh).powi(5);
        let k = d * beyond(self.nv, nl, self.a) / (4.0 * self.nv);
        let mirrored = [0, 1, 2].map(|c| (self.f0[c] + (1.0 - self.f0[c]) * f) * self.gain[c] * k);
        let shine = self.p * d * seen(self.nv, self.a) / (4.0 * self.nv);
        if self.deep {
            return ([0.0; 3], mirrored, shine);
        }
        let density = shine + (1.0 - self.p) * nl / PI;
        let lit = match self.under_glass {
            Some((low, lens)) => dot(low, l).max(0.0) * (1.0 + dot(lens, l)).max(0.0),
            None => nl,
        };
        (scale(self.under, lit / PI), mirrored, density)
    }

    fn pick(&self, which: f32, at: [f32; 2]) -> V3 {
        let (t, b) = self.frame;
        let world = |l: V3| add(add(scale(t, l[0]), scale(b, l[1])), scale(self.n, l[2]));
        if which < self.p {
            let v = norm([dot(t, self.v), dot(b, self.v), self.nv]);
            let h = facet(v, self.a, at);
            norm(world(sub(scale(h, 2.0 * dot(v, h)), v)))
        } else {
            let [x, y] = disc(at);
            norm(world([x, y, (1.0 - x * x - y * y).max(1e-6).sqrt()]))
        }
    }
}

/// What a ray meets first.
#[derive(Clone, Copy)]
enum Met {
    Face(Hit),
    Hair(Strand),
}

impl Met {
    fn t(&self) -> f32 {
        match self {
            Met::Face(h) => h.t,
            Met::Hair(h) => h.t,
        }
    }
}

/// A part that light wanders through: its own triangles, and how it is stretched.
struct Flesh {
    tree: Bvh,
    strain: Option<Vec<Strain>>,
}

/// The hair, eyes and flesh of a sub-frame. Empty lists where there are none.
#[derive(Default)]
struct Extras {
    hair: Vec<Placed>,
    /// Per part.
    eyes: Vec<Option<Ball>>,
    flesh: Vec<Option<Flesh>>,
}

impl Extras {
    fn new(r: &Renderer, look: &Look, s: &Sub, time: f32) -> Extras {
        let scene = r.scene;
        let shown = |pi: usize| look.alpha[pi] > 0.5 && s.xf[pi].scale > 0.0;
        let hair = scene.grooms.iter().filter(|g| shown(g.part)).map(|g| g.placed(s.part(scene, g.part), s.xf[g.part])).collect();
        let mut out = Extras { hair, ..Extras::default() };
        if !scene.eyes.is_empty() {
            out.eyes.resize_with(scene.parts.len(), || None);
            for e in &scene.eyes {
                out.eyes[e.part] = Some(e.placed(s.part(scene, e.part), &s.xf[e.part], time));
            }
        }
        let skin = |part: &crate::Part| part.tri_mat.iter().any(|&m| scene.mats[m as usize].flesh.is_some());
        let deep: Vec<bool> = scene.parts.iter().enumerate().map(|(pi, p)| shown(pi) && (skin(p) || out.eyes.get(pi).is_some_and(Option::is_some))).collect();
        if deep.contains(&true) {
            out.flesh = deep
                .iter()
                .enumerate()
                .map(|(pi, &deep)| {
                    let part = s.part(scene, pi);
                    deep.then(|| {
                        let tris: Vec<Tri> = (0..part.tri_mat.len())
                            .filter(|&ti| !part.hollow.as_ref().is_some_and(|h| h[ti]))
                            .map(|ti| (ti, corners(r, s, pi, ti)))
                            .filter(|(_, [_, e1, e2])| cross(*e1, *e2) != [0.0; 3])
                            .map(|(ti, [v0, e1, e2])| Tri { v0, e1, e2, part: pi as u32, tri: ti as u32, solid: true })
                            .collect();
                        Flesh { tree: Bvh::new(&tris), strain: Strain::over(part) }
                    })
                })
                .collect();
        }
        out
    }
}

/// Share of light a smooth surface between two clear materials mirrors, going in at
/// cosine `c` where `eta` is the ratio of refraction ahead to behind.
fn mirrored(c: f32, eta: f32) -> f32 {
    let s2 = (1.0 - c * c) / (eta * eta);
    if s2 >= 1.0 {
        return 1.0;
    }
    let ct = (1.0 - s2).sqrt();
    let (a, b) = ((c - eta * ct) / (c + eta * ct), (eta * c - ct) / (eta * c + ct));
    0.5 * (a * a + b * b)
}

/// Henyey-Greenstein: how much air sends on at the cosine `c` between the old and new directions.
fn phase(c: f32, g: f32) -> f32 {
    let d = 1.0 + g * g - 2.0 * g * c;
    (1.0 - g * g) / (4.0 * PI * d * d.sqrt())
}

fn scatter(d: V3, g: f32, [a, b]: [f32; 2]) -> V3 {
    let c = if g.abs() < 1e-3 {
        1.0 - 2.0 * a
    } else {
        let q = (1.0 - g * g) / (1.0 - g + 2.0 * g * a);
        ((1.0 + g * g - q * q) / (2.0 * g)).clamp(-1.0, 1.0)
    };
    let s = (1.0 - c * c).max(0.0).sqrt();
    let (sp, cp) = (TAU * b).sin_cos();
    let (t, u) = basis(d);
    norm(add(add(scale(t, s * cp), scale(u, s * sp)), scale(d, c)))
}

// ---- Lights ----

struct Lamp {
    state: light::LightState,
    /// `"shadow": false` in the shot: shines through things.
    ghost: bool,
}

struct Window {
    pos: V3,
    /// Unit vectors along its width and height, and half their lengths.
    side: V3,
    up: V3,
    half: [f32; 2],
    /// The way light travels through it.
    dir: V3,
}

impl Window {
    /// Density per steradian of aiming from `o` along `d`, for spots spread evenly over the window.
    fn density(&self, o: V3, d: V3) -> f32 {
        let c = -dot(d, self.dir);
        if c <= 1e-6 {
            return 0.0;
        }
        let t = dot(sub(o, self.pos), self.dir) / c;
        let q = sub(add(o, scale(d, t)), self.pos);
        if t <= 0.0 || dot(q, self.side).abs() > self.half[0] || dot(q, self.up).abs() > self.half[1] {
            return 0.0;
        }
        t * t / (c * 4.0 * self.half[0] * self.half[1])
    }
}

/// Glowing triangles.
#[derive(Default)]
struct Glowing {
    /// Part, triangle, and the running sum of their shares.
    tris: Vec<(u32, u32, f32)>,
    /// Per triangle of the whole scene: the chance of picking it. Empty when nothing glows.
    share: Vec<f32>,
}

/// Light found by aiming at it from some point.
struct Aim {
    d: V3,
    /// Radiance over density.
    light: V3,
    /// Density per steradian; 0 for lamps and suns, which no other path finds.
    density: f32,
    far: f32,
    ghost: bool,
}

struct Haze {
    density: f32,
    color: V3,
    g: f32,
    lo: V3,
    hi: V3,
}

impl Haze {
    /// The stretch of a ray inside.
    fn span(&self, o: V3, d: V3, far: f32) -> (f32, f32) {
        let (mut a, mut b) = (0.0f32, far);
        for k in 0..3 {
            if d[k].abs() < 1e-9 {
                if o[k] < self.lo[k] || o[k] > self.hi[k] {
                    return (0.0, 0.0);
                }
                continue;
            }
            let (p, q) = ((self.lo[k] - o[k]) / d[k], (self.hi[k] - o[k]) / d[k]);
            a = a.max(p.min(q));
            b = b.min(p.max(q));
        }
        if a < b { (a, b) } else { (0.0, 0.0) }
    }

    fn left(&self, o: V3, d: V3, far: f32) -> f32 {
        let (a, b) = self.span(o, d, far);
        (-self.density * (b - a)).exp()
    }
}

/// Everything about one frame that its paths share.
struct World<'a> {
    r: &'a Renderer<'a>,
    set: &'a Photoreal,
    look: Look,
    subs: Vec<Sub>,
    trees: Vec<Bvh>,
    /// Per sub-frame.
    extras: Vec<Extras>,
    lamps: Vec<Lamp>,
    glowing: Glowing,
    glow: Option<Glow>,
    windows: Vec<Window>,
    haze: Option<Haze>,
    cache: Option<Cache>,
    /// Things to aim at: each lamp, all that glows, the sky.
    aims: usize,
}

/// What one path brings to its pixel, parted by how the filter treats it: light on the
/// first surface without its colour, straight from lights or by way of others, and the rest.
#[derive(Clone, Copy, Default)]
pub(crate) struct Found {
    pub direct: V3,
    pub bounced: V3,
    pub rest: V3,
    /// For the first two, where that light comes from: the sum of its directions, each as
    /// long as its brightness when met head-on. Times the normal it gives the light back.
    pub lean: [V3; 2],
    /// The part of the first two that ridges in the surface's own texture keep out.
    pub hidden: [V3; 2],
}

/// Light aimed for from a point.
#[derive(Default)]
struct Aimed {
    /// Sent on in the two ways asked for, and where the first comes from, see [`Found::lean`].
    first: V3,
    second: V3,
    lean: V3,
    /// The part of `first` that the texture's ridges keep out; `second` is without it.
    hidden: V3,
}

/// `l`, as long as a light of brightness one from there has it in [`Found::lean`].
fn lean(n: V3, l: V3) -> V3 {
    scale(l, 1.0 / dot(n, l).max(0.05))
}

/// The first surface a path shows, for the filter: its colour if light on it is kept
/// apart, its normal, that without bumps, and one over its depth.
#[derive(Clone, Copy, Default)]
pub(crate) struct First {
    pub base: Option<V3>,
    pub n: V3,
    pub smooth: V3,
    pub inv_z: f32,
}

/// Where a path is and how it got there.
struct Walk {
    o: V3,
    d: V3,
    /// Share of the light found from here on that reaches the camera.
    through: V3,
    /// That share's split over [`Found::bounced`] and [`Found::rest`].
    split: (V3, V3),
    /// The way it left the first surface, as [`lean`] has it.
    lead: V3,
    /// Share that the first surface's own texture keeps out.
    hidden: f32,
    /// The last bounce: where, how likely it was to go this way, and the chance it had of
    /// aiming at any one light. Density 0 after a mirror-like turn: no aiming was done.
    from: V3,
    density: f32,
    aimed: f32,
    /// All light was aimed for at the last bounce: running into more counts for nothing.
    blind: bool,
    bounces: usize,
    least_rough: f32,
    first: Option<First>,
    found: Found,
    /// Light from the cache at its end in the air, not yet added to `found`.
    known: Option<V3>,
    /// Where it bounced, when someone wants to know.
    trail: Option<Vec<Spot>>,
    /// The strand of hair it is leaving, which it does not meet again, and how many it has met.
    leaving: Option<(u32, u32)>,
    strands: usize,
}

impl Walk {
    fn new(o: V3, d: V3, through: V3) -> Walk {
        Walk {
            o,
            d,
            through,
            split: ([0.0; 3], [1.0; 3]),
            lead: [0.0; 3],
            hidden: 0.0,
            from: o,
            density: 0.0,
            aimed: 1.0,
            blind: false,
            bounces: 0,
            least_rough: 0.0,
            first: None,
            found: Found::default(),
            known: None,
            trail: None,
            leaving: None,
            strands: 0,
        }
    }

    fn add(&mut self, light: V3, clamp: f32) {
        let mut l = mul(self.through, light);
        let top = most(l);
        if self.bounces > 0 && clamp > 0.0 && top > clamp {
            l = scale(l, clamp / top);
        }
        let bounced = mul(l, self.split.0);
        self.found.bounced = add(self.found.bounced, bounced);
        self.found.lean[1] = add(self.found.lean[1], scale(self.lead, sum(bounced) / 3.0));
        self.found.hidden[1] = add(self.found.hidden[1], scale(bounced, self.hidden));
        self.found.rest = add(self.found.rest, scale(mul(l, self.split.1), 1.0 - self.hidden));
    }

    /// Now and then end a path that brings little; the others make up for it.
    fn goes_on(&mut self, dice: &mut Dice) -> bool {
        let share = most(self.through);
        // Early bounces matter most; thin air brings little to start with.
        let keep = if self.bounces <= 3 { (4.0 * share).min(1.0) } else { share.min(0.95) };
        if keep >= 1.0 {
            return true;
        }
        if dice.one() >= keep {
            return false;
        }
        self.through = scale(self.through, 1.0 / keep);
        true
    }
}

impl<'a> World<'a> {
    fn new(r: &'a Renderer<'a>, set: &'a Photoreal, f: i32, threads: usize) -> Self {
        let (shot, scene, time) = (r.shot, r.scene, f as f32);
        let look = r.look_at(time);
        let at = |k: usize, n: usize| time + shot.shutter * ((k as f32 + 0.5) / n as f32 - 0.5);
        let mut subs = vec![r.sub_frame(f, f as f32, time, [0.0; 2], &look)];
        if shot.shutter > 0.0 {
            let poses: Vec<Sub> = (0..POSES).map(|k| r.sub_frame(f, f as f32, at(k, POSES), [0.0; 2], &look)).collect();
            let watching = scene.eyes.iter().any(|e| e.look.target.is_some());
            let still = !watching && poses.iter().all(|s| s.bent.is_none() && s.xf.iter().zip(&subs[0].xf).all(|(a, b)| a.rot == b.rot && a.t == b.t && a.scale == b.scale));
            if !still {
                subs = poses;
            }
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let work = || {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(s) = subs.get(i) else { return out };
                let when = if subs.len() > 1 { at(i, POSES) } else { time };
                out.push((i, (Bvh::new(&triangles(r, &look, s)), Extras::new(r, &look, s, when))));
            }
        };
        let mut trees: Vec<(usize, (Bvh, Extras))> = std::thread::scope(|s| {
            let others: Vec<_> = (1..threads.min(subs.len())).map(|_| s.spawn(work)).collect();
            let mut all = work();
            all.extend(others.into_iter().flat_map(|h| h.join().expect("building a tree does not panic")));
            all
        });
        trees.sort_by_key(|t| t.0);
        let (trees, extras): (Vec<Bvh>, Vec<Extras>) = trees.into_iter().map(|t| t.1).unzip();

        let lamps: Vec<Lamp> = light::light_state(shot, time)
            .into_iter()
            .enumerate()
            .filter(|(_, l)| l.rgb != [0.0; 3])
            .map(|(i, state)| Lamp { state, ghost: shot.lights.get(i).is_some_and(|l| l.shadow == Some(false)) })
            .collect();
        let glowing = glowing(r, &look, &subs[0]);
        let windows: Vec<Window> = set
            .portals
            .iter()
            .map(|p| {
                let dir = norm(p.dir);
                let up = if dir[2].abs() > 0.99 { [0.0, 1.0, 0.0] } else { [0.0, 0.0, 1.0] };
                let side = norm(cross(up, dir));
                Window { pos: p.pos, side, up: cross(dir, side), half: p.size.map(|s| 0.5 * s), dir }
            })
            .collect();
        let haze = set.haze.as_ref().and_then(|h| {
            let [a, b] = h.bounds.unwrap_or([trees[0].lo, trees[0].hi]);
            let (lo, hi) = ([0, 1, 2].map(|k| a[k].min(b[k])), [0, 1, 2].map(|k| a[k].max(b[k])));
            let density = h.density.at(time).max(0.0);
            (density > 0.0).then_some(Haze { density, color: h.color, g: h.anisotropy, lo, hi })
        });
        let glow = if windows.is_empty() { Glow::new(&scene.sky) } else { None };
        let aims = lamps.len() + usize::from(!glowing.tris.is_empty()) + usize::from(glow.is_some() || !windows.is_empty());
        World { r, set, look, subs, trees, extras, lamps, glowing, glow, windows, haze, cache: None, aims }
    }

    fn sky(&self, d: V3) -> V3 {
        mul(self.r.scene.sky.sample(d), self.look.tint)
    }

    fn sky_density(&self, o: V3, d: V3) -> f32 {
        match &self.glow {
            Some(g) => g.density(d),
            None if self.windows.is_empty() => 0.0,
            None => self.windows.iter().map(|w| w.density(o, d)).sum::<f32>() / self.windows.len() as f32,
        }
    }

    /// Aim from `p` at light number `k`.
    fn aim(&self, k: usize, p: V3, s: usize, dice: &mut Dice) -> Option<Aim> {
        let at = dice.two();
        if let Some(l) = self.lamps.get(k) {
            let (st, [x, y]) = (&l.state, disc(at));
            if !st.point {
                let (t, b) = basis(st.vec);
                let r = st.size.tan();
                let d = norm(add(st.vec, add(scale(t, r * x), scale(b, r * y))));
                return Some(Aim { d, light: st.rgb, density: 0.0, far: f32::INFINITY, ghost: l.ghost });
            }
            let to = sub(st.vec, p);
            let (t, b) = basis(norm(to));
            let to = add(to, add(scale(t, st.size * x), scale(b, st.size * y)));
            // A lamp is never nearer than its own size.
            let far = len(to);
            let d = scale(to, 1.0 / far.max(1e-9));
            let r2 = (far * far).max(st.size * st.size).max(1e-6);
            let mut shine = light::range_window(st.range, r2) / r2;
            if let Some(c) = &st.cone {
                shine *= c.mask(scale(d, -1.0));
            }
            return (shine > 0.0).then(|| Aim { d, light: scale(st.rgb, shine), density: 0.0, far: far * 0.9999, ghost: l.ghost });
        }
        if k == self.lamps.len() && !self.glowing.tris.is_empty() {
            let i = self.glowing.tris.partition_point(|t| t.2 <= at[0]).min(self.glowing.tris.len() - 1);
            let (pi, ti, _) = self.glowing.tris[i];
            let [a, b] = dice.two();
            let r = a.sqrt();
            let bary = [r * (1.0 - b), r * b];
            let [v0, e1, e2] = corners(self.r, &self.subs[s], pi as usize, ti as usize);
            let to = sub(add(v0, add(scale(e1, bary[0]), scale(e2, bary[1]))), p);
            let far = len(to);
            let d = scale(to, 1.0 / far.max(1e-9));
            let n = cross(e1, e2);
            let density = self.glow_density(pi, ti, n, d, far);
            if density <= 0.0 {
                return None;
            }
            let view = seen_from(p, 64.0);
            let light = self.r.emission(&view, &self.subs[s], pi as usize, ti as usize, bary);
            return Some(Aim { d, light: scale(light, 1.0 / density), density, far: far * 0.9999, ghost: false });
        }
        let (d, density) = match &self.glow {
            Some(g) => g.pick(dice.one(), at),
            None => {
                let w = &self.windows[((dice.one() * self.windows.len() as f32) as usize).min(self.windows.len() - 1)];
                let [x, y] = [0, 1].map(|k| (2.0 * at[k] - 1.0) * w.half[k]);
                let d = norm(sub(add(w.pos, add(scale(w.side, x), scale(w.up, y))), p));
                (d, self.sky_density(p, d))
            }
        };
        (density > 0.0).then(|| Aim { d, light: scale(self.sky(d), 1.0 / density), density, far: f32::INFINITY, ghost: false })
    }

    /// Density per steradian of aiming at a spot `far` away along `d` on a glowing triangle
    /// whose sides' cross product is `n`.
    fn glow_density(&self, pi: u32, ti: u32, n: V3, d: V3, far: f32) -> f32 {
        let Some(&share) = self.glowing.share.get((self.r.tri_base[pi as usize] + ti) as usize) else { return 0.0 };
        let c = -dot(n, d);
        if share <= 0.0 || (c <= 0.0 && !self.mat(pi, ti).double_sided) {
            return 0.0;
        }
        // The cross product is twice the area long, so its length cancels out of cosine over area.
        share * far * far * 2.0 / c.abs().max(1e-12)
    }

    fn mat(&self, pi: u32, ti: u32) -> &crate::Mat {
        &self.r.scene.mats[self.r.scene.parts[pi as usize].tri_mat[ti as usize] as usize]
    }

    /// The first thing within `far` on a ray that leaves the strand `leaving`.
    fn meet(&self, s: usize, o: V3, d: V3, far: f32, leaving: Option<(u32, u32)>) -> Option<Met> {
        let mut met = self.trees[s].closest(o, d, far).map(Met::Face);
        for (g, hair) in (0..).zip(&self.extras[s].hair) {
            let far = met.as_ref().map_or(far, Met::t);
            let skip = leaving.filter(|l| l.0 == g).map_or(u32::MAX, |l| l.1);
            met = hair.closest(g, o, d, far, skip).map(Met::Hair).or(met);
        }
        met
    }

    /// Light that gets through between a point and something aimed at. Hair stops it: what
    /// goes through a strand is left to the paths.
    fn clear(&self, s: usize, o: V3, aim: &Aim, leaving: Option<(u32, u32)>) -> V3 {
        if aim.ghost {
            return [1.0; 3];
        }
        let skip = |g: u32| leaving.filter(|l| l.0 == g).map_or(u32::MAX, |l| l.1);
        if (0..).zip(&self.extras[s].hair).any(|(g, hair)| hair.blocks(o, aim.d, aim.far, skip(g))) {
            return [0.0; 3];
        }
        let left = self.trees[s].clear(o, aim.d, aim.far, |h| {
            let cover = self.cover(s, h);
            let m = self.mat(h.tri.part, h.tri.tri);
            if m.transmission <= 0.0 || m.roughness >= CLEAR {
                return [1.0 - cover; 3];
            }
            let n = norm(cross(h.tri.e1, h.tri.e2));
            let c = dot(n, aim.d);
            // As the path itself has it: the way in and the way out bend back to a straight line.
            let eta = if c < 0.0 || m.double_sided { m.ior } else { 1.0 / m.ior };
            let f = if c > 0.0 && !m.double_sided { mirrored((1.0 - (1.0 - c * c) / (m.ior * m.ior)).sqrt(), eta) } else { mirrored(c.abs(), eta) };
            let base = self.look.base[self.r.scene.parts[h.tri.part as usize].tri_mat[h.tri.tri as usize] as usize];
            let glass = base.map(|b| b.clamp(0.0, 1.0).sqrt() * (1.0 - f) * m.transmission);
            glass.map(|g| 1.0 - cover + cover * g)
        });
        match &self.haze {
            Some(h) if sum(left) > 0.0 => scale(left, h.left(o, aim.d, aim.far)),
            _ => left,
        }
    }

    /// How much of a hit surface is there: its group's and material's alpha, its fade and its image's.
    fn cover(&self, s: usize, h: &Hit) -> f32 {
        if h.tri.solid {
            return 1.0;
        }
        let (pi, ti) = (h.tri.part as usize, h.tri.tri as usize);
        let part = self.subs[s].part(self.r.scene, pi);
        let m = self.mat(h.tri.part, h.tri.tri);
        let w = [1.0 - h.b[0] - h.b[1], h.b[0], h.b[1]];
        let k = 3 * ti;
        let mut a = self.look.alpha[pi] * m.alpha;
        if let Some(fade) = &m.fade {
            a *= fade.at([0, 1, 2].map(|c| part.pos[k][c] * w[0] + part.pos[k + 1][c] * w[1] + part.pos[k + 2][c] * w[2]), part);
        }
        if let Some(map) = m.alpha_map() {
            let v = self.r.texel(map, crate::mix_uv([part.uv[k], part.uv[k + 1], part.uv[k + 2]], w), 0.0)[0];
            a *= match m.alpha_mode {
                crate::AlphaMode::Mask(cutoff) => f32::from(v >= cutoff),
                _ => v,
            };
        }
        a.clamp(0.0, 1.0)
    }

    /// Light aimed for from a point: `send` gives, per direction, the two shares that go on
    /// and the density with which the path would have gone there by itself. The surface faces `n`
    /// and `hides` tells, for light from a direction and whether that is a lamp, which share
    /// of it counts at all, and which share of that the surface's texture keeps out.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    fn aim_all(&self, s: usize, o: V3, n: V3, leaving: Option<(u32, u32)>, all: bool, dice: &mut Dice, hides: impl Fn(V3, bool) -> (f32, f32), mut send: impl FnMut(V3) -> (V3, V3, f32)) -> Aimed {
        let mut out = Aimed::default();
        if self.aims == 0 {
            return out;
        }
        let (range, times) = if all {
            (0..self.aims, 1.0)
        } else {
            let k = ((dice.one() * self.aims as f32) as usize).min(self.aims - 1);
            (k..k + 1, self.aims as f32)
        };
        for k in range {
            let Some(aim) = self.aim(k, o, s, dice) else { continue };
            let (a, b, density) = send(aim.d);
            if sum(a) + sum(b) <= 0.0 || sum(aim.light) <= 0.0 {
                continue;
            }
            let aimed = aim.density / times;
            let w = if aim.density > 0.0 { aimed / (aimed + density) } else { 1.0 };
            let l = scale(mul(aim.light, self.clear(s, o, &aim, leaving)), w * times);
            if sum(l) <= 0.0 {
                continue;
            }
            let (keep, shut) = hides(aim.d, aim.density <= 0.0);
            let l = scale(l, keep);
            let first = mul(a, l);
            out.first = add(out.first, first);
            out.lean = add(out.lean, scale(lean(n, aim.d), sum(first) / 3.0));
            out.hidden = add(out.hidden, scale(first, shut));
            out.second = add(out.second, scale(mul(b, l), 1.0 - shut));
        }
        out
    }

    fn aimed(&self, all: bool) -> f32 {
        if all { 1.0 } else { 1.0 / self.aims.max(1) as f32 }
    }

    /// Weight of light a path ran into, against having aimed at it with `density`.
    fn weigh(&self, w: &Walk, density: f32) -> f32 {
        if w.density <= 0.0 {
            1.0
        } else if w.blind && density > 0.0 {
            0.0
        } else {
            w.density / (w.density + density * w.aimed)
        }
    }

    /// Scatter in the air at `w.o`: aim at the lights, then turn.
    fn turn_in_air(&self, haze: &Haze, s: usize, w: &mut Walk, dice: &mut Dice) -> bool {
        w.through = mul(w.through, haze.color);
        let all = w.bounces == 0;
        let d = w.d;
        let known = self.cache.as_ref().filter(|_| all || w.least_rough >= SOFT).and_then(|c| c.haze(w.o, d, haze.g));
        let lit = self.aim_all(s, w.o, d, None, all, dice, |_, _| (1.0, 0.0), |l| {
            let p = phase(dot(d, l), haze.g);
            ([p; 3], [0.0; 3], if known.is_some() { 0.0 } else { p })
        });
        w.add(lit.first, self.set.clamp);
        if let Some(l) = known {
            w.known = Some(l);
            return false;
        }
        w.d = scatter(d, haze.g, dice.two());
        w.density = phase(dot(d, w.d), haze.g);
        (w.from, w.aimed, w.blind) = (w.o, self.aimed(all), false);
        w.bounces += 1;
        w.least_rough = w.least_rough.max(SOFT);
        w.goes_on(dice)
    }

    /// Follow `w` until it ends. `hit` is what its first stretch meets, when that is known;
    /// no air is looked for on that stretch.
    fn follow(&self, s: usize, view: &View, w: &mut Walk, mut hit: Option<Option<Met>>, dice: &mut Dice) {
        let clamp = self.set.clamp;
        let mut passes = 0;
        loop {
            let known = hit.is_some();
            let met = hit.take().unwrap_or_else(|| self.meet(s, w.o, w.d, f32::INFINITY, w.leaving));
            if let (Some(haze), false) = (&self.haze, known) {
                let (a, b) = haze.span(w.o, w.d, met.as_ref().map_or(f32::INFINITY, Met::t));
                let t = a - (1.0 - dice.one()).max(1e-9).ln() / haze.density;
                if t < b {
                    if w.bounces > self.set.bounces {
                        return;
                    }
                    w.o = add(w.o, scale(w.d, t));
                    if self.turn_in_air(haze, s, w, dice) {
                        continue;
                    }
                    if let Some(l) = w.known {
                        w.add(l, clamp);
                    }
                    return;
                }
            }
            let Some(met) = met else {
                let k = if w.density > 0.0 { self.weigh(w, self.sky_density(w.from, w.d)) } else { 1.0 };
                w.add(scale(self.sky(w.d), k), clamp);
                return;
            };
            let h = match met {
                Met::Face(h) => h,
                Met::Hair(h) => {
                    if self.through_hair(s, view, w, &h, dice) {
                        continue;
                    }
                    return;
                }
            };
            w.leaving = None;
            let (pi, ti) = (h.tri.part as usize, h.tri.tri as usize);
            let m = self.mat(h.tri.part, h.tri.tri);
            let p = add(w.o, scale(w.d, h.t));
            let cross_n = cross(h.tri.e1, h.tri.e2);
            let out_n = norm(cross_n);
            let inside = dot(out_n, w.d) > 0.0;
            let face = if inside { scale(out_n, -1.0) } else { out_n };
            // Far enough off the surface that rounding cannot put it on the other side.
            let nudge = 3e-5 * (most(p.map(f32::abs)) + 0.01 * h.t).max(1e-3);
            let glass = m.transmission > 0.0;
            // As the rasteriser: the camera looks through the backs of one-sided faces.
            let gone = inside && !m.double_sided && !glass && w.bounces == 0 && w.first.is_none() && w.density <= 0.0;
            if gone || (!h.tri.solid && dice.one() >= self.cover(s, &h)) {
                passes += 1;
                if passes > PASSES {
                    return;
                }
                w.o = sub(p, scale(face, nudge));
                continue;
            }
            // Mip levels by distance along the path; coarser after a bounce.
            let from = seen_from(w.o, if w.bounces == 0 { view.focal } else { 32.0 });
            if m.emissive != [0.0; 3] && (!inside || m.double_sided) {
                let far = len(sub(p, w.from));
                let k = self.weigh(w, self.glow_density(h.tri.part, h.tri.tri, cross_n, w.d, far));
                let e = self.r.emission(&from, &self.subs[s], pi, ti, h.b);
                w.add(scale(e, k), clamp);
            }
            // The last stretch only collects light it runs into, the other half of having aimed.
            if w.bounces > self.set.bounces {
                return;
            }
            let (_, mut n, mut surf) = self.r.spot(&from, &self.subs[s], &self.look, pi, ti, h.b, h.b, w.d);
            if dot(n, face) < 0.0 {
                n = scale(n, -1.0);
            }
            let extras = &self.extras[s];
            // Skin and eyes show their layers until a path has been scattered by something dull.
            let layered = w.least_rough < SOFT && !inside;
            let flesh = extras.flesh.get(pi).and_then(Option::as_ref).filter(|_| layered);
            let ball = extras.eyes.get(pi).and_then(Option::as_ref).filter(|_| layered);
            let skinned = flesh.zip(m.flesh.as_deref());
            let pixel = h.t / from.focal / dot(n, w.d).abs().max(0.25);
            if let Some((f, set)) = skinned {
                n = self.pores(s, f, set, &h, n, pixel, &mut surf);
                surf.roughness = if dice.one() < set.oil { set.oil_roughness } else { set.roughness };
            }
            let spot = ball.map(|b| b.spot(p, w.d));
            if let (Some(spot), Some(ball)) = (&spot, ball) {
                (n, surf.base, surf.roughness, surf.metallic) = (spot.n, spot.base, spot.roughness, 0.0);
                if w.bounces == 0 {
                    n = self.tears(s, ball, add(p, scale(face, nudge)), n);
                }
            }
            let v = scale(w.d, -1.0);
            // A smoothed or mapped normal can face away from the viewer: lean it back.
            let nv = dot(n, v);
            if nv < 0.02 {
                n = norm(add(n, scale(v, 0.02 - nv)));
            }
            if glass && dice.one() < m.transmission * (1.0 - surf.metallic.clamp(0.0, 1.0)) {
                passes += 1;
                if passes > PASSES || !self.through_glass(view, m, &surf, w, p, n, face, inside, nudge, dice) {
                    return;
                }
                continue;
            }
            if let Some(dirt) = m.wear.as_ref().filter(|d| d.corners > 0.0 && w.bounces == 0) {
                self.soil(s, dirt, p, add(p, scale(face, nudge)), face, &mut surf, dice);
            }
            let mut skin = Skin::new(&surf, m.ior, n, face, v, w.least_rough);
            if let Some(spot) = &spot {
                skin.under_glass = Some((spot.under, spot.lens));
            }
            skin.deep = flesh.is_some() && (m.flesh.is_some() || spot.as_ref().is_some_and(|e| dice.one() < e.white));
            let start = w.bounces == 0;
            // Behind a reflection in glass the filter knows the glass, not this surface.
            let shown = start && w.first.is_none();
            if shown {
                let flat = self.r.unbumped(&self.subs[s], pi, ti, h.b);
                let smooth = if dot(flat, face) < 0.0 { scale(flat, -1.0) } else { flat };
                w.first = Some(First { base: Some(skin.base), n, smooth, inv_z: 1.0 / dot(sub(p, view.eye), view.fwd).max(1e-6) });
            }
            let o = add(p, scale(face, nudge));
            if let Some(trail) = w.trail.as_mut().filter(|_| !start) {
                trail.push((o, face));
            }
            if let Some(cache) = self.cache.as_ref().filter(|c| w.least_rough >= SOFT && len(sub(p, w.from)) > c.width(p)) {
                let ([a, b], c) = (dice.two(), dice.one());
                if let Some(known) = cache.surface(p, face, [a - 0.5, b - 0.5, c - 0.5]) {
                    let lit = self.aim_all(s, o, n, None, false, dice, |_, _| (1.0, 0.0), |l| {
                        let (a, b, _) = skin.send(l);
                        (a, b, 0.0)
                    });
                    w.add(add(mul(add(lit.first, mul(skin.under, known)), skin.base), lit.second), clamp);
                    // What it mirrors is not in the cache: now and then, look.
                    let keep = most(skin.mirrored).min(1.0);
                    if dice.one() >= keep {
                        return;
                    }
                    let skin = Skin { p: 1.0, ..skin };
                    let l = skin.pick(0.0, dice.two());
                    let (_, shine, density) = skin.send(l);
                    if density <= 0.0 {
                        return;
                    }
                    w.through = mul(w.through, scale(shine, 1.0 / (density * keep)));
                    (w.o, w.d, w.from, w.density, w.blind) = (o, l, p, density, true);
                    w.bounces += 1;
                    continue;
                }
            }
            let pit = if shown && w.trail.is_none() { self.r.pit(view, &self.subs[s], pi, ti, h.b, w.d) } else { None };
            // An occlusion image tells how much of its surroundings a spot sees, not which way:
            // it dims light from all around, and lamps not at all.
            let shut = if shown { 1.0 - surf.ao.clamp(0.0, 1.0) } else { 0.0 };
            // Darker contact than light makes by itself, where the shot asks for it.
            let mut dim = [0.0; 2];
            if let Some(ao) = self.r.shot.ao.as_ref().filter(|ao| shown && w.trail.is_none() && ao.radius > 0.0) {
                let more = (2.0 * ao.strength * self.crowded(s, o, face, ao.radius, dice)).clamp(0.0, 1.0);
                dim = [more, more * ao.direct];
            }
            let hides = |l: V3, lamp: bool| match &pit {
                Some((pit, xp)) if pit.hides(xp.undo_dir(l)) => 1.0,
                _ if lamp => 0.0,
                _ => shut,
            };
            let keep = |lamp: bool| 1.0 - dim[usize::from(lamp)];
            let lit = self.aim_all(s, o, n, None, start, dice, |l, lamp| (keep(lamp), hides(l, lamp)), |l| skin.send(l));
            // On the first surface diffuse light is kept apart from the colour under it.
            if shown {
                w.found.direct = add(w.found.direct, mul(w.through, lit.first));
                w.found.hidden[0] = add(w.found.hidden[0], mul(w.through, lit.hidden));
                w.found.rest = add(w.found.rest, mul(w.through, lit.second));
                w.found.lean[0] = add(w.found.lean[0], scale(lit.lean, sum(w.through) / 3.0));
            } else {
                w.add(add(mul(lit.first, skin.base), lit.second), clamp);
            }
            let which = dice.one();
            if let Some(f) = flesh.filter(|_| skin.deep && which >= skin.p) {
                if self.under_skin(s, f, m.flesh.as_deref(), &skin, w, p, nudge, start, shown, dice) {
                    continue;
                }
                return;
            }
            let l = skin.pick(which, dice.two());
            let (diffuse, shine, density) = skin.send(l);
            if density <= 0.0 {
                return;
            }
            let all = add(mul(diffuse, skin.base), shine);
            if shown {
                w.split = (share(diffuse, all), share(shine, all));
                w.lead = lean(n, l);
                w.hidden = hides(l, false);
            }
            w.through = mul(w.through, scale(all, keep(false) / density));
            (w.o, w.d, w.from, w.density, w.aimed, w.blind) = (o, l, p, density, self.aimed(start), false);
            if which >= skin.p {
                w.least_rough = w.least_rough.max(SOFT);
            }
            w.bounces += 1;
            if !w.goes_on(dice) {
                return;
            }
        }
    }

    /// Scatter off a strand of hair: aim at the lights, then go on. Returns whether it does.
    fn through_hair(&self, s: usize, view: &View, w: &mut Walk, h: &Strand, dice: &mut Dice) -> bool {
        if w.bounces > self.set.bounces || w.strands >= STRANDS {
            return false;
        }
        let hair = &self.extras[s].hair[h.groom as usize];
        let (p, v) = (add(w.o, scale(w.d, h.t)), scale(w.d, -1.0));
        let (way, off) = hair.at(h, p, v);
        let seen = hair.groom.fibre.seen(way, v, off, hair.groom.absorb(h.strand as usize));
        let start = w.bounces == 0;
        // The side of the strand that faces the viewer.
        let n = norm(sub(v, scale(way, dot(v, way))));
        if start && w.first.is_none() {
            // To the filter a head of hair is one surface: strands show by how bright they are.
            let plain = scale(view.fwd, -1.0);
            w.first = Some(First { base: None, n: plain, smooth: plain, inv_z: 1.0 / dot(sub(p, view.eye), view.fwd).max(1e-6) });
        }
        let me = Some((h.groom, h.strand));
        let lit = self.aim_all(s, p, n, me, start, dice, |_, _| (1.0, 0.0), |l| {
            let (light, density) = seen.send(l);
            ([0.0; 3], light, density)
        });
        w.add(lit.second, self.set.clamp);
        let l = seen.pick(dice.one(), dice.two(), dice.one());
        let (light, density) = seen.send(l);
        if density <= 0.0 {
            return false;
        }
        w.through = mul(w.through, scale(light, 1.0 / density));
        (w.o, w.d, w.from, w.density, w.aimed, w.blind) = (p, l, p, density, self.aimed(start), false);
        (w.leaving, w.strands) = (me, w.strands + 1);
        // Light passes many strands before it leaves pale hair: they count as one bounce.
        w.bounces = w.bounces.max(1);
        w.least_rough = w.least_rough.max(SOFT);
        w.goes_on(dice)
    }

    /// The skin's normal at a hit with its pores and wrinkles, and its colour in detail.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    fn pores(&self, s: usize, f: &Flesh, set: &crate::flesh::Flesh, h: &Hit, n: V3, pixel: f32, surf: &mut light::Surface) -> V3 {
        let (pi, k) = (h.tri.part as usize, 3 * h.tri.tri as usize);
        let part = self.subs[s].part(self.r.scene, pi);
        let rest = part.rest.as_deref().unwrap_or(&part.pos);
        let w = [1.0 - h.b[0] - h.b[1], h.b[0], h.b[1]];
        let size = self.subs[s].xf[pi].scale.max(1e-9);
        let at = add(add(scale(rest[k], w[0]), scale(rest[k + 1], w[1])), scale(rest[k + 2], w[2]));
        let was = [sub(rest[k + 1], rest[k]), sub(rest[k + 2], rest[k])];
        let now = [h.tri.e1, h.tri.e2].map(|e| scale(e, 1.0 / size));
        let strain = f.strain.as_ref().map(|e| Strain::mix([&e[k], &e[k + 1], &e[k + 2]], w));
        set.detail(at, was, now, strain.as_ref(), n, pixel / size, surf)
    }

    /// The normal of an eye at `o`, bent up to the lid where that is close: a line of tears.
    fn tears(&self, s: usize, ball: &Ball, o: V3, n: V3) -> V3 {
        if ball.tears <= 0.0 {
            return n;
        }
        let up = norm(sub(ball.up, scale(n, dot(ball.up, n))));
        for way in [up, scale(up, -1.0)] {
            if let Some(h) = self.trees[s].closest(o, way, ball.tears) {
                let near = 1.0 - h.t / ball.tears;
                return norm(sub(n, scale(way, 0.9 * near * near)));
            }
        }
        n
    }

    /// Let a path wander through what lies below the skin until it comes out again, and aim at
    /// the lights from there. Returns whether it goes on.
    #[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
    fn under_skin(&self, s: usize, f: &Flesh, set: Option<&crate::flesh::Flesh>, skin: &Skin, w: &mut Walk, p: V3, nudge: f32, start: bool, shown: bool, dice: &mut Dice) -> bool {
        let white;
        let set = match set {
            Some(set) => set,
            None => {
                white = crate::flesh::Flesh { scatter: SCLERA, ..Default::default() };
                &white
            }
        };
        let pi = f.tree.part();
        let (keep, per) = set.inside(skin.base, self.subs[s].xf[pi].scale);
        let way = {
            let ([x, y], (t, b)) = (disc(dice.two()), basis(skin.face));
            norm(sub(add(scale(t, x), scale(b, y)), scale(skin.face, (1.0 - x * x - y * y).max(1e-6).sqrt())))
        };
        let Some((h, d, share)) = wander(&f.tree, sub(p, scale(skin.face, nudge)), way, keep, per, dice) else { return false };
        let out = add(h.0, scale(d, h.1.t));
        // It comes out of the skin as it does out of anything dull.
        let (tri, b) = (h.1.tri, h.1.b);
        let face = norm(cross(tri.e1, tri.e2));
        let mut n = self.r.unbumped(&self.subs[s], pi, tri.tri as usize, b);
        if set.pore_depth > 0.0 && self.mat(tri.part, tri.tri).flesh.is_some() {
            let mut unused = light::Surface { base: [0.0; 3], metallic: 0.0, roughness: 0.0, ao: 1.0 };
            n = self.pores(s, f, set, &h.1, n, nudge, &mut unused);
        }
        if dot(n, face) <= 0.0 {
            n = face;
        }
        let o = add(out, scale(face, nudge));
        w.through = mul(w.through, mul(share, scale(skin.under, 1.0 / (1.0 - skin.p).max(1e-6))));
        let send = |l: V3| if dot(face, l) > 0.0 { dot(n, l).max(0.0) / PI } else { 0.0 };
        let lit = self.aim_all(s, o, n, None, start, dice, |_, _| (1.0, 0.0), |l| ([send(l); 3], [0.0; 3], send(l)));
        if shown {
            // The filter keeps light apart from the colour above it.
            let bare = skin.base.map(|c| 1.0 / c.max(1e-3));
            w.found.direct = add(w.found.direct, mul(mul(w.through, bare), lit.first));
            w.split = (bare, [0.0; 3]);
        } else {
            w.add(lit.first, self.set.clamp);
        }
        let l = {
            let ([x, y], (t, b)) = (disc(dice.two()), basis(n));
            norm(add(add(scale(t, x), scale(b, y)), scale(n, (1.0 - x * x - y * y).max(1e-6).sqrt())))
        };
        let density = send(l);
        if density <= 0.0 {
            return false;
        }
        (w.o, w.d, w.from, w.density, w.aimed, w.blind) = (o, l, out, density, self.aimed(start), false);
        w.least_rough = w.least_rough.max(SOFT);
        w.bounces += 1;
        w.goes_on(dice)
    }

    /// How much of what is around `o` on a surface facing `face` is close by: 0 where nothing
    /// is within `radius`, a half deep in a corner between two walls.
    fn crowded(&self, s: usize, o: V3, face: V3, radius: f32, dice: &mut Dice) -> f32 {
        const LOOKS: usize = 4;
        let ([a, b], (t, u)) = (dice.two(), basis(face));
        (0..LOOKS)
            .map(|k| {
                let off = k as f32 / LOOKS as f32;
                let [x, y] = disc([(a + off).fract(), (b + off).fract()]);
                let d = add(add(scale(t, x), scale(u, y)), scale(face, (1.0 - x * x - y * y).max(1e-6).sqrt()));
                self.trees[s].closest(o, d, radius).map_or(0.0, |h| 1.0 - h.t / radius)
            })
            .sum::<f32>()
            / LOOKS as f32
    }

    /// Dirt at `p` as far as there is something close by, looked for from `o`.
    #[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
    fn soil(&self, s: usize, dirt: &crate::shot::Wear, p: V3, o: V3, face: V3, surf: &mut light::Surface, dice: &mut Dice) {
        let close = self.crowded(s, o, face, dirt.corners, dice);
        // Up to half of what is around a spot in a corner is close by. Noise breaks up the edge.
        let patchy = 0.4 + 1.2 * crate::sky::fbm(scale(p, 0.8 / dirt.corners), 4, 17);
        let c = (2.5 * close * patchy).min(1.0) * dirt.strength;
        surf.base = lerp(surf.base, dirt.color, c);
        surf.roughness += (dirt.roughness.unwrap_or(surf.roughness) - surf.roughness) * c;
        surf.metallic *= 1.0 - c;
    }

    /// Mirror or bend a path at a clear surface. Returns whether it goes on.
    #[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
    fn through_glass(&self, view: &View, m: &crate::Mat, surf: &light::Surface, w: &mut Walk, p: V3, n: V3, face: V3, inside: bool, nudge: f32, dice: &mut Dice) -> bool {
        let v = scale(w.d, -1.0);
        let rough = surf.roughness >= CLEAR;
        let a = alpha(surf.roughness);
        let (t, b) = basis(n);
        let local = norm([dot(t, v), dot(b, v), dot(n, v).max(1e-3)]);
        let h = if rough {
            let h = facet(local, a, dice.two());
            norm(add(add(scale(t, h[0]), scale(b, h[1])), scale(n, h[2])))
        } else {
            n
        };
        let c = dot(v, h).max(1e-4);
        // A double-sided sheet has no inside: light goes straight on.
        let eta = if inside && !m.double_sided { 1.0 / m.ior } else { m.ior };
        let back = dice.one() < mirrored(c, eta);
        let d = if back {
            sub(scale(h, 2.0 * c), v)
        } else if m.double_sided && !rough {
            w.d
        } else {
            let ct = (1.0 - (1.0 - c * c) / (eta * eta)).max(0.0).sqrt();
            sub(scale(h, c / eta - ct), scale(v, 1.0 / eta))
        };
        let d = norm(d);
        let side = dot(d, face);
        if (side > 0.0) != back || side == 0.0 {
            return false;
        }
        if rough {
            let nl = dot(n, d).abs().max(1e-3);
            w.through = scale(w.through, beyond(local[2], nl, a) / seen(local[2], a));
        }
        if !back {
            // Half the colour going in, half coming out.
            w.through = mul(w.through, surf.base.map(|b| b.clamp(0.0, 1.0).sqrt()));
        }
        if back || rough {
            // Aiming never finds light this way, so what is found counts in full.
            w.density = 0.0;
            if w.bounces == 0 && w.first.is_none() {
                w.first = Some(First { base: None, n, smooth: n, inv_z: 1.0 / dot(sub(p, view.eye), view.fwd).max(1e-6) });
            }
        }
        w.o = add(p, scale(face, if back { nudge } else { -nudge }));
        w.d = d;
        most(w.through) > 0.0
    }

    /// One path from the camera, and one through the air in front of what it sees: light
    /// scattered there once, and more often.
    fn sample(&self, s: usize, view: &View, eye: V3, d: V3, dice: &mut Dice) -> (Found, [V3; 2], First) {
        // Skip what is nearer than the camera's near plane.
        let along = dot(d, view.fwd).max(1e-3);
        let skip = view.near / along;
        let o = add(eye, scale(d, skip));
        let hit = self.meet(s, o, d, view.far / along, None);
        let mut left = 1.0;
        let mut air = [[0.0; 3]; 2];
        if let Some(haze) = &self.haze {
            let (a, b) = haze.span(o, d, hit.as_ref().map_or(f32::INFINITY, Met::t));
            left = (-haze.density * (b - a)).exp();
            if b > a {
                // Always scatter once along the stretch, weighed by how likely that was.
                let t = a - (1.0 - dice.one() * (1.0 - left)).ln() / haze.density;
                let mut w = Walk::new(add(o, scale(d, t.min(b))), d, [1.0 - left; 3]);
                let on = self.turn_in_air(haze, s, &mut w, dice);
                // Beams have edges; light that wandered further does not.
                air[0] = std::mem::take(&mut w.found.rest);
                if on {
                    self.follow(s, view, &mut w, None, dice);
                } else if let Some(l) = w.known {
                    w.add(l, 0.0);
                }
                air[1] = w.found.rest;
            }
        }
        let mut w = Walk::new(o, d, [left; 3]);
        w.from = eye;
        self.follow(s, view, &mut w, Some(hit), dice);
        (w.found, air, w.first.unwrap_or_default())
    }
}

/// A walk through something cloudy from `o`, first along `d`, in which `keep` of the light goes
/// on at each turn and `per` turns happen per metre: where its last stretch starts and what it
/// meets there, the way it goes, and the share of the light that gets so far. Colours that
/// are stopped sooner than others share one walk, each weighed by how likely it was for any
/// of them (Wilkie et al. 2014, "Hero Wavelength Spectral Sampling").
fn wander(tree: &Bvh, mut o: V3, mut d: V3, keep: V3, per: V3, dice: &mut Dice) -> Option<((V3, Hit), V3, V3)> {
    let mut share = [1.0; 3];
    for turn in 0..TURNS {
        let chance = mul(share, keep);
        let chance = scale(chance, 1.0 / sum(chance).max(1e-20));
        let which = dice.one();
        let k = if which < chance[0] { 0 } else if which < chance[0] + chance[1] { 1 } else { 2 };
        let t = -(1.0 - dice.one()).max(1e-9).ln() / per[k];
        let mut from = o;
        let mut left = t;
        // Backs of folds that lie within others do not end it.
        while let Some(h) = tree.closest(from, d, left) {
            if dot(cross(h.tri.e1, h.tri.e2), d) > 0.0 {
                let gone = per.map(|p| (-p * (t - left + h.t)).exp());
                share = scale(mul(share, gone), 1.0 / dot(chance, gone).max(1e-20));
                return Some(((from, h), d, share));
            }
            let on = h.t + 1e-6;
            from = add(from, scale(d, on));
            left -= on;
            if left <= 0.0 {
                break;
            }
        }
        let gone = per.map(|p| p * (-p * t).exp());
        share = scale(mul(mul(share, gone), keep), 1.0 / dot(chance, gone).max(1e-20));
        if turn > 8 {
            let on = most(share).min(1.0);
            if dice.one() >= on {
                return None;
            }
            share = scale(share, 1.0 / on);
        }
        o = add(o, scale(d, t));
        d = ball(dice.two());
    }
    None
}

/// Paths that find out which patches there are, paths per patch and pass, and in the last pass.
const SCOUTS: usize = 1 << 16;
const PER_PASS: usize = 24;
const LAST_PASS: usize = 192;

impl World<'_> {
    /// Work out the light that bounces between surfaces and in the haze.
    fn fill_cache(&mut self, view: &View, [w, h]: [usize; 2], threads: usize) {
        if !self.set.cache || self.set.bounces < 2 {
            return;
        }
        let s = self.subs.len() / 2;
        let dice = |index: u32, seed: u32| Dice { index, seed: mix(seed ^ 0x5bd1_e995), uses: 0 };
        let scouted = crate::cache::share_out(SCOUTS, threads, |i| {
            let mut dice = dice(i as u32, 1);
            let [x, y] = dice.two();
            let d = norm(add(add(scale(view.right, (x * w as f32 - view.cx) / view.focal), scale(view.up, (view.cy - y * h as f32) / view.focal)), view.fwd));
            let mut walk = Walk::new(add(view.eye, scale(d, view.near)), d, [1.0; 3]);
            walk.trail = Some(Vec::new());
            self.follow(s, view, &mut walk, None, &mut dice);
            walk.trail.unwrap_or_default()
        });
        let spots: Vec<Spot> = scouted.into_iter().flatten().collect();
        let air = self.haze.as_ref().map(|h| (h.lo, h.hi));
        self.cache = Cache::new(view.eye, &spots, air, |p, i| {
            // Inside of something, the nearest surface shows its back.
            let d = ball(dice(i as u32, 2).two());
            !self.trees[s].closest(p, d, f32::INFINITY).is_some_and(|h| h.tri.solid && dot(cross(h.tri.e1, h.tri.e2), d) > 0.0)
        });
        for pass in 1..self.set.bounces {
            let paths = if pass + 1 == self.set.bounces { LAST_PASS } else { PER_PASS };
            // Only light that has bounced: the rest is aimed for on the spot.
            let gather = |o: V3, d: V3, dice: &mut Dice| {
                let mut w = Walk { density: 1.0, blind: true, bounces: 1, least_rough: SOFT, ..Walk::new(o, d, [1.0; 3]) };
                self.follow(s, view, &mut w, None, dice);
                w.found.rest
            };
            let Some(cache) = &self.cache else { return };
            let light = cache.gather(
                paths,
                threads,
                |(o, n), k, i| {
                    let mut dice = dice(k, mix(i) ^ pass as u32);
                    let ([x, y], (t, b)) = (disc(dice.two()), basis(n));
                    let d = norm(add(add(scale(t, x), scale(b, y)), scale(n, (1.0 - x * x - y * y).max(1e-6).sqrt())));
                    gather(o, d, &mut dice)
                },
                |o, k, i| {
                    let mut dice = dice(k, mix(i) ^ pass as u32);
                    let d = ball(dice.two());
                    (gather(o, d, &mut dice), d)
                },
            );
            if let Some(cache) = &mut self.cache {
                cache.set(light);
            }
        }
    }
}

/// An even direction.
fn ball([a, b]: [f32; 2]) -> V3 {
    let z = 1.0 - 2.0 * a;
    let (s, c) = (TAU * b).sin_cos();
    let r = (1.0 - z * z).max(0.0).sqrt();
    [r * c, r * s, z]
}

/// A camera at `eye`, for looking textures up with.
fn seen_from(eye: V3, focal: f32) -> View {
    View { eye, right: [1.0, 0.0, 0.0], up: [0.0, 1.0, 0.0], fwd: [0.0, 0.0, 1.0], focal, near: 0.0, far: 0.0, cx: 0.0, cy: 0.0 }
}

/// A triangle's first corner and the sides from it, in the world.
fn corners(r: &Renderer, s: &Sub, pi: usize, ti: usize) -> [V3; 3] {
    let (part, x) = (s.part(r.scene, pi), &s.xf[pi]);
    let [a, b, c] = [0, 1, 2].map(|k| x.point(part.pos[3 * ti + k]));
    [a, sub(b, a), sub(c, a)]
}

/// Every triangle of a sub-frame that is not wholly see-through.
fn triangles(r: &Renderer, look: &Look, s: &Sub) -> Vec<Tri> {
    let mut out = Vec::new();
    for (pi, part) in r.scene.parts.iter().enumerate() {
        if look.alpha[pi] <= 1e-4 || s.xf[pi].scale <= 0.0 {
            continue;
        }
        for (ti, &mi) in part.tri_mat.iter().enumerate() {
            let m = &r.scene.mats[mi as usize];
            let [v0, e1, e2] = corners(r, s, pi, ti);
            let solid = look.alpha[pi] >= 0.995 && !m.is_translucent() && m.transmission <= 0.0 && m.alpha_map().is_none();
            if m.alpha > 1e-4 && cross(e1, e2) != [0.0; 3] {
                out.push(Tri { v0, e1, e2, part: pi as u32, tri: ti as u32, solid });
            }
        }
    }
    out
}

/// The triangles that give off light, picked by how much.
fn glowing(r: &Renderer, look: &Look, s: &Sub) -> Glowing {
    let mut tris = Vec::new();
    for (pi, part) in r.scene.parts.iter().enumerate() {
        if look.alpha[pi] <= 1e-4 || s.xf[pi].scale <= 0.0 {
            continue;
        }
        for (ti, &mi) in part.tri_mat.iter().enumerate() {
            let m = &r.scene.mats[mi as usize];
            if sum(m.emissive) > 0.0 && m.alpha > 1e-4 {
                let [_, e1, e2] = corners(r, s, pi, ti);
                let power = f64::from(sum(m.emissive) * len(cross(e1, e2)));
                if power > 0.0 {
                    tris.push((pi as u32, ti as u32, power));
                }
            }
        }
    }
    let total: f64 = tris.iter().map(|t| t.2).sum();
    if total <= 0.0 {
        return Glowing::default();
    }
    let mut share = vec![0.0; r.face_n.len()];
    let mut upto = 0.0;
    let tris = tris
        .into_iter()
        .map(|(pi, ti, power)| {
            share[(r.tri_base[pi as usize] + ti) as usize] = (power / total) as f32;
            upto += power / total;
            (pi, ti, upto as f32)
        })
        .collect();
    Glowing { tris, share }
}

impl Renderer<'_> {
    /// Path trace frame `f` into `t.rgb`.
    pub(crate) fn trace_into(&self, set: &Photoreal, f: i32, threads: usize, t: &mut Canvas) {
        let mut clock = Instant::now();
        let (shot, w, h) = (self.shot, t.w, t.h);
        let mut stage = World::new(self, set, f, threads);
        let time = |k: usize, n: usize| f as f32 + shot.shutter * ((k as f32 + 0.5) / n as f32 - 0.5);
        let views: Vec<View> = if shot.shutter > 0.0 {
            (0..VIEWS).map(|k| crate::view_at_time(shot, f, time(k, VIEWS), [0.0; 2])).collect()
        } else {
            vec![crate::view_at(shot, f)]
        };
        stage.fill_cache(&crate::view_at(shot, f), [w, h], threads);
        let stage = stage;
        t.time.lap(Stage::Setup, &mut clock);
        let cam = shot.camera_at(f);
        let lens = cam.focus.as_ref().zip(cam.aperture.as_ref()).map(|(d, a)| (d.at(f as f32).max(1e-3), 0.5 * a.at(f as f32).max(0.0)));
        let base_seed = mix(set.seed ^ mix(f as u32));
        let mut px = vec![denoise::Pixel::default(); w * h];
        let pixel = |i: usize, out: &mut denoise::Pixel| {
            let (x, y) = (i % w, i / w);
            let seed = mix(base_seed ^ mix(i as u32));
            for k in 0..set.samples {
                let mut dice = Dice { index: k as u32, seed, uses: 0 };
                // A moment of the shutter, different from pixel to pixel.
                let m = (k + seed as usize % VIEWS) % VIEWS;
                let view = &views[m * views.len() / VIEWS];
                let s = m * stage.subs.len() / VIEWS;
                let [jx, jy] = dice.two();
                let ray = add(
                    add(scale(view.right, (x as f32 + jx - view.cx) / view.focal), scale(view.up, (view.cy - y as f32 - jy) / view.focal)),
                    view.fwd,
                );
                let (eye, d) = match lens {
                    Some((focus, radius)) if radius > 0.0 => {
                        let [a, b] = disc(dice.two()).map(|c| c * radius);
                        let off = add(scale(view.right, a), scale(view.up, b));
                        (add(view.eye, off), norm(sub(scale(ray, focus), off)))
                    }
                    _ => (view.eye, norm(ray)),
                };
                let (found, air, first) = stage.sample(s, view, eye, d, &mut dice);
                out.add(&found, air, &first, set.denoise);
            }
            out.settle();
        };
        {
            // Rows go to whichever thread is free.
            let rows = std::sync::Mutex::new(px.chunks_mut(w).enumerate());
            let work = || loop {
                let next = rows.lock().ok().and_then(|mut r| r.next());
                let Some((y, row)) = next else { return };
                for (x, p) in row.iter_mut().enumerate() {
                    pixel(y * w + x, p);
                }
            };
            std::thread::scope(|s| {
                for _ in 1..threads {
                    s.spawn(work);
                }
                work();
            });
        }
        t.time.samples += (w * h * set.samples) as u64;
        t.time.shaded += (w * h * set.samples) as u64;
        t.time.lap(Stage::Shade, &mut clock);
        let mid = &crate::view_at(shot, f);
        denoise::resolve(&px, w, mid, set.denoise, threads, &mut t.hdr);
        for (z, p) in t.inv_z.iter_mut().zip(&px) {
            *z = p.inv_z;
        }
        drop(px);
        self.lay_over(&stage, f, mid, t);
        t.rgb.resize(3 * w * h, 0);
        self.resolve(t, f, f as f32, stage.look.exposure, threads);
        t.time.lap(Stage::Post, &mut clock);
    }

    /// What is not traced but drawn on top: fog, stars and particles.
    fn lay_over(&self, stage: &World, f: i32, view: &View, t: &mut Canvas) {
        let look = &stage.look;
        if let Some(fog) = &look.fog {
            for (i, (c, &iz)) in t.hdr.iter_mut().zip(&t.inv_z).enumerate() {
                let (dx, dy) = (((i % t.w) as f32 + 0.5 - view.cx) / view.focal, (view.cy - (i / t.w) as f32 - 0.5) / view.focal);
                let ray = add(add(scale(view.right, dx), scale(view.up, dy)), view.fwd);
                let far = if iz > 0.0 { len(ray) / iz } else { fog.sky_distance };
                *c = fog.apply(*c, view.eye, norm(ray), far);
            }
        }
        let puffs = if self.shot.particles.is_empty() { Vec::new() } else { crate::particles::at(self.shot, f as f32) };
        let stars: Vec<(V3, f32)> = self.scene.sky.stars.iter().copied().filter(|s| dot(s.0, view.fwd) > 0.0).collect();
        if puffs.is_empty() && stars.is_empty() {
            return;
        }
        let mut over = Target::default();
        over.fit(t.w, t.h, 0..t.h, 0);
        over.hdr.copy_from_slice(&t.hdr);
        over.inv_z.copy_from_slice(&t.inv_z);
        for (id, &z) in over.id.iter_mut().zip(&t.inv_z) {
            *id = u32::from(z > 0.0);
        }
        self.splat_stars(view, &stars, look, &mut over);
        let lights: Vec<light::FrameLight> = light::light_state(self.shot, f as f32)
            .into_iter()
            .map(|l| light::FrameLight { vec: l.vec, point: l.point, rgb: l.rgb, cone: l.cone, range: l.range, shadow: None })
            .collect();
        crate::particle_pass(view, &puffs, &self.scene.sheets, &lights, look, 0.0, &mut over);
        t.hdr.copy_from_slice(&over.hdr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_pairs_fill_the_square_evenly() {
        for seed in 0..20 {
            // 256 paths: one in each of 256 cells, however the square is cut into equal boxes.
            let pts: Vec<[f32; 2]> = (0..256).map(|index| Dice { index, seed: mix(seed), uses: seed }.two()).collect();
            for bits in 0..=8 {
                let (nx, ny) = (1usize << bits, 256usize >> bits);
                let mut hits = vec![0; 256];
                for [x, y] in &pts {
                    hits[(y * ny as f32) as usize * nx + (x * nx as f32) as usize] += 1;
                }
                assert!(hits.iter().all(|&h| h == 1), "seed {seed}, {nx} by {ny}");
            }
        }
    }

    #[test]
    fn light_comes_back_out_of_skin_in_the_colour_asked_for() {
        // A deep slab seen from above, evenly lit: what leaves is the skin's colour.
        let c = [[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]];
        let tris: Vec<Tri> = [[0, 1, 2], [0, 2, 3]].iter().map(|t| Tri { v0: c[t[0]], e1: sub(c[t[1]], c[t[0]]), e2: sub(c[t[2]], c[t[0]]), part: 0, tri: 0, solid: true }).collect();
        let tree = Bvh::new(&tris);
        let set = crate::flesh::Flesh::default();
        for base in [[0.8, 0.5, 0.35], [0.3, 0.1, 0.05]] {
            let (keep, per) = set.inside(base, 1.0);
            let (mut got, count) = ([0.0; 3], 40_000);
            for index in 0..count {
                let mut dice = Dice { index, seed: 3, uses: 0 };
                let [x, y] = disc(dice.two());
                let way = norm([x, y, -(1.0 - x * x - y * y).max(1e-6).sqrt()]);
                if let Some((_, _, share)) = wander(&tree, [0.0, 0.0, -1e-6], way, keep, per, &mut dice) {
                    got = add(got, scale(share, 1.0 / count as f32));
                }
            }
            for k in 0..3 {
                assert!((got[k] - base[k]).abs() < 0.05 + 0.05 * base[k], "{got:?} for {base:?}");
            }
        }
    }

    #[test]
    fn a_surface_sends_on_what_its_own_directions_measure() {
        for (rough, metal) in [(0.2, 0.0), (0.6, 0.0), (1.0, 0.0), (0.3, 1.0), (0.8, 1.0)] {
            let surf = light::Surface { base: [0.9; 3], metallic: metal, roughness: rough, ao: 1.0 };
            let n = [0.0, 0.0, 1.0];
            let skin = Skin::new(&surf, 1.5, n, n, norm([0.7, 0.2, 0.6]), 0.0);
            // The same integral, by the surface's own directions and by an even spread.
            let (mut own, mut even, mut chance, count) = (0.0f64, 0.0f64, 0.0f64, 1 << 18);
            for index in 0..count {
                let mut dice = Dice { index, seed: 7, uses: 0 };
                let l = skin.pick(dice.one(), dice.two());
                let (a, b, density) = skin.send(l);
                if density > 0.0 {
                    own += f64::from((a[0] * 0.9 + b[0]) / density);
                }
                let [u, v] = dice.two();
                let (s, c) = (TAU * v).sin_cos();
                let r = (1.0 - u * u).sqrt();
                let (a, b, density) = skin.send([r * c, r * s, u]);
                even += f64::from((a[0] * 0.9 + b[0]) * TAU);
                chance += f64::from(density * TAU);
            }
            let n = f64::from(count);
            assert!((own / even - 1.0).abs() < 0.01, "rough {rough} metal {metal}: {} {}", own / n, even / n);
            assert!(own / n < 1.0 && chance / n < 1.005, "rough {rough} metal {metal}: {} {}", own / n, chance / n);
        }
    }
}
