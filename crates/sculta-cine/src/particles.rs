//! Particles: seeded emitters of soft puffs (smoke, exhaust, dust). Nothing is
//! stepped frame to frame: each puff's place follows from its birth time and
//! age in closed form, so any frame or sub-frame can be drawn on its own.

use crate::math::{self, add, scale, V3};
use crate::shot::{Emitter, Shot};
use crate::sky;

/// One live puff at a moment.
pub struct Puff {
    pub pos: V3,
    pub radius: f32,
    /// Linear colour it scatters, and how strongly it glows by itself.
    pub color: V3,
    pub glow: f32,
    pub alpha: f32,
    /// Metres it moves per frame.
    pub step: V3,
    /// Seeds its grain.
    pub id: u32,
    /// The picture it is drawn with, if not a soft disc.
    pub pic: Option<Pic>,
}

/// Which picture of an emitter's sheet a puff shows, and how it is held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pic {
    /// Index of the emitter, and of its sheet in the scene.
    pub emitter: usize,
    /// Picture number; a fraction blends into the next.
    pub at: f32,
    /// Cosine and sine of its turn; the cosine row is negated in a mirrored one.
    pub turn: [f32; 2],
    pub mirror: bool,
}

/// The pictures of a sheet, each with its smaller copies. Linear colour times opacity, then opacity.
pub struct Sheet {
    pics: Vec<Vec<Cell>>,
}

struct Cell {
    w: usize,
    h: usize,
    px: Vec<[f32; 4]>,
}

impl Cell {
    fn half(&self) -> Cell {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let at = |x: usize, y: usize| self.px[y.min(self.h - 1) * self.w + x.min(self.w - 1)];
        let px = (0..w * h).map(|i| {
            let (x, y) = (2 * (i % w), 2 * (i / w));
            let four = [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
            std::array::from_fn(|k| four.iter().map(|p| p[k]).sum::<f32>() * 0.25)
        });
        Cell { w, h, px: px.collect() }
    }

    /// `u`, `v` in 0..1 from the top left; clear outside.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let (x, y) = (u * self.w as f32 - 0.5, v * self.h as f32 - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let at = |x: f32, y: f32| {
            if x < 0.0 || y < 0.0 || x >= self.w as f32 || y >= self.h as f32 {
                return [0.0; 4];
            }
            self.px[y as usize * self.w + x as usize]
        };
        let (a, b, c, d) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        std::array::from_fn(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
    }
}

impl Sheet {
    pub fn load(path: &std::path::Path, grid: [u32; 2]) -> Result<Sheet, String> {
        let img = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.into_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        if w < grid[0] as usize || h < grid[1] as usize {
            return Err(format!("{}: {w} x {h} pixels cannot hold {} x {} pictures", path.display(), grid[0], grid[1]));
        }
        Ok(Sheet::new(w, h, &img.pixels().map(|p| p.0).collect::<Vec<_>>(), grid))
    }

