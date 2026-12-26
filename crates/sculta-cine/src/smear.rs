//! Smooth motion blur: what crosses the screen quickly is drawn along the way it
//! travels between two sub-frames, not once per sub-frame, so eight samples of a
//! swinging blade make one streak and not eight blades.
//!
//! Each pixel keeps two sums over the sub-frames: what it saw standing still, and
//! what swept over it, with the share of the time that it was covered. The still
//! sum then stands for whatever was behind the streak.

use crate::math::{add, dot, scale, sub, V3};
use crate::{Frame, Renderer, Sub, Target, View};

/// Pixels a spot must move between sub-frames to be drawn as a streak. Shorter
/// steps than this already overlap.
const LEAST: f32 = 1.5;

/// Rows above and below a spot in which something nearer can hide its streak. Bands
/// draw this many rows past their own, so the answer is the same in any band.
pub(crate) fn reach(subs: usize) -> usize {
    // A lone sample draws the whole shutter as one long streak.
    if subs == 1 { 160 } else { 48 }
}

/// Steps per unit in the sums of streaks. Whole numbers add up the same in any
/// order, and streaks from several bands meet in no fixed order.
const STEPS: f64 = (1u64 << 32) as f64;

#[derive(Clone, Copy, Default)]
pub(crate) struct Cell {
    still: V3,
    /// Sub-frames in `still`.
    count: f32,
    moving: [i64; 3],
    /// Sub-frames' worth of streaks over this pixel.
    cover: i64,
}

impl Cell {
    fn sweep(&mut self, c: V3, w: f32) {
        let steps = |v: f32| (f64::from(v) * STEPS) as i64;
        for (sum, v) in self.moving.iter_mut().zip(scale(c, w)) {
            *sum = sum.saturating_add(steps(v));
        }
        self.cover = self.cover.saturating_add(steps(w));
    }
}

/// The part of a streak that left its band: frame pixel, colour, share.
pub(crate) type Spill = Vec<(u32, V3, f32)>;

/// What a band needs besides the sums of the rows it shades.
#[derive(Default)]
pub(crate) struct Smear {
    pub spill: Spill,
    /// Per part: whether it hardly moves this sub-frame; `None` until asked.
    slow: Vec<Option<bool>>,
}

impl Smear {
    pub(crate) fn reset(&mut self) {
        self.spill.clear();
    }
}

/// The whole frame's sums.
#[derive(Default)]
pub(crate) struct Layer {
    pub cells: Vec<Cell>,
}

impl Layer {
    pub(crate) fn fit(&mut self, n: usize) {
        self.cells.clear();
        self.cells.resize(n, Cell::default());
    }

    /// Lay the streaks over what stood still, over `subs` sub-frames.
    pub(crate) fn finish(&mut self, hdr: &mut [V3], spill: Spill, subs: usize) {
        for (i, c, w) in spill {
            self.cells[i as usize].sweep(c, w);
        }
        let n = subs as f32;
        for (out, c) in hdr.iter_mut().zip(&self.cells) {
            let cover = (c.cover as f64 / STEPS) as f32;
            let streak = if cover > 1e-6 { c.moving.map(|v| (v as f64 / c.cover as f64) as f32) } else { [0.0; 3] };
            let behind = if c.count > 0.0 { scale(c.still, 1.0 / c.count) } else { streak };
            let a = (cover / n).min(1.0);
            *out = add(scale(streak, a), scale(behind, 1.0 - a));
        }
    }
}

/// Every pixel a spot at `(x, y)` sweeps while it moves by `v`, centred on where it
/// is, with the share of the time spent there. The shares add up to 1.
fn sweep(x: usize, y: usize, v: [f32; 2], mut hit: impl FnMut(isize, isize, f32)) {
    let steep = v[1].abs() > v[0].abs();
    let (long, across) = if steep { (v[1], v[0]) } else { (v[0], v[1]) };
    let len = long.abs().max(1.0);
    let slope = across / long;
    let half = 0.5 * len;
    let reach = (half + 0.5).ceil() as isize;
    for o in -reach..=reach {
        // How much of this pixel's width lies on the way.
        let w = ((o as f32 + 0.5).min(half) - (o as f32 - 0.5).max(-half)).max(0.0) / len;
        if w <= 0.0 {
            continue;
        }
        let side = o as f32 * slope;
        let low = side.floor();
        for (s, k) in [(low as isize, 1.0 - (side - low)), (low as isize + 1, side - low)] {
            if k > 1e-3 {
                let (dx, dy) = if steep { (s, o) } else { (o, s) };
                hit(x as isize + dx, y as isize + dy, w * k);
            }
        }
    }
}

fn into_view(v: &View, p: V3) -> V3 {
    let d = sub(p, v.eye);
    [dot(d, v.right), dot(d, v.up), dot(d, v.fwd)]
}

