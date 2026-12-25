//! Skin for the photoreal style, in layers: a film of oil, the pores and wrinkles of its
//! surface, its colour with freckles and flushes, and the flesh below, which light wanders
//! through before it comes back out.
//!
//! The relief is looked up where the skin was before its part was posed. So pores stay put on
//! it, stretch with it and flatten, and wrinkles come up where a pose or a face squeezes it.

use crate::light::Surface;
use crate::math::{add, cross, dot, len, lerp, mul, norm, scale, smoothstep, sub, V3};
use crate::sky::{cells, fbm, hash3};
use crate::Part;
use serde::Deserialize;

/// Skin on a material: `photoreal.skin.NAME`. Lengths are in metres.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Flesh {
    /// How far red, green and blue light wander under the skin.
    pub scatter: V3,
    /// Roughness of the skin itself.
    pub roughness: f32,
    /// Share of the shine that comes from the film of oil, and how rough that is.
    pub oil: f32,
    pub oil_roughness: f32,
    /// Width of the fine cells between pores, and how deep the furrows round them are.
    pub pores: f32,
    pub pore_depth: f32,
    /// Distance between wrinkles, and their depth where the skin is squeezed hard.
    pub wrinkles: f32,
    pub wrinkle_depth: f32,
    /// Uneven redness, 0..=1.
    pub flush: f32,
    /// How many freckles, 0..=1.
    pub freckles: f32,
    pub ior: f32,
}

impl Default for Flesh {
    fn default() -> Self {
        Flesh {
            scatter: [0.002_4, 0.000_9, 0.000_45],
            roughness: 0.48,
            oil: 0.3,
            oil_roughness: 0.28,
            pores: 0.0008,
            pore_depth: 0.000_03,
            wrinkles: 0.004,
            wrinkle_depth: 0.000_4,
            flush: 0.2,
            freckles: 0.0,
            ior: 1.4,
        }
    }
}

