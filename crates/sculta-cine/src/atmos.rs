//! Screen-space and air effects: ambient occlusion from the depth buffer,
//! analytic height fog with glow around point lights, and depth of field.

use crate::light::{range_window, Cone, FrameLight};
use crate::math::{add, cross, dot, lerp, norm, scale, sub, V3};
use crate::shot::Ao;
use crate::{srgb_to_linear, View};

/// Golden angle in radians, for spiral sample patterns.
const GOLDEN: f32 = 2.399_963;

/// Furthest an occlusion sample lies from its pixel, in an image `h` rows high.
pub(crate) fn reach_px(h: usize) -> f32 {
    0.12 * h as f32
}

/// Which rows of a buffer to work out, and where the buffer sits in the frame.
pub(crate) struct Rows {
    pub shade: std::ops::Range<usize>,
    /// Frame row of the buffer's first row.
    pub top: usize,
    pub frame_h: usize,
}

/// Ambient visibility per pixel (1 = open) from reciprocal view depths.
/// `seed` turns the sample pattern so sub-frames average its noise away.
#[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
pub(crate) fn occlusion(ao: &Ao, inv_z: &[f32], w: usize, h: usize, rows: Rows, view: &View, seed: f32, out: &mut Vec<f32>) {
    out.clear();
    out.resize(w * h, 1.0);
    let n_samples = ao.samples.clamp(1, 64);
    let inv_f = 1.0 / view.focal;
    // View-space x and y per unit depth of each column and row.
    let col: Vec<f32> = (0..w).map(|x| (x as f32 + 0.5 - view.cx) * inv_f).collect();
    let row: Vec<f32> = (0..h).map(|y| (view.cy - y as f32 - 0.5) * inv_f).collect();
    // View-space position (x right, y up, z forward) of a covered pixel.
    let pos = |x: usize, y: usize| -> Option<V3> {
        let iz = inv_z[y * w + x];
        if iz <= 0.0 {
            return None;
        }
        let z = 1.0 / iz;
        Some([col[x] * z, row[y] * z, z])
    };
    // The spiral before each pixel turns it: direction and distance (0..1) of sample k.
    let spiral: Vec<(f32, f32)> = (0..n_samples)
        .map(|k| {
            let (s, c) = (k as f32 * GOLDEN).sin_cos();
            let r = ((k as f32 + 0.5) / n_samples as f32).sqrt();
            (c * r, s * r)
        })
        .collect();
    let inv_r2 = 1.0 / (ao.radius * ao.radius);
    let gain = ao.strength * 2.5 / n_samples as f32;
    // Samples land in frame rows, so rounding matches a whole-frame render.
    let (wf, top, bottom) = (w as f32, rows.top as f32, (rows.top + h) as f32);
    let max_px = reach_px(rows.frame_h);
    for y in rows.shade {
        for x in 0..w {
            let Some(p) = pos(x, y) else { continue };
            let reach = (view.focal * ao.radius / p[2]).min(max_px);
            if reach < 1.5 {
                continue;
            }
            // Normal from the nearer neighbour on each axis, so edges do not bend it.
            let step = |a: Option<V3>, b: Option<V3>| -> Option<V3> {
                match (a.map(|a| sub(p, a)), b.map(|b| sub(b, p))) {
                    (Some(a), Some(b)) => Some(if a[2].abs() < b[2].abs() { a } else { b }),
                    (a, b) => a.or(b),
                }
            };
            let dx = step((x > 0).then(|| pos(x - 1, y)).flatten(), (x + 1 < w).then(|| pos(x + 1, y)).flatten());
            let dy = step((y + 1 < h).then(|| pos(x, y + 1)).flatten(), (y > 0).then(|| pos(x, y - 1)).flatten());
            let (Some(dx), Some(dy)) = (dx, dy) else { continue };
            let mut n = norm(cross(dx, dy));
            if dot(n, p) > 0.0 {
                n = scale(n, -1.0);
            }
            // Interleaved gradient noise.
            let turn = std::f32::consts::TAU * (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * (y + rows.top) as f32 + seed).fract()).fract();
            let (ts, tc) = turn.sin_cos();
            let (ts, tc) = (ts * reach, tc * reach);
            let (ox, oy) = (x as f32 + 0.5, (y + rows.top) as f32 + 0.5);
            let mut occ = 0.0;
            for &(c, s) in &spiral {
                // The spiral's direction turned by `turn` and stretched to `reach`.
                let sx = ox + c * tc - s * ts;
                let sy = oy + s * tc + c * ts;
                if sx < 0.0 || sy < top || sx >= wf || sy >= bottom {
                    continue;
                }
                let (qx, qy) = (sx as usize, sy as usize - rows.top);
                let iz = inv_z[qy * w + qx];
                if iz <= 0.0 {
                    continue;
                }
                let z = 1.0 / iz;
                let v = [col[qx] * z - p[0], row[qy] * z - p[1], z - p[2]];
                let d2 = dot(v, v);
                if d2 < 1e-10 {
                    continue;
                }
                let above = (dot(n, v) / d2.sqrt() - 0.08).max(0.0);
                occ += above * (1.0 - d2 * inv_r2).max(0.0);
            }
            out[y * w + x] = (1.0 - gain * occ).clamp(0.0, 1.0);
        }
    }
}

