//! Plush: short fibres standing on a material, as on a soft toy or on velvet (default style).
//!
//! The surface is drawn again a few times, each time a little further out, and only where a
//! fibre reaches that far. Outlines turn soft that way, and light is caught between the
//! fibres. They grow where the skin was before it was posed, so they never slide on it.

use crate::light::{arriving, FrameLight, Surface};
use crate::math::{add, dot, lerp, mul, norm, scale, smoothstep, sub, V3};
use crate::sky::{fbm_steps, hash3};
use serde::Deserialize;

/// Fibres on a material. Lengths are in the model's metres.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Fuzz {
    /// How far the longest fibres stand off the surface.
    pub length: f32,
    /// How much shorter some are, 0..=1.
    pub uneven: f32,
    /// From one fibre to the next.
    pub spacing: f32,
    /// Copies of the surface that the fibres are cut from.
    pub layers: usize,
    /// How brightly the fibres catch light at the edges.
    pub sheen: f32,
    /// Linear colour of that light (default: the surface's own, half way to white).
    pub color: Option<V3>,
    /// How far light creeps round into the shade, 0..=1.
    pub soft: f32,
    /// How dark it is between the roots, 0..=1.
    pub depth: f32,
    /// How far tufts lean apart, and how many fibres wide a tuft is.
    pub nap: f32,
    pub tuft: f32,
    /// How much the fibres differ in brightness, 0..=1.
    pub vary: f32,
    pub seed: u32,
}

impl Default for Fuzz {
    fn default() -> Self {
        Fuzz { length: 0.004, uneven: 0.5, spacing: 0.0007, layers: 8, sheen: 1.0, color: None, soft: 0.35, depth: 0.45, nap: 0.35, tuft: 9.0, vary: 0.12, seed: 0 }
    }
}

/// Copies of the surface at most.
pub(crate) const LAYERS: usize = 32;

/// A number in 0..1 for a cell.
fn one(cell: V3, seed: u32) -> f32 {
    hash3(cell[0] as i32, cell[1] as i32, cell[2] as i32, seed)
}

/// How far a surface with normal `n` is seen from the side: 0 face on, 1 along it.
fn edge(n: V3, v: V3) -> f32 {
    (1.0 - dot(n, v).clamp(0.0, 1.0)).powi(3)
}

/// What a point on such a surface shows of its fibres.
pub(crate) struct Tuft {
    /// How high up the fibre it is: 0 the skin, 1 the tip of the longest.
    up: f32,
    tone: f32,
    lean: V3,
}

impl Fuzz {
    pub(crate) fn check(&self) -> Result<(), String> {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        if !(self.length > 0.0 && self.spacing > 0.0 && self.tuft > 0.0) || !(1..=LAYERS).contains(&self.layers) {
            return Err(format!("fuzz needs a length, spacing and tuft above 0 and 1 to {LAYERS} layers"));
        }
        if ![self.uneven, self.soft, self.depth, self.vary].into_iter().all(unit) || self.sheen < 0.0 || self.nap < 0.0 {
            return Err("fuzz uneven, soft, depth and vary must be in 0..=1, sheen and nap 0 or more".into());
        }
        Ok(())
    }

    /// A point in units of the spacing, turned so that no face of a model lies along the
    /// cells, and the cell it is in; each holds one fibre.
    fn cell(&self, rest: V3) -> (V3, V3) {
        const TURN: [V3; 3] = [[0.36, 0.48, -0.8], [-0.8, 0.6, 0.0], [0.48, 0.64, 0.6]];
        let mut q = TURN.map(|r| dot(r, rest) / self.spacing);
        // Each row of cells starts somewhere else. In step, they would be cut at the same height
        // by a smooth surface, which then shows its contour lines.
        for k in [2, 0, 1] {
            let (a, b) = ((k + 1) % 3, (k + 2) % 3);
            q[k] += hash3(q[a].floor() as i32, q[b].floor() as i32, k as i32, self.seed ^ 0x2b1d);
        }
        (q, q.map(f32::floor))
    }

    /// Whether a fibre stands on `rest` (the point before any pose) and is still there at
    /// height `up` (0..=1).
    pub(crate) fn stands(&self, rest: V3, up: f32) -> bool {
        let (q, cell) = self.cell(rest);
        let r = one(cell, self.seed);
        let left = 1.0 - up / (1.0 - self.uneven * r);
        if left <= 0.0 {
            return false;
        }
        // Wide enough at the root to touch its neighbours, and pointed. Off the middle of the
        // cell, or rows of them would show as rings.
        let middle = [1, 2, 3].map(|k| 0.2 + 0.6 * one(cell, self.seed.wrapping_add(k)));
        let d = sub(sub(q, cell), middle);
        dot(d, d) < 0.9 * left
    }