impl Flesh {
    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        if !self.scatter.iter().all(|s| (1e-6..=1.0).contains(s)) || !(1.0..=3.0).contains(&self.ior) {
            return Err(format!("{what}: scatter must be in 0.000001..=1 and ior in 1..=3"));
        }
        if ![self.roughness, self.oil, self.oil_roughness, self.flush, self.freckles].iter().all(|v| (0.0..=1.0).contains(v)) {
            return Err(format!("{what}: roughness, oil, oil_roughness, flush and freckles must be in 0..=1"));
        }
        if self.pores <= 0.0 || self.wrinkles <= 0.0 || self.pore_depth < 0.0 || self.wrinkle_depth < 0.0 {
            return Err(format!("{what}: pores and wrinkles must be above 0 and their depths 0 or more"));
        }
        Ok(())
    }

    /// Height of the skin at `q`, in its unposed place.
    fn height(&self, q: V3, strain: Option<&Strain>) -> f32 {
        let mut h = 0.0;
        if self.pore_depth > 0.0 {
            // Cells of uneven size, some proud of the others.
            let p = scale(q, 1.0 / self.pores);
            let p = add(p, [0.7 * fbm(scale(p, 0.4), 1, 3), 0.7 * fbm(scale(p, 0.4), 1, 5), 0.0]);
            let (edge, id) = cells(p, 7);
            h += self.pore_depth * (smoothstep(0.0, 0.3, edge) * (0.7 + 0.6 * id) - 1.0);
        }
        if let Some(e) = strain.filter(|_| self.wrinkle_depth > 0.0) {
            for (i, &k) in AXES.iter().enumerate() {
                let squeezed = smoothstep(0.04, 0.3, -e.along(k));
                if squeezed > 0.0 {
                    // Long folds across the way it is squeezed.
                    let far = dot(q, k);
                    let p = scale(add(scale(k, far), scale(sub(q, scale(k, far)), 0.15)), 0.5 / self.wrinkles);
                    let ridge = 1.0 - (2.0 * fbm(p, 2, 40 + i as u32) - 1.0).abs();
                    h -= self.wrinkle_depth * squeezed * ridge.powi(6);
                }
            }
        }
        h
    }

    /// The skin's normal and colour in detail. `rest` is the spot in the unposed skin, `was` and
    /// `now` its triangle's sides there and in the world, and `pixel` the width of one there.
    #[expect(clippy::too_many_arguments, reason = "the inputs are independent, and grouping them would only rename them")]
    pub(crate) fn detail(&self, rest: V3, was: [V3; 2], now: [V3; 2], strain: Option<&Strain>, n: V3, pixel: f32, surf: &mut Surface) -> V3 {
        let c = &mut surf.base;
        if self.flush > 0.0 {
            let f = self.flush * smoothstep(0.4, 0.75, fbm(scale(rest, 45.0), 3, 21));
            *c = [c[0], c[1] * (1.0 - 0.3 * f), c[2] * (1.0 - 0.27 * f)];
        }
        if self.freckles > 0.0 {
            for (size, share, seed) in [(0.0045f32, 0.5f32, 31u32), (0.012, 0.12, 32)] {
                let p = scale(rest, 1.0 / size);
                let p = add(p, [0.5 * fbm(scale(p, 1.7), 2, 33), 0.5 * fbm(scale(p, 1.7), 2, 34), 0.5 * fbm(scale(p, 1.7), 2, 35)]);
                let (edge, id) = cells(p, seed);
                let patchy = smoothstep(0.35, 0.65, fbm(scale(rest, 30.0), 2, 36));
                if id < self.freckles * share * (0.3 + patchy) {
                    let bold = 0.25 + 0.6 * hash3((id * 1e6) as i32, 3, 9, seed);
                    *c = lerp(*c, mul(*c, [0.5, 0.33, 0.24]), bold * smoothstep(0.12, 0.38, edge));
                }
            }
        }
        // Relief finer than a pixel is roughness, which the material has already.
        let shown = smoothstep(0.5, 2.5, self.pores / pixel.max(1e-9));
        let folds = strain.filter(|e| e.0.iter().any(|v| v.abs() > 0.02));
        if shown <= 0.0 && folds.is_none() {
            return n;
        }
        let me = Flesh { pore_depth: self.pore_depth * shown, ..self.clone() };
        let step = (0.12 * self.pores).max(0.5 * pixel);
        let here = me.height(rest, folds);
        let slope = [0, 1, 2].map(|k| {
            let mut q = rest;
            q[k] += step;
            (me.height(q, folds) - here) / step
        });
        // The same rise over a side of the triangle as it is now: a stretched side is less steep.
        let (a, b) = (dot(slope, was[0]), dot(slope, was[1]));
        let (g11, g12, g22) = (dot(now[0], now[0]), dot(now[0], now[1]), dot(now[1], now[1]));
        let det = g11 * g22 - g12 * g12;
        if det <= 1e-30 {
            return n;
        }
        let s = add(scale(now[0], (a * g22 - b * g12) / det), scale(now[1], (b * g11 - a * g12) / det));
        let steep = len(s);
        norm(sub(n, scale(s, 1.0 / (1.0 + 0.6 * steep))))
    }

    /// What light goes through under skin that looks `base`: its share scattered on at each
    /// turn, and how much of it turns per metre (Chiang et al. 2016, "Practical and
    /// Controllable Subsurface Scattering for Production Path Tracing").
    pub(crate) fn inside(&self, base: V3, size: f32) -> (V3, V3) {
        let a = base.map(|a| a.clamp(1e-3, 0.99));
        let keep = a.map(|a| 1.0 - (-5.09406 * a + 2.61188 * a * a - 4.31805 * a * a * a).exp());
        let per = [0, 1, 2].map(|k| 1.0 / (self.scatter[k] * size * (1.9 - a[k] + 3.5 * (a[k] - 0.8).powi(2))));
        (keep, per)
    }
}

