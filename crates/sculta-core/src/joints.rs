//! Joints for printed parts: cut a part in two with pins that line the halves up, and a ball that
//! clicks into a socket.

use crate::boolean::{boolean_op, BoolOp};
use crate::math::{Aabb, Vec3};
use crate::mesh::PolyMesh;
use crate::primitives::{make_box, make_cylinder, make_revolve};
use crate::remesh::{bisect_with_studs, Stud};
use crate::sdf::{mesh_field, Grid};

/// Tag on the faces a [`snap_socket`] leaves in the part it is cut from.
pub const SOCKET_TAG: &str = "snap_socket";
/// Most pins one split places.
pub const MAX_PINS: usize = 24;

/// How [`split`] cuts and pins a part. Sizes left out follow from the part.
#[derive(Debug, Clone, Copy)]
pub struct SplitOpts {
    /// 0, 1 or 2 for a cut across x, y or z.
    pub axis: usize,
    /// Where on the axis; the middle of the part when missing.
    pub at: Option<f64>,
    pub pins: usize,
    pub pin_r: Option<f64>,
    /// How far a pin stands out of its half.
    pub pin_h: Option<f64>,
    /// Gap around a pin, and at its end.
    pub clearance: Option<f64>,
    /// Least material left around a hole.
    pub wall: Option<f64>,
}

/// The two halves, low side first, and where the pins stand.
pub struct Halves {
    pub low: PolyMesh,
    pub high: PolyMesh,
    pub pins: Vec<Vec3>,
    pub pin_r: f64,
}

/// Turn `p` so that its z becomes `axis` (a rotation, so nothing is mirrored).
fn onto_axis(p: Vec3, axis: usize) -> Vec3 {
    match axis {
        0 => Vec3::new(p.z, p.x, p.y),
        1 => Vec3::new(p.y, p.z, p.x),
        _ => p,
    }
}

fn along(p: Vec3, axis: usize) -> f64 {
    [p.x, p.y, p.z][axis]
}

/// Cut a closed `mesh` across an axis. The low half gets pins and the high half holes, placed inside
/// solid material and as far apart as they go.
pub fn split(mesh: &PolyMesh, o: &SplitOpts, op_id: u32) -> Result<Halves, String> {
    let normal = onto_axis(Vec3::Z, o.axis);
    let bb = mesh.aabb();
    let (lo, hi) = (along(bb.min, o.axis), along(bb.max, o.axis));
    let at = o.at.unwrap_or(0.5 * (lo + hi));
    let axis_name = ["x", "y", "z"][o.axis];
    if !(at > lo && at < hi) {
        return Err(format!("the cut at {axis_name}={at} misses the part ({lo:.4} to {hi:.4})"));
    }
    for (name, v) in [("pin_r", o.pin_r), ("pin_h", o.pin_h)] {
        if v.is_some_and(|v| !v.is_finite() || v <= 0.0) {
            return Err(format!("{name} must be above 0"));
        }
    }
    for (name, v) in [("clearance", o.clearance), ("wall", o.wall)] {
        if v.is_some_and(|v| !v.is_finite() || v < 0.0) {
            return Err(format!("{name} must be 0 or more"));
        }
    }
    if o.pins > MAX_PINS {
        return Err(format!("pins can be 0 to {MAX_PINS} (got {})", o.pins));
    }
    let pin_r = o.pin_r.unwrap_or(0.02 * bb.size().len());
    let gap = o.clearance.unwrap_or(0.05 * pin_r);
    let pin_h = o.pin_h.unwrap_or(2.5 * pin_r);
    let wall = o.wall.unwrap_or(0.5 * pin_r);
    let pins = if o.pins == 0 {
        Vec::new()
    } else {
        pin_places(mesh, o, at, pin_r + gap + wall, 0.5 * pin_r, pin_h + gap + wall)?
    };
    let tip = (0.25 * pin_r).min(0.5 * pin_h);
    let half = |dir: Vec3, offset: f64, r: f64, reach: f64, chamfer: f64| -> Result<PolyMesh, String> {
        let studs: Vec<Stud> = pins.iter().map(|&center| Stud { center, r, reach, chamfer }).collect();
        match bisect_with_studs(mesh, dir, offset, &studs, op_id) {
            Some(m) if !m.faces.is_empty() => Ok(m),
            _ => Err(format!("the cut at {axis_name}={at} does not give two closed halves; the part must be closed, and moving the cut a little can help")),
        }
    };
    let low = half(normal, at, pin_r, pin_h, tip)?;
    let high = half(-normal, -at, pin_r + gap, -(pin_h + gap), 0.0)?;
    Ok(Halves { low, high, pins, pin_r })
}

