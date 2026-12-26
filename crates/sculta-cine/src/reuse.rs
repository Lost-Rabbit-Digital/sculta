//! Shading shared between the sub-frames of one frame.
//!
//! Every sub-frame still finds its own visible surface per pixel (edges and
//! motion blur need that), but nearby sub-frames see the same spot of the same
//! surface, so its colour is worked out a few times and then reused. Spots are
//! filed by where they sit in the frame's middle view, not by the pixel they
//! show up in, so a moving texture slides instead of smearing. A spot whose
//! colour varies between its first samples (glints, sharp bumps, shadow edges)
//! is never reused: it goes on being shaded for every sub-frame.
//!
//! Spots are shared within fixed strips of the frame, never between them. Bands are
//! whole strips, so the picture does not depend on how many bands a frame is split into.

use crate::math::{add, dot, scale, V3};

/// Frame rows that share shading with each other.
pub(crate) const STRIP: usize = 32;
/// Rows past its strip that a pixel may still file its spot under: about what a
/// moving part slides within the shutter. Each strip keeps its own copy of them.
const SLACK: usize = 8;

/// Rows of cells for a band of `rows` rows that starts on a strip.
pub(crate) fn rows_held(rows: usize) -> usize {
    rows.div_ceil(STRIP) * (STRIP + 2 * SLACK)
}

/// The cell for column `x` and frame row `y` of the middle view, filed by a pixel
/// `row` rows into the band that starts at frame row `first`. `None` too far from its strip.
#[inline]
pub(crate) fn cell(w: usize, x: usize, row: usize, y: usize, first: usize) -> Option<usize> {
    let strip = row / STRIP;
    let local = (y + SLACK).checked_sub(first + strip * STRIP)?;
    (local < STRIP + 2 * SLACK).then(|| (strip * (STRIP + 2 * SLACK) + local) * w + x)
}

/// Samples a spot always gets before it may be reused.
const MIN_SAMPLES: u32 = 4;
/// Largest error allowed in a reused mean, relative to its brightness.
const TOLERANCE: f32 = 0.012;
/// The same for `"shading": "quick"`: about what film grain hides.
const QUICK: f32 = 0.05;
/// Added to the brightness the tolerance is relative to: linear values well
/// below this are black on screen.
const DARK: f32 = 0.004;

#[derive(Clone, Copy)]
struct Spot {
    /// Global triangle index + 1 of the first sample.
    id: u32,
    /// Reciprocal depth in the middle view.
    inv_z: f32,
    /// Next spot in the same cell; 0 ends the list.
    next: u32,
    n: u32,
    settled: bool,
    restless: bool,
    sum: V3,
    ambient: V3,
    /// Running mean and sum of squared differences of the brightness.
    mean: f32,
    m2: f32,
}

#[derive(Default)]
pub(crate) struct Cache {
    /// First spot of each cell (pixel of the middle view, see [`cell`]), index + 1.
    head: Vec<u32>,
    spots: Vec<Spot>,
    quick: bool,
}

/// What a lookup found.
pub(crate) enum Found {
    /// The settled ambient and direct light.
    Colour(V3, V3),
    /// Shade it, then hand the result to [`Cache::put`] with this index.
    Shade(u32),
}

impl Cache {
    pub(crate) fn reset(&mut self, cells: usize, quick: bool) {
        self.quick = quick;
        self.head.clear();
        self.head.resize(cells, 0);
        self.spots.clear();
    }

    /// Look for the spot `id` at `inv_z` in `cell`; `same` says whether another
    /// triangle counts as the same stretch of surface.
    #[inline]
    pub(crate) fn find(&mut self, cell: usize, id: u32, inv_z: f32, same: impl Fn(u32) -> bool) -> Found {
        let mut at = self.head[cell];
        while at != 0 {
            let s = &self.spots[at as usize - 1];
            if s.id == id || ((s.inv_z - inv_z).abs() < 0.02 * inv_z && same(s.id)) {
                if s.settled {
                    let k = 1.0 / s.n as f32;
                    return Found::Colour(scale(s.ambient, k), scale(s.sum, k));
                }
                return Found::Shade(at);
            }
            at = s.next;
        }
        let spot = Spot { id, inv_z, next: self.head[cell], n: 0, settled: false, restless: false, sum: [0.0; 3], ambient: [0.0; 3], mean: 0.0, m2: 0.0 };
        self.spots.push(spot);
        self.head[cell] = self.spots.len() as u32;
        Found::Shade(self.head[cell])
    }

