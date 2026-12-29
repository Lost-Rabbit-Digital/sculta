//! Motifs of classical ornament: leaves, scrolls, flowers and repeating bands.
//!
//! Each is one closed skin that faces the front (-Y) with its back at or near y = 0, X across and Z
//! up, so `wrap()` can lay it around a bell or a column.

use crate::curves::make_sweep_scaled;
use crate::math::Vec3;
use crate::mesh::PolyMesh;
use crate::primitives::make_revolve;
use std::f64::consts::{PI, TAU};

type Checked = Result<(), String>;

fn size(name: &str, v: f64) -> Checked {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(format!("{name} must be above 0"))
    }
}

fn count(name: &str, v: usize, lo: usize, hi: usize) -> Checked {
    if (lo..=hi).contains(&v) {
        Ok(())
    } else {
        Err(format!("{name} can be {lo} to {hi} (got {v})"))
    }
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 0 at both ends of every repeat and 1 in its middle.
fn tent(t: f64) -> f64 {
    1.0 - (2.0 * t.rem_euclid(1.0) - 1.0).abs()
}

/// Close two matching grids of points, given row by row, into one skin.
fn skin(front: &[Vec<Vec3>], back: &[Vec<Vec3>], op_id: u32, tag: &str) -> PolyMesh {
    let (n, m) = (front.len(), front[0].len());
    let mut out = PolyMesh::new();
    for p in front.iter().chain(back).flatten() {
        out.add_vert(*p);
    }
    let at = |side: usize, i: usize, j: usize| side * n * m + i * m + j;
    let mut quad = |a: usize, b: usize, c: usize, d: usize| {
        // Triangles, because the quads of a carved surface are not flat.
        out.add_face(vec![a, b, c], op_id, Some(tag));
        out.add_face(vec![a, c, d], op_id, Some(tag));
    };
    for i in 0..n - 1 {
        for j in 0..m - 1 {
            quad(at(0, i, j), at(0, i, j + 1), at(0, i + 1, j + 1), at(0, i + 1, j));
            quad(at(1, i, j), at(1, i + 1, j), at(1, i + 1, j + 1), at(1, i, j + 1));
        }
    }
    let rim: Vec<(usize, usize)> = (0..m)
        .map(|j| (0, j))
        .chain((1..n).map(|i| (i, m - 1)))
        .chain((0..m - 1).rev().map(|j| (n - 1, j)))
        .chain((1..n - 1).rev().map(|i| (i, 0)))
        .collect();
    for (k, &(i, j)) in rim.iter().enumerate() {
        let (p, q) = rim[(k + 1) % rim.len()];
        quad(at(0, p, q), at(0, i, j), at(1, i, j), at(1, p, q));
    }
    out.ensure_outward_winding();
    out
}

/// An acanthus leaf.
#[derive(Debug, Clone, Copy)]
pub struct Acanthus {
    /// Along the rib, before the tip curls over.
    pub length: f64,
    pub width: f64,
    pub lobes: usize,
    /// Pointed fingers on each lobe.
    pub fingers: usize,
    /// How far the tip rolls over to the front, in degrees.
    pub curl: f64,
    /// Thickness near the rib.
    pub thick: f64,
}

/// Fans of pointed, ridged fingers on both sides of a rib. The back is carved too, because it shows
/// where the tip rolls over.
pub fn acanthus(o: &Acanthus, op_id: u32) -> Result<PolyMesh, String> {
    for (n, v) in [("length", o.length), ("width", o.width), ("thick", o.thick)] {
        size(n, v)?;
    }
    count("lobes", o.lobes, 1, 7)?;
    count("fingers", o.fingers, 1, 9)?;
    if !(0.0..=220.0).contains(&o.curl) {
        return Err(format!("curl can be 0 to 220 degrees (got {})", o.curl));
    }
    let (l, half) = (o.length, 0.5 * o.width);
    // The last part of the leaf bends around a circle.
    let turn = o.curl.to_radians();
    let start = l * (1.0 - 0.42 * (turn / 2.6).min(1.0));
    let bend = if turn > 0.0 { (l - start) / turn } else { f64::INFINITY };
    let tallest = 2.6 * o.thick;
    if tallest > 0.9 * bend {
        return Err(format!("thick={} is too much for a curl this tight; use at most {:.4}, or less curl", o.thick, 0.34 * bend));
    }
    const PER_FINGER: usize = 6;
    const ACROSS: usize = 14;
    // Where each row starts on the rib, from 0 to 1, and its place in the lobe. A tenth of every lobe
    // at both ends is the eye, the deep notch between two lobes.
    let mut rows: Vec<(f64, f64)> = Vec::new();
    for lobe in 0..o.lobes {
        let inside = (0..=o.fingers * PER_FINGER).map(|i| 0.1 + 0.8 * i as f64 / (o.fingers * PER_FINGER) as f64);
        rows.extend([0.0, 0.05].into_iter().chain(inside).chain([0.95]).map(|p| ((lobe as f64 + p) / o.lobes as f64, p)));
    }
    rows.push((1.0, 1.0));
    // The leaf stands on the full width of its first lobe.
    rows.drain(..2);
    let foot = rows[0].0;
    rows.iter_mut().for_each(|r| r.0 = (r.0 - foot) / (1.0 - foot));
    // Within a lobe the fingers fan from outwards to upright, and the whole leaf leans up to its tip.
    let angle = |s: f64, p: f64| {
        let fan = if p < 0.1 { p / 0.1 } else if p > 0.9 { (p - 1.0) / 0.1 } else { 1.0 - 2.0 * (p - 0.1) / 0.8 };
        (66.0 - 40.0 * s + 20.0 * fan).to_radians()
    };
    let finger = |p: f64| ((p - 0.1) / 0.8 * o.fingers as f64).clamp(0.0, o.fingers as f64);
    let reach = |s: f64, p: f64| {
        let shape = (0.86 + 0.14 * (PI * (1.6 * s).min(1.0)).sin()) * (1.0 - s).powf(0.65);
        let lobe = 0.3 + 0.7 * (PI * p).sin().powf(0.75);
        let tooth = 1.0 - 0.17 * (1.0 - tent(finger(p))).powf(1.3);
        (shape * lobe * tooth).max(0.006)
    };
    let widest = rows.iter().map(|&(s, p)| reach(s, p) * angle(s, p).sin()).fold(0.0, f64::max);
    let last = rows.len() - 1;
    // Each row runs out from the rib as far as the leaf is wide there.
    let mut lines: Vec<(f64, f64, f64, f64)> = rows
        .iter()
        .map(|&(s, p)| {
            let a0 = s * 0.997 * l;
            let (sin, cos) = angle(s, p).sin_cos();
            let room = (l - a0) / cos.max(1e-9);
            (a0, sin, cos, (reach(s, p) * half / widest).min(room))
        })
        .collect();
    // Where rows would cross, the one that has come further is cut short, so lobes meet and do not overlap.
    for _ in 0..8 {
        let mut crossed = false;
        for i in 0..last {
            for j in i + 1..=last {
                let ((a, si, ci, di), (b, sj, cj, dj)) = (lines[i], lines[j]);
                let turn = si * cj - ci * sj;
                if turn >= -1e-12 {
                    continue;
                }
                // Distances from the rib to the crossing.
                let (ti, tj) = (-(b - a) * sj / turn, -(b - a) * si / turn);
                if j == i + 1 && (ti < di * 1.17 || tj < dj * 1.17) {
                    // The skin between neighbours would fold over past that point.
                    crossed = true;
                    lines[i].3 = di.min(0.85 * ti);
                    lines[j].3 = dj.min(0.85 * tj);
                } else if ti < di * 1.17 && tj < dj * 1.17 {
                    crossed = true;
                    if ti >= tj {
                        lines[i].3 = 0.85 * ti;
                    } else {
                        lines[j].3 = 0.85 * tj;
                    }
                }
            }
        }
        if !crossed {
            break;
        }
    }
    let place = |x: f64, a: f64, h: f64| {
        let t = ((a - start) / bend).max(0.0);
        let (y, z) = if t > 0.0 { (-bend * (1.0 - t.cos()), start + bend * t.sin()) } else { (0.0, a) };
        Vec3::new(x, y - h * t.cos(), z - h * t.sin())
    };
    let (mut front, mut back) = (Vec::new(), Vec::new());
    for (&(s, p), &(a0, sin, cos, d)) in rows.iter().zip(&lines) {
        let ridge = tent(finger(p));
        let dome = (PI * p).sin().max(0.0).powf(0.7);
        let (mut f, mut b) = (Vec::new(), Vec::new());
        for j in 0..=2 * ACROSS {
            let u = j as f64 / ACROSS as f64 - 1.0;
            let q = u.abs().powf(1.15);
            let (x, a) = (u.signum() * q * d * sin, a0 + q * d * cos);
            let rib = (-(x / (0.05 * o.width)).powi(2)).exp() * (1.0 - 0.6 * s);
            let carved = ridge * smooth((q - 0.05) / 0.35);
            let edge = 1.0 - 0.6 * q.powi(4);
            let h = o.thick * ((0.4 + 0.75 * carved + 0.8 * dome * 4.0 * q * (1.0 - q) + 1.1 * rib) * edge + 0.7 * q * q);
            let under = o.thick * ((0.35 + 0.5 * carved + 0.6 * rib) * edge - 0.7 * q * q);
            f.push(place(x, a, h));
            b.push(place(x, a, -under));
        }
        front.push(f);
        back.push(b);
    }
    Ok(skin(&front, &back, op_id, "acanthus"))
}

/// A scroll.
#[derive(Debug, Clone, Copy)]
pub struct Volute {
    /// Outer radius.
    pub r: f64,
    pub turns: f64,
    /// Width of the band where it is widest; as wide as the turns allow when missing.
    pub width: Option<f64>,
    pub depth: f64,
    /// Straight piece below the scroll; 0 for none.
    pub stem: f64,
}

/// A band with a hollow face and raised rims, wound into a round eye. Its stem stands on the right.
pub fn volute(o: &Volute, op_id: u32) -> Result<PolyMesh, String> {
    size("r", o.r)?;
    size("depth", o.depth)?;
    if !(0.5..=6.0).contains(&o.turns) {
        return Err(format!("turns can be 0.5 to 6 (got {})", o.turns));
    }
    if !o.stem.is_finite() || o.stem < 0.0 {
        return Err("stem must be 0 or more".into());
    }
    // The band narrows with the spiral, so the gap between turns stays in proportion.
    let core = 0.14 * o.r;
    let fits = |outer: f64| 0.86 * outer * (1.0 - (core / outer).powf(1.0 / o.turns.max(1.0)));
    let mut most = 0.3 * o.r;
    for _ in 0..40 {
        most = fits(o.r - 0.5 * most);
    }
    let width = o.width.unwrap_or(most);
    size("width", width)?;
    if width > most * (1.0 + 1e-9) {
        return Err(format!("width={width} makes the turns run into each other; use at most {most:.4}, or fewer turns"));
    }
    let outer = o.r - 0.5 * width;
    let steps = (o.turns * 48.0).ceil() as usize;
    let (mut path, mut scale) = (Vec::new(), Vec::new());
    if o.stem > 0.0 {
        for i in 0..6 {
            path.push(Vec3::new(outer, 0.0, -o.stem * (1.0 - f64::from(i) / 6.0)));
            scale.push((width, o.depth));
        }
    }
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let k = (core / outer).powf(t);
        let (sin, cos) = (TAU * o.turns * t).sin_cos();
        path.push(Vec3::new(outer * k * cos, 0.0, outer * k * sin));
        scale.push((width * k, o.depth * (0.75 + 0.25 * k)));
    }
    // Across the band and out of the back: flat behind, hollow in front between two round rims.
    let mut section = vec![(-0.5, 0.0), (0.5, 0.0), (0.5, 0.86)];
    section.extend((0..=16).map(|i| 0.5 - f64::from(i) / 16.0).map(|x| {
        let rim = ((x.abs() - 0.39) / 0.11).clamp(-1.0, 1.0);
        let hollow = 0.55 + 0.33 * (x.abs() / 0.28).min(1.0).powi(2);
        (x * 0.98, if x.abs() > 0.28 { 0.88 + 0.12 * (1.0 - rim * rim).sqrt() } else { hollow })
    }));
    section.push((-0.5, 0.86));
    let band = make_sweep_scaled(&section, &path, &scale, 0.0, false, Some(Vec3::new(0.0, -1.0, 0.0)), op_id)?;
    let end = scale[scale.len() - 1];
    // The band ends inside the eye.
    let eye_r = core + 0.62 * end.0;
    let eye_h = 1.25 * end.1;
    let mut prof = vec![(0.0, 0.0), (eye_r, 0.0), (eye_r, 0.6 * eye_h)];
    prof.extend((1..=10).map(|i| 0.5 * PI * f64::from(i) / 10.0).map(|t| (eye_r * t.cos(), eye_h * (0.6 + 0.4 * t.sin()))));
    let last = prof.len() - 1;
    prof[last].0 = 0.0;
    let mut eye = make_revolve(&prof, 40, op_id)?;
    for v in &mut eye.verts {
        *v = Vec3::new(v.x, -v.z, v.y);
    }
    eye.surfaces.clear();
    for f in &mut eye.faces {
        f.surface = None;
    }
    crate::boolean::boolean_op(&band, &eye, crate::boolean::BoolOp::Union, None, op_id)
}

