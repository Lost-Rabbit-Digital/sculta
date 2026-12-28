//! Repeatable noise in space, for wear and surface relief.

use sculta_core::math::Vec3;

/// Well mixed bits of a lattice cell.
fn hash(cell: [i64; 3], salt: u64) -> u64 {
    let mut h = salt;
    for v in cell {
        h = (h ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    }
    mix(h)
}

/// The finalizer of SplitMix64.
fn mix(mut h: u64) -> u64 {
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^ (h >> 31)
}

/// The top 53 bits as a number in 0..1.
fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1_u64 << 53) as f64
}

/// Random numbers in 0..1 that depend only on the seed.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(mix(seed.wrapping_add(0x9E37_79B9_7F4A_7C15)))
    }

    pub fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        unit(mix(self.0))
    }
}

/// Perlin's gradient noise, about -1..1, with one wave per unit.
fn perlin(p: Vec3) -> f64 {
    let cell = [p.x.floor(), p.y.floor(), p.z.floor()];
    let f = [p.x - cell[0], p.y - cell[1], p.z - cell[2]];
    let fade = f.map(|t| t * t * t * (t * (t * 6.0 - 15.0) + 10.0));
    let mut sum = 0.0;
    for corner in 0..8_usize {
        let step = [corner & 1, corner >> 1 & 1, corner >> 2 & 1];
        let h = hash(std::array::from_fn(|i| cell[i] as i64 + step[i] as i64), 0) & 15;
        let [x, y, z]: [f64; 3] = std::array::from_fn(|i| f[i] - step[i] as f64);
        let u = if h < 8 { x } else { y };
        let v = match h {
            0..4 => y,
            12 | 14 => x,
            _ => z,
        };
        let slope = if h & 1 == 0 { u } else { -u } + if h & 2 == 0 { v } else { -v };
        sum += slope * (0..3).map(|i| if step[i] == 1 { fade[i] } else { 1.0 - fade[i] }).product::<f64>();
    }
    sum
}

/// Layered noise around 0.5, mostly in 0.2..0.8. Each octave has twice the detail of the one
/// before, at `keep` of its strength.
pub fn fractal(mut p: Vec3, octaves: u32, keep: f64) -> f64 {
    let (mut sum, mut full, mut amount) = (0.0, 0.0, 1.0);
    for _ in 0..octaves {
        sum += perlin(p) * amount;
        full += amount;
        amount *= keep;
        p = p * 2.0;
    }
    0.5 + 0.5 * sum / full
}

/// The nearest of the points strewn one per unit cell.
pub struct Nearest {
    pub distance: f64,
    /// From that point to the place asked for.
    pub offset: Vec3,
    /// Two numbers in 0..1 that belong to the point.
    pub random: [f64; 2],
}

pub fn nearest(p: Vec3) -> Nearest {
    let cell = [p.x.floor() as i64, p.y.floor() as i64, p.z.floor() as i64];
    let mut best = (f64::INFINITY, Vec3::ZERO, cell);
    for i in 0..27 {
        let c = [cell[0] + i % 3 - 1, cell[1] + i / 3 % 3 - 1, cell[2] + i / 9 - 1];
        let at = |axis: usize| c[axis] as f64 + unit(hash(c, 1 + axis as u64));
        let offset = p - Vec3::new(at(0), at(1), at(2));
        if offset.len_sq() < best.0 {
            best = (offset.len_sq(), offset, c);
        }
    }
    let (square, offset, c) = best;
    Nearest { distance: square.sqrt(), offset, random: [unit(hash(c, 4)), unit(hash(c, 5))] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places() -> impl Iterator<Item = Vec3> {
        let mut r = Random::new(7);
        (0..20_000).map(move |_| Vec3::new(r.next(), r.next(), r.next()) * 200.0 - Vec3::splat(100.0))
    }

    /// Wear starts at fixed levels of the noise, so its spread decides how much of a face wears.
    #[test]
    fn fractal_noise_is_centred_with_a_known_spread() {
        let all: Vec<f64> = places().map(|p| fractal(p, 3, 0.5)).collect();
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        let spread = (all.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / all.len() as f64).sqrt();
        assert!((mean - 0.5).abs() < 0.01, "{mean}");
        assert!((0.07..0.12).contains(&spread), "{spread}");
        assert!(all.iter().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn noise_has_no_steps() {
        for p in places().take(2000) {
            let step = Vec3::new(1e-6, 1e-6, 1e-6);
            assert!((fractal(p, 1, 0.5) - fractal(p + step, 1, 0.5)).abs() < 1e-5);
        }
    }

    #[test]
    fn the_nearest_point_is_the_same_from_all_around_it() {
        for p in places().take(2000) {
            let here = nearest(p);
            assert!((here.offset.len() - here.distance).abs() < 1e-12);
            let point = nearest(p - here.offset);
            assert!(point.distance < 1e-9 && point.random == here.random);
        }
    }
}