/// Make the materials that a shot's `photoreal.skin` names skin, and remember where posed parts
/// with skin are at rest.
pub(crate) fn attach(scene: &mut crate::Scene, sets: &std::collections::BTreeMap<String, Flesh>) -> Result<(), String> {
    for (name, set) in sets {
        let what = format!("photoreal.skin {name}");
        set.check(&what)?;
        let set = std::sync::Arc::new(set.clone());
        let mut found = false;
        for m in scene.mats.iter_mut().filter(|m| m.name == *name) {
            m.flesh = Some(std::sync::Arc::clone(&set));
            found = true;
        }
        if !found {
            return Err(format!("{what}: no material has that name"));
        }
    }
    for p in &scene.posed {
        let part = &scene.parts[p.part];
        if part.tri_mat.iter().any(|&m| scene.mats[m as usize].flesh.is_some()) {
            let rest = crate::skin::resting(p, part);
            std::sync::Arc::make_mut(&mut scene.parts[p.part]).rest = Some(std::sync::Arc::new(rest));
        }
    }
    for pi in 0..scene.parts.len() {
        if scene.parts[pi].tri_mat.iter().any(|&m| scene.mats[m as usize].flesh.is_some()) {
            let lining = hollow(scene, pi);
            std::sync::Arc::make_mut(&mut scene.parts[pi]).hollow = Some(std::sync::Arc::new(lining));
        }
    }
    Ok(())
}

/// Which triangles of a part line a hollow, like the inside of a closed mouth: whichever way
/// they look, something is close by. Models have such hollows where a body has none, and light
/// that came out of the skin there would be lost.
fn hollow(scene: &crate::Scene, pi: usize) -> Vec<bool> {
    const LOOKS: i32 = 32;
    const CLOSE: f32 = 0.15;
    let part = &scene.parts[pi];
    let around = crate::strands::body(&scene.parts, |p| p.group == part.group);
    let shut = |c: &[V3]| {
        let n = norm(cross(sub(c[1], c[0]), sub(c[2], c[0])));
        let mid = add(scale(add(add(c[0], c[1]), c[2]), 1.0 / 3.0), scale(n, 1e-4));
        (0..LOOKS).all(|i| {
            // Evenly around, a golden angle apart.
            let z = (i as f32 + 0.5) / LOOKS as f32;
            let (s, co) = (2.399_963 * i as f32).sin_cos();
            let r = (1.0 - z * z).sqrt();
            let side = norm(cross(n, if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }));
            let d = norm(add(scale(n, z), add(scale(side, r * co), scale(cross(n, side), r * s))));
            around.closest(mid, d, CLOSE).is_some()
        })
    };
    let jobs: Vec<&[V3]> = part.pos.chunks(3 * 256).collect();
    crate::par_map(&jobs, |c| c.chunks_exact(3).map(shut).collect::<Vec<_>>()).into_iter().flatten().collect()
}

/// Ways that skin is tested for being squeezed.
const AXES: [V3; 6] = {
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [H, 0.0, H], [H, 0.0, -H], [0.0, H, H]]
};

/// How far skin is stretched (above 0) or squeezed (below), as xx, yy, zz, xy, xz, yz in the
/// space of the unposed part.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Strain(pub [f32; 6]);

impl Strain {
    pub fn along(&self, k: V3) -> f32 {
        let e = &self.0;
        e[0] * k[0] * k[0] + e[1] * k[1] * k[1] + e[2] * k[2] * k[2] + 2.0 * (e[3] * k[0] * k[1] + e[4] * k[0] * k[2] + e[5] * k[1] * k[2])
    }

    pub fn mix(all: [&Strain; 3], w: [f32; 3]) -> Strain {
        Strain(std::array::from_fn(|c| (0..3).map(|k| all[k].0[c] * w[k]).sum()))
    }