    /// Cut `px` (sRGB and opacity, `w` a row) into `grid` columns and rows.
    pub fn new(w: usize, h: usize, px: &[[u8; 4]], grid: [u32; 2]) -> Sheet {
        let linear = |c: u8| crate::srgb_to_linear(f32::from(c) / 255.0);
        let (mut light, mut cover) = (0.0f64, 0.0f64);
        for p in px {
            let a = f64::from(p[3]) / 255.0;
            light += a * f64::from((linear(p[0]) + linear(p[1]) + linear(p[2])) / 3.0);
            cover += a;
        }
        let even = if light > 1e-6 { (cover / light) as f32 } else { 1.0 };
        let (cols, rows) = (grid[0] as usize, grid[1] as usize);
        let cell = |i: usize| {
            let (c, r) = (i % cols, i / cols);
            let (x0, x1, y0, y1) = (c * w / cols, (c + 1) * w / cols, r * h / rows, (r + 1) * h / rows);
            let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0));
            for y in y0..y1 {
                for x in x0..x1 {
                    let p = px[y * w + x];
                    let a = f32::from(p[3]) / 255.0;
                    out.push([linear(p[0]) * even * a, linear(p[1]) * even * a, linear(p[2]) * even * a, a]);
                }
            }
            let mut levels = vec![Cell { w: x1 - x0, h: y1 - y0, px: out }];
            while levels[levels.len() - 1].w.min(levels[levels.len() - 1].h) > 4 {
                levels.push(levels[levels.len() - 1].half());
            }
            levels
        };
        Sheet { pics: (0..cols * rows).map(cell).collect() }
    }

    /// Colour times opacity, and opacity, at `x`, `y` in -1..1 (right and down) of a puff `reach` pixels in radius.
    pub fn sample(&self, pic: &Pic, x: f32, y: f32, reach: f32) -> [f32; 4] {
        let [c, s] = pic.turn;
        let (x, y) = (c * x + s * y, c * y - s * x);
        let (u, v) = (0.5 + 0.5 * if pic.mirror { -x } else { x }, 0.5 + 0.5 * y);
        let n = self.pics.len();
        let i = pic.at.max(0.0).floor() as usize;
        let one = |k: usize| {
            let levels = &self.pics[k % n];
            let lod = (levels[0].w as f32 / (2.0 * reach).max(1.0)).log2().max(0.0) + 0.5;
            levels[(lod as usize).min(levels.len() - 1)].sample(u, v)
        };
        let t = pic.at.max(0.0).fract();
        let a = one(i);
        if t < 0.01 {
            return a;
        }
        let b = one(i + 1);
        std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
    }
}

/// Every puff alive at frame time `time`.
pub fn at(shot: &Shot, time: f32) -> Vec<Puff> {
    let mut out = Vec::new();
    let fps = shot.fps.max(1e-3);
    for (ei, e) in shot.particles.iter().enumerate() {
        // Births run at `rate` per frame from frames[0]; those born in the last `life` frames live.
        let first = ((time - e.life - e.frames[0]) * e.rate).floor().max(0.0) as i64;
        let last = ((e.frames[1].min(time) - e.frames[0]) * e.rate).floor() as i64;
        for i in first..=last {
            let born = e.frames[0] + i as f32 / e.rate;
            let age = time - born;
            if age < 0.0 || age >= e.life {
                continue;
            }
            out.push(puff(e, ei as i32, i as i32, born, age, fps, shot));
        }
    }
    out
}

fn puff(e: &Emitter, ei: i32, i: i32, born: f32, age: f32, fps: f32, shot: &Shot) -> Puff {
    let rnd = |k: i32| 2.0 * sky::hash3(i, ei, k, e.seed) - 1.0;
    let jitter = |k: i32| [rnd(k), rnd(k + 1), rnd(k + 2)];
    // Born at the emitter as it was then, moving the way it pointed.
    let (mut start, mut v0) = (e.pos, e.velocity);
    if let Some(g) = &e.group {
        let x = shot.group_xform(g, born);
        (start, v0) = (x.point(e.pos), x.dir(e.velocity));
    }
    start = add(start, math::mul(jitter(0), e.radius.axes()));
    v0 = add(v0, scale(jitter(3), e.spread));
    let at = |s: f32| place(e, ei, start, v0, born / fps, s);
    let s = age / fps;
    let pos = at(s);
    // A streak needs the speed of small things only; large puffs drift.
    let step = if e.size[0].min(e.size[1]) < 0.05 { scale(math::sub(at(s + 0.1 / fps), pos), 10.0) } else { [0.0; 3] };
    let u = age / e.life;
    let lerp = |a: f32, b: f32| a + (b - a) * u;
    let pic = e.sheet.as_ref().map(|s| {
        let n = (s.grid[0] * s.grid[1]) as f32;
        let start = (0.5 + 0.5 * rnd(7)) * n;
        let at = match s.play {
            None => u * (n - 1.0),
            Some(p) if p > 0.0 => (start + p * age) % n,
            Some(_) => start.floor().min(n - 1.0),
        };
        let turn = (rnd(8) * s.turn).to_radians();
        Pic { emitter: ei as usize, at, turn: [turn.cos(), turn.sin()], mirror: s.mirror && rnd(9) > 0.0 }
    });
    Puff {
        pic,
        pos,
        radius: lerp(e.size[0], e.size[1]) * (1.0 + 0.25 * rnd(6)),
        color: math::lerp(e.color[0], e.color[1], u),
        glow: e.glow,
        // A quick fade-in so births do not pop.
        alpha: lerp(e.alpha[0], e.alpha[1]) * math::smoothstep(0.0, 0.04, u),
        step,
        id: (i as u32).wrapping_mul(31).wrapping_add(ei as u32),
    }
}

