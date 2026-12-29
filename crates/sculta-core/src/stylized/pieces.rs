//! Bigger pieces made of blocks, and the two flat ones: outlines and patches.

use super::{add_block, add_timber, dims, new_piece, Block, Dice, Style, KIT_TAG, SOFT_TAG};
use crate::math::Vec3;
use crate::mesh::PolyMesh;
use smallvec::{smallvec, SmallVec};

/// Corners of an outline sharper than this many degrees are cut off.
const SHARP_CORNER: f64 = 50.0;

type Loop = Vec<(f64, f64)>;

fn area(p: &[(f64, f64)]) -> f64 {
    (0..p.len()).map(|i| (p[i], p[(i + 1) % p.len()])).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() * 0.5
}

/// The loop without repeated points, turning left (`ccw`) or right.
fn tidy(points: &[(f64, f64)], ccw: bool) -> Result<Loop, String> {
    if points.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return Err("outline points must be finite".into());
    }
    let mut p = points.to_vec();
    p.dedup_by(|a, b| (a.0 - b.0).hypot(a.1 - b.1) < 1e-7);
    if p.len() > 1 && (p[0].0 - p[p.len() - 1].0).hypot(p[0].1 - p[p.len() - 1].1) < 1e-7 {
        p.pop();
    }
    if p.len() < 3 || area(&p).abs() < 1e-12 {
        return Err("an outline needs 3 points or more that are not on one line".into());
    }
    if (area(&p) > 0.0) != ccw {
        p.reverse();
    }
    Ok(p)
}

/// Cut `c` off each sharp corner that sticks out of the material, which lies left of the loop.
fn cut_corners(p: &[(f64, f64)], c: f64) -> Loop {
    let n = p.len();
    let mut out = Vec::with_capacity(n * 2);
    for i in 0..n {
        let (a, b, d) = (p[(i + n - 1) % n], p[i], p[(i + 1) % n]);
        let (u, v) = ((b.0 - a.0, b.1 - a.1), (d.0 - b.0, d.1 - b.1));
        let turn = (u.0 * v.1 - u.1 * v.0).atan2(u.0 * v.0 + u.1 * v.1).to_degrees();
        let (lu, lv) = (u.0.hypot(u.1), v.0.hypot(v.1));
        if turn < SHARP_CORNER {
            out.push(b);
            continue;
        }
        let k = c.min(0.3 * lu.min(lv));
        out.push((b.0 - u.0 / lu * k, b.1 - u.1 / lu * k));
        out.push((b.0 + v.0 / lv * k, b.1 + v.1 / lv * k));
    }
    out
}

/// Move the loop left, into the material, by up to `c`: less only at the corners where an edge
/// would shrink away, so one short edge does not thin the chamfer everywhere.
fn inset(p: &[(f64, f64)], c: f64) -> Loop {
    let n = p.len();
    let edge = |i: usize| {
        let (a, b) = (p[i % n], p[(i + 1) % n]);
        (b.0 - a.0, b.1 - a.1)
    };
    let left = |e: (f64, f64)| {
        let l = e.0.hypot(e.1);
        (-e.1 / l, e.0 / l)
    };
    let miter: Loop = (0..n)
        .map(|i| {
            let (a, b) = (left(edge(i + n - 1)), left(edge(i)));
            let k = 1.0 / (1.0 + a.0 * b.0 + a.1 * b.1).max(0.4);
            ((a.0 + b.0) * k, (a.1 + b.1) * k)
        })
        .collect();
    let mut share = vec![1.0; n];
    let at = |i: usize, share: &[f64]| (p[i].0 + miter[i].0 * c * share[i], p[i].1 + miter[i].1 * c * share[i]);
    for _ in 0..40 {
        let mut fits = true;
        for i in 0..n {
            let (j, e) = ((i + 1) % n, edge(i));
            let (a, b) = (at(i, &share), at(j, &share));
            if (b.0 - a.0) * e.0 + (b.1 - a.1) * e.1 < 0.25 * (e.0 * e.0 + e.1 * e.1) {
                share[i] *= 0.75;
                share[j] *= 0.75;
                fits = false;
            }
        }
        if fits {
            break;
        }
    }
    (0..n).map(|i| at(i, &share)).collect()
}

