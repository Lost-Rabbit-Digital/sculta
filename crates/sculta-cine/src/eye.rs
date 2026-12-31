//! Eyes for the photoreal style, in layers: a wet cornea that bends light, the iris in its
//! chamber behind it, and the white of the eye with its veins.
//!
//! The layers are worked out where a ray meets the eyeball, so any ball will do as its model.
//! A ray that enters the cornea is bent and followed to the iris, which therefore lies as deep
//! as a real one and shifts as the view does.

use crate::math::{add, cross, dot, len, lerp, norm, scale, smoothstep, sub, Xform, V3};
use crate::shot::{Scalar, Track};
use crate::sky::fbm;
use serde::Deserialize;

/// Eyes on parts: `photoreal.eyes`, or a person's.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Look {
    /// Eyeballs: all parts whose name starts with this. Not for a person's eyes.
    pub part: String,
    /// The way they look, in the part's space.
    pub forward: V3,
    /// A point in the world to look at instead, constant or keyed.
    pub target: Option<Track>,
    /// sRGB colours of the iris towards its rim and round the pupil.
    pub iris: V3,
    pub inner: V3,
    /// Radius of the pupil as a share of the iris's, constant or keyed.
    pub pupil: Scalar,
    /// Radius of the iris as a share of the eyeball's.
    pub size: f32,
    /// How dark the ring around the iris is, 0..=1.
    pub ring: f32,
    /// sRGB colour of the white, and how bloodshot it is, 0..=1.
    pub white: V3,
    pub veins: f32,
    /// Width in metres of the line of tears along the lids (0 = dry).
    pub tears: f32,
    pub ior: f32,
}

impl Default for Look {
    fn default() -> Self {
        Look {
            part: String::new(),
            forward: [0.0, -1.0, 0.0],
            target: None,
            iris: [0.27, 0.16, 0.09],
            inner: [0.4, 0.25, 0.13],
            pupil: Scalar::Const(0.38),
            size: 0.47,
            ring: 0.7,
            white: [0.87, 0.83, 0.8],
            veins: 0.25,
            tears: 0.0006,
            ior: 1.376,
        }
    }
}

impl Look {
    pub(crate) fn check(&self, what: &str) -> Result<(), String> {
        let unit = |v: f32| (0.0..=1.0).contains(&v);
        if len(self.forward) < 1e-6 || !(0.1..=0.9).contains(&self.size) || !(1.0..=2.0).contains(&self.ior) || self.tears < 0.0 {
            return Err(format!("{what}: forward must not be zero, size in 0.1..=0.9, ior in 1..=2 and tears 0 or more"));
        }
        if !self.pupil.values().all(|p| (0.05..=0.95).contains(&p)) || !unit(self.ring) || !unit(self.veins) || ![self.iris, self.inner, self.white].iter().flatten().all(|&c| unit(c)) {
            return Err(format!("{what}: pupil must be in 0.05..=0.95, and ring, veins and the colours in 0..=1"));
        }
        Ok(())
    }
}

/// An eyeball in the scene, as it was when the shot was loaded.
#[derive(Debug, Clone)]
pub struct Eye {
    pub part: usize,
    centre: V3,
    forward: V3,
    /// Its largest triangle, by which its turns are followed, and where that is among the corners.
    held: [V3; 3],
    at: usize,
    pub look: Look,
}

impl Eye {
    pub(crate) fn new(part: usize, on: &crate::Part, look: &Look, centre: V3) -> Eye {
        // Not simply the first: at the pole of a ball that is often a sliver, which faces nowhere.
        let area = |k: usize| len(cross(sub(on.pos[k + 1], on.pos[k]), sub(on.pos[k + 2], on.pos[k])));
        let at = (0..on.pos.len() / 3).map(|t| 3 * t).max_by(|&a, &b| area(a).total_cmp(&area(b))).unwrap_or(0);
        Eye { part, centre, forward: norm(look.forward), held: [on.pos[at], on.pos[at + 1], on.pos[at + 2]], at, look: look.clone() }
    }