/// Samples along the stretch of a ray inside a spot's cone.
const BEAM_STEPS: usize = 16;

/// Where the ray `eye + t dir`, `0 <= t <= len`, runs inside the cone from `apex`.
fn cone_span(eye: V3, dir: V3, len: f32, apex: V3, cone: &Cone) -> Option<(f32, f32)> {
    let co = sub(eye, apex);
    let (rd, cd) = (dot(dir, cone.axis), dot(co, cone.axis));
    let c2 = cone.cos_edge * cone.cos_edge;
    // Inside the double cone where a t^2 + b t + c >= 0; the front half where cd + t rd >= 0.
    let a = rd * rd - c2;
    let b = 2.0 * (rd * cd - dot(dir, co) * c2);
    let c = cd * cd - dot(co, co) * c2;
    let front = |lo: f32, hi: f32| -> Option<(f32, f32)> {
        // Clip to the front half and to the ray's own length.
        let (mut lo, mut hi) = (lo.max(0.0), hi.min(len));
        if rd.abs() > 1e-9 {
            let t = -cd / rd;
            if rd > 0.0 { lo = lo.max(t) } else { hi = hi.min(t) }
        } else if cd < 0.0 {
            return None;
        }
        (lo < hi).then_some((lo, hi))
    };
    if cone.cos_edge <= 0.0 {
        // A cone of 180 degrees or more is not convex: march the whole ray and let the mask decide.
        return (len > 0.0).then_some((0.0, len));
    }
    if a.abs() < 1e-9 {
        // Parallel to the cone's side: one root.
        if b.abs() < 1e-12 {
            return if c >= 0.0 { front(0.0, len) } else { None };
        }
        let t = -c / b;
        return if b > 0.0 { front(t, len) } else { front(0.0, t) };
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return if a > 0.0 { front(0.0, len) } else { None };
    }
    let q = disc.sqrt();
    let (r1, r2) = ((-b - q) / (2.0 * a), (-b + q) / (2.0 * a));
    let (r1, r2) = (r1.min(r2), r1.max(r2));
    if a < 0.0 {
        front(r1, r2)
    } else {
        // Two pieces; only the one on the front half survives.
        front(f32::NEG_INFINITY, r1).or_else(|| front(r2, f32::INFINITY))
    }
}

/// Fog resolved for one frame.
#[derive(Debug)]
pub(crate) struct FrameFog {
    pub color: V3,
    pub density: f32,
    pub base: f32,
    /// Metres over which the density falls by e; 0 = uniform.
    pub falloff: f32,
    pub start: f32,
    pub sky_distance: f32,
    pub glow: f32,
    /// Share of a sun's light scattered to the camera, and how much of it goes forwards.
    pub sun: f32,
    pub forwards: f32,
}

/// Shadow tests along a ray for the shafts between a sun's shadows.
const SHAFT_STEPS: usize = 4;