/// A flat shape cut out along a side outline of (x, z) points, `thick` across Y and centred on it,
/// with chamfered edges. For blades, guns, signs, brackets and chair sides.
pub fn slab(style: &Style, outline: &[(f64, f64)], holes: &[Vec<(f64, f64)>], thick: f64, chamfer: Option<f64>, mat: &str, op_id: u32) -> Result<PolyMesh, String> {
    dims("thickness", &[thick])?;
    let c = chamfer.unwrap_or(style.chamfer[1]);
    dims("chamfer", &[c])?;
    slab_raw(style, outline, holes, thick.max(style.min_thickness), c, true, mat, op_id)
}

#[expect(clippy::too_many_arguments, reason = "one shape with its few settings, called from here only")]
fn slab_raw(style: &Style, outline: &[(f64, f64)], holes: &[Vec<(f64, f64)>], thick: f64, chamfer: f64, corners: bool, mat: &str, op_id: u32) -> Result<PolyMesh, String> {
    let mut loops = vec![tidy(outline, true)?];
    for h in holes {
        loops.push(tidy(h, false)?);
    }
    let c = chamfer.min(thick * 0.35);
    if corners {
        for l in &mut loops {
            *l = cut_corners(l, c);
        }
    }
    let inner: Vec<Loop> = loops.iter().map(|l| inset(l, c)).collect();
    // The two flat sides, triangulated around the holes; its straight walls give way to chamfers.
    let half = thick * 0.5;
    let flat = crate::curves::make_extrude_2d_with_holes(&inner[0], &inner[1..], -half, half, op_id)?;
    let mut m = new_piece(style, mat)?;
    // Up is +Z, and the shape faces -Y.
    let stand = |x: f64, z: f64, across: f64| Vec3::new(x, -across, z);
    for v in &flat.verts {
        m.add_vert(stand(v.x, v.y, v.z));
    }
    for f in flat.faces.iter().filter(|f| !f.has_tag("side") && !f.has_tag("hole")) {
        m.add_face(f.verts.clone(), op_id, Some(KIT_TAG));
    }
    let mut first = 0;
    for l in &loops {
        let n = l.len();
        let outer = m.verts.len();
        for &(x, z) in l {
            m.add_vert(stand(x, z, -(half - c)));
            m.add_vert(stand(x, z, half - c));
        }
        for i in 0..n {
            let j = (i + 1) % n;
            // Back edge, wall, front edge.
            let ring = |i: usize| [first + 2 * i, outer + 2 * i, outer + 2 * i + 1, first + 2 * i + 1];
            let (a, b) = (ring(i), ring(j));
            for k in 0..3 {
                m.add_face(smallvec![a[k], b[k], b[k + 1], a[k + 1]], op_id, Some(KIT_TAG));
            }
        }
        first += 2 * n;
    }
    Ok(m)
}

/// The outline of a [`patch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchShape {
    /// A ragged island: peeling plaster, moss, a stain.
    Splash,
    /// Flat at the foot and jagged above: mud, snow, a wet edge.
    Skirt,
}

/// A thin hard-edged shape of another colour lying on a wall that faces -Y, `size` = (width, height).
/// A splash is centred, a skirt stands on z = 0.
pub fn patch(style: &Style, size: [f64; 2], shape: PatchShape, points: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("size", &size)?;
    if !(4..=64).contains(&points) {
        return Err("points must be 4 to 64".into());
    }
    let [w, h] = size;
    let mut dice = Dice::new(seed, &[w, h, points as f64]);
    let outline: Loop = match shape {
        PatchShape::Splash => (0..points)
            .map(|i| {
                let a = std::f64::consts::TAU * (i as f64 + dice.range(-0.25, 0.25)) / points as f64;
                let r = 0.5 * dice.range(0.6, 1.0);
                (w * r * a.cos(), h * r * a.sin())
            })
            .collect(),
        PatchShape::Skirt => {
            let mut p = vec![(-w * 0.5, 0.0), (w * 0.5, 0.0)];
            for i in 0..points {
                let x = 0.5 - i as f64 / (points - 1) as f64;
                let nudge = if i == 0 || i + 1 == points { 0.0 } else { dice.range(-0.3, 0.3) / points as f64 };
                p.push((w * (x + nudge), h * if i % 2 == 0 { dice.range(0.35, 0.7) } else { dice.range(0.7, 1.0) }));
            }
            p
        }
    };
    let thick = style.min_thickness * 0.5;
    slab_raw(style, &outline, &[], thick, thick * 0.3, false, mat, op_id)
}