/// A flower with cupped petals around a button, `r` in radius and `depth` high.
pub fn rosette(petals: usize, r: f64, depth: f64, op_id: u32) -> Result<PolyMesh, String> {
    count("petals", petals, 3, 24)?;
    size("r", r)?;
    size("depth", depth)?;
    const PER_PETAL: usize = 16;
    const RINGS: usize = 28;
    let around = petals * PER_PETAL;
    let mut m = PolyMesh::new();
    let front = m.add_vert(Vec3::new(0.0, -depth, 0.0));
    let back = m.add_vert(Vec3::ZERO);
    for flat in [false, true] {
        for i in 1..=RINGS {
            let q = i as f64 / RINGS as f64;
            for j in 0..around {
                let petal = tent(j as f64 / PER_PETAL as f64);
                let edge = 0.7 + 0.3 * (0.5 * PI * petal).sin().powf(0.6);
                let phi = TAU * j as f64 / around as f64;
                let rad = r * q * (1.0 + (edge - 1.0) * smooth((q - 0.3) / 0.5));
                let button = if q < 0.3 { (1.0 - (q / 0.3).powi(2)).sqrt() } else { 0.0 };
                // Petals rise to a lip, with a crease between them and a vein along the middle.
                let cup = 0.3 + 0.45 * smooth((q - 0.3) / 0.55) - 0.35 * smooth((q - 0.85) / 0.15);
                let crease = 1.0 - 0.6 * (1.0 - petal).powi(3) - 0.15 * petal.powi(8);
                let h = if flat { 0.0 } else { depth * (cup * crease).max(0.25 + 0.75 * button) };
                m.add_vert(Vec3::new(rad * phi.cos(), -h, rad * phi.sin()));
            }
        }
    }
    let at = |side: usize, i: usize, j: usize| 2 + (side * RINGS + i) * around + j % around;
    for j in 0..around {
        for (side, centre) in [front, back].into_iter().enumerate() {
            m.add_face(vec![centre, at(side, 0, j + side), at(side, 0, j + 1 - side)], op_id, Some("rosette"));
            for i in 0..RINGS - 1 {
                let q = [at(side, i, j), at(side, i + 1, j), at(side, i + 1, j + 1), at(side, i, j + 1)];
                let q = if side == 0 { q } else { [q[3], q[2], q[1], q[0]] };
                m.add_face(vec![q[0], q[1], q[2]], op_id, Some("rosette"));
                m.add_face(vec![q[0], q[2], q[3]], op_id, Some("rosette"));
            }
        }
        let (a, b) = (at(0, RINGS - 1, j), at(0, RINGS - 1, j + 1));
        let (c, d) = (at(1, RINGS - 1, j), at(1, RINGS - 1, j + 1));
        m.add_face(vec![a, c, d], op_id, Some("rosette"));
        m.add_face(vec![a, d, b], op_id, Some("rosette"));
    }
    m.ensure_outward_winding();
    Ok(m)
}