    /// Of one triangle, from its corners before and after.
    fn of(was: &[V3], now: &[V3]) -> Strain {
        let (a1, a2) = (sub(was[1], was[0]), sub(was[2], was[0]));
        let (b1, b2) = (sub(now[1], now[0]), sub(now[2], now[0]));
        let u = norm(a1);
        let v = norm(sub(a2, scale(u, dot(a2, u))));
        let (m11, m12, m22) = (dot(a1, u), dot(a2, u), dot(a2, v));
        if m11.abs() < 1e-12 || m22.abs() < 1e-12 {
            return Strain::default();
        }
        // The posed sides that one metre along u and v turn into.
        let fu = scale(b1, 1.0 / m11);
        let fv = scale(sub(b2, scale(fu, m12)), 1.0 / m22);
        let e = |x: V3, y: V3, one: f32| (0.5 * (dot(x, y) - one)).clamp(-1.0, 1.0);
        let (uu, vv, uv) = (e(fu, fu, 1.0), e(fv, fv, 1.0), e(fu, fv, 0.0));
        let at = |i: usize, j: usize| uu * u[i] * u[j] + vv * v[i] * v[j] + uv * (u[i] * v[j] + v[i] * u[j]);
        Strain([at(0, 0), at(1, 1), at(2, 2), at(0, 1), at(0, 2), at(1, 2)])
    }

    /// Per corner of a part, evened out between the triangles that meet there. `None` where
    /// the part is as it was.
    pub fn over(part: &Part) -> Option<Vec<Strain>> {
        let rest = part.rest.as_ref()?;
        let tris: Vec<(Strain, f32)> = rest
            .chunks_exact(3)
            .zip(part.pos.chunks_exact(3))
            .map(|(a, b)| (Strain::of(a, b), len(cross(sub(a[1], a[0]), sub(a[2], a[0])))))
            .collect();
        if tris.iter().all(|(e, _)| e.0.iter().all(|v| v.abs() < 0.02)) {
            return None;
        }
        let mut at: std::collections::HashMap<[u32; 3], ([f32; 6], f32)> = Default::default();
        for (c, p) in rest.iter().enumerate() {
            let (e, area) = &tris[c / 3];
            let sum = at.entry(p.map(f32::to_bits)).or_default();
            for k in 0..6 {
                sum.0[k] += e.0[k] * area;
            }
            sum.1 += area;
        }
        Some(rest.iter().map(|p| at.get(&p.map(f32::to_bits)).map_or(Strain::default(), |(e, a)| Strain(e.map(|v| v / a.max(1e-20))))).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strain_tells_stretching_from_squeezing_and_ignores_turning() {
        let was = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.3, 0.0, 1.0]];
        // Twice as long along x, half along z, then stood on its side.
        let now = was.map(|p| [0.0, 2.0 * p[0], 0.5 * p[2]]);
        let e = Strain::of(&was, &now);
        assert!((e.along([1.0, 0.0, 0.0]) - 1.0).abs() < 1e-5, "{e:?}");
        assert!((e.along([0.0, 0.0, 1.0]) + 0.375).abs() < 1e-5, "{e:?}");
        let turned = was.map(|p| [p[2], p[0], 5.0]);
        assert!(Strain::of(&was, &turned).0.iter().all(|v| v.abs() < 1e-5));
    }

    #[test]
    fn pores_flatten_as_the_skin_is_stretched() {
        let f = Flesh { pore_depth: 0.0001, flush: 0.0, ..Flesh::default() };
        let tilt = |stretch: f32| {
            let (was, n) = ([[0.01, 0.0, 0.0], [0.0, 0.01, 0.0]], [0.0, 0.0, 1.0]);
            let now = was.map(|e| scale(e, stretch));
            (0..500)
                .map(|i| {
                    let mut surf = Surface { base: [0.5; 3], metallic: 0.0, roughness: 0.5, ao: 1.0 };
                    let q = [hash3(i, 0, 0, 1) * 0.02, hash3(i, 1, 0, 1) * 0.02, 0.0];
                    1.0 - f.detail(q, was, now, None, n, 1e-5, &mut surf)[2]
                })
                .sum::<f32>()
        };
        let (rest, wide) = (tilt(1.0), tilt(1.6));
        assert!(rest > 1.0 && wide < 0.6 * rest, "{rest} {wide}");
    }
}