/// Points on the cut with at least `need` of solid around the whole pin, spread out.
fn pin_places(mesh: &PolyMesh, o: &SplitOpts, at: f64, need: f64, below: f64, above: f64) -> Result<Vec<Vec3>, String> {
    let axis = o.axis;
    // Only the slab the pins stand in matters.
    let mut slab = mesh.aabb();
    let set = |p: &mut Vec3, v: f64| match axis {
        0 => p.x = v,
        1 => p.y = v,
        _ => p.z = v,
    };
    set(&mut slab.min, at - below);
    set(&mut slab.max, at + above);
    let grid = Grid::around(&slab, (need / 4.0).min(below), 0.0);
    // Look a little further than needed, to say how big a pin would fit.
    let field = mesh_field(&near(mesh, &slab, 2.0 * need), &grid, 2.0 * need).d;
    let dims = [grid.nx, grid.ny, grid.nz];
    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
    let node = |i: usize, j: usize, k: usize| {
        let mut c = [0usize; 3];
        (c[u], c[v], c[axis]) = (i, j, k);
        c
    };
    let mut open: Vec<(Vec3, f64)> = Vec::new();
    let mut best = 0f64;
    for j in 0..dims[v] {
        for i in 0..dims[u] {
            let mut room = f64::INFINITY;
            let mut spot = Vec3::ZERO;
            for k in 0..dims[axis] {
                let [x, y, z] = node(i, j, k);
                spot = grid.pos(x, y, z);
                let h = along(spot, axis);
                if h < at - below - 1e-9 || h > at + above + 1e-9 {
                    continue;
                }
                room = room.min(-f64::from(field[grid.idx(x, y, z)]));
            }
            // Between two nodes the wall can be closer than at either.
            let room = room - 0.25 * grid.h;
            if room.is_finite() {
                best = best.max(room);
                if room >= need {
                    set(&mut spot, at);
                    open.push((spot, room));
                }
            }
        }
    }
    let count = o.pins;
    let no_room = |found: usize| {
        format!(
            "only {found} of {count} pins fit: each needs {need:.4} of solid around it (pin_r + clearance + wall), and the most there is on this cut is {best:.4}. Use fewer or thinner pins, a shorter pin_h, or another place for the cut"
        )
    };
    let middle = open.iter().fold(Vec3::ZERO, |s, p| s + p.0) / open.len().max(1) as f64;
    let mut picked: Vec<Vec3> = Vec::new();
    while picked.len() < count {
        // The spot furthest from the pins there are; the first one furthest from the middle. A single
        // pin goes where there is most room.
        let score = |p: &(Vec3, f64)| {
            if count == 1 {
                p.1
            } else if picked.is_empty() {
                (p.0 - middle).len()
            } else {
                picked.iter().map(|q| (p.0 - *q).len()).fold(f64::INFINITY, f64::min)
            }
        };
        let Some(next) = open.iter().max_by(|a, b| score(a).total_cmp(&score(b))) else {
            return Err(no_room(picked.len()));
        };
        if !picked.is_empty() && score(next) < 2.0 * need {
            return Err(no_room(picked.len()));
        }
        picked.push(next.0);
    }
    Ok(picked)
}

/// The mesh with its far faces kept only where a ray along x needs them for the inside test.
fn near(mesh: &PolyMesh, slab: &Aabb, band: f64) -> PolyMesh {
    let mut out = PolyMesh::new();
    out.verts = mesh.verts.clone();
    for f in &mesh.faces {
        let (mut lo, mut hi) = (Vec3::splat(f64::INFINITY), Vec3::splat(f64::NEG_INFINITY));
        for &v in &f.verts {
            lo = lo.min(mesh.verts[v]);
            hi = hi.max(mesh.verts[v]);
        }
        if lo.y <= slab.max.y + band && hi.y >= slab.min.y - band && lo.z <= slab.max.z + band && hi.z >= slab.min.z - band {
            out.faces.push(f.clone());
        }
    }
    out
}

/// Sizes of a snap joint. The ball and the socket made from the same numbers fit each other when
/// both are put in the same place: `z = 0` is where the two parts meet and +z points into the
/// part with the socket.
#[derive(Debug, Clone, Copy)]
pub struct Snap {
    /// Radius of the ball.
    pub r: f64,
    /// From the meeting face to the middle of the ball.
    pub neck: f64,
    pub neck_r: f64,
    /// Width of the slot that lets the ball squeeze; 0 for none.
    pub slot: f64,
    /// Gap around the ball.
    pub clearance: f64,
    /// How much narrower the mouth is than the ball, on each side: the click.
    pub lip: f64,
}