/// `n` eggs in their shells with darts between them, in a band `n * width` long. Both ends are cut
/// through the middle of a dart, so bands join up, also around a circle.
pub fn egg_dart(n: usize, width: f64, height: f64, depth: f64, op_id: u32) -> Result<PolyMesh, String> {
    count("n", n, 1, 200)?;
    for (name, v) in [("width", width), ("height", height), ("depth", depth)] {
        size(name, v)?;
    }
    const UP: usize = 48;
    // Half a repeat, from the middle of an egg to the middle of a dart, at one height: places across
    // and how far they stand out. The points follow the edges of the shapes, so those run smoothly.
    let half = |z: f64| -> Vec<(f64, f64)> {
        let slim = 0.74 + 0.26 * smooth(z);
        let bow = |low: f64, wide: f64| (1.0 - ((1.0 - z) / (1.0 - low)).min(1.0).powf(2.6)).max(0.0).sqrt() * wide * slim;
        let egg = bow(0.14, 0.5);
        let (inner, crest, outer) = (bow(0.1, 0.62), bow(0.05, 0.71), bow(0.0, 0.8));
        let dart = 1.0 - (0.05 + 0.12 * z) * smooth(z / 0.2 + 0.2);
        let bulge = (egg / 0.5).min(1.0);
        let mut ends = [egg, inner, crest, outer, dart];
        // Every strip keeps a little width, also below the shapes.
        for i in 0..ends.len() {
            ends[i] = ends[i].max(if i == 0 { 0.012 } else { ends[i - 1] + 0.012 });
        }
        let stands = |low: f64| smooth((z - low) / 0.08);
        let rim = 0.42 * stands(0.0);
        // Below the hollow the shell closes under the egg.
        let floor = 0.25 + rim * smooth(1.0 - inner / 0.12);
        let mut out = Vec::new();
        for i in 0..=8 {
            let t = (0.5 * PI * f64::from(i) / 8.0).sin();
            out.push((ends[0] * t, (0.25 + 0.75 * bulge * (1.0 - t * t).sqrt()).max(floor)));
        }
        out.push((ends[1], floor));
        out.extend([0.3, 0.65, 1.0].map(|t| (ends[1] + (ends[2] - ends[1]) * t, (0.25 + rim * (t * (2.0 - t)).sqrt()).max(floor))));
        out.extend([0.35, 0.7, 1.0].map(|t: f64| (ends[2] + (ends[3] - ends[2]) * t, 0.25 + rim * (1.0 - t * t).sqrt())));
        out.push((ends[4], 0.25));
        out.extend([0.5, 1.0].map(|t| (ends[4] + (1.0 - ends[4]) * t, 0.25 + 0.4 * t * stands(0.0))));
        // The fillet along the top.
        let top = 0.25 + 0.5 * smooth((z - 0.92) / 0.03);
        out.iter_mut().for_each(|p| p.1 = p.1.max(top));
        out
    };
    let (mut front, mut back) = (Vec::new(), Vec::new());
    for i in 0..=UP {
        let z = i as f64 / UP as f64;
        let side = half(z);
        let (mut f, mut b) = (Vec::new(), Vec::new());
        for k in 0..n {
            let mid = width * (k as f64 + 0.5 - 0.5 * n as f64);
            let left = side.iter().rev().map(|&(x, h)| (-x, h)).skip(usize::from(k > 0));
            for (x, h) in left.chain(side[1..].iter().copied()) {
                f.push(Vec3::new(mid + 0.5 * width * x, -depth * h, height * z));
                b.push(Vec3::new(mid + 0.5 * width * x, 0.0, height * z));
            }
        }
        front.push(f);
        back.push(b);
    }
    Ok(skin(&front, &back, op_id, "egg_dart"))
}