impl FrameFog {
    pub(crate) fn new(fog: &crate::shot::Fog, f: f32) -> Self {
        FrameFog {
            color: fog.color.at(f).map(srgb_to_linear),
            density: fog.density.at(f).max(0.0),
            base: fog.base,
            falloff: fog.falloff,
            start: fog.start,
            sky_distance: fog.sky_distance,
            glow: fog.glow.at(f).max(0.0),
            sun: fog.sun.at(f).max(0.0),
            forwards: fog.forwards,
        }
    }

    /// Fraction of light surviving `len` metres from `eye` along the unit `dir`.
    pub(crate) fn transmittance(&self, eye: V3, dir: V3, len: f32) -> f32 {
        let len = (len - self.start).max(0.0);
        if len <= 0.0 || self.density <= 0.0 {
            return 1.0;
        }
        let tau = if self.falloff <= 0.0 {
            self.density * len
        } else {
            let z0 = eye[2] + dir[2] * self.start;
            let at_start = self.density * (-(z0 - self.base) / self.falloff).min(30.0).exp();
            let k = dir[2] / self.falloff;
            if (k * len).abs() < 1e-3 {
                at_start * len
            } else {
                at_start * (1.0 - (-k * len).min(30.0).exp()) / k
            }
        };
        (-tau).exp()
    }

    /// `col`, seen through `len` metres of fog.
    pub(crate) fn apply(&self, col: V3, eye: V3, dir: V3, len: f32) -> V3 {
        lerp(self.color, col, self.transmittance(eye, dir, len))
    }

    /// Light the point lamps scatter into the ray: the integral of 1/r^2 along it.
    pub(crate) fn halo(&self, eye: V3, dir: V3, len: f32, lights: &[FrameLight]) -> V3 {
        let mut out = [0.0; 3];
        if self.sun > 0.0 && self.density > 0.0 {
            for l in lights.iter().filter(|l| !l.point && l.shadow.is_some()) {
                out = add(out, self.shafts(eye, dir, len, l));
            }
        }
        if self.glow <= 0.0 {
            return out;
        }
        for l in lights.iter().filter(|l| l.point) {
            if let Some(cone) = &l.cone {
                out = add(out, self.beam(eye, dir, len, l, cone));
                continue;
            }
            let d = sub(l.vec, eye);
            let along = dot(d, dir);
            let off = (dot(d, d) - along * along).max(0.04).sqrt();
            let integral = (((len - along) / off).atan() + (along / off).atan()) / off;
            out = add(out, scale(l.rgb, self.glow * integral.max(0.0)));
        }
        out
    }

    /// Sunlight that the fog along the ray scatters to the camera, but for what the sun's
    /// shadow map keeps out. Jittered steps, which sub-frames average.
    fn shafts(&self, eye: V3, dir: V3, len: f32, l: &FrameLight) -> V3 {
        // Henyey-Greenstein.
        let g = self.forwards;
        let phase = (1.0 - g * g) / (4.0 * std::f32::consts::PI * (1.0 + g * g - 2.0 * g * dot(dir, l.vec)).max(1e-4).powf(1.5));
        let (from, room) = (self.start, len - self.start);
        if room <= 0.0 {
            return [0.0; 3];
        }
        let all = 1.0 - self.transmittance(eye, dir, len);
        let share = match &l.shadow {
            // Too little fog on the way to show.
            Some(map) if all > 1e-3 => {
                let jitter = (dot(dir, [12.989_8, 78.233, 37.719]).sin() * 43_758.547).fract().abs();
                // Shadows are near; the rest of the way is taken as open. Longer steps farther out.
                let near = room.min(40.0);
                let at = |u: f32| from + near * u * u;
                let (mut before, mut sum) = (1.0, 0.0);
                for k in 0..SHAFT_STEPS {
                    let after = self.transmittance(eye, dir, at((k + 1) as f32 / SHAFT_STEPS as f32));
                    let p = add(eye, scale(dir, at((k as f32 + jitter) / SHAFT_STEPS as f32)));
                    if map.reaches(p) {
                        sum += before - after;
                    }
                    before = after;
                }
                sum + (before - (1.0 - all)).max(0.0)
            }
            _ => all,
        };
        scale(l.rgb, self.sun * phase * share)
    }