/// Where a puff that left `start` at `v0` is `s` seconds after its birth at second `b`.
fn place(e: &Emitter, ei: i32, start: V3, v0: V3, b: f32, s: f32) -> V3 {
    // Drag pulls the velocity towards the wind plus the terminal rise from lift.
    let lift = [0.0, 0.0, e.lift];
    let mut pos = if e.drag > 1e-4 {
        let k = e.drag;
        let terminal = add(e.wind, scale(lift, 1.0 / k));
        add(add(start, scale(terminal, s)), scale(math::sub(v0, terminal), (1.0 - (-k * s).exp()) / k))
    } else {
        add(add(start, scale(v0, s)), scale(lift, 0.5 * s * s))
    };
    if e.turbulence > 0.0 {
        // Noise over birth time and age: puffs born together swirl together,
        // so the plume bends as one and breaks up as it ages.
        let swirl = [0, 1, 2].map(|k| 2.0 * sky::fbm([0.7 * b + 13.0 * k as f32, 0.8 * s, ei as f32 * 3.7], 2, e.seed.wrapping_add(51 + k)) - 1.0);
        pos = add(pos, scale(swirl, e.turbulence * s));
    }
    pos
}

/// Lattice cells across the grain tile, and texels per cell.
const CELLS: usize = 8;
const TEXELS: usize = 8;

/// Two octaves of value noise in 0..1 that tile every [`CELLS`] units, built
/// once: a texture lookup per pixel instead of noise.
fn tile() -> &'static [f32] {
    static TILE: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    TILE.get_or_init(|| {
        let n = CELLS * TEXELS;
        let lattice = |x: f32, y: f32, period: usize, seed: u32| {
            let (x0, y0) = (x.floor(), y.floor());
            let (fx, fy) = (x - x0, y - y0);
            let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
            let h = |i: f32, j: f32| sky::hash3((i as usize % period) as i32, (j as usize % period) as i32, 0, seed);
            let top = h(x0, y0) + (h(x0 + 1.0, y0) - h(x0, y0)) * sx;
            let bottom = h(x0, y0 + 1.0) + (h(x0 + 1.0, y0 + 1.0) - h(x0, y0 + 1.0)) * sx;
            top + (bottom - top) * sy
        };
        (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f32 / TEXELS as f32, (i / n) as f32 / TEXELS as f32);
                (lattice(x, y, CELLS, 41) + 0.55 * lattice(2.0 * x, 2.0 * y, 2 * CELLS, 42)) / 1.55
            })
            .collect()
    })
}

/// The grain at `(u, v)` (lattice units), bilinear and wrapping.
pub fn grain(u: f32, v: f32) -> f32 {
    let t = tile();
    let n = CELLS * TEXELS;
    let (x, y) = (u * TEXELS as f32, v * TEXELS as f32);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let wrap = |a: f32| a.rem_euclid(n as f32) as usize % n;
    let (i0, j0) = (wrap(x0), wrap(y0));
    let (i1, j1) = ((i0 + 1) % n, (j0 + 1) % n);
    let at = |i: usize, j: usize| t[j * n + i];
    let top = at(i0, j0) + (at(i1, j0) - at(i0, j0)) * fx;
    let bottom = at(i0, j1) + (at(i1, j1) - at(i0, j1)) * fx;
    top + (bottom - top) * fy
}