    /// The eye in the world at frame time `time`, with its part posed as `now` and moved by `xf`.
    pub(crate) fn placed(&self, now: &crate::Part, xf: &Xform, time: f32) -> Ball {
        let turn = crate::strands::carry(&self.held, &[now.pos[self.at], now.pos[self.at + 1], now.pos[self.at + 2]]);
        let centre = xf.point(turn.point(self.centre));
        let up = xf.dir(turn.dir([0.0, 0.0, 1.0]));
        let fwd = match &self.look.target {
            Some(t) => norm(sub(t.at(time), centre)),
            None => norm(xf.dir(turn.dir(self.forward))),
        };
        let side = norm(cross(fwd, up));
        let linear = |c: V3| c.map(crate::srgb_to_linear);
        Ball {
            centre,
            fwd,
            side,
            up: cross(side, fwd),
            pupil: self.look.pupil.at(time),
            size: self.look.size,
            ring: self.look.ring,
            iris: linear(self.look.iris),
            inner: linear(self.look.inner),
            white: linear(self.look.white),
            veins: self.look.veins,
            tears: self.look.tears * xf.scale,
            ior: self.look.ior,
            seed: self.part as u32 * 131,
        }
    }
}

/// An eye at one moment.
pub(crate) struct Ball {
    centre: V3,
    fwd: V3,
    side: V3,
    pub up: V3,
    pupil: f32,
    size: f32,
    ring: f32,
    iris: V3,
    inner: V3,
    white: V3,
    veins: f32,
    pub tears: f32,
    pub ior: f32,
    seed: u32,
}

/// What a ray finds in an eye.
pub(crate) struct Spot {
    /// The wet surface's normal, and that of what lies under it.
    pub n: V3,
    pub under: V3,
    pub base: V3,
    pub roughness: f32,
    /// The cornea gathers light on the far side of the iris: how much more comes from each way.
    pub lens: V3,
    /// Share of the white of the eye here, which light wanders through.
    pub white: f32,
}

impl Ball {
    /// The eye where the ray along `d` meets its surface at `p`.
    pub fn spot(&self, p: V3, d: V3) -> Spot {
        let world = |q: V3| add(add(scale(self.side, q[0]), scale(self.up, q[1])), scale(self.fwd, q[2]));
        let local = |q: V3| [dot(q, self.side), dot(q, self.up), dot(q, self.fwd)];
        // In radii of the eyeball, looking along z.
        let q = norm(local(sub(p, self.centre)));
        let rho = q[0].hypot(q[1]);
        let rim = self.size;
        // 0 on the white, 1 on the cornea.
        let on = if q[2] > 0.0 { 1.0 - smoothstep(0.92 * rim, 1.08 * rim, rho) } else { 0.0 };
        // The cornea is a smaller ball that stands out of the larger one.
        let tight = 1.3 * rim;
        let bulge = [q[0] / tight, q[1] / tight, (1.0 - (rho / tight).powi(2)).max(0.04).sqrt()];
        let mut n = norm(lerp(q, bulge, on));
        let white = self.sclera(q, rho);
        if on < 1.0 {
            // The white is not quite smooth under its tears.
            let bump = |k: u32| 0.03 * (1.0 - on) * (fbm(scale(q, 9.0), 3, self.seed + k) - 0.5);
            n = norm(add(n, [bump(1), bump(2), 0.0]));
        }
        if on <= 0.0 {
            return Spot { n: world(n), under: world(q), base: white, roughness: 0.12, lens: [0.0; 3], white: 1.0 };
        }
        // Bend the ray at the cornea, and follow it down to the plane of the iris.
        let v = local(d);
        let c = -dot(v, n);
        let k = 1.0 / self.ior;
        let inside = if c > 0.0 {
            let ct = (1.0 - k * k * (1.0 - c * c)).max(0.0).sqrt();
            norm(add(scale(v, k), scale(n, k * c - ct)))
        } else {
            v
        };
        let base = (1.0 - rim * rim).sqrt();
        let top = base - (tight * tight - rim * rim).sqrt() + (tight * tight - rho * rho).max(0.0).sqrt();
        let floor = base - 0.03;
        let far = (top - floor).max(0.0) / (-inside[2]).max(0.15);
        let hit = [q[0] + inside[0] * far, q[1] + inside[1] * far];
        let r = hit[0].hypot(hit[1]) / rim;
        let (colour, relief) = self.pattern(hit, r);
        // Past the rim the chamber's wall shows: the white from inside, dark.
        let wall = smoothstep(0.98, 1.1, r);
        let colour = lerp(colour, scale(white, 0.25), wall);
        // A shallow bowl, ruffled by its fibres.
        let bowl = norm([-0.35 * hit[0] / rim + relief[0], -0.35 * hit[1] / rim + relief[1], 1.0]);
        let share = smoothstep(0.0, 1.0, on);
        Spot {
            n: world(n),
            under: world(norm(lerp(q, bowl, share))),
            base: lerp(white, colour, share),
            roughness: 0.03 + 0.09 * (1.0 - on),
            // Light from one side falls brightest on the other.
            lens: world(scale([-hit[0] / rim, -hit[1] / rim, 0.0], 1.1 * share * r.min(1.0))),
            white: 1.0 - share,
        }
    }