    /// A spot's visible beam: the same 1/r^2 scattering as [`halo`](Self::halo), but only
    /// inside the cone and where the spot's shadow map lets the light through.
    /// Marched in [`BEAM_STEPS`] jittered steps; sub-frames average the jitter away.
    fn beam(&self, eye: V3, dir: V3, len: f32, l: &FrameLight, cone: &Cone) -> V3 {
        let Some((t0, t1)) = cone_span(eye, dir, len, l.vec, cone) else { return [0.0; 3] };
        let t1 = if l.range > 0.0 {
            // Past `range` from the lamp nothing is lit; the nearest point bounds the far end too.
            let along = dot(sub(l.vec, eye), dir);
            let off2 = (dot(sub(l.vec, eye), sub(l.vec, eye)) - along * along).max(0.0);
            let half = (l.range * l.range - off2).max(0.0).sqrt();
            t1.min(along + half)
        } else {
            t1
        };
        if t1 <= t0 {
            return [0.0; 3];
        }
        let step = (t1 - t0) / BEAM_STEPS as f32;
        // A per-ray offset (from its direction) so neighbouring pixels sample different spots.
        let jitter = (dot(dir, [12.989_8, 78.233, 37.719]).sin() * 43_758.547).fract().abs();
        let mut sum = 0.0;
        for k in 0..BEAM_STEPS {
            let p = add(eye, scale(dir, t0 + (k as f32 + jitter) * step));
            let d = sub(l.vec, p);
            let r2 = dot(d, d).max(0.04);
            let to_lamp = scale(d, 1.0 / r2.sqrt());
            let w = cone.mask(scale(to_lamp, -1.0)) * range_window(l.range, r2) / r2;
            if w <= 0.0 {
                continue;
            }
            if l.shadow.as_ref().is_some_and(|sh| !sh.reaches(p)) {
                continue;
            }
            sum += w;
        }
        scale(l.rgb, self.glow * sum * step)
    }
}

