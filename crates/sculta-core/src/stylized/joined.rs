//! Whether everything in a model is attached: no piece may hang in the air, and none may hold on
//! by a corner. Measured on the real surfaces, as bounding boxes hide small gaps.

use super::{is_kit, Style};
use crate::invariants::{dsu_find, dsu_union};
use crate::math::{Aabb, Vec3};
use crate::mesh::PolyMesh;
use crate::spatial::{classify_contact, ContactKind};
use std::collections::BTreeMap;

/// Least share of a piece's surface that must lie on or in others.
const LEAST_HELD: f64 = 0.012;

/// What is wrong with a piece.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fault {
    /// Nothing holds it; the nearest other piece is this far away.
    Floating(f64),
    /// Only this share of its surface touches anything.
    BarelyHeld(f64),
}

/// A piece, or a group of them, that is not properly attached.
#[derive(Debug, Clone)]
pub struct Loose {
    pub part: String,
    pub fault: Fault,
    /// Colour, middle and size, to find it by.
    pub mat: String,
    pub at: Vec3,
    pub size: Vec3,
    pub pieces: usize,
}

impl Loose {
    pub fn code(&self) -> &'static str {
        match self.fault {
            Fault::Floating(_) => "STYLE_FLOATING",
            Fault::BarelyHeld(_) => "STYLE_BARELY_HELD",
        }
    }
}

impl std::fmt::Display for Loose {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let what = if self.pieces == 1 { "piece".to_string() } else { format!("group of {} pieces", self.pieces) };
        let (p, s) = (self.at, self.size);
        write!(f, "a '{}' {what} at ({:.3}, {:.3}, {:.3}), size ({:.3}, {:.3}, {:.3}), ", self.mat, p.x, p.y, p.z, s.x, s.y, s.z)?;
        match self.fault {
            Fault::Floating(gap) => write!(f, "touches nothing that holds it (gap {gap:.3}); move it into what carries it"),
            Fault::BarelyHeld(share) => write!(f, "is held by only {:.1} % of its surface; sink it deeper into what carries it", share * 100.0),
        }
    }
}

struct Shell {
    part: usize,
    mesh: PolyMesh,
    bounds: Aabb,
}

fn shells(part: usize, mesh: &PolyMesh, out: &mut Vec<Shell>) {
    let mut parent: Vec<u32> = (0..mesh.verts.len() as u32).collect();
    for f in &mesh.faces {
        for &v in &f.verts[1..] {
            dsu_union(&mut parent, f.verts[0] as u32, v as u32);
        }
    }
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (i, f) in mesh.faces.iter().enumerate() {
        groups.entry(dsu_find(&mut parent, f.verts[0] as u32)).or_default().push(i);
    }
    for faces in groups.into_values() {
        let mut m = PolyMesh::new();
        m.materials.clone_from(&mesh.materials);
        let mut verts: BTreeMap<usize, usize> = BTreeMap::new();
        for i in faces {
            let mut f = mesh.faces[i].clone();
            for v in &mut f.verts {
                *v = *verts.entry(*v).or_insert_with(|| m.add_vert(mesh.verts[*v]));
            }
            m.faces.push(f);
        }
        let bounds = m.aabb();
        out.push(Shell { part, mesh: m, bounds });
    }
}

fn triangles(m: &PolyMesh) -> Vec<[Vec3; 3]> {
    (0..m.faces.len()).flat_map(|f| m.triangulate_face(f)).map(|t| t.map(|v| m.verts[v])).collect()
}

/// Squared distance from a point to a triangle.
fn distance_sq(p: Vec3, [a, b, c]: [Vec3; 3]) -> f64 {
    let n = (b - a).cross(c - a);
    let inside = |u: Vec3, v: Vec3| (v - u).cross(p - u).dot(n) >= 0.0;
    if n.len_sq() > 0.0 && inside(a, b) && inside(b, c) && inside(c, a) {
        return (p - a).dot(n).powi(2) / n.len_sq();
    }
    let to_edge = |u: Vec3, v: Vec3| {
        let e = v - u;
        let t = ((p - u).dot(e) / e.len_sq().max(1e-30)).clamp(0.0, 1.0);
        (p - u - e * t).len_sq()
    };
    to_edge(a, b).min(to_edge(b, c)).min(to_edge(c, a))
}

/// Whether a point lies in a closed shell: its triangles then fill the whole view from there.
fn within(p: Vec3, tris: &[[Vec3; 3]]) -> bool {
    let angle: f64 = tris
        .iter()
        .map(|t| {
            let [a, b, c] = t.map(|v| v - p);
            let (la, lb, lc) = (a.len(), b.len(), c.len());
            2.0 * a.dot(b.cross(c)).atan2(la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb)
        })
        .sum();
    angle > std::f64::consts::TAU
}