    /// Colour of the iris `at` a point `r` of its radius out, and how its fibres tilt it.
    fn pattern(&self, at: [f32; 2], r: f32) -> (V3, [f32; 2]) {
        let p = self.pupil;
        // The pattern is drawn on the iris, and drawn together as the pupil opens.
        let out = ((r - p) / (1.0 - p)).clamp(0.0, 1.0);
        let (s, c) = { let l = r.max(1e-4) * self.size; (at[1] / l, at[0] / l) };
        // Fibres run outwards: noise that changes fast around the pupil and slowly away from it.
        let fibre = |fine: f32, long: f32, seed: u32| fbm([c * fine, s * fine, out * long], 4, self.seed + seed);
        let warp = 0.35 * (fibre(3.0, 2.0, 1) - 0.5);
        let threads = fibre(26.0, 1.6 + warp, 2);
        let pits = smoothstep(0.56, 0.75, fibre(7.0, 5.0, 3));
        // The ruff around the pupil.
        let collar = 0.32 + 0.1 * (fibre(5.0, 0.0, 4) - 0.5);
        let ruff = 1.0 - smoothstep(collar - 0.12, collar + 0.14, out);
        let mut col = lerp(self.iris, self.inner, ruff);
        col = scale(col, 0.35 + 1.5 * smoothstep(0.25, 0.75, threads));
        col = scale(col, 1.0 - 0.6 * pits);
        col = scale(col, 1.0 + 0.35 * (1.0 - smoothstep(0.0, 0.05, (out - collar).abs())));
        col = scale(col, 1.0 - self.ring * smoothstep(0.76, 1.0, r));
        // A soft edge to the pupil, which is not quite round.
        let edge = p * (1.0 + 0.03 * (fibre(4.0, 0.0, 5) - 0.5));
        col = lerp([0.002; 3], col, smoothstep(edge * 0.95, edge * 1.07, r));
        let tilt = 1.2 * (threads - 0.5);
        (col, [-s * tilt, c * tilt])
    }