    /// Add a shaded sample to spot `at`; `of` is the number of sub-frames in all.
    /// A `restless` sample keeps its spot from ever settling.
    #[inline]
    pub(crate) fn put(&mut self, at: u32, ambient: V3, direct: V3, of: usize, restless: bool) {
        let (least, tolerance) = if self.quick { (MIN_SAMPLES - 1, QUICK) } else { (MIN_SAMPLES, TOLERANCE) };
        let s = &mut self.spots[at as usize - 1];
        s.restless |= restless && !self.quick;
        s.n += 1;
        s.sum = add(s.sum, direct);
        s.ambient = add(s.ambient, ambient);
        let y = dot(add(ambient, direct), [0.3, 0.5, 0.2]);
        let d = y - s.mean;
        s.mean += d / s.n as f32;
        s.m2 += d * (y - s.mean);
        if s.n >= least && !s.restless {
            // Standard error of this mean against the mean of all the sub-frames.
            let var = s.m2 / (s.n - 1) as f32;
            let left = (1.0 / s.n as f32 - 1.0 / of as f32).max(0.0);
            let tol = tolerance * (s.mean + DARK);
            s.settled = var * left < tol * tol;
        }
    }
}

/// An order for the sub-frames in which every leading run is spread evenly over
/// the pixel and the shutter, so the first few stand for all of them. The last
/// sub-frame stays last (focus blur reads its depth).
pub(crate) fn spread_order(jitter: &[[f32; 2]]) -> Vec<usize> {
    let n = jitter.len();
    if n < 3 {
        return (0..n).collect();
    }
    let at = |k: usize| [jitter[k][0], jitter[k][1], (k as f32 + 0.5) / n as f32];
    let gap = |a: usize, b: usize| -> f32 {
        let (p, q) = (at(a), at(b));
        (0..3)
            .map(|i| {
                let d = (p[i] - q[i]).abs();
                // The pixel wraps round; the shutter does not.
                let d = if i < 2 { d.min(1.0 - d) } else { d };
                d * d
            })
            .sum()
    };
    let mut order = vec![n / 2];
    let mut near: Vec<f32> = (0..n).map(|k| gap(k, n / 2)).collect();
    while order.len() < n - 1 {
        let next = (0..n - 1).filter(|k| !order.contains(k)).max_by(|&a, &b| near[a].total_cmp(&near[b]));
        let Some(next) = next else { break };
        order.push(next);
        for (k, v) in near.iter_mut().enumerate() {
            *v = v.min(gap(k, next));
        }
    }
    order.push(n - 1);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_visits_every_sub_frame_once_and_ends_on_the_last() {
        for n in [1, 2, 3, 8, 16, 64] {
            let jitter: Vec<[f32; 2]> = (0..n).map(|k| [crate::halton(k + 1, 2) - 0.5, crate::halton(k + 1, 3) - 0.5]).collect();
            let mut seen = spread_order(&jitter);
            assert_eq!(seen.last(), Some(&(n - 1)));
            seen.sort_unstable();
            assert_eq!(seen, (0..n).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_strip_files_the_same_spots_in_any_band() {
        // Frame row 70 is in the third strip, whether its band starts at row 0, 32 or 64.
        for y in [0, 55, 56, 63, 64, 95, 103, 104] {
            let near = (56..104).contains(&y);
            for first in [0, 32, 64] {
                let strip = (64 - first) / STRIP * (STRIP + 2 * SLACK);
                assert_eq!(cell(10, 3, 70 - first, y, first), near.then(|| (strip + y - 56) * 10 + 3), "row {y} from {first}");
            }
        }
    }

    #[test]
    fn even_spots_settle_and_glints_do_not() {
        let mut c = Cache::default();
        c.reset(2, false);
        for k in 0..6 {
            if let Found::Shade(at) = c.find(0, 1, 0.5, |_| false) {
                assert!(k < 4, "an even spot is reused after four samples");
                c.put(at, [0.0; 3], [0.5; 3], 16, false);
            }
            let Found::Shade(at) = c.find(1, 2, 0.5, |_| false) else { panic!("a glint must stay shaded") };
            c.put(at, [0.0; 3], [if k % 2 == 0 { 0.1 } else { 4.0 }; 3], 16, false);
        }
        assert!(matches!(c.find(0, 1, 0.5, |_| false), Found::Colour(_, d) if (d[0] - 0.5).abs() < 1e-6));
    }
}