/// Share of a shell's surface that lies on or in one of the others; stops counting at `enough`.
fn held(shell: &[[Vec3; 3]], others: &[(&Aabb, &[[Vec3; 3]])], tol: f64, enough: f64) -> f64 {
    let area_of = |[a, b, c]: [Vec3; 3]| (b - a).cross(c - a).len() * 0.5;
    let all: f64 = shell.iter().map(|t| area_of(*t)).sum::<f64>().max(1e-30);
    let mut touching = 0.0;
    for &[a, b, c] in shell {
        if touching >= enough * all {
            break;
        }
        let area = area_of([a, b, c]);
        const N: usize = 7;
        let mut hits = 0;
        let mut count = 0;
        for i in 0..N {
            for j in 0..N - i {
                let (u, v) = ((i as f64 + 1.0 / 3.0) / N as f64, (j as f64 + 1.0 / 3.0) / N as f64);
                let p = a + (b - a) * u + (c - a) * v;
                count += 1;
                let near = |bb: &Aabb| (0..3).all(|k| p.to_array()[k] > bb.min.to_array()[k] - tol && p.to_array()[k] < bb.max.to_array()[k] + tol);
                if others.iter().any(|(bb, tris)| near(bb) && (tris.iter().any(|t| distance_sq(p, *t) < tol * tol) || within(p, tris))) {
                    hits += 1;
                }
            }
        }
        touching += area * f64::from(hits) / f64::from(count);
    }
    touching / all
}

/// For each face, whether it lies wholly inside one other closed shell of the mesh. Faces under
/// several pieces together do not count, as there may be a crack between those.
pub fn buried_faces(mesh: &PolyMesh) -> Vec<bool> {
    let mut parent: Vec<u32> = (0..mesh.verts.len() as u32).collect();
    for f in &mesh.faces {
        for &v in &f.verts[1..] {
            dsu_union(&mut parent, f.verts[0] as u32, v as u32);
        }
    }
    let mut shells: BTreeMap<u32, (Aabb, Vec<[Vec3; 3]>)> = BTreeMap::new();
    let mut of = Vec::with_capacity(mesh.faces.len());
    let faces: Vec<Vec<[Vec3; 3]>> = (0..mesh.faces.len()).map(|i| mesh.triangulate_face(i).iter().map(|t| t.map(|v| mesh.verts[v])).collect()).collect();
    for (f, tris) in mesh.faces.iter().zip(&faces) {
        let root = dsu_find(&mut parent, f.verts[0] as u32);
        of.push(root);
        let s = shells.entry(root).or_insert_with(|| (Aabb::empty(), Vec::new()));
        tris.iter().flatten().for_each(|p| s.0.include(*p));
        s.1.extend(tris);
    }
    let contains = |bb: &Aabb, p: Vec3| {
        let (lo, hi, p) = (bb.min.to_array(), bb.max.to_array(), p.to_array());
        (0..3).all(|k| p[k] >= lo[k] && p[k] <= hi[k])
    };
    faces
        .iter()
        .zip(&of)
        .map(|(tris, own)| {
            // Corners, edges and the middle: enough for the blocky, mostly convex pieces of a kit.
            let points: Vec<Vec3> = tris
                .iter()
                .flat_map(|&[a, b, c]| (0..=6).flat_map(move |i| (0..=6 - i).map(move |j| a + (b - a) * (f64::from(i) / 6.0) + (c - a) * (f64::from(j) / 6.0))))
                .collect();
            !points.is_empty() && shells.iter().any(|(r, (bb, s))| r != own && points.iter().all(|p| contains(bb, *p)) && points.iter().all(|p| within(*p, s)))
        })
        .collect()
}

