//! Depth in photo textures: a height image under a flat face, found by stepping along rays.

use crate::math::{add, cross, dot, norm, scale, sub, V3};
use crate::shot::Tile;
use crate::tex::{Mipped, PbrMaps};
use std::sync::Arc;

impl Tile {
    /// Which way the images' right and up point on a face looking along `axis`, or against it
    /// if `s` is negative. They stand upright on walls and are not mirrored on either side.
    pub(crate) fn frame(&self, axis: usize, s: f32) -> (V3, V3) {
        let (s, (sin, cos)) = (s.signum(), self.angle.to_radians().sin_cos());
        let (across, up) = [([0.0, s, 0.0], [0.0, 0.0, 1.0]), ([-s, 0.0, 0.0], [0.0, 0.0, 1.0]), ([s, 0.0, 0.0], [0.0, 1.0, 0.0])][axis];
        (add(scale(across, cos), scale(up, sin)), sub(scale(up, cos), scale(across, sin)))
    }
}

/// Where a ray ends up in a height image. All in metres along the part's axes.
pub(crate) struct Pit<'a> {
    /// The place on the flat face right above (or below) that point.
    pub at: V3,
    /// Its height; the face is 0 and everything else below.
    z: f32,
    heights: &'a Mipped,
    level: f32,
    /// Image right and up, and out of the face.
    frame: [V3; 3],
    size: f32,
    depth: f32,
    /// Size of a texel, or of a pixel if that is larger.
    fine: f32,
}

impl<'a> Pit<'a> {
    /// Follow a ray going `d` from where it meets a face at `p`, which looks along `n` and
    /// where a pixel is `spread` wide. `None` if none of `tiles` has any depth.
    pub fn new(tiles: &'a [(Tile, Arc<PbrMaps>)], p: V3, n: V3, d: V3, spread: f32) -> Option<Pit<'a>> {
        let (t, heights) = tiles.iter().filter(|t| t.0.depth > 0.0).find_map(|(t, maps)| Some((t, maps.height.as_ref()?)))?;
        let n = norm(n);
        let axis = (0..3).max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))?;
        // Where a face looks between two axes the images blend: no depth there.
        let depth = t.depth * ((n[axis].abs() - 0.75) / 0.2).clamp(0.0, 1.0);
        if depth <= 0.0 {
            return None;
        }
        let (across, up) = t.frame(axis, n[axis]);
        let texel = t.across() / heights.width() as f32;
        let level = (spread / texel).max(1.0).log2().round();
        let mut pit = Pit { at: p, z: 0.0, heights, level, frame: [across, up, cross(across, up)], size: t.across(), depth, fine: texel.max(spread) };
        // Seen from behind, a sheet has the same relief.
        let down = dot(d, pit.frame[2]).abs().max(0.1);
        let along = scale(sub(d, scale(pit.frame[2], dot(d, pit.frame[2]))), 1.0 / down);
        let steps = pit.steps(dot(along, along).sqrt() * depth);
        let (mut above, mut last) = (-pit.height(p), 0.0);
        for i in 1..=steps {
            let z = depth * i as f32 / steps as f32;
            let gap = -z - pit.height(add(p, scale(along, z)));
            if gap <= 0.0 || i == steps {
                // Between this step and the last, as if the ground were straight there.
                let hit = last + (z - last) * (above / (above - gap).max(1e-9)).clamp(0.0, 1.0);
                pit.at = add(p, scale(along, hit));
                pit.z = pit.height(pit.at);
                break;
            }
            (above, last) = (gap, z);
        }
        Some(pit)
    }

    /// Steps to take over `far` metres: about one a texel.
    fn steps(&self, far: f32) -> usize {
        ((far / self.fine) as usize).clamp(3, 24)
    }

    fn height(&self, p: V3) -> f32 {
        let uv = [dot(p, self.frame[0]) / self.size, dot(p, self.frame[1]) / self.size];
        (self.heights.sample(uv, self.level)[0] - 1.0) * self.depth
    }

    /// Whether higher ground is in the way of light from `d`.
    pub fn hides(&self, d: V3) -> bool {
        let out = dot(d, self.frame[2]);
        if out <= 0.0 {
            return true;
        }
        let side = sub(d, scale(self.frame[2], out));
        // Metres sideways until it is clear of everything; flat light runs into something soon.
        let slope = out / dot(side, side).sqrt().max(1e-6);
        let far = (-self.z / slope).min(4.0 * self.depth);
        if far <= self.fine {
            return false;
        }
        let ahead = norm(side);
        let steps = self.steps(far);
        // Finer steps close by, where most of what is in the way stands.
        (1..=steps).any(|i| {
            let x = far * (i as f32 / steps as f32).powi(2).max(self.fine / far);
            self.height(add(self.at, scale(ahead, x))) > self.z + slope * x + 0.01 * self.depth
        })
    }
}
