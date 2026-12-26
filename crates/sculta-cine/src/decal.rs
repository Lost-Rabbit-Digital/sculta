//! Decals: soft, ragged patches of colour projected onto the opaque surfaces
//! (oil stains, scorch marks, wet patches).

use crate::light::Surface;
use crate::math::{self, add, cross, dot, norm, scale, sub, V3};
use crate::shot::Decal;
use crate::sky;

/// A decal's frame, worked out once per render.
#[derive(Clone)]
pub struct Placed {
    centre: V3,
    /// Across the patch, scaled so the edge of the ellipse is at 1.
    u: V3,
    v: V3,
    /// The way it projects.
    w: V3,
    /// Distance from the centre beyond which nothing is touched.
    reach2: f32,
}

impl Placed {
    pub fn new(d: &Decal) -> Self {
        let w = norm(d.dir);
        // Any axis not along `w` gives a frame; `angle` turns it about `w`.
        let side = if w[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
        let u0 = norm(cross(side, w));
        let v0 = cross(w, u0);
        let (s, c) = d.angle.to_radians().sin_cos();
        let u = norm(add(scale(u0, c), scale(v0, s)));
        let v = cross(w, u);
        let r = d.radius[0].max(d.radius[1]) * (1.0 + d.ragged);
        Placed {
            centre: d.pos,
            u: scale(u, 1.0 / d.radius[0]),
            v: scale(v, 1.0 / d.radius[1]),
            w,
            reach2: r * r + d.depth * d.depth,
        }
    }
}

/// Every decal placed, and which of them are near each spot.
#[derive(Clone, Default)]
pub struct Layers {
    placed: Vec<Placed>,
    /// With many decals: those that reach each square metre of the ground plan.
    near: std::collections::HashMap<[i32; 2], Vec<u32>>,
}

/// Up to this many are simply all tried.
const FEW: usize = 8;

impl Layers {
    #[cfg(feature = "cook")]
    pub fn clear(&mut self) {
        *self = Layers::default();
    }

    pub fn new(decals: &[Decal]) -> Self {
        let placed: Vec<Placed> = decals.iter().map(Placed::new).collect();
        let mut near: std::collections::HashMap<[i32; 2], Vec<u32>> = Default::default();
        if placed.len() > FEW {
            for (i, k) in placed.iter().enumerate() {
                let r = k.reach2.sqrt();
                let cells = |a: usize| (k.centre[a] - r).floor() as i32..=(k.centre[a] + r).floor() as i32;
                for x in cells(0) {
                    for y in cells(1) {
                        near.entry([x, y]).or_default().push(i as u32);
                    }
                }
            }
        }
        Layers { placed, near }
    }

    pub fn is_empty(&self) -> bool {
        self.placed.is_empty()
    }

    /// Lay every decal there is at frame `now` that reaches the world point `p`
    /// (normal `n`) over `surf`, in order. Returns the normal, dented.
    pub fn apply(&self, decals: &[Decal], now: f32, p: V3, n: V3, surf: &mut Surface) -> V3 {
        if self.placed.len() <= FEW {
            return apply(self.placed.iter().zip(decals), now, p, n, surf);
        }
        match self.near.get(&[p[0].floor() as i32, p[1].floor() as i32]) {
            Some(list) => apply(list.iter().map(|&i| (&self.placed[i as usize], &decals[i as usize])), now, p, n, surf),
            None => n,
        }
    }
}

fn apply<'a>(decals: impl Iterator<Item = (&'a Placed, &'a Decal)>, now: f32, p: V3, n: V3, surf: &mut Surface) -> V3 {
    let mut tilt = [0.0; 3];
    for (k, d) in decals {
        if d.from.is_some_and(|f| now < f) {
            continue;
        }
        let r = sub(p, k.centre);
        if dot(r, r) > k.reach2 {
            continue;
        }
        // Only surfaces that face the projector, fading out near side-on.
        let facing = math::smoothstep(-0.15, -0.45, dot(n, k.w));
        let along = dot(r, k.w).abs();
        if facing <= 0.0 || along >= d.depth {
            continue;
        }
        let (x, y) = (dot(r, k.u), dot(r, k.v));
        // Noise in the patch's own units keeps the edge shape at any size.
        let wobble = d.ragged * 2.0 * (sky::fbm([2.0 * x, 2.0 * y, d.seed as f32 * 7.31], 3, 31) - 0.5);
        let e = (x * x + y * y).sqrt() + wobble;
        let mask = 1.0 - math::smoothstep(1.0 - d.soft, 1.0, e);
        let here = facing * (1.0 - math::smoothstep(0.7 * d.depth, d.depth, along));
        let c = d.alpha * mask * here;
        if d.dent != 0.0 && e < 1.0 {
            // The slope of the wall: how fast the mask falls, outwards.
            let t = ((e - 1.0 + d.soft) / d.soft.max(0.05)).clamp(0.0, 1.0);
            let steep = 6.0 * t * (1.0 - t) / d.soft.max(0.05);
            let out = add(scale(k.u, x), scale(k.v, y));
            tilt = add(tilt, scale(out, -d.dent * steep * here / e.max(0.05)));
        }
        if c > 0.0 {
            surf.base = math::lerp(surf.base, d.color, c);
            // A stain hides the metal under it.
            surf.metallic *= 1.0 - c;
            if let Some(rough) = d.roughness {
                surf.roughness += (rough - surf.roughness) * c;
            }
        }
    }
    if tilt == [0.0; 3] {
        return n;
    }
    norm(add(n, sub(tilt, scale(n, dot(n, tilt)))))
}