/// For each vertex, whether another shell of the mesh covers it or is closer than `reach`.
pub(super) fn covered(mesh: &PolyMesh, reach: f64) -> Vec<bool> {
    let mut parent: Vec<u32> = (0..mesh.verts.len() as u32).collect();
    for f in &mesh.faces {
        for &v in &f.verts[1..] {
            dsu_union(&mut parent, f.verts[0] as u32, v as u32);
        }
    }
    let roots: Vec<u32> = (0..mesh.verts.len() as u32).map(|v| dsu_find(&mut parent, v)).collect();
    let mut shells: BTreeMap<u32, (Aabb, Vec<[Vec3; 3]>)> = BTreeMap::new();
    for (i, f) in mesh.faces.iter().enumerate() {
        let s = shells.entry(roots[f.verts[0]]).or_insert_with(|| (Aabb::empty(), Vec::new()));
        for t in mesh.triangulate_face(i) {
            let t = t.map(|v| mesh.verts[v]);
            t.iter().for_each(|p| s.0.include(*p));
            s.1.push(t);
        }
    }
    let near = |bb: &Aabb, p: Vec3| {
        let (lo, hi, p) = (bb.min.to_array(), bb.max.to_array(), p.to_array());
        (0..3).all(|k| p[k] > lo[k] - reach && p[k] < hi[k] + reach)
    };
    mesh.verts
        .iter()
        .zip(&roots)
        .map(|(&p, root)| {
            shells.iter().any(|(r, (bb, tris))| r != root && near(bb, p) && (tris.iter().any(|t| distance_sq(p, *t) < reach * reach) || within(p, tris)))
        })
        .collect()
}