impl Snap {
    /// Usual proportions for a ball of radius `r`.
    pub fn new(r: f64) -> Self {
        Self { r, neck: 1.6 * r, neck_r: 0.7 * r, slot: 0.4 * r, clearance: 0.04 * r, lip: 0.09 * r }
    }

    fn mouth(&self) -> f64 {
        self.r - self.lip
    }

    fn check(&self) -> Result<(), String> {
        let Self { r, neck, neck_r, slot, clearance, lip } = *self;
        if [r, neck, neck_r].iter().any(|v| !v.is_finite() || *v <= 0.0) {
            return Err("r, neck and neck_r must be above 0".into());
        }
        if [slot, clearance, lip].iter().any(|v| !v.is_finite() || *v < 0.0) {
            return Err("slot, clearance and lip must be 0 or more".into());
        }
        if neck < 0.8 * r {
            return Err(format!("neck={neck} puts the ball inside its own part; use at least {:.4}", 0.8 * r));
        }
        if neck_r + clearance > self.mouth() {
            return Err(format!(
                "the neck ({neck_r} + clearance {clearance}) does not pass through the mouth ({:.4}); use a thinner neck_r or a smaller lip",
                self.mouth()
            ));
        }
        if slot > 1.2 * neck_r {
            return Err(format!("slot={slot} leaves no neck to bend; use at most {:.4}", 1.2 * neck_r));
        }
        Ok(())
    }
}

const SNAP_SIDES: usize = 48;

/// Points on a circle around `(0, z)`, from angle `a` to `b` measured from straight down, as (r, z).
fn arc(r: f64, z: f64, a: f64, b: f64) -> impl Iterator<Item = (f64, f64)> {
    (0..=16).map(move |i| a + (b - a) * f64::from(i) / 16.0).map(move |t| (r * t.sin(), z - r * t.cos()))
}

/// The ball on its neck, from `z = 0` up, with a flat on top and a slot along x.
pub fn snap_ball(s: &Snap, op_id: u32) -> Result<PolyMesh, String> {
    s.check()?;
    let from = (s.neck_r / s.r).min(1.0).asin();
    let flat = 2.65; // Angle where the top is cut flat: it prints without a point.
    let mut prof = vec![(0.0, 0.0), (s.neck_r, 0.0)];
    prof.extend(arc(s.r, s.neck, from, flat));
    prof.push((0.0, s.neck - s.r * f64::cos(flat)));
    let ball = make_revolve(&prof, SNAP_SIDES, op_id)?;
    if s.slot <= 0.0 {
        return Ok(ball);
    }
    // Down past the widest part of the ball and into the neck, so both sides can bend.
    let bottom = (s.neck - 1.1 * s.r).max(0.25 * s.neck);
    let top = s.neck + 2.0 * s.r;
    let mut cut = make_box(4.0 * s.r, s.slot, top - bottom, op_id);
    cut.translate(Vec3::new(0.0, 0.0, 0.5 * (top + bottom)));
    boolean_op(&ball, &cut, BoolOp::Difference, None, op_id)
}

/// The shape to cut from the other part: the hollow for the ball, the mouth and a lead-in cone.
pub fn snap_socket(s: &Snap, op_id: u32) -> Result<PolyMesh, String> {
    s.check()?;
    let hollow = s.r + s.clearance;
    let mouth = s.mouth().min(hollow);
    let from = (mouth / hollow).min(1.0).asin();
    let lead = (s.lip + s.clearance).max(0.08 * s.r);
    let start = s.neck - hollow * from.cos();
    if start < lead {
        return Err(format!(
            "neck={} is too short: the lip of the socket would be cut away; use at least {:.4}",
            s.neck,
            s.neck + lead - start
        ));
    }
    // Starts below z = 0, so no skin is left over the mouth.
    let below = 0.5 * s.r;
    let mut prof = vec![(0.0, -below), (mouth + lead + below, -below), (mouth, lead)];
    prof.extend(arc(hollow, s.neck, from, std::f64::consts::PI));
    let last = prof.len() - 1;
    prof[last].0 = 0.0;
    if start - lead < 1e-6 * s.r {
        prof.remove(2);
    }
    let mut m = make_revolve(&prof, SNAP_SIDES, op_id)?;
    for f in &mut m.faces {
        f.add_tag(SOCKET_TAG);
    }
    Ok(m)
}