/// `n` round beads in a row along X with `reels` thin discs between them, all on the X axis.
pub fn beading(n: usize, r: f64, reels: usize, op_id: u32) -> Result<PolyMesh, String> {
    count("n", n, 1, 200)?;
    count("reels", reels, 0, 4)?;
    size("r", r)?;
    let (neck, disc, thin) = (0.35 * r, 0.8 * r, 0.32 * r);
    let gap = if reels == 0 { 0.0 } else { (reels as f64) * thin + 0.12 * r * (reels + 1) as f64 };
    let bead = (r * r - neck * neck).sqrt();
    let mut prof = vec![(0.0, 0.0)];
    let mut x = 0.0;
    for i in 0..n {
        prof.extend((0..=16).map(|k| f64::from(k) / 8.0 - 1.0).map(|t| {
            let a = t * (bead / r).asin();
            (r * a.cos(), x + bead + r * a.sin())
        }));
        x += 2.0 * bead;
        if i + 1 < n && reels > 0 {
            for k in 0..reels {
                let c = x + 0.12 * r + (k as f64) * (thin + 0.12 * r) + 0.5 * thin;
                prof.push((neck, c - 0.5 * thin));
                prof.extend((-3..=3).map(|k| f64::from(k) / 3.0).map(|t| (neck + (disc - neck) * (1.0 - 0.45 * t * t), c + 0.5 * thin * t)));
                prof.push((neck, c + 0.5 * thin));
            }
            x += gap;
        }
    }
    prof.push((0.0, x));
    prof.dedup_by(|a, b| (a.0 - b.0).hypot(a.1 - b.1) < 1e-9 * r);
    let mut m = make_revolve(&prof, 32, op_id)?;
    for v in &mut m.verts {
        *v = Vec3::new(v.z - 0.5 * x, v.x, v.y);
    }
    m.surfaces.clear();
    for f in &mut m.faces {
        f.surface = None;
        f.add_tag("beading");
    }
    m.ensure_outward_winding();
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::MeshInvariants;

    fn solid(m: &PolyMesh, what: &str) {
        let inv = MeshInvariants::compute(m);
        assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.signed_volume > 0.0 && inv.components == 1, "{what}: {inv:?}");
        assert!(!crate::boolean::has_self_intersections(m), "{what} crosses itself");
    }

    const LEAF: Acanthus = Acanthus { length: 100.0, width: 60.0, lobes: 4, fingers: 5, curl: 150.0, thick: 3.0 };

    #[test]
    fn leaves_are_solid_at_any_curl() {
        for (lobes, fingers, curl) in [(4, 5, 150.0), (3, 4, 0.0), (6, 3, 220.0), (1, 1, 60.0)] {
            let m = acanthus(&Acanthus { lobes, fingers, curl, ..LEAF }, 1).expect("leaf");
            solid(&m, &format!("{lobes} {fingers} {curl}"));
            let s = m.aabb().size();
            assert!((s.x - 60.0).abs() < 1.5, "as wide as asked: {s:?}");
        }
    }

    #[test]
    fn a_curled_tip_hangs_in_front() {
        let flat = acanthus(&Acanthus { curl: 0.0, ..LEAF }, 1).expect("flat").aabb();
        let rolled = acanthus(&LEAF, 1).expect("rolled").aabb();
        assert!((flat.max.z - 100.0).abs() < 0.5 && rolled.max.z < 85.0);
        assert!(rolled.min.y < flat.min.y - 20.0, "{rolled:?}");
    }

    #[test]
    fn scrolls_are_solid_and_keep_their_size() {
        for (turns, stem) in [(2.5, 40.0), (1.0, 0.0), (4.0, 10.0)] {
            let m = volute(&Volute { r: 30.0, turns, width: None, depth: 8.0, stem }, 1).expect("scroll");
            solid(&m, &format!("{turns} {stem}"));
            let bb = m.aabb();
            assert!(bb.max.x <= 30.0 + 1e-9 && bb.max.x > 29.5 && bb.max.y.abs() < 1e-6 && bb.min.y > -10.5, "{bb:?}");
        }
        assert!(volute(&Volute { r: 30.0, turns: 3.0, width: Some(20.0), depth: 8.0, stem: 0.0 }, 1).is_err());
    }

    #[test]
    fn flowers_and_bands_are_solid() {
        for petals in [3, 6, 12] {
            solid(&rosette(petals, 10.0, 4.0, 1).expect("rosette"), "rosette");
        }
        let band = egg_dart(5, 20.0, 24.0, 8.0, 1).expect("band");
        solid(&band, "egg and dart");
        assert!((band.aabb().size().x - 100.0).abs() < 1e-9);
        for reels in 0..=4 {
            solid(&beading(6, 3.0, reels, 1).expect("beads"), &format!("beading {reels}"));
        }
    }

    #[test]
    fn a_band_starts_as_it_ends() {
        let m = egg_dart(3, 20.0, 24.0, 8.0, 1).expect("band");
        let side = |x: f64| {
            let mut v: Vec<(i64, i64)> = m.verts.iter().filter(|p| (p.x - x).abs() < 1e-9).map(|p| ((p.y * 1e6).round() as i64, (p.z * 1e6).round() as i64)).collect();
            v.sort_unstable();
            v
        };
        assert_eq!(side(-30.0), side(30.0));
    }

    #[test]
    fn wrong_sizes_are_refused() {
        assert!(acanthus(&Acanthus { thick: 20.0, ..LEAF }, 1).is_err());
        assert!(acanthus(&Acanthus { lobes: 0, ..LEAF }, 1).is_err());
        assert!(rosette(2, 1.0, 1.0, 1).is_err() && beading(0, 1.0, 1, 1).is_err() && egg_dart(1, 0.0, 1.0, 1.0, 1).is_err());
    }
}