/// Blocks of several materials going into one mesh.
struct Bench<'a> {
    m: PolyMesh,
    style: &'a Style,
    dice: Dice,
    op_id: u32,
}

impl<'a> Bench<'a> {
    fn new(style: &'a Style, mat: &str, seed: u64, of: &[f64], op_id: u32) -> Result<Self, String> {
        Ok(Self { m: new_piece(style, mat)?, style, dice: Dice::new(seed, of), op_id })
    }

    fn mat(&mut self, name: &str) -> Result<u16, String> {
        Ok(self.m.add_material(self.style.need(name)?))
    }

    fn put(&mut self, b: &Block, mat: u16) {
        add_block(&mut self.m, self.style, &mut self.dice, b, mat, self.op_id);
    }

    fn beam(&mut self, a: Vec3, b: Vec3, thick: f64, mat: u16) {
        add_timber(&mut self.m, self.style, &mut self.dice, [a, b], thick, mat, self.op_id);
    }

    fn off(&mut self, by: f64) -> f64 {
        self.dice.range(-by, by)
    }
}

/// A block with small chamfers and whole corners.
fn neat(style: &Style, size: Vec3, at: Vec3) -> Block {
    Block { chamfer: Some(style.chamfer[0]), chips: Some(0.0), ..Block::new(size, at) }
}

/// A round arch of stones facing -Y, foot at z = 0: `size` is the opening, (width, height).
pub fn arch(style: &Style, size: [f64; 2], depth: f64, stones: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let [w, h] = size;
    dims("size and depth", &[w, h, depth])?;
    let foot = h - w * 0.5;
    if foot < 0.0 || !(3..=64).contains(&stones) {
        return Err("the opening must be at least half as high as wide, with 3 to 64 stones".into());
    }
    let mut b = Bench::new(style, mat, seed, &[w, h, depth, stones as f64], op_id)?;
    let ring = (0.13 * style.trim_scale * w).max(style.min_thickness * 2.0);
    let courses = (foot / (ring * 1.6)).round() as usize;
    for side in [-1.0, 1.0] {
        for i in 0..courses {
            let tall = foot / courses as f64;
            let wide = ring * if i == 0 { 1.35 } else { 1.0 + b.off(0.1) };
            let at = Vec3::new(side * (w * 0.5 + wide * 0.5), 0.0, tall * (i as f64 + 0.5));
            b.put(&Block::new(Vec3::new(wide, depth * if i == 0 { 1.12 } else { 1.0 }, tall * 0.99), at), 0);
        }
    }
    let middle = (stones - 1) as f64 * 0.5;
    for i in 0..stones {
        let a = std::f64::consts::PI * (i as f64 + 0.5) / stones as f64;
        let key = (i as f64 - middle).abs() < 0.1;
        let tall = ring * if key { 1.3 } else { 1.0 + b.off(0.08) };
        let r = w * 0.5 + tall * 0.5;
        let long = 2.0 * (w * 0.5 + ring * 0.5) * (std::f64::consts::PI / stones as f64 * 0.5).tan();
        let block = Block::new(Vec3::new(long * 0.94, depth * if key { 1.1 } else { 1.0 }, tall), Vec3::new(r * a.cos(), 0.0, foot + r * a.sin()))
            .turned(0.0, 90.0 - a.to_degrees(), 0.0)
            .tapered(1.12, 1.0);
        b.put(&block, 0);
    }
    Ok(b.m)
}