/// A plate to print before the whole set: one ball and three sockets, with `step` less, the same and
/// `step` more clearance. One, two and three notches mark them.
pub fn snap_test(s: &Snap, step: f64, op_id: u32) -> Result<PolyMesh, String> {
    if !step.is_finite() || step <= 0.0 || step > s.clearance + 1e-12 {
        return Err(format!("step must be above 0 and at most the clearance ({})", s.clearance));
    }
    let wall = 0.6 * s.r;
    let cell = 2.0 * (s.r + s.clearance + step + wall);
    let tall = s.neck + s.r + s.clearance + step + wall;
    let mut block = make_box(3.0 * cell, cell, tall, op_id);
    block.translate(Vec3::new(0.0, 0.0, 0.5 * tall));
    for i in 0..3 {
        let x = (f64::from(i) - 1.0) * cell;
        let size = Snap { clearance: s.clearance + (f64::from(i) - 1.0) * step, ..*s };
        // The sockets open upwards.
        let mut tool = snap_socket(&size, op_id)?;
        for v in &mut tool.verts {
            *v = Vec3::new(v.x + x, -v.y, tall - v.z);
        }
        tool.surfaces.clear();
        for f in &mut tool.faces {
            f.surface = None;
        }
        block = boolean_op(&block, &tool, BoolOp::Difference, None, op_id)?;
        for k in 0..=i {
            let w = 0.1 * cell;
            let mut notch = make_box(w, w, 0.6 * tall, op_id);
            notch.translate(Vec3::new(x + (f64::from(k) - 0.5 * f64::from(i)) * 2.0 * w, -0.5 * cell, 0.5 * tall));
            block = boolean_op(&block, &notch, BoolOp::Difference, None, op_id)?;
        }
    }
    let foot_h = 0.6 * s.r;
    let mut foot = make_box(cell, cell, foot_h, op_id);
    foot.translate(Vec3::new(0.0, 0.0, 0.5 * foot_h));
    let mut ball = snap_ball(s, op_id)?;
    // Sunk into the foot by nothing but the neck's first bit, so the joint keeps its length.
    let sink = 0.2 * foot_h;
    let mut stem = make_cylinder(s.neck_r, 2.0 * sink, SNAP_SIDES, op_id);
    stem.translate(Vec3::new(0.0, 0.0, foot_h));
    foot = boolean_op(&foot, &stem, BoolOp::Union, None, op_id)?;
    ball.translate(Vec3::new(0.0, 0.0, foot_h));
    foot = boolean_op(&foot, &ball, BoolOp::Union, None, op_id)?;
    foot.translate(Vec3::new(0.0, -1.3 * cell, 0.0));
    block.append_mesh(&foot);
    Ok(block)
}