/// Blur what is off the focal plane. `focus` is the distance in focus and
/// `aperture` the lens opening's diameter, both in metres. `near` is the nearest that anything
/// came to the camera at each pixel while the shutter was open, `inv_z` where it ended.
#[expect(clippy::too_many_arguments, reason = "one call site; the inputs are independent")]
pub(crate) fn depth_of_field(hdr: &mut [V3], inv_z: &[f32], near: &[f32], w: usize, h: usize, focal: f32, focus: f32, aperture: f32, scratch: &mut Vec<V3>, threads: usize) {
    if aperture <= 0.0 || focus <= 0.0 {
        return;
    }
    let max_coc = 0.025 * h as f32;
    // Blur radius in pixels; empty pixels are infinitely far.
    let blur = |iz: f32| (0.5 * focal * aperture * (1.0 / focus - iz).abs()).min(max_coc);
    let coc: Vec<f32> = inv_z.iter().map(|&iz| blur(iz)).collect();
    // Widest blur near each tile, so sharp pixels beside a blurred one still gather it.
    let tile = max_coc.ceil().max(1.0) as usize;
    let (tw, th) = (w.div_ceil(tile), h.div_ceil(tile));
    let mut peak = vec![0.0f32; tw * th];
    for y in 0..h {
        for x in 0..w {
            let t = &mut peak[(y / tile) * tw + x / tile];
            *t = t.max(coc[y * w + x]);
        }
    }
    // How far each pixel's own colour spills. One on an outline is part of what is in front of
    // it, whichever of the two its depth is from, and no blurrier than that: a sharp shape would
    // otherwise send its bright edge out in rings. So is one that a moving shape has crossed.
    let mut spill = coc.clone();
    crate::post::par_rows(&mut spill, w, threads, |top, rows| {
        for (y, row) in rows.chunks_exact_mut(w).enumerate().map(|(r, row)| (top + r, row)) {
            for (x, out) in row.iter_mut().enumerate().filter(|(_, c)| **c > 0.6) {
                let iz = inv_z[y * w + x];
                for j in y.saturating_sub(2)..(y + 3).min(h) {
                    for i in x.saturating_sub(2)..(x + 3).min(w) {
                        if near[j * w + i] > iz {
                            *out = out.min(blur(near[j * w + i]));
                        }
                    }
                }
            }
        }
    });
    scratch.clear();
    scratch.extend_from_slice(hdr);
    const N: usize = 48;
    let taps: [(f32, f32, f32); N] = std::array::from_fn(|k| {
        let r = ((k as f32 + 0.5) / N as f32).sqrt();
        let (s, c) = (k as f32 * GOLDEN).sin_cos();
        (c * r, s * r, r)
    });
    let (scratch, coc, spill, peak): (&[V3], &[f32], &[f32], &[f32]) = (scratch, &coc, &spill, &peak);
    crate::post::par_rows(hdr, w, threads, |top, hdr| {
        for (y, row) in hdr.chunks_exact_mut(w).enumerate().map(|(r, row)| (top + r, row)) {
            for (x, out) in row.iter_mut().enumerate() {
                let (tx, ty) = (x / tile, y / tile);
                let mut reach = 0.0f32;
                for j in ty.saturating_sub(1)..(ty + 2).min(th) {
                    for i in tx.saturating_sub(1)..(tx + 2).min(tw) {
                        reach = reach.max(peak[j * tw + i]);
                    }
                }
                if reach < 0.6 {
                    continue;
                }
                let i = y * w + x;
                let (mut acc, mut sum) = (scratch[i], 1.0f32);
                for &(ox, oy, r) in &taps {
                    let sx = (x as f32 + 0.5 + ox * reach).clamp(0.0, w as f32 - 1.0) as usize;
                    let sy = (y as f32 + 0.5 + oy * reach).clamp(0.0, h as f32 - 1.0) as usize;
                    let q = sy * w + sx;
                    // What lies behind cannot spill further than this pixel's own blur.
                    let spread = if inv_z[q] < inv_z[i] { spill[q].min(coc[i]) } else { spill[q] };
                    let weight = (spread - r * reach + 0.5).clamp(0.0, 1.0);
                    // Samples the disc does not reach count as more of what is there.
                    let c = lerp(scale(acc, 1.0 / sum), scratch[q], weight);
                    acc = add(acc, c);
                    sum += 1.0;
                }
                *out = scale(acc, 1.0 / sum);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cone(axis: V3, half_deg: f32) -> Cone {
        Cone { axis, cos_edge: half_deg.to_radians().cos(), soft: 0.0 }
    }

    #[test]
    fn cone_span_finds_where_a_ray_crosses_the_beam() {
        // Lamp at the origin shining down -Z with a 30 degree half angle.
        let c = cone([0.0, 0.0, -1.0], 30.0);
        // A level ray 10 m below the lamp crosses it where |x| <= 10 tan 30.
        let (t0, t1) = cone_span([-20.0, 0.0, -10.0], [1.0, 0.0, 0.0], 100.0, [0.0; 3], &c).unwrap();
        let w = 10.0 * 30f32.to_radians().tan();
        assert!((t0 - (20.0 - w)).abs() < 1e-3 && (t1 - (20.0 + w)).abs() < 1e-3, "{t0} {t1}");
        // Cut short by the ray's length.
        let (_, t1) = cone_span([-20.0, 0.0, -10.0], [1.0, 0.0, 0.0], 21.0, [0.0; 3], &c).unwrap();
        assert!((t1 - 21.0).abs() < 1e-4);
        // Above the lamp, the mirror-image cone does not count.
        assert!(cone_span([-20.0, 0.0, 10.0], [1.0, 0.0, 0.0], 100.0, [0.0; 3], &c).is_none());
        // Looking up the axis from below: inside from the start to the lamp.
        let (t0, t1) = cone_span([0.0, 0.0, -10.0], [0.0, 0.0, 1.0], 100.0, [0.0; 3], &c).unwrap();
        assert!(t0.abs() < 1e-4 && (t1 - 10.0).abs() < 1e-3, "{t0} {t1}");
        // Missing it to the side.
        assert!(cone_span([-20.0, 30.0, -10.0], [1.0, 0.0, 0.0], 100.0, [0.0; 3], &c).is_none());
    }
}