/// A window in a wall that faces -Y with its face at y = 0. `size` is the pane; its middle is at z = 0.
pub fn window(style: &Style, size: [f64; 2], shutters: bool, mats: [&str; 3], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let [w, h] = size;
    dims("size", &size)?;
    let mut b = Bench::new(style, mats[0], seed, &size, op_id)?;
    let (pane, shut) = (b.mat(mats[1])?, if shutters { b.mat(mats[2])? } else { 0 });
    let t = (0.085 * style.trim_scale * w.max(h)).max(style.min_thickness);
    let at = |x: f64, y: f64, z: f64| Vec3::new(x, y, z);
    b.put(&Block { wobble: Some(0.0), ..neat(style, at(w, t * 0.6, h), at(0.0, -t * 0.1, 0.0)) }, pane);
    for side in [-1.0, 1.0] {
        b.put(&Block::new(at(t, t * 1.3, h + t), at(side * (w + t) * 0.5, -t * 0.25, 0.0)), 0);
    }
    b.put(&Block::new(at(w + t * 2.4, t * 1.5, t), at(0.0, -t * 0.35, (h + t) * 0.5)), 0);
    b.put(&Block::new(at(w + t * 3.2, t * 2.0, t * 1.1), at(0.0, -t * 0.55, -(h + t) * 0.5)), 0);
    b.put(&neat(style, at(t * 0.4, t * 0.7, h), at(0.0, -t * 0.2, 0.0)), 0);
    b.put(&neat(style, at(w, t * 0.6, t * 0.4), at(0.0, -t * 0.2, h * 0.08)), 0);
    if shutters {
        for side in [-1.0, 1.0] {
            let turn = side * (b.off(5.0) - 12.0);
            let leaf = w * 0.5;
            for k in [-0.5, 0.5] {
                let x = side * (w * 0.5 + t * 1.1 + leaf * (0.5 + 0.5 * k * side));
                let y = -t * 0.35 - (x.abs() - w * 0.5 - t) * turn.to_radians().sin().abs();
                let block = neat(style, at(leaf * 0.47, t * 0.45, h * (1.0 + b.off(0.02))), at(x, y, 0.0)).turned(0.0, b.off(1.5), turn);
                b.put(&block, shut);
            }
        }
    }
    Ok(b.m)
}

/// A plank door with frame, straps and knob in a wall that faces -Y with its face at y = 0. `size` is
/// the leaf, foot at z = 0.
pub fn door(style: &Style, size: [f64; 2], mats: [&str; 3], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let [w, h] = size;
    dims("size", &size)?;
    let mut b = Bench::new(style, mats[0], seed, &size, op_id)?;
    let (frame, metal) = (b.mat(mats[1])?, b.mat(mats[2])?);
    let t = (0.095 * style.trim_scale * w).max(style.min_thickness);
    let at = |x: f64, y: f64, z: f64| Vec3::new(x, y, z);
    let planks = 4;
    for i in 0..planks {
        let pw = w / planks as f64;
        let tall = h * (0.985 + b.off(0.012));
        let deep = t * (0.8 + b.off(0.1));
        b.put(&neat(style, at(pw * 0.95, deep, tall), at(-w * 0.5 + pw * (i as f64 + 0.5), -t * 0.2, tall * 0.5)), 0);
    }
    for side in [-1.0, 1.0] {
        let x = side * (w + t) * 0.5;
        b.beam(at(x, -t * 0.4, 0.0), at(x, -t * 0.4, h + t * 0.3), t * 1.15, frame);
    }
    let tilt = b.off(1.5);
    b.put(&Block::new(at(w + t * 3.2, t * 1.8, t * 1.25), at(0.0, -t * 0.55, h + t * 0.55)).turned(0.0, tilt, 0.0), frame);
    for z in [0.24, 0.78] {
        b.put(&neat(style, at(w * 0.72, t * 0.35, h * 0.065), at(-w * 0.12, -t * 0.72, h * z)), metal);
    }
    b.put(&neat(style, at(w * 0.1, t * 0.7, w * 0.1), at(w * 0.33, -t * 0.8, h * 0.5)), metal);
    Ok(b.m)
}