    pub(crate) fn tuft(&self, rest: V3, layer: u8) -> Tuft {
        let (q, cell) = self.cell(rest);
        let tone = 1.0 + self.vary * (2.0 * one(cell, self.seed ^ 0x51f7) - 1.0);
        let lean = if self.nap > 0.0 {
            let h = fbm_steps(scale(q, 1.0 / self.tuft), 0.2, 2, self.seed.wrapping_add(77));
            [1, 2, 3].map(|k| (h[k] - h[0]) / 0.2 * self.nap)
        } else {
            [0.0; 3]
        };
        Tuft { up: f32::from(layer) / self.layers as f32, tone, lean }
    }

    /// How bright the fibres are there: darker toward the roots. Seen from the side one looks
    /// through many tips; from above, down between them.
    pub(crate) fn tone(&self, t: &Tuft, n: V3, v: V3) -> f32 {
        t.tone * (1.0 - self.depth * (1.0 - smoothstep(0.0, 0.9, t.up)) * (1.0 - edge(n, v)))
    }

    /// Light sent back by the fibres at `p`, in two parts as [`crate::light::shade`] gives them.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent")]
    pub(crate) fn shade(&self, s: &Surface, t: &Tuft, p: V3, n: V3, v: V3, reach: f32, lights: &[FrameLight], ambient: V3) -> (V3, V3) {
        let smooth = n;
        let n = norm(sub(n, sub(t.lean, scale(n, dot(n, t.lean)))));
        let nv = dot(n, v).clamp(0.02, 1.0);
        let (edge, shade) = (edge(smooth, v), self.tone(t, smooth, v));
        let base = scale(s.base, shade);
        let tint = scale(self.color.unwrap_or_else(|| lerp(s.base, [1.0; 3], 0.5)), self.sheen * shade);
        let amb = scale(mul(ambient, add(base, scale(tint, 0.6 * edge))), s.ao);
        // Clear of the skin, so that a lamp behind an outline still finds its fibres.
        let out = add(p, scale(smooth, reach));
        let mut col = [0.0; 3];
        for l in lights {
            let Some((ldir, rgb)) = arriving(l, p, 1.0) else { continue };
            let nl = (dot(n, ldir) + self.soft) / (1.0 + self.soft);
            if nl <= 0.0 {
                continue;
            }
            let vis = l.shadow.as_ref().map_or(1.0, |m| m.lit(out, smooth));
            if vis <= 0.0 {
                continue;
            }
            let nh = dot(n, norm(add(ldir, v))).clamp(0.0, 1.0);
            // Fibres shine from their sides: brightest where the half vector lies flat (Charlie, width 0.5).
            let side = 2.0 * (1.0 - nh * nh) / std::f32::consts::PI;
            let sheen = side / (4.0 * (nl + nv - nl * nv)).max(0.05);
            // And light from behind comes through the tips.
            let through = edge * dot(v, ldir).min(0.0).powi(2) / std::f32::consts::PI;
            let sent = add(scale(base, nl / (1.0 + self.soft) / std::f32::consts::PI), scale(tint, nl * sheen + through));
            col = add(col, scale(mul(sent, rgb), vis));
        }
        (amb, col)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As many fibres stand wherever a flat surface cuts the cells.
    #[test]
    fn no_contour_lines() {
        let fuzz = Fuzz { spacing: 1.0, ..Fuzz::default() };
        // Across the cells, along each of their three directions in turn.
        let axes: [V3; 3] = [[0.36, 0.48, -0.8], [-0.8, 0.6, 0.0], [0.48, 0.64, 0.6]];
        for k in 0..3 {
            let (up, a, b) = (axes[k], axes[(k + 1) % 3], axes[(k + 2) % 3]);
            let share = |height: f32| {
                let at = |i: usize| add(scale(up, height), add(scale(a, (i % 200) as f32 * 0.37), scale(b, (i / 200) as f32 * 0.37)));
                (0..40_000).filter(|&i| fuzz.stands(at(i), 0.4)).count() as f32 / 40_000.0
            };
            let shares = [5.02, 5.25, 5.5, 5.75].map(share);
            let (low, high) = shares.iter().fold((1.0f32, 0.0f32), |(l, h), &s| (l.min(s), h.max(s)));
            assert!(high - low < 0.03, "direction {k}: {shares:?}");
        }
    }
}