/// The thinnest wall behind the socket faces of `mesh`, where it is thinner than `limit`.
pub fn thin_socket_wall(mesh: &PolyMesh, limit: f64) -> Option<(f64, Vec3)> {
    let sockets: Vec<usize> = (0..mesh.faces.len()).filter(|&f| mesh.faces[f].has_tag(SOCKET_TAG)).collect();
    let mut around = Aabb::empty();
    for &f in &sockets {
        for &v in &mesh.faces[f].verts {
            around.include(mesh.verts[v]);
        }
    }
    if sockets.is_empty() {
        return None;
    }
    let mut tris: Vec<[Vec3; 3]> = Vec::new();
    for fi in 0..mesh.faces.len() {
        for t in mesh.triangulate_face(fi) {
            let t = t.map(|v| mesh.verts[v]);
            let mut b = Aabb::empty();
            t.iter().for_each(|&p| b.include(p));
            if b.overlaps(&around, limit) {
                tris.push(t);
            }
        }
    }
    let mut thin: Option<(f64, Vec3)> = None;
    for f in sockets {
        let (p, n) = (mesh.face_centroid(f), mesh.face_normal(f));
        // Into the material, away from the hollow.
        let dir = -n;
        for [a, b, c] in &tris {
            let (e1, e2) = (*b - *a, *c - *a);
            let q = dir.cross(e2);
            let det = e1.dot(q);
            if det.abs() < 1e-18 {
                continue;
            }
            let s = p - *a;
            let u = s.dot(q) / det;
            let r = s.cross(e1);
            let v = dir.dot(r) / det;
            let t = e2.dot(r) / det;
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t > 1e-6 * limit && t < thin.map_or(limit, |w| w.0) {
                thin = Some((t, p));
            }
        }
    }
    thin
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::MeshInvariants;

    fn solid(m: &PolyMesh, what: &str) {
        let inv = MeshInvariants::compute(m);
        assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.signed_volume > 0.0, "{what}: {inv:?}");
        assert!(!crate::boolean::has_self_intersections(m), "{what} crosses itself");
    }

    fn overlap(a: &PolyMesh, b: &PolyMesh) -> f64 {
        boolean_op(a, b, BoolOp::Intersect, None, 1).map_or(0.0, |m| m.signed_volume())
    }

    fn opts(axis: usize, pins: usize) -> SplitOpts {
        SplitOpts { axis, at: None, pins, pin_r: Some(0.1), pin_h: Some(0.3), clearance: Some(0.02), wall: Some(0.05) }
    }

    #[test]
    fn halves_fit_together_on_every_axis() {
        let m = make_box(3.0, 2.0, 4.0, 1);
        for axis in 0..3 {
            let h = split(&m, &opts(axis, 4), 1).expect("splits");
            solid(&h.low, "low");
            solid(&h.high, "high");
            assert_eq!(h.pins.len(), 4);
            assert!(overlap(&h.low, &h.high) < 1e-9, "axis {axis}");
            let pin = 0.1f64.powi(2) * std::f64::consts::PI;
            let added = h.low.signed_volume() + h.high.signed_volume() - 24.0;
            // Four pins of 0.3 and four holes of 0.32, a little wider.
            assert!(added.abs() < 4.0 * 0.32 * pin, "axis {axis}: {added}");
            assert!((along(h.low.aabb().max, axis) - along(m.aabb().center(), axis) - 0.3).abs() < 1e-9);
        }
    }

    #[test]
    fn pins_stay_out_of_a_bore() {
        let ring = make_revolve(&[(1.0, 0.0), (2.0, 0.0), (2.0, 3.0), (1.0, 3.0), (1.0, 0.0)], 64, 1).expect("ring");
        let h = split(&ring, &opts(0, 4), 1).expect("splits");
        solid(&h.low, "low");
        solid(&h.high, "high");
        for p in &h.pins {
            assert!(p.y.abs() > 1.15 && p.y.abs() < 1.85 && p.z > 0.15 && p.z < 2.85, "{p:?}");
        }
        assert!(h.pins.iter().any(|p| p.y > 0.0) && h.pins.iter().any(|p| p.y < 0.0), "{:?}", h.pins);
        assert!(overlap(&h.low, &h.high) < 1e-9);
    }

    #[test]
    fn says_when_pins_do_not_fit() {
        let thin = make_box(3.0, 0.2, 3.0, 1);
        let e = split(&thin, &opts(0, 2), 1).err().expect("no room");
        assert!(e.contains("only 0 of 2 pins fit"), "{e}");
        assert!(split(&thin, &opts(0, 0), 1).is_ok(), "a plain cut needs no room");
    }

    #[test]
    fn ball_and_socket_clear_each_other_and_hold() {
        let s = Snap::new(5.0);
        let ball = snap_ball(&s, 1).expect("ball");
        let tool = snap_socket(&s, 1).expect("socket");
        solid(&ball, "ball");
        solid(&tool, "tool");
        let mut block = make_box(20.0, 20.0, 20.0, 1);
        block.translate(Vec3::new(0.0, 0.0, 10.0));
        let body = boolean_op(&block, &tool, BoolOp::Difference, None, 1).expect("cut");
        solid(&body, "body");
        assert!(overlap(&body, &ball) < 1e-9, "assembled parts must not touch");
        let mut out = ball;
        out.translate(Vec3::new(0.0, 0.0, -3.0));
        assert!(overlap(&body, &out) > 1.0, "pulled out, the ball meets the lip");
        assert!(thin_socket_wall(&body, 1.0).is_none());
        let slim = boolean_op(&body, &{
            let mut b = make_box(11.4, 11.4, 60.0, 1);
            b.translate(Vec3::ZERO);
            b
        }, BoolOp::Intersect, None, 1)
        .expect("slim");
        let wall = thin_socket_wall(&slim, 1.0).expect("a thin wall").0;
        assert!((wall - 0.5).abs() < 0.05, "{wall}");
    }

    #[test]
    fn test_plate_has_two_pieces() {
        let m = snap_test(&Snap::new(5.0), 0.1, 1).expect("plate");
        solid(&m, "plate");
        assert_eq!(MeshInvariants::compute(&m).components, 2);
        assert!(m.aabb().min.z.abs() < 1e-9);
    }

    #[test]
    fn impossible_joints_are_refused() {
        assert!(snap_ball(&Snap { neck_r: 4.9, ..Snap::new(5.0) }, 1).is_err());
        assert!(snap_socket(&Snap { neck: 3.0, ..Snap::new(5.0) }, 1).is_err());
        assert!(snap_ball(&Snap { slot: 9.0, ..Snap::new(5.0) }, 1).is_err());
    }
}