/// Steps rising towards +Y, `size` = (width, depth, height), centred, foot at z = 0.
pub fn stairs(style: &Style, size: Vec3, n: usize, mat: &str, seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("size", &size.to_array())?;
    if !(1..=128).contains(&n) {
        return Err("n must be 1 to 128".into());
    }
    let mut b = Bench::new(style, mat, seed, &[size.x, size.y, size.z, n as f64], op_id)?;
    let (tread, rise) = (size.y / n as f64, size.z / n as f64);
    for i in 0..n {
        let deep = size.y - tread * i as f64;
        let wide = size.x * (1.0 + b.off(0.02));
        let at = Vec3::new(b.off(0.01) * size.x, (size.y - deep) * 0.5, rise * (i as f64 + 0.5));
        b.put(&Block::new(Vec3::new(wide, deep, rise * 1.02), at), 0);
    }
    Ok(b.m)
}

/// A spoked wheel around the origin, its axle along Y.
pub fn wheel(style: &Style, radius: f64, width: f64, spokes: usize, mats: [&str; 3], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    dims("radius and width", &[radius, width])?;
    if !(3..=32).contains(&spokes) {
        return Err("spokes must be 3 to 32".into());
    }
    let mut b = Bench::new(style, mats[0], seed, &[radius, width, spokes as f64], op_id)?;
    let (spoke, hub) = (b.mat(mats[1])?, b.mat(mats[2])?);
    let rim = (0.13 * style.trim_scale * radius).max(style.min_thickness);
    let felloes = spokes.max(8);
    let turn = std::f64::consts::TAU / felloes as f64;
    let long = 2.0 * (radius - rim * 0.5) * (turn * 0.5).tan();
    for i in 0..felloes {
        let a = turn * (i as f64 + 0.5);
        let r = radius - rim * 0.5;
        let block = Block::new(Vec3::new(long, width, rim), Vec3::new(r * a.cos(), 0.0, r * a.sin())).turned(0.0, 90.0 - a.to_degrees(), 0.0).tapered(1.08, 1.0);
        b.put(&block, 0);
    }
    for i in 0..spokes {
        let a = std::f64::consts::TAU * i as f64 / spokes as f64;
        let on = |r: f64| Vec3::new(r * a.cos(), 0.0, r * a.sin());
        b.beam(on(radius * 0.1), on(radius - rim * 0.6), (rim * 0.7).max(style.min_thickness), spoke);
    }
    for (r, w) in [(0.2, 1.3), (0.11, 1.75)] {
        b.put(&Block { chips: Some(0.0), ..Block::new(Vec3::new(radius * r * 1.7, width * w, radius * r * 1.7), Vec3::ZERO).turned(0.0, 45.0 * r * 5.0, 0.0) }, hub);
    }
    Ok(b.m)
}

/// A rail fence along X, `size` = (length, height), centred, foot at z = 0.
pub fn fence(style: &Style, size: [f64; 2], mats: [&str; 2], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let [l, h] = size;
    dims("size", &size)?;
    let gaps = ((l / (h * 1.35)).round() as usize).clamp(1, 256);
    let mut b = Bench::new(style, mats[0], seed, &size, op_id)?;
    let rail = b.mat(mats[1])?;
    let t = 0.11 * style.trim_scale * h;
    let post = |i: usize| -l * 0.5 + l * i as f64 / gaps as f64;
    for i in 0..=gaps {
        let tall = h * (1.0 + b.off(0.07));
        let block = Block::new(Vec3::new(t, t, tall), Vec3::new(post(i), 0.0, tall * 0.5)).turned(b.off(3.0), b.off(4.0), b.off(8.0)).tapered(0.85, 0.85);
        b.put(&block, 0);
    }
    for i in 0..gaps {
        for z in [0.42, 0.78] {
            let long = l / gaps as f64 + t * 1.5;
            let at = Vec3::new((post(i) + post(i + 1)) * 0.5, -t * 0.55, h * (z + b.off(0.02)));
            let block = Block { chamfer: Some(style.chamfer[0]), ..Block::new(Vec3::new(long, t * 0.45, t * 0.95), at) }.turned(0.0, b.off(2.5), 0.0);
            b.put(&block, rail);
        }
    }
    Ok(b.m)
}