/// Pieces of the kits among `parts` that nothing holds. A part must hang together by itself, and
/// touch the rest of the model or stand on the ground (the lowest point of all).
pub fn loose_pieces(style: &Style, parts: &[(&str, &PolyMesh)]) -> Vec<Loose> {
    if !parts.iter().any(|(_, m)| is_kit(m)) {
        return Vec::new();
    }
    let mut all = Vec::new();
    for (i, (_, m)) in parts.iter().enumerate() {
        shells(i, m, &mut all);
    }
    // A gap this small cannot be seen.
    let tol = style.chamfer[0] * 0.25;
    let n = all.len();
    let mut in_part: Vec<u32> = (0..n as u32).collect();
    let mut in_model = in_part.clone();
    let mut near: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| all[a].bounds.min.x.total_cmp(&all[b].bounds.min.x));
    for (k, &a) in order.iter().enumerate() {
        for &b in &order[k + 1..] {
            if all[b].bounds.min.x > all[a].bounds.max.x + tol {
                break;
            }
            if !all[a].bounds.overlaps(&all[b].bounds, tol) || classify_contact(&all[a].mesh, &all[b].mesh, 0.0, Some(tol)).0 == ContactKind::Disjoint {
                continue;
            }
            near[a].push(b);
            near[b].push(a);
            dsu_union(&mut in_model, a as u32, b as u32);
            if all[a].part == all[b].part {
                dsu_union(&mut in_part, a as u32, b as u32);
            }
        }
    }
    let size_of = |s: &Shell| s.mesh.signed_volume().abs();
    let ground = all.iter().map(|s| s.bounds.min.z).fold(f64::INFINITY, f64::min);
    let height = all.iter().map(|s| s.bounds.max.z).fold(f64::NEG_INFINITY, f64::max) - ground;
    let stands = |s: &Shell| s.bounds.min.z < ground + (4.0 * tol).max(height * 0.02);
    let mut out = Vec::new();
    let mut report = |group: &[usize], fault: Fault| {
        let mut bb = Aabb::empty();
        group.iter().for_each(|&i| {
            bb.include(all[i].bounds.min);
            bb.include(all[i].bounds.max);
        });
        let first = &all[group[0]];
        let mat = first.mesh.faces.first().and_then(|f| first.mesh.materials.get(f.mat_id as usize)).map_or_else(String::new, |m| m.name.clone());
        out.push(Loose { part: parts[first.part].0.to_string(), fault, mat, at: bb.center(), size: bb.size(), pieces: group.len() });
    };
    let gap = |group: &[usize], rest: &dyn Fn(usize) -> bool| {
        let mut least = f64::INFINITY;
        for &a in group {
            for b in (0..n).filter(|b| rest(*b)) {
                least = least.min(classify_contact(&all[a].mesh, &all[b].mesh, 0.0, Some(f64::MAX.sqrt())).1);
            }
        }
        least
    };
    let mut floating = vec![false; n];
    // Each part by itself: all but its biggest group float.
    for (p, (_, m)) in parts.iter().enumerate() {
        if !is_kit(m) {
            continue;
        }
        let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for i in (0..n).filter(|&i| all[i].part == p) {
            groups.entry(dsu_find(&mut in_part, i as u32)).or_default().push(i);
        }
        let bulk = |g: &[usize]| g.iter().map(|&i| size_of(&all[i])).sum::<f64>();
        let Some(main) = groups.iter().max_by(|a, b| bulk(a.1).total_cmp(&bulk(b.1))).map(|g| *g.0) else { continue };
        for (root, group) in &groups {
            if *root != main {
                group.iter().for_each(|&i| floating[i] = true);
                let mine = |b: usize| all[b].part == p && !group.contains(&b);
                report(group, Fault::Floating(gap(group, &mine)));
            }
        }
    }
    // Then the parts together: each group stands on the ground or belongs to the biggest.
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for i in (0..n).filter(|&i| !floating[i]) {
        groups.entry(dsu_find(&mut in_model, i as u32)).or_default().push(i);
    }
    let bulk = |g: &[usize]| g.iter().map(|&i| size_of(&all[i])).sum::<f64>();
    let main = groups.iter().max_by(|a, b| bulk(a.1).total_cmp(&bulk(b.1))).map(|g| *g.0);
    for (root, group) in &groups {
        if Some(*root) != main && !group.iter().any(|&i| stands(&all[i])) {
            group.iter().for_each(|&i| floating[i] = true);
            report(group, Fault::Floating(gap(group, &|b| !group.contains(&b))));
        }
    }
    let tris: Vec<_> = all.iter().map(|s| triangles(&s.mesh)).collect();
    for i in 0..n {
        if floating[i] || near[i].is_empty() || !is_kit(parts[all[i].part].1) || stands(&all[i]) {
            continue;
        }
        // The biggest piece of a part carries the others rather than being held.
        let part = all[i].part;
        if (0..n).filter(|&k| all[k].part == part).all(|k| size_of(&all[k]) <= size_of(&all[i])) {
            continue;
        }
        let others: Vec<(&Aabb, &[[Vec3; 3]])> = near[i].iter().map(|&k| (&all[k].bounds, &tris[k][..])).collect();
        let share = held(&tris[i], &others, tol, LEAST_HELD);
        if share < LEAST_HELD {
            report(&[i], Fault::BarelyHeld(share));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{assemble, chunk, Block};
    use super::*;

    fn block(size: [f64; 3], at: [f64; 3]) -> PolyMesh {
        let s = Style::named("village").expect("style");
        let b = Block { wobble: Some(0.0), chips: Some(0.0), ..Block::new(Vec3::from_array(size), Vec3::from_array(at)) };
        chunk(&s, &b, "wood", 0, 1).expect("block")
    }

    fn faults(parts: &[Vec<PolyMesh>]) -> Vec<&'static str> {
        let s = Style::named("village").expect("style");
        let made: Vec<PolyMesh> = parts.iter().map(|p| assemble(&s, p, false).expect("kit")).collect();
        let named: Vec<(&str, &PolyMesh)> = made.iter().map(|m| ("p", m)).collect();
        loose_pieces(&s, &named).iter().map(Loose::code).collect()
    }

    #[test]
    fn a_gap_too_small_for_bounding_boxes_is_found() {
        let post = || block([0.2, 0.2, 2.0], [0.0, 0.0, 1.0]);
        // The boxes of a slanting beam and a knob overlap, though nothing touches.
        let mut slant = block([2.0, 0.1, 0.1], [0.0, 0.0, 0.0]);
        slant.rotate_deg(0.0, -45.0, 0.0);
        slant.translate(Vec3::new(0.7, 0.0, 1.0));
        let knob = |x: f64, z: f64| block([0.1, 0.1, 0.1], [x, 0.0, z]);
        assert_eq!(faults(&[vec![post(), slant.clone(), knob(1.2, 0.6)]]), ["STYLE_FLOATING"]);
        assert!(faults(&[vec![post(), slant, knob(1.0, 1.3)]]).is_empty());
        assert_eq!(faults(&[vec![post(), knob(0.17, 1.0)]]), ["STYLE_FLOATING"]);
    }

    #[test]
    fn touching_by_a_corner_is_not_enough() {
        let wall = || block([2.0, 0.3, 2.0], [0.0, 0.0, 1.0]);
        assert_eq!(faults(&[vec![wall(), block([0.8, 0.8, 0.8], [1.33, 0.48, 2.33])]]), ["STYLE_BARELY_HELD"]);
        assert!(faults(&[vec![wall(), block([0.8, 0.8, 0.8], [0.0, 0.5, 1.2])]]).is_empty());
    }

    #[test]
    fn parts_stand_on_the_ground_or_on_each_other() {
        let house = || vec![block([2.0, 2.0, 2.0], [0.0, 0.0, 1.0])];
        let beside = |z: f64| vec![block([0.5, 0.5, 0.5], [3.0, 0.0, z])];
        assert!(faults(&[house(), beside(0.25)]).is_empty());
        assert_eq!(faults(&[house(), beside(1.25)]), ["STYLE_FLOATING"]);
        assert!(faults(&[house(), vec![block([0.5, 0.5, 0.5], [1.2, 0.0, 1.25])]]).is_empty());
    }
}