impl Renderer<'_> {
    /// Whether part `pi` moves less than [`LEAST`] pixels between `a` and `b`.
    fn slow(&self, a: &Sub, b: &Sub, pi: usize) -> bool {
        let part = a.part(self.scene, pi);
        let mut near = f32::INFINITY;
        for c in 0..8 {
            let p = [0, 1, 2].map(|k| if c >> k & 1 == 0 { part.lo[k] } else { part.hi[k] });
            let (p, q) = (into_view(&a.view, a.xf[pi].point(p)), into_view(&b.view, b.xf[pi].point(p)));
            if p[2] < a.view.near || q[2] < b.view.near {
                return false;
            }
            let at = |v: &View, p: V3, k: usize| v.focal * p[k] / p[2];
            if (at(&b.view, q, 0) - at(&a.view, p, 0)).hypot(at(&b.view, q, 1) - at(&a.view, p, 1)) > 0.8 * LEAST {
                return false;
            }
            near = near.min(p[2]);
        }
        let bend = |s: &Sub| s.bend.get(pi).copied().unwrap_or(0.0);
        (bend(a) + bend(b)) * a.xf[pi].scale * a.view.focal / near < 0.2 * LEAST
    }

    /// Add sub-frame `k`, just drawn into `t.hdr`, to `cells`, the sums of the rows the band shades.
    pub(crate) fn smear(&self, frame: &Frame, k: usize, view: &View, cells: &mut [Cell], t: &mut Target) {
        let here = &frame.subs[k];
        // Where things go next, or came from in the last sub-frame.
        let (there, way) = match (&frame.after, frame.subs.get(k + 1)) {
            (Some(after), _) => (after, 1.0),
            (None, Some(next)) => (next, 1.0),
            (None, None) => (&frame.subs[k.saturating_sub(1)], -1.0),
        };
        let mut sums = std::mem::take(&mut t.smear);
        sums.slow.clear();
        sums.slow.resize(self.scene.parts.len(), None);
        let (inv_f, to) = (1.0 / view.focal, &there.view);
        let (w, first) = (t.w, t.rows.start);
        let most = 0.5 * self.shot.width.max(self.shot.height) as f32;
        let (mut pi, mut ids) = (0usize, 0u32..0u32);
        for i in t.span() {
            let (x, y, id, c) = (i % w, i / w, t.id[i], t.hdr[i]);
            // Pixels right of and above the image centre.
            let at = [x as f32 + 0.5 - view.cx, view.cy - y as f32 - 0.5];
            let q = if id == 0 {
                let d = add(add(scale(view.right, at[0] * inv_f), scale(view.up, at[1] * inv_f)), view.fwd);
                [dot(d, to.right), dot(d, to.up), dot(d, to.fwd)]
            } else {
                if !ids.contains(&id) {
                    pi = self.locate(id).0;
                    let base = self.tri_base[pi] + 1;
                    ids = base..base + self.scene.parts[pi].tri_mat.len() as u32;
                }
                if *sums.slow[pi].get_or_insert_with(|| self.slow(here, there, pi)) {
                    let cell = &mut cells[i - first * w];
                    cell.still = add(cell.still, c);
                    cell.count += 1.0;
                    continue;
                }
                let (part, [b1, b2], j) = (there.part(self.scene, pi), t.bary[i], 3 * (id - ids.start) as usize);
                let p = add(add(scale(part.pos[j], 1.0 - b1 - b2), scale(part.pos[j + 1], b1)), scale(part.pos[j + 2], b2));
                into_view(to, there.xf[pi].point(p))
            };
            let mut v = [0.0f32; 2];
            if q[2] > to.near {
                v = [way * (to.focal * q[0] / q[2] - at[0]), way * (at[1] - to.focal * q[1] / q[2])];
            }
            let len = v[0].hypot(v[1]);
            if len.is_nan() || len < LEAST {
                let cell = &mut cells[i - first * w];
                cell.still = add(cell.still, c);
                cell.count += 1.0;
                continue;
            }
            if len > most {
                v = v.map(|a| a * most / len);
            }
            // Anything clearly nearer than the spot hides its streak.
            let before = 1.05 * t.inv_z[i];
            let (from, reach) = (y as isize, reach(frame.subs.len()) as isize);
            let Target { inv_z, rows, h, top, .. } = &*t;
            let last = self.shot.height as isize;
            let spill = &mut sums.spill;
            sweep(x, y, v, |x, y, share| {
                if x < 0 || x >= w as isize {
                    return;
                }
                let held = y >= 0 && y < *h as isize;
                if held && (y - from).abs() <= reach && inv_z[y as usize * w + x as usize] > before {
                    return;
                }
                if held && rows.contains(&(y as usize)) {
                    cells[(y as usize - first) * w + x as usize].sweep(c, share);
                } else {
                    let row = y + *top as isize;
                    if row >= 0 && row < last {
                        spill.push((row as u32 * w as u32 + x as u32, c, share));
                    }
                }
            });
        }
        t.smear = sums;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sweep_spends_all_its_time_somewhere() {
        for v in [[1.5, 0.0], [12.3, 0.0], [-7.0, 3.0], [2.0, -31.5], [5.0, 5.0], [0.4, 1.6]] {
            let (mut sum, mut mx, mut my) = (0.0, 0.0, 0.0);
            sweep(100, 100, v, |x, y, w| {
                sum += w;
                mx += w * (x - 100) as f32;
                my += w * (y - 100) as f32;
            });
            assert!((sum - 1.0).abs() < 2e-2, "{v:?}: {sum}");
            assert!(mx.abs() < 0.05 && my.abs() < 0.05, "{v:?}: off centre by {mx}, {my}");
        }
    }

    #[test]
    fn a_moving_wall_covers_each_pixel_once() {
        // Every pixel of a row moves by the same amount: the middle ends up exactly covered.
        let mut cover = vec![0.0f32; 200];
        for x in 0..200 {
            sweep(x, 0, [9.4, 0.0], |x, _, w| {
                if (0..200).contains(&x) {
                    cover[x as usize] += w;
                }
            });
        }
        assert!(cover[20..180].iter().all(|c| (c - 1.0).abs() < 1e-4));
    }
}