/// Cloth hung by its four corners at z = 0, `size` = (across, deep): an awning, a tent side, a sheet.
#[derive(Debug, Clone, Copy)]
pub struct Cloth {
    pub size: [f64; 2],
    /// How far the middle hangs.
    pub sag: f64,
    /// Height of the ragged edge hanging down in front (-Y); 0 for none.
    pub hem: f64,
    /// Stripes across; 1 is one colour.
    pub stripes: usize,
}

pub fn cloth(style: &Style, c: &Cloth, mats: [&str; 2], seed: u64, op_id: u32) -> Result<PolyMesh, String> {
    let [w, d] = c.size;
    dims("size", &c.size)?;
    if !(0.0..=1e5).contains(&c.sag) || !(0.0..=1e5).contains(&c.hem) || !(1..=64).contains(&c.stripes) {
        return Err("sag and hem must be 0 or more, and stripes 1 to 64".into());
    }
    let mut b = Bench::new(style, mats[0], seed, &[w, d, c.sag, c.hem], op_id)?;
    let other = if c.stripes > 1 { b.mat(mats[1])? } else { 0 };
    let per = 6_usize.div_ceil(c.stripes);
    let nx = per * c.stripes;
    let ny = 4;
    let rows = ny + 1 + usize::from(c.hem > 0.0);
    let thick = style.min_thickness * 0.5;
    // Row 0 is the lower edge in front, then front to back.
    let hem_rows = rows - ny - 1;
    for under in [false, true] {
        for j in 0..rows {
            for i in 0..=nx {
                let u = 2.0 * i as f64 / nx as f64 - 1.0;
                let k = j.saturating_sub(hem_rows);
                let v = 2.0 * k as f64 / ny as f64 - 1.0;
                let rim = i == 0 || i == nx || k == 0 || k == ny;
                let mut mixed = Dice::new(seed, &[u, v, w, d]);
                let fold = if rim { 0.0 } else { mixed.range(-0.12, 0.12) * c.sag };
                let mut p = Vec3::new(u * w * 0.5, v * d * 0.5, fold - c.sag * (0.55 * (1.0 - u * u) + 0.45 * (1.0 - v * v)));
                let hanging = j < hem_rows;
                if hanging {
                    p.z -= c.hem * if i % 2 == 0 { 1.0 } else { 0.72 };
                    p.y -= 0.12 * c.hem;
                }
                if under {
                    p += match (hanging, j == hem_rows && hem_rows > 0) {
                        (true, _) => Vec3::new(0.0, thick, 0.0),
                        (_, true) => Vec3::new(0.0, thick, -thick),
                        _ => Vec3::new(0.0, 0.0, -thick),
                    };
                }
                b.m.add_vert(p);
            }
        }
    }
    let at = |i: usize, j: usize, under: usize| under * rows * (nx + 1) + j * (nx + 1) + i;
    let mut face = |v: [usize; 4], i: usize| {
        let f = b.m.faces.len();
        b.m.add_face(SmallVec::from_slice(&v), op_id, Some(KIT_TAG));
        b.m.faces[f].add_tag(SOFT_TAG);
        b.m.faces[f].mat_id = if (i / per) % 2 == 1 { other } else { 0 };
    };
    for j in 0..rows - 1 {
        for i in 0..nx {
            face([at(i, j, 0), at(i + 1, j, 0), at(i + 1, j + 1, 0), at(i, j + 1, 0)], i);
            face([at(i, j, 1), at(i, j + 1, 1), at(i + 1, j + 1, 1), at(i + 1, j, 1)], i);
        }
        face([at(0, j, 0), at(0, j + 1, 0), at(0, j + 1, 1), at(0, j, 1)], 0);
        face([at(nx, j, 0), at(nx, j, 1), at(nx, j + 1, 1), at(nx, j + 1, 0)], nx - 1);
    }
    for i in 0..nx {
        face([at(i, 0, 0), at(i, 0, 1), at(i + 1, 0, 1), at(i + 1, 0, 0)], i);
        face([at(i, rows - 1, 0), at(i + 1, rows - 1, 0), at(i + 1, rows - 1, 1), at(i, rows - 1, 1)], i);
    }
    Ok(b.m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::MeshInvariants;

    fn village() -> Style {
        Style::named("village").expect("built-in style")
    }

    fn solid(what: &str, m: Result<PolyMesh, String>) -> PolyMesh {
        let m = m.unwrap_or_else(|e| panic!("{what}: {e}"));
        let inv = MeshInvariants::compute(&m);
        assert!(inv.watertight && inv.consistent_winding && inv.signed_volume > 0.0 && inv.degenerate_faces == 0, "{what}: {inv:?}");
        m
    }

    #[test]
    fn every_piece_is_closed_and_faces_out() {
        let s = village();
        let cloths = [(0.0, 1), (0.25, 5)].map(|(hem, stripes)| Cloth { size: [2.0, 1.4], sag: 0.2, hem, stripes });
        for seed in 0..20 {
            solid("arch", arch(&s, [1.2, 2.0], 0.4, 9, "stone", seed, 1));
            solid("window", window(&s, [0.6, 0.7], true, ["wood", "glass_dark", "wood_dark"], seed, 1));
            solid("door", door(&s, [0.8, 1.6], ["wood_dark", "wood", "iron"], seed, 1));
            solid("stairs", stairs(&s, Vec3::new(1.0, 1.2, 0.9), 5, "stone", seed, 1));
            solid("wheel", wheel(&s, 0.5, 0.12, 8, ["wood_dark", "wood", "iron"], seed, 1));
            solid("fence", fence(&s, [4.0, 1.0], ["wood_dark", "wood"], seed, 1));
            solid("splash", patch(&s, [0.8, 0.6], PatchShape::Splash, 9, "stone", seed, 1));
            solid("skirt", patch(&s, [1.8, 0.4], PatchShape::Skirt, 9, "stone", seed, 1));
            for c in &cloths {
                solid("cloth", cloth(&s, c, ["cloth", "plaster"], seed, 1));
            }
        }
    }

    #[test]
    fn a_short_edge_does_not_thin_the_chamfer_elsewhere() {
        let s = village();
        // A long bar with one tiny notch step at its end.
        let bar = [(0.0, 0.0), (2.0, 0.0), (2.0, 0.40), (1.99, 0.41), (0.0, 0.41)];
        let m = solid("bar", slab(&s, &bar, &[], 0.3, Some(0.06), "wood", 1));
        let front = |x: f64| m.verts.iter().filter(|v| v.y < -0.149 && (v.x - x).abs() < 0.13).map(|v| v.z).fold(f64::INFINITY, f64::min);
        assert!((front(0.0) - 0.06).abs() < 0.02, "{}", front(0.0));
    }

    #[test]
    fn slabs_take_holes_and_either_direction() {
        let s = village();
        let ring = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let hole = vec![(0.3, 0.3), (0.7, 0.3), (0.7, 0.7), (0.3, 0.7)];
        let back: Vec<_> = ring.iter().rev().copied().collect();
        for outline in [&ring[..], &back[..]] {
            let m = solid("ring", slab(&s, outline, std::slice::from_ref(&hole), 0.2, None, "wood", 1));
            assert_eq!(MeshInvariants::compute(&m).genus, 1);
            assert!(s.check(&m).is_empty(), "{:?}", s.check(&m));
        }
        assert!(slab(&s, &ring[..2], &[], 0.2, None, "wood", 1).is_err());
    }
}