    /// Colour of the white at `q` on the unit ball.
    fn sclera(&self, q: V3, rho: f32) -> V3 {
        // Pinker and yellower towards the corners.
        let back = if q[2] > 0.0 { smoothstep(self.size, 1.0, rho) } else { 1.0 };
        let mut col = lerp(self.white, crate::math::mul(self.white, [0.93, 0.72, 0.62]), 0.15 + 0.6 * back);
        if self.veins > 0.0 {
            let vein = |fine: f32, thin: f32, seed: u32| {
                let w = scale(q, fine);
                let w = add(w, scale([0, 1, 2].map(|k| fbm(scale(q, 0.7 * fine), 3, self.seed + seed + k) - 0.5), 2.2));
                let ridge = (2.0 * fbm(w, 2, self.seed + seed + 5) - 1.0).abs();
                1.0 - smoothstep(0.0, thin, ridge)
            };
            let v = (vein(4.0, 0.045, 60) * 0.8 + vein(9.0, 0.06, 70) * 0.4) * self.veins * (0.15 + 0.85 * back);
            col = lerp(col, [0.45, 0.06, 0.045], v.min(0.8));
        }
        // The rim of the iris shades into the white.
        scale(col, 1.0 - 0.35 * (1.0 - smoothstep(self.size, 1.25 * self.size, rho)))
    }
}

/// Attach what a shot's `photoreal.eyes` asks for.
pub(crate) fn attach(scene: &mut crate::Scene, looks: &[Look]) -> Result<(), String> {
    for (i, look) in looks.iter().enumerate() {
        let what = format!("photoreal.eyes {i}");
        look.check(&what)?;
        let before = scene.eyes.len();
        for (pi, part) in scene.parts.iter().enumerate() {
            if !look.part.is_empty() && part.name.starts_with(&look.part) {
                scene.eyes.push(Eye::new(pi, part, look, part.center));
            }
        }
        if scene.eyes.len() == before {
            return Err(format!("{what}: no part's name starts with `{}`", look.part));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_iris_lies_behind_the_cornea_and_the_pupil_opens() {
        let (pos, nrm, uv) = crate::human::ball([0.0; 3], 0.012);
        let part = crate::Part { pos, nrm, uv, ..Default::default() };
        let at = |pupil: f32| Eye::new(0, &part, &Look { pupil: Scalar::Const(pupil), ..Look::default() }, [0.0; 3]).placed(&part, &Xform::IDENTITY, 1.0);
        let dark = |s: &Spot| s.base[0] < 0.02;
        let front = |b: &Ball, x: f32| b.spot(scale(norm([x, -1.0, 0.0]), 0.012), [0.0, 1.0, 0.0]);
        assert!(dark(&front(&at(0.4), 0.0)) && front(&at(0.4), 0.0).white == 0.0, "the pupil is black");
        assert!(dark(&front(&at(0.8), 0.28)) && !dark(&front(&at(0.3), 0.28)), "a wide pupil reaches further out");
        assert!(front(&at(0.4), 0.9).white == 1.0, "and beside it is the white");
        // Seen from the side, what lies under the middle of the cornea is off the middle of the iris.
        let slant = at(0.3).spot([0.0, -0.012, 0.0], norm([1.0, 1.0, 0.0]));
        assert!(!dark(&slant), "{:?}", slant.base);
    }

    #[test]
    fn an_eye_that_starts_with_a_sliver_still_turns_with_its_part() {
        let (mut pos, _, _) = crate::human::ball([0.0; 3], 0.012);
        // Two corners in one place, as at the pole of many modelled balls.
        pos.splice(0..0, [[0.0, 0.0, 0.012], [0.0, 0.0, 0.012], [0.001, 0.0, 0.0119]]);
        let turned = |p: &V3| [-p[1], p[0], p[2]];
        let was = crate::Part { pos: pos.clone(), ..Default::default() };
        let now = crate::Part { pos: pos.iter().map(turned).collect(), ..Default::default() };
        let ball = Eye::new(0, &was, &Look::default(), [0.0; 3]).placed(&now, &Xform::IDENTITY, 1.0);
        // It looked down -Y, so a quarter turn has it look down +X.
        assert!(dot(ball.fwd, [1.0, 0.0, 0.0]) > 0.999, "{:?}", ball.fwd);
    }
}
