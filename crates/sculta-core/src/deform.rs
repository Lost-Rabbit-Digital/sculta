//! Pure-Rust Mesh Modifiers:
//! - True normal-offset `solidify_mesh` (angle-weighted vertex pseudonormals + miter clamping)
//! - Non-linear deformers: `deform_simple` (bend, twist, taper), `deform_curve`, `deform_lattice`
//!   with automatic edge pre-subdivision so coarse primitives deform smoothly!

use crate::analytic::SurfaceRef;
use crate::math::Vec3;
use crate::mesh::{edge_key, PolyMesh};
use smallvec::{smallvec, SmallVec};
use std::collections::HashMap;

fn triangulate_for_deform(mesh: &PolyMesh, op_id: u32) -> PolyMesh {
    let mut cur = PolyMesh::new();
    cur.verts = mesh.verts.clone();
    cur.materials = mesh.materials.clone();
    cur.smooth_angle_deg = mesh.smooth_angle_deg;
    cur.weighted_normals = mesh.weighted_normals;
    cur.pivot = mesh.pivot;
    for (fi, f) in mesh.faces.iter().enumerate() {
        for tri in mesh.triangulate_face(fi) {
            let nf = cur.add_face(SmallVec::from_slice(&tri), op_id, None);
            cur.faces[nf].mat_id = f.mat_id;
            cur.faces[nf].tags = f.tags.clone();
        }
    }
    cur
}

/// Subdivide edges longer than `max_edge_len` via midpoint triangle splitting (preserving watertightness).
pub fn subdivide_for_deform(mesh: &PolyMesh, axis: char, steps: usize, op_id: u32) -> PolyMesh {
    let steps = steps.clamp(1, 24);
    let bb = mesh.aabb();
    let sz = bb.size();
    let axis_len = match axis {
        'x' | 'X' => sz.x,
        'y' | 'Y' => sz.y,
        _ => sz.z,
    };
    let target_len = (axis_len / (steps as f64)).max(1e-4);

    // Triangulate first so midpoint splits never create T-junctions across shared edges
    let mut cur = triangulate_for_deform(mesh, op_id);

    // Up to 4 uniform midpoint-refinement passes until longest edge <= target_len (capped at 40k tris)
    for _pass in 0..4 {
        let mut max_e = 0.0f64;
        for f in &cur.faces {
            if f.verts.len() != 3 { continue; }
            for &(a, b) in &[(f.verts[0], f.verts[1]), (f.verts[1], f.verts[2]), (f.verts[2], f.verts[0])] {
                max_e = max_e.max((cur.verts[a] - cur.verts[b]).len());
            }
        }
        if max_e <= target_len * 1.15 || cur.faces.len() * 4 > 40_000 {
            break;
        }
        let mut next = PolyMesh::new();
        next.verts = cur.verts.clone();
        next.materials = cur.materials.clone();
        next.smooth_angle_deg = cur.smooth_angle_deg;
        next.weighted_normals = cur.weighted_normals;
        next.pivot = cur.pivot;
        let mut mid_cache: HashMap<(usize, usize), usize> = HashMap::with_capacity(cur.faces.len() * 2);
        let mut get_mid = |a: usize, b: usize, verts: &mut Vec<Vec3>| -> usize {
            let k = edge_key(a, b);
            *mid_cache.entry(k).or_insert_with(|| {
                let p = (verts[a] + verts[b]) * 0.5;
                let id = verts.len();
                verts.push(p);
                id
            })
        };
        for f in &cur.faces {
            if f.verts.len() != 3 { continue; }
            let (a, b, c) = (f.verts[0], f.verts[1], f.verts[2]);
            let ab = get_mid(a, b, &mut next.verts);
            let bc = get_mid(b, c, &mut next.verts);
            let ca = get_mid(c, a, &mut next.verts);
            for t in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
                let nf = next.add_face(SmallVec::from_slice(&t), op_id, None);
                next.faces[nf].mat_id = f.mat_id;
                next.faces[nf].tags = f.tags.clone();
            }
        }
        cur = next;
    }
    cur
}

/// Refinement for deforms that move each slice across `axis` as one affine piece (twist, bend,
/// taper, curve): a straight edge inside one slice stays straight, so the part only needs cuts at
/// `steps - 1` evenly spaced planes across `axis`. A triangle that crosses planes is cut into
/// convex pieces there, and a shared edge gets the same cut points from both sides, so the mesh
/// stays watertight. A face inside one slab (a gear's end face) is left as it is. Fewer planes are
/// used when the cuts would pass 40,000 triangles.
fn subdivide_across_axis(mesh: &PolyMesh, axis: char, steps: usize, op_id: u32) -> PolyMesh {
    let ax = match axis {
        'x' | 'X' => 0,
        'y' | 'Y' => 1,
        _ => 2,
    };
    let coord = |v: Vec3| [v.x, v.y, v.z][ax];
    let bb = mesh.aabb();
    let (lo, len) = (coord(bb.min), coord(bb.size()));
    let eps = 1e-9 * len.abs().max(1e-9);

    let cur = triangulate_for_deform(mesh, op_id);

    // The planes strictly between two axis coordinates, as a range of `planes`.
    let between = |planes: &[f64], ta: f64, tb: f64| {
        let start = planes.partition_point(|&q| q <= ta.min(tb) + eps);
        let end = planes.partition_point(|&q| q < ta.max(tb) - eps);
        start..end.max(start)
    };
    let span = |m: &PolyMesh, f: &[usize]| {
        let t = [coord(m.verts[f[0]]), coord(m.verts[f[1]]), coord(m.verts[f[2]])];
        (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))
    };
    // Each crossed plane adds at most two triangles. A cut through an existing vertex adds one.
    let mut planes: Vec<f64> = Vec::new();
    for slabs in (1..=steps.clamp(1, 24)).rev() {
        planes = (1..slabs).map(|k| lo + len * k as f64 / slabs as f64).collect();
        let tris: usize = cur
            .faces
            .iter()
            .map(|f| {
                let (t0, t1) = span(&cur, &f.verts);
                2 * between(&planes, t0, t1).len() + 1
            })
            .sum();
        if tris <= 40_000 {
            break;
        }
    }
    cut_at_planes(cur, ax, &planes, op_id)
}

/// Cut the triangles of `cur` at rising coordinates `planes` across axis 0, 1 or 2. An edge gets the
/// same cut points from both of its sides, so a closed mesh stays closed.
fn cut_at_planes(cur: PolyMesh, ax: usize, planes: &[f64], op_id: u32) -> PolyMesh {
    if planes.is_empty() {
        return cur;
    }
    let coord = |v: Vec3| [v.x, v.y, v.z][ax];
    let eps = 1e-9 * coord(cur.aabb().size()).abs().max(1e-9);
    let between = |ta: f64, tb: f64| {
        let start = planes.partition_point(|&q| q <= ta.min(tb) + eps);
        let end = planes.partition_point(|&q| q < ta.max(tb) - eps);
        start..end.max(start)
    };
    let span = |m: &PolyMesh, f: &[usize]| {
        let t = [coord(m.verts[f[0]]), coord(m.verts[f[1]]), coord(m.verts[f[2]])];
        (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))
    };

    let mut out = PolyMesh::new();
    out.verts = cur.verts.clone();
    out.materials = cur.materials.clone();
    out.smooth_angle_deg = cur.smooth_angle_deg;
    out.weighted_normals = cur.weighted_normals;
    out.pivot = cur.pivot;
    // The cut points of an edge are consecutive vertices, in rising axis coordinate; keep the first.
    let mut first_cut: HashMap<(usize, usize), usize> = HashMap::new();
    let mut ring: Vec<(usize, f64)> = Vec::new();
    let mut bounds: Vec<f64> = Vec::new();
    let mut piece: Vec<usize> = Vec::new();
    let mut tris: Vec<[usize; 3]> = Vec::new();
    for f in &cur.faces {
        let v = [f.verts[0], f.verts[1], f.verts[2]];
        let (t0, t1) = span(&cur, &f.verts);
        let crossed = between(t0, t1);
        tris.clear();
        if crossed.is_empty() {
            tris.push(v);
        } else {
            // The triangle's boundary with its cut points, each with its axis coordinate.
            ring.clear();
            for k in 0..3 {
                let (a, b) = (v[k], v[(k + 1) % 3]);
                let (ta, tb) = (coord(cur.verts[a]), coord(cur.verts[b]));
                ring.push((a, ta));
                let cut = between(ta, tb);
                if cut.is_empty() {
                    continue;
                }
                let first = *first_cut.entry(edge_key(a, b)).or_insert_with(|| {
                    let (lo_p, hi_p, lo_t, hi_t) = if ta <= tb {
                        (cur.verts[a], cur.verts[b], ta, tb)
                    } else {
                        (cur.verts[b], cur.verts[a], tb, ta)
                    };
                    let first = out.verts.len();
                    for &q in &planes[cut.clone()] {
                        out.verts.push(lo_p + (hi_p - lo_p) * ((q - lo_t) / (hi_t - lo_t)));
                    }
                    first
                });
                let ids = (first..first + cut.len()).zip(planes[cut].iter().copied());
                if ta <= tb {
                    ring.extend(ids);
                } else {
                    ring.extend(ids.rev());
                }
            }
            // Each slab holds the ring points within it, in ring order: a convex polygon to fan.
            bounds.clear();
            bounds.push(t0);
            bounds.extend_from_slice(&planes[crossed]);
            bounds.push(t1);
            for w in bounds.windows(2) {
                piece.clear();
                piece.extend(ring.iter().filter(|&&(_, t)| t >= w[0] - eps && t <= w[1] + eps).map(|&(id, _)| id));
                for i in 1..piece.len().saturating_sub(1) {
                    tris.push([piece[0], piece[i], piece[i + 1]]);
                }
            }
        }
        for t in &tris {
            let nf = out.add_face(SmallVec::from_slice(t), op_id, None);
            out.faces[nf].mat_id = f.mat_id;
            out.faces[nf].tags = f.tags.clone();
        }
    }
    out
}

/// Faces turning less than this from straight up may belong to a curved top.
const CURVED_TOP_MIN_UP: f64 = 0.5;
/// Largest bend between neighbouring faces of one curved top, as the cosine of the angle (40°).
const CURVED_TOP_MIN_COS: f64 = 0.766;

/// The faces of a curved top: starting from the up-facing faces that touch the highest point
/// (`z_max`), every face reachable across edges that faces up (normal z above
/// `CURVED_TOP_MIN_UP`) and bends less than 40° from its neighbour. A sharp edge, such as a hull's
/// sheer line where deck meets topside, ends the patch.
fn curved_top_faces(mesh: &PolyMesh, z_max: f64, z_tol: f64) -> std::collections::BTreeSet<usize> {
    let normals: Vec<Vec3> = (0..mesh.faces.len()).map(|fi| mesh.face_normal(fi)).collect();
    let up = |fi: usize| normals[fi].len_sq() > 1e-12 && normals[fi].normalized().z > CURVED_TOP_MIN_UP;
    let mut by_edge: std::collections::HashMap<(usize, usize), Vec<usize>> = std::collections::HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let k = f.verts.len();
        for ci in 0..k {
            let (a, b) = (f.verts[ci], f.verts[(ci + 1) % k]);
            by_edge.entry((a.min(b), a.max(b))).or_default().push(fi);
        }
    }
    let mut top: std::collections::BTreeSet<usize> = (0..mesh.faces.len())
        .filter(|&fi| up(fi) && mesh.faces[fi].verts.iter().any(|&vi| (mesh.verts[vi].z - z_max).abs() < z_tol))
        .collect();
    let mut stack: Vec<usize> = top.iter().copied().collect();
    while let Some(fi) = stack.pop() {
        let f = &mesh.faces[fi];
        let k = f.verts.len();
        for ci in 0..k {
            let (a, b) = (f.verts[ci], f.verts[(ci + 1) % k]);
            for &g in by_edge.get(&(a.min(b), a.max(b))).map_or(&[][..], Vec::as_slice) {
                if g != fi
                    && !top.contains(&g)
                    && up(g)
                    && normals[fi].normalized().dot(normals[g].normalized()) > CURVED_TOP_MIN_COS
                {
                    top.insert(g);
                    stack.push(g);
                }
            }
        }
    }
    top
}

/// Offset for a hard corner of two or three planes that moves each of them by exactly
/// `thickness`, when `current` misses one of them by more than 10%. `None` keeps `current`:
/// more planes, planes within 25° of each other (facets of a curved surface), or a corner
/// sharper than about 11° (a miter over 10).
fn plane_miter(face_normals: &[Vec3], current: Vec3, thickness: f64) -> Option<Vec3> {
    let mut planes: SmallVec<[Vec3; 4]> = SmallVec::new();
    for &n in face_normals {
        if planes.iter().all(|p| p.dot(n) < 1.0 - 1e-9) {
            // cos 25°
            if planes.len() == 3 || planes.iter().any(|p| p.dot(n) > 0.906) {
                return None;
            }
            planes.push(n);
        }
    }
    let tol = 0.1 * thickness.abs();
    if planes.iter().all(|p| (p.dot(current) - thickness).abs() <= tol) {
        return None;
    }
    let d = match planes[..] {
        [a, b] if 1.0 + a.dot(b) > 1e-6 => (a + b) * (thickness / (1.0 + a.dot(b))),
        [a, b, c] => {
            let det = a.dot(b.cross(c));
            if det.abs() < 1e-6 {
                return None;
            }
            (b.cross(c) + c.cross(a) + a.cross(b)) * (thickness / det)
        }
        _ => return None,
    };
    (d.len() <= 10.0 * thickness.abs()).then_some(d)
}

/// True normal-offset Solidify modifier (angle-weighted vertex pseudonormals + miter clamping).
/// Works cleanly on concave L-shapes, curved vaults, and open shells without AABB distortion!
/// When `open_top == true` on a closed solid, removes top faces (`normal.z > 0.85` at `z_max`) first,
/// then offsets the remaining shell along exact vertex pseudonormals and bridges the rim cleanly.
pub fn solidify_mesh(
    mesh: &PolyMesh,
    thickness: f64,
    offset: f64,
    open_top: bool,
    op_id: u32,
) -> Result<PolyMesh, String> {
    if thickness.abs() < 1e-9 {
        return Err("solidify thickness must be non-zero".into());
    }
    if mesh.faces.is_empty() || mesh.verts.is_empty() {
        return Err("solidify: empty mesh".into());
    }

    let bb = mesh.aabb();
    let z_tol = (1e-4 * bb.size().z).max(1e-9);
    let mut keep_faces: Vec<usize> = Vec::with_capacity(mesh.faces.len());
    let mut skipped_top = 0usize;
    for (fi, f) in mesh.faces.iter().enumerate() {
        if open_top {
            let n = mesh.face_normal(fi);
            let z_avg = f.verts.iter().map(|&vi| mesh.verts[vi].z).sum::<f64>() / (f.verts.len().max(1) as f64);
            let all_at_top = f.verts.iter().all(|&vi| (mesh.verts[vi].z - bb.max.z).abs() < z_tol);
            if (n.z > 0.85 && (z_avg - bb.max.z).abs() < z_tol) || (n.len_sq() < 1e-12 && all_at_top) {
                skipped_top += 1;
                continue;
            }
        }
        keep_faces.push(fi);
    }
    if open_top && skipped_top == 0 {
        // No flat top: open the smooth up-facing patch at the highest point instead, such as the
        // deck of a lofted hull whose sheer rises toward bow and stern.
        let top = curved_top_faces(mesh, bb.max.z, z_tol);
        if top.is_empty() {
            return Err("open_top=true found no top face to open: no flat top, and no up-facing face at the highest point (pass open_top=false)".into());
        }
        keep_faces.retain(|fi| !top.contains(fi));
    }
    if keep_faces.is_empty() {
        return Err("solidify: no faces left after removing top".into());
    }

    // Compute angle-weighted vertex pseudonormals & even-thickness miter scale factor
    let nv = mesh.verts.len();
    let mut v_norm = vec![Vec3::ZERO; nv];
    let mut v_face_normals: Vec<Vec<Vec3>> = vec![Vec::new(); nv];

    for &fi in &keep_faces {
        let f = &mesh.faces[fi];
        let fnrm = mesh.face_normal(fi);
        if fnrm.len_sq() < 1e-12 { continue; }
        let k = f.verts.len();
        for ci in 0..k {
            let vi = f.verts[ci];
            let p = mesh.verts[vi];
            let prev = mesh.verts[f.verts[(ci + k - 1) % k]];
            let next = mesh.verts[f.verts[(ci + 1) % k]];
            let e1 = (prev - p).normalized();
            let e2 = (next - p).normalized();
            let ang = e1.dot(e2).clamp(-1.0, 1.0).acos().max(1e-4);
            v_norm[vi] += fnrm * ang;
            v_face_normals[vi].push(fnrm);
        }
    }

    // Even-thickness offset: d_v = thickness / mean(dot(n_v, n_f)), miter-clamped to [1.0, 2.2]
    let mut v_disp = vec![Vec3::ZERO; nv];
    for vi in 0..nv {
        let n = v_norm[vi].normalized();
        if n.len_sq() < 1e-12 {
            continue;
        }
        let mut min_dot = 1.0f64;
        for &fnrm in &v_face_normals[vi] {
            let d = n.dot(fnrm);
            if d > 0.1 {
                min_dot = min_dot.min(d);
            }
        }
        let miter = (1.0 / min_dot.max(0.45)).clamp(1.0, 2.2);
        v_disp[vi] = n * (thickness * miter);
        // Angle weighting leans towards the plane with the most corner angle (a boss meeting
        // a flat top: 270 degrees of top, 90 per side), leaving walls far from `thickness`.
        if let Some(d) = plane_miter(&v_face_normals[vi], v_disp[vi], thickness) {
            v_disp[vi] = d;
        }
    }

    // offset in [-1.0, +1.0]: -1.0 = inward only, 0.0 = centered, +1.0 = outward only
    let off = offset.clamp(-1.0, 1.0);
    let outer_fac = (off + 1.0) * 0.5;
    let inner_fac = (off - 1.0) * 0.5;

    let mut out = PolyMesh::new();
    out.materials = mesh.materials.clone();
    out.smooth_angle_deg = mesh.smooth_angle_deg;
    out.weighted_normals = mesh.weighted_normals;
    out.pivot = mesh.pivot;

    // Precompute exact offset analytic surfaces for outer (`outer_fac`) and inner (`inner_fac`) shells.
    let mut outer_surf_map: Vec<Option<u32>> = vec![None; mesh.surfaces.len()];
    let mut inner_surf_map: Vec<Option<u32>> = vec![None; mesh.surfaces.len()];
    let mut outer_surf_neg_map: Vec<Option<u32>> = vec![None; mesh.surfaces.len()];
    let mut inner_surf_neg_map: Vec<Option<u32>> = vec![None; mesh.surfaces.len()];
    if !mesh.surfaces.is_empty() {
        for (idx, s) in mesh.surfaces.iter().enumerate() {
            if let Some(os) = s.offset(thickness * outer_fac) {
                outer_surf_map[idx] = Some(out.add_surface(os));
            }
            if let Some(is) = s.offset(thickness * inner_fac) {
                inner_surf_map[idx] = Some(out.add_surface(is));
            }
            if let Some(os_n) = s.offset(-thickness * outer_fac) {
                outer_surf_neg_map[idx] = Some(out.add_surface(os_n));
            }
            if let Some(is_n) = s.offset(-thickness * inner_fac) {
                inner_surf_neg_map[idx] = Some(out.add_surface(is_n));
            }
        }
    }

    let mut outer_map: Vec<Option<usize>> = vec![None; nv];
    let mut inner_map: Vec<Option<usize>> = vec![None; nv];

    for &fi in &keep_faces {
        for &vi in &mesh.faces[fi].verts {
            if outer_map[vi].is_none() {
                let p_out = mesh.verts[vi] + v_disp[vi] * outer_fac;
                let p_in = mesh.verts[vi] + v_disp[vi] * inner_fac;
                outer_map[vi] = Some(out.add_vert(p_out));
                inner_map[vi] = Some(out.add_vert(p_in));
            }
        }
    }

    // Track directed boundary edges of the kept face set so we bridge the rim deterministically
    let mut dir_count: std::collections::BTreeMap<(usize, usize), usize> =
        std::collections::BTreeMap::new();
    let mut has_pinched_face = false;
    let mut turned_inside_out = false;
    for &fi in &keep_faces {
        let f = &mesh.faces[fi];
        let k = f.verts.len();
        // Outer shell face (original winding)
        let mut ov: SmallVec<[usize; 4]> = SmallVec::with_capacity(k);
        let mut iv: SmallVec<[usize; 4]> = SmallVec::with_capacity(k);
        for &vi in &f.verts {
            ov.push(outer_map[vi].expect("kept-face vertex mapped to outer shell"));
            iv.push(inner_map[vi].expect("kept-face vertex mapped to inner shell"));
        }
        let ofi = out.add_face(ov, op_id, Some("outer"));
        out.faces[ofi].mat_id = f.mat_id;
        for t in &f.tags { out.faces[ofi].add_tag(t.clone()); }
        if let Some(sr) = f.surface {
            let oid = if sr.same_sense {
                outer_surf_map.get(sr.id as usize).copied().flatten()
            } else {
                outer_surf_neg_map.get(sr.id as usize).copied().flatten()
            };
            if let Some(id) = oid {
                out.faces[ofi].surface = Some(SurfaceRef::new(id, sr.same_sense));
            }
        }

        // Inner shell face (reversed winding)
        iv.reverse();
        let ifi = out.add_face(iv, op_id, Some("cavity"));
        out.faces[ifi].mat_id = f.mat_id;
        if let Some(sr) = f.surface {
            let iid = if sr.same_sense {
                inner_surf_map.get(sr.id as usize).copied().flatten()
            } else {
                inner_surf_neg_map.get(sr.id as usize).copied().flatten()
            };
            if let Some(id) = iid {
                out.faces[ifi].surface = Some(SurfaceRef::new(id, !sr.same_sense));
            }
        }

        // Guard against excessive thickness folding/inverting outer or inner offset faces
        let orig_n = mesh.face_normal(fi);
        if orig_n.len_sq() > 1e-12 {
            let out_n = out.face_normal(ofi);
            let in_n = out.face_normal(ifi);
            if out_n.dot(orig_n) <= 1e-4 {
                return Err(format!(
                    "solidify thickness ({thickness}) inverts outer offset faces / self-intersects; reduce thickness"
                ));
            }
            if in_n.len_sq() < 1e-12 {
                has_pinched_face = true;
            } else if (-in_n).dot(orig_n) <= 1e-4 {
                // On densely sampled solids with flat Z caps (e.g. smooth lofts/revolves where
                // vertical ring spacing <= wall thickness), 1-to-1 vertex-miter offset pushes the
                // bottom/top cap rim past the adjacent side ring even though the surface curvature
                // easily accommodates `thickness`. Fall back to offsetting the side walls with
                // side-only normals and trimming/capping the inner cavity at the exact offset Z plane(s).
                if thickness > 0.0 && inner_fac < -1e-9 {
                    if let Some(trimmed) = solidify_trimmed_z_caps(
                        mesh,
                        &keep_faces,
                        &v_disp,
                        thickness,
                        outer_fac,
                        inner_fac,
                        open_top,
                        op_id,
                    ) {
                        return Ok(trimmed);
                    }
                }
                return Err(format!(
                    "solidify thickness ({thickness}) inverts offset faces / self-intersects; reduce thickness"
                ));
            }
        }

        for ci in 0..k {
            let a = f.verts[ci];
            let b = f.verts[(ci + 1) % k];
            *dir_count.entry((a, b)).or_insert(0) += 1;

            // A rim can fold past the axis without flipping a face normal or
            // producing a detectable intersection. Check before welding changes
            // vertex IDs, but preserve the existing intersection error below.
            if !turned_inside_out && inner_fac != 0.0 {
                let orig = mesh.verts[b] - mesh.verts[a];
                let len_sq = orig.len_sq();
                let ia = inner_map[a].expect("kept-face vertex mapped to inner shell");
                let ib = inner_map[b].expect("kept-face vertex mapped to inner shell");
                turned_inside_out = len_sq >= 1e-18
                    && (out.verts[ib] - out.verts[ia]).dot(orig) < -1e-9 * len_sq;
            }
        }
    }

    // Bridge every naked boundary half-edge (a -> b where (b -> a) is absent) with a rim quad
    for (&(a, b), &cnt) in &dir_count {
        if cnt == 1 && !dir_count.contains_key(&(b, a)) {
            let oa = outer_map[a].expect("boundary vertex mapped to outer shell");
            let ob = outer_map[b].expect("boundary vertex mapped to outer shell");
            let ib = inner_map[b].expect("boundary vertex mapped to inner shell");
            let ia = inner_map[a].expect("boundary vertex mapped to inner shell");
            // Outer face uses (oa -> ob), inner reversed face uses (ib -> ia), so rim uses (ob -> oa -> ia -> ib)
            out.add_face(smallvec![ob, oa, ia, ib], op_id, Some("rim"));
        }
    }

    if has_pinched_face {
        let tol = (bb.size().len() * 1e-7).clamp(1e-9, 1e-6);
        out.weld_and_clean(tol);
    }

    out.ensure_outward_winding();
    if out.faces.len() <= 8_000 && crate::boolean::has_self_intersections(&out) {
        return Err(format!(
            "solidify thickness ({thickness}) produces a self-intersecting shell; reduce thickness"
        ));
    }
    if turned_inside_out {
        return Err(format!(
            "solidify thickness ({thickness}) turns the inner wall inside out. Reduce the thickness"
        ));
    }
    Ok(out)
}

/// Check whether two 2D segments `(a, b)` and `(c, d)` properly cross.
#[inline]
fn segs_intersect_2d(a: (f64, f64), b: (f64, f64), c: (f64, f64), d: (f64, f64)) -> bool {
    let orient = |p: (f64, f64), q: (f64, f64), r: (f64, f64)| -> f64 {
        (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0)
    };
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    (o1 * o2 < 0.0) && (o3 * o4 < 0.0)
}

/// Returns `true` if a closed 2D polygon loop has any non-adjacent self-intersecting edges.
fn loop_self_intersects_2d(pts: &[(f64, f64)]) -> bool {
    let n = pts.len();
    if n < 4 {
        return false;
    }
    for i in 0..n {
        let a = pts[i];
        let b = pts[(i + 1) % n];
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            let c = pts[j];
            let d = pts[(j + 1) % n];
            if segs_intersect_2d(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

/// Clip an open triangle mesh (with original face normals) against half-space `dir · p <= d_plane`
/// (with `dir = ±Z`), cap the resulting open loop(s) on `z = z_plane` with outward normal `+dir`,
/// and preserve the vertex-index map for untouched vertices (e.g. open-top rim vertices).
fn clip_and_cap_wall_z(
    wall: &PolyMesh,
    orig_normals: &[Vec3],
    orig_to_wall: &mut [Option<usize>],
    z_plane: f64,
    keep_above: bool,
    cap_mat_id: u16,
    op_id: u32,
) -> Option<(PolyMesh, Vec<Vec3>)> {
    let bb = wall.aabb();
    if !bb.is_valid() {
        return None;
    }
    let eps = (1e-6 * bb.size().len()).max(1e-10);
    let dir = if keep_above { -Vec3::Z } else { Vec3::Z };
    let sd: Vec<f64> = wall
        .verts
        .iter()
        .map(|v| if keep_above { z_plane - v.z } else { v.z - z_plane })
        .collect();

    let mut out = PolyMesh::new();
    out.materials = wall.materials.clone();
    let mut out_normals: Vec<Vec3> = Vec::with_capacity(wall.faces.len());
    let mut vert_map: Vec<Option<usize>> = vec![None; wall.verts.len()];
    let mut edge_cut: std::collections::BTreeMap<(usize, usize), usize> = std::collections::BTreeMap::new();

    let get_kept_v = |vi: usize, vert_map: &mut [Option<usize>], out: &mut PolyMesh| -> usize {
        if let Some(id) = vert_map[vi] {
            return id;
        }
        let mut p = wall.verts[vi];
        if sd[vi].abs() <= eps {
            p.z = z_plane;
        }
        let id = out.add_vert(p);
        vert_map[vi] = Some(id);
        id
    };
    let get_cut_v = |u: usize,
                     v: usize,
                     edge_cut: &mut std::collections::BTreeMap<(usize, usize), usize>,
                     vert_map: &mut [Option<usize>],
                     out: &mut PolyMesh| -> usize {
        if sd[u].abs() <= eps {
            return get_kept_v(u, vert_map, out);
        }
        if sd[v].abs() <= eps {
            return get_kept_v(v, vert_map, out);
        }
        let key = edge_key(u, v);
        if let Some(&id) = edge_cut.get(&key) {
            return id;
        }
        let (a, b) = if u < v { (u, v) } else { (v, u) };
        let t = (sd[a] / (sd[a] - sd[b])).clamp(0.0, 1.0);
        let mut p = wall.verts[a].lerp(wall.verts[b], t);
        p.z = z_plane;
        let id = out.add_vert(p);
        edge_cut.insert(key, id);
        id
    };

    for (fi, f) in wall.faces.iter().enumerate() {
        if f.verts.len() != 3 {
            continue;
        }
        let tri = [f.verts[0], f.verts[1], f.verts[2]];
        let orig_n = orig_normals[fi];
        let mat_id = f.mat_id;
        let emit = |out: &mut PolyMesh, out_normals: &mut Vec<Vec3>, a: usize, b: usize, c: usize| -> bool {
            if a == b || b == c || c == a {
                return true;
            }
            let n = (out.verts[b] - out.verts[a]).cross(out.verts[c] - out.verts[a]);
            let nl = n.len();
            if nl > 1e-14 && orig_n.len_sq() > 1e-12 && (n / nl).dot(orig_n) <= 1e-4 {
                return false;
            }
            let id = out.add_face(smallvec![a, b, c], op_id, None);
            out.faces[id].mat_id = mat_id;
            out_normals.push(orig_n);
            true
        };

        let kept = [sd[tri[0]] <= eps, sd[tri[1]] <= eps, sd[tri[2]] <= eps];
        let n_kept = kept.iter().filter(|&&k| k).count();
        match n_kept {
            0 => {}
            3 => {
                if sd[tri[0]] < -eps || sd[tri[1]] < -eps || sd[tri[2]] < -eps {
                    let a = get_kept_v(tri[0], &mut vert_map, &mut out);
                    let b = get_kept_v(tri[1], &mut vert_map, &mut out);
                    let c = get_kept_v(tri[2], &mut vert_map, &mut out);
                    if !emit(&mut out, &mut out_normals, a, b, c) {
                        return None;
                    }
                }
            }
            1 => {
                let k = if kept[0] { 0 } else if kept[1] { 1 } else { 2 };
                let a_orig = tri[k];
                let b_orig = tri[(k + 1) % 3];
                let c_orig = tri[(k + 2) % 3];
                if sd[a_orig] < -eps {
                    let a = get_kept_v(a_orig, &mut vert_map, &mut out);
                    let p_ab = get_cut_v(a_orig, b_orig, &mut edge_cut, &mut vert_map, &mut out);
                    let p_ac = get_cut_v(a_orig, c_orig, &mut edge_cut, &mut vert_map, &mut out);
                    if !emit(&mut out, &mut out_normals, a, p_ab, p_ac) {
                        return None;
                    }
                }
            }
            2 => {
                let c_pos = if !kept[0] { 0 } else if !kept[1] { 1 } else { 2 };
                let a_orig = tri[(c_pos + 1) % 3];
                let b_orig = tri[(c_pos + 2) % 3];
                let c_orig = tri[c_pos];
                if sd[a_orig].abs() <= eps && sd[b_orig].abs() <= eps {
                    continue;
                }
                let a = get_kept_v(a_orig, &mut vert_map, &mut out);
                let b = get_kept_v(b_orig, &mut vert_map, &mut out);
                let p_bc = get_cut_v(b_orig, c_orig, &mut edge_cut, &mut vert_map, &mut out);
                let p_ac = get_cut_v(a_orig, c_orig, &mut edge_cut, &mut vert_map, &mut out);
                if !emit(&mut out, &mut out_normals, a, b, p_bc) {
                    return None;
                }
                if !emit(&mut out, &mut out_normals, a, p_bc, p_ac) {
                    return None;
                }
            }
            _ => unreachable!(),
        }
    }

    if out.faces.is_empty() {
        return None;
    }

    for slot in orig_to_wall.iter_mut() {
        *slot = slot.and_then(|old_vi| vert_map[old_vi]);
    }

    let plane_tol = (2.0 * eps).max(1e-9);
    let mut directed: std::collections::BTreeMap<(usize, usize), usize> = std::collections::BTreeMap::new();
    for f in &out.faces {
        let n = f.verts.len();
        for i in 0..n {
            let u = f.verts[i];
            let v = f.verts[(i + 1) % n];
            *directed.entry((u, v)).or_insert(0) += 1;
        }
    }
    let mut next_map: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    let mut boundary_count = 0usize;
    for (&(u, v), &cnt) in &directed {
        let rev_cnt = directed.get(&(v, u)).copied().unwrap_or(0);
        if cnt > rev_cnt
            && (out.verts[u].z - z_plane).abs() <= plane_tol
            && (out.verts[v].z - z_plane).abs() <= plane_tol
        {
            if cnt - rev_cnt != 1 {
                return None;
            }
            next_map.entry(v).or_default().push(u);
            boundary_count += 1;
        }
    }
    if boundary_count < 3 {
        return None;
    }

    let bu = Vec3::X;
    let bv = dir.cross(bu);
    let proj2d = |vi: usize| -> (f64, f64) { (out.verts[vi].dot(bu), out.verts[vi].dot(bv)) };

    let mut loops: Vec<Vec<usize>> = Vec::new();
    while let Some((&start, nexts)) = next_map.iter().find(|(_, vs)| !vs.is_empty()) {
        let first_next = nexts[0];
        let mut loop_v = vec![start];
        if let Some(vs) = next_map.get_mut(&start) {
            vs.remove(0);
        }
        let mut prev = start;
        let mut cur = first_next;
        let mut guard = boundary_count + 2;
        while cur != start && guard > 0 {
            guard -= 1;
            loop_v.push(cur);
            let cands = next_map.get_mut(&cur)?;
            if cands.is_empty() {
                return None;
            }
            let pick = if cands.len() == 1 {
                0
            } else {
                let p_prev = proj2d(prev);
                let p_cur = proj2d(cur);
                let in_ang = (p_prev.1 - p_cur.1).atan2(p_prev.0 - p_cur.0);
                let mut best_i = 0usize;
                let mut best_ang = f64::INFINITY;
                for (ci, &nv) in cands.iter().enumerate() {
                    let pn = proj2d(nv);
                    let ang = (pn.1 - p_cur.1).atan2(pn.0 - p_cur.0);
                    let mut diff = ang - in_ang;
                    while diff <= 0.0 {
                        diff += std::f64::consts::TAU;
                    }
                    if diff < best_ang {
                        best_ang = diff;
                        best_i = ci;
                    }
                }
                best_i
            };
            let nxt = cands.remove(pick);
            prev = cur;
            cur = nxt;
        }
        if cur != start || loop_v.len() < 3 {
            return None;
        }
        loops.push(loop_v);
    }

    type OuterLoop2d = (Vec<(f64, f64)>, Vec<usize>, f64);
    let mut outers: Vec<OuterLoop2d> = Vec::new();
    let mut holes: Vec<crate::curves::HoleLoop2d> = Vec::new();
    for lv in loops {
        let pts: Vec<(f64, f64)> = lv.iter().map(|&vi| proj2d(vi)).collect();
        if loop_self_intersects_2d(&pts) {
            return None;
        }
        let area = crate::curves::poly_area_2d(&pts);
        if area > 1e-12 {
            outers.push((pts, lv, area));
        } else if area < -1e-12 {
            holes.push((pts, lv));
        }
    }
    if outers.is_empty() {
        return None;
    }

    let mut assigned_holes: Vec<Vec<crate::curves::HoleLoop2d>> = vec![Vec::new(); outers.len()];
    for (h_pts, h_idx) in holes {
        let probe = h_pts[0];
        let mut best_outer: Option<(usize, f64)> = None;
        for (oi, (o_pts, _, o_area)) in outers.iter().enumerate() {
            if crate::curves::pt_in_poly_2d(probe, o_pts)
                && best_outer.is_none_or(|(_, ba)| *o_area < ba)
            {
                best_outer = Some((oi, *o_area));
            }
        }
        let oi = best_outer?.0;
        assigned_holes[oi].push((h_pts, h_idx));
    }

    for ((o_pts, o_idx, _), o_holes) in outers.into_iter().zip(assigned_holes) {
        let cap_tris = crate::curves::triangulate_polygon_with_holes_2d(&o_pts, &o_idx, &o_holes);
        if cap_tris.is_empty() {
            return None;
        }
        for [a, b, c] in cap_tris {
            let fi = out.add_face(smallvec![a, b, c], op_id, None);
            out.faces[fi].mat_id = cap_mat_id;
            out_normals.push(dir);
        }
    }

    Some((out, out_normals))
}

/// Planar-trimmed cavity fallback for `solidify_mesh` on solids with flat Z bottom/top caps
/// meeting densely spaced side rings (where 1-to-1 vertex-miter offset folds the cap rim past
/// the adjacent side ring). Offsets side faces along side-only pseudonormals and trims/caps the
/// inner cavity at exact offset Z planes (`z_min + inward` / `z_max - inward`).
#[expect(
    clippy::too_many_arguments,
    reason = "internal solidify cap-trimming helper taking precomputed shell offsets"
)]
fn solidify_trimmed_z_caps(
    mesh: &PolyMesh,
    keep_faces: &[usize],
    outer_v_disp: &[Vec3],
    thickness: f64,
    outer_fac: f64,
    inner_fac: f64,
    open_top: bool,
    op_id: u32,
) -> Option<PolyMesh> {
    let bb = mesh.aabb();
    let z_tol = (1e-4 * bb.size().z).max(1e-9);
    let inward = thickness * (-inner_fac);
    if inward <= 1e-12 || inward >= bb.size().z - 2.0 * z_tol {
        return None;
    }

    let mut bot_faces: Vec<usize> = Vec::new();
    let mut top_faces: Vec<usize> = Vec::new();
    let mut side_faces: Vec<usize> = Vec::with_capacity(keep_faces.len());
    for &fi in keep_faces {
        let f = &mesh.faces[fi];
        let n = mesh.face_normal(fi);
        let z_avg = f.verts.iter().map(|&vi| mesh.verts[vi].z).sum::<f64>() / (f.verts.len().max(1) as f64);
        let all_bot = f.verts.iter().all(|&vi| (mesh.verts[vi].z - bb.min.z).abs() < z_tol);
        let all_top = f.verts.iter().all(|&vi| (mesh.verts[vi].z - bb.max.z).abs() < z_tol);
        if (n.z < -0.85 && (z_avg - bb.min.z).abs() < z_tol) || (n.len_sq() < 1e-12 && all_bot) {
            bot_faces.push(fi);
        } else if !open_top
            && ((n.z > 0.85 && (z_avg - bb.max.z).abs() < z_tol) || (n.len_sq() < 1e-12 && all_top))
        {
            top_faces.push(fi);
        } else {
            side_faces.push(fi);
        }
    }
    if side_faces.is_empty() || (bot_faces.is_empty() && top_faces.is_empty()) {
        return None;
    }

    let z_floor = if !bot_faces.is_empty() { Some(bb.min.z + inward) } else { None };
    let z_ceil = if !top_faces.is_empty() { Some(bb.max.z - inward) } else { None };
    if let (Some(zf), Some(zc)) = (z_floor, z_ceil) {
        if zf >= zc - 2.0 * z_tol {
            return None;
        }
    }

    let nv = mesh.verts.len();
    let mut v_norm = vec![Vec3::ZERO; nv];
    let mut v_face_normals: Vec<Vec<Vec3>> = vec![Vec::new(); nv];
    for &fi in &side_faces {
        let f = &mesh.faces[fi];
        let fnrm = mesh.face_normal(fi);
        if fnrm.len_sq() < 1e-12 {
            continue;
        }
        let k = f.verts.len();
        for ci in 0..k {
            let vi = f.verts[ci];
            let p = mesh.verts[vi];
            let prev = mesh.verts[f.verts[(ci + k - 1) % k]];
            let next = mesh.verts[f.verts[(ci + 1) % k]];
            let e1 = (prev - p).normalized();
            let e2 = (next - p).normalized();
            let ang = e1.dot(e2).clamp(-1.0, 1.0).acos().max(1e-4);
            v_norm[vi] += fnrm * ang;
            v_face_normals[vi].push(fnrm);
        }
    }
    let mut v_disp_side = vec![Vec3::ZERO; nv];
    for vi in 0..nv {
        let n = v_norm[vi].normalized();
        if n.len_sq() < 1e-12 {
            continue;
        }
        let mut min_dot = 1.0f64;
        for &fnrm in &v_face_normals[vi] {
            let d = n.dot(fnrm);
            if d > 0.1 {
                min_dot = min_dot.min(d);
            }
        }
        let miter = (1.0 / min_dot.max(0.45)).clamp(1.0, 2.2);
        v_disp_side[vi] = n * (thickness * miter);
    }

    let mut wall = PolyMesh::new();
    wall.materials = mesh.materials.clone();
    let mut orig_to_wall: Vec<Option<usize>> = vec![None; nv];
    let mut wall_orig_normals: Vec<Vec3> = Vec::with_capacity(side_faces.len() * 2);
    for &fi in &side_faces {
        let f = &mesh.faces[fi];
        let mat_id = f.mat_id;
        for [a, b, c] in mesh.triangulate_face(fi) {
            let orig_n = (mesh.verts[b] - mesh.verts[a])
                .cross(mesh.verts[c] - mesh.verts[a])
                .normalized();
            let mut tv = [0usize; 3];
            for (slot, &vi) in [a, b, c].iter().enumerate() {
                tv[slot] = match orig_to_wall[vi] {
                    Some(id) => id,
                    None => {
                        let p_in = mesh.verts[vi] + v_disp_side[vi] * inner_fac;
                        let id = wall.add_vert(p_in);
                        orig_to_wall[vi] = Some(id);
                        id
                    }
                };
            }
            let nfi = wall.add_face(smallvec![tv[0], tv[1], tv[2]], op_id, None);
            wall.faces[nfi].mat_id = mat_id;
            wall_orig_normals.push(orig_n);
        }
    }

    if let Some(zf) = z_floor {
        let bot_mat = mesh.faces[bot_faces[0]].mat_id;
        let (clipped, normals) =
            clip_and_cap_wall_z(&wall, &wall_orig_normals, &mut orig_to_wall, zf, true, bot_mat, op_id)?;
        wall = clipped;
        wall_orig_normals = normals;
    }
    if let Some(zc) = z_ceil {
        let top_mat = mesh.faces[top_faces[0]].mat_id;
        let (clipped, normals) =
            clip_and_cap_wall_z(&wall, &wall_orig_normals, &mut orig_to_wall, zc, false, top_mat, op_id)?;
        wall = clipped;
        let _ = normals;
    }

    let mut out = PolyMesh::new();
    out.materials = mesh.materials.clone();
    out.smooth_angle_deg = mesh.smooth_angle_deg;
    out.weighted_normals = mesh.weighted_normals;

    let mut outer_map: Vec<Option<usize>> = vec![None; nv];
    let mut dir_count: std::collections::BTreeMap<(usize, usize), usize> = std::collections::BTreeMap::new();
    for &fi in keep_faces {
        let f = &mesh.faces[fi];
        let k = f.verts.len();
        let mut ov: SmallVec<[usize; 4]> = SmallVec::with_capacity(k);
        for &vi in &f.verts {
            let oid = match outer_map[vi] {
                Some(id) => id,
                None => {
                    let p_out = mesh.verts[vi] + outer_v_disp[vi] * outer_fac;
                    let id = out.add_vert(p_out);
                    outer_map[vi] = Some(id);
                    id
                }
            };
            ov.push(oid);
        }
        let ofi = out.add_face(ov, op_id, Some("outer"));
        out.faces[ofi].mat_id = f.mat_id;
        for t in &f.tags {
            out.faces[ofi].add_tag(t.clone());
        }
        let orig_n = mesh.face_normal(fi);
        if orig_n.len_sq() > 1e-12 && out.face_normal(ofi).dot(orig_n) <= 1e-4 {
            return None;
        }
        for ci in 0..k {
            let a = f.verts[ci];
            let b = f.verts[(ci + 1) % k];
            *dir_count.entry((a, b)).or_insert(0) += 1;
        }
    }

    let inner_base = out.verts.len();
    for &v in &wall.verts {
        out.add_vert(v);
    }
    for f in &wall.faces {
        let mut iv: SmallVec<[usize; 4]> = f.verts.iter().map(|&vi| inner_base + vi).collect();
        iv.reverse();
        let ifi = out.add_face(iv, op_id, Some("cavity"));
        out.faces[ifi].mat_id = f.mat_id;
    }

    for (&(a, b), &cnt) in &dir_count {
        if cnt == 1 && !dir_count.contains_key(&(b, a)) {
            let oa = outer_map[a]?;
            let ob = outer_map[b]?;
            let ia = inner_base + orig_to_wall[a]?;
            let ib = inner_base + orig_to_wall[b]?;
            out.add_face(smallvec![ob, oa, ia, ib], op_id, Some("rim"));
        }
    }

    out.ensure_outward_winding();
    let inv = crate::MeshInvariants::compute(&out);
    if !inv.watertight
        || !inv.consistent_winding
        || inv.non_manifold_edges != 0
        || inv.boundary_edges != 0
        || inv.signed_volume <= 0.0
    {
        return None;
    }
    if crate::boolean::check_self_intersections(&out, 4_000_000) == crate::boolean::OverlapCheck::Overlap {
        return None;
    }
    Some(out)
}

/// x, y or z in either case, as mirror and align take it. Any other letter used to mean z.
/// Shell label per face (edge-connected component) and the number of shells.
fn shell_ids(mesh: &PolyMesh) -> (Vec<usize>, usize) {
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let nf = mesh.faces.len();
    let mut parent: Vec<usize> = (0..nf).collect();
    let mut first_face: HashMap<(usize, usize), usize> = HashMap::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let n = f.verts.len();
        for i in 0..n {
            let key = edge_key(f.verts[i], f.verts[(i + 1) % n]);
            if let Some(&other) = first_face.get(&key) {
                let ra = find(&mut parent, other);
                let rb = find(&mut parent, fi);
                parent[rb] = ra;
            } else {
                first_face.insert(key, fi);
            }
        }
    }
    let mut label_of_root = vec![usize::MAX; nf];
    let mut shell = vec![0usize; nf];
    let mut count = 0usize;
    for (fi, slot) in shell.iter_mut().enumerate() {
        let r = find(&mut parent, fi);
        if label_of_root[r] == usize::MAX {
            label_of_root[r] = count;
            count += 1;
        }
        *slot = label_of_root[r];
    }
    (shell, count)
}

/// Signed volume (divergence theorem, origin at 0) of each shell.
fn shell_signed_volumes(mesh: &PolyMesh, shell: &[usize], count: usize) -> Vec<f64> {
    let mut vol6 = vec![0.0f64; count];
    for fi in 0..mesh.faces.len() {
        for [a, b, c] in mesh.triangulate_face(fi) {
            vol6[shell[fi]] += mesh.verts[a].dot(mesh.verts[b].cross(mesh.verts[c]));
        }
    }
    vol6.iter().map(|v| v / 6.0).collect()
}

fn check_axis(axis: char) -> Result<(), String> {
    match axis.to_ascii_lowercase() {
        'x'..='z' => Ok(()),
        _ => Err(format!("invalid deform axis '{axis}' (use x, y, z)")),
    }
}

/// A flat part laid onto a turned surface: the wall of a cylinder, or of any profile of `(radius, z)`
/// points around the Z axis. See [`wrap_mesh`].
struct WrapProfile {
    /// Radius and height of each point, the length along the profile up to it, and the direction out.
    points: Vec<(f64, f64, f64, (f64, f64))>,
}

impl WrapProfile {
    fn new(profile: &[(f64, f64)]) -> Result<Self, String> {
        if profile.len() < 2 {
            return Err("wrap: profile needs at least 2 (r, z) points".into());
        }
        if profile.iter().any(|&(r, z)| !r.is_finite() || !z.is_finite() || r <= 0.0) {
            return Err("wrap: every profile radius must be above 0".into());
        }
        let mut dirs = Vec::with_capacity(profile.len() - 1);
        for w in profile.windows(2) {
            let (dr, dz) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
            let len = dr.hypot(dz);
            if len < 1e-9 {
                return Err("wrap: profile has the same point twice in a row".into());
            }
            dirs.push((dr / len, dz / len, len));
        }
        let mut along = 0.0;
        let mut points = Vec::with_capacity(profile.len());
        for (i, &(r, z)) in profile.iter().enumerate() {
            let (a, b) = (dirs[i.saturating_sub(1)], dirs[i.min(dirs.len() - 1)]);
            let (tr, tz) = (a.0 + b.0, a.1 + b.1);
            let len = tr.hypot(tz);
            if len < 0.2 {
                return Err(format!("wrap: the profile turns back on itself at ({r}, {z})"));
            }
            points.push((r, z, along, (tz / len, -tr / len)));
            along += dirs.get(i).map_or(0.0, |d| d.2);
        }
        Ok(Self { points })
    }

    /// Radius, height and outward direction `s` along the profile, straight on past its ends.
    fn at(&self, s: f64) -> (f64, f64, (f64, f64)) {
        let p = &self.points;
        let i = p.partition_point(|q| q.2 <= s).clamp(1, p.len() - 1);
        let (a, b) = (&p[i - 1], &p[i]);
        let t = (s - a.2) / (b.2 - a.2);
        let u = t.clamp(0.0, 1.0);
        let out = (a.3.0 + (b.3.0 - a.3.0) * u, a.3.1 + (b.3.1 - a.3.1) * u);
        let len = out.0.hypot(out.1).max(1e-12);
        (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, (out.0 / len, out.1 / len))
    }
}

/// Halve the edges of a triangle mesh that span more than `limit` along axis 0, 1 or 2, until none do.
/// Both sides of an edge split it at the same point, so a closed mesh stays closed.
fn split_long_edges(mut cur: PolyMesh, ax: usize, limit: f64, op_id: u32) -> PolyMesh {
    for _ in 0..16 {
        let mut half: HashMap<(usize, usize), usize> = HashMap::new();
        for f in &cur.faces {
            for k in 0..3 {
                let (a, b) = (f.verts[k], f.verts[(k + 1) % 3]);
                if (cur.verts[a].to_array()[ax] - cur.verts[b].to_array()[ax]).abs() > limit {
                    let next = cur.verts.len();
                    if let std::collections::hash_map::Entry::Vacant(e) = half.entry(edge_key(a, b)) {
                        e.insert(next);
                        let (lo, hi) = edge_key(a, b);
                        let mid = (cur.verts[lo] + cur.verts[hi]) * 0.5;
                        cur.verts.push(mid);
                    }
                }
            }
        }
        if half.is_empty() {
            break;
        }
        let mut out = PolyMesh::new();
        out.verts = std::mem::take(&mut cur.verts);
        out.materials = std::mem::take(&mut cur.materials);
        out.smooth_angle_deg = cur.smooth_angle_deg;
        out.weighted_normals = cur.weighted_normals;
        out.pivot = cur.pivot;
        for f in &cur.faces {
            let v = [f.verts[0], f.verts[1], f.verts[2]];
            let m = [0, 1, 2].map(|k| half.get(&edge_key(v[k], v[(k + 1) % 3])).copied());
            // Turned so that the case only depends on how many edges are halved.
            let k = match m {
                [Some(_), Some(_), None] | [Some(_), None, None] => 0,
                [None, Some(_), Some(_)] | [None, Some(_), None] => 1,
                [Some(_), None, Some(_)] | [None, None, Some(_)] => 2,
                _ => 0,
            };
            let (a, b, c) = (v[k], v[(k + 1) % 3], v[(k + 2) % 3]);
            let tris = match (m[k], m[(k + 1) % 3], m[(k + 2) % 3]) {
                (Some(p), Some(q), Some(r)) => vec![[a, p, r], [p, b, q], [r, q, c], [p, q, r]],
                (Some(p), Some(q), None) => vec![[p, b, q], [a, p, q], [a, q, c]],
                (Some(p), None, None) => vec![[a, p, c], [p, b, c]],
                _ => vec![[a, b, c]],
            };
            for t in tris {
                let id = out.add_face(SmallVec::from_slice(&t), op_id, None);
                let g = &mut out.faces[id];
                g.mat_id = f.mat_id;
                g.tags = f.tags.clone();
                g.lineage = f.lineage;
            }
        }
        cur = out;
    }
    cur
}

/// Lay a flat part around the Z axis. The part is modelled facing the front: X runs around the
/// surface, Z along the profile from its first point, and whatever stands towards the viewer (-Y)
/// stands off the surface. `y = 0` lies on it. The middle (`x = 0`) stays at the front. Widths are
/// true on the surface. Long edges are cut first, `segs` pieces to a full turn.
pub fn wrap_mesh(mesh: &PolyMesh, profile: &[(f64, f64)], segs: usize, op_id: u32) -> Result<PolyMesh, String> {
    if mesh.faces.is_empty() {
        return Err("wrap: empty mesh".into());
    }
    let prof = WrapProfile::new(profile)?;
    let bb = mesh.aabb();
    let radius = |z: f64| prof.at(z).0;
    // The narrowest place the part covers decides how finely it is cut and whether it still fits.
    let knots = || prof.points.iter().map(|p| p.2).filter(|&s| s > bb.min.z && s < bb.max.z);
    let r_min = knots().chain([bb.min.z, bb.max.z]).map(radius).fold(f64::INFINITY, f64::min);
    if r_min <= 1e-9 {
        return Err("wrap: past its end the profile runs into the axis; add a point to it".into());
    }
    let turn = std::f64::consts::TAU * r_min;
    if bb.max.x - bb.min.x > turn * (1.0 + 1e-6) {
        return Err(format!(
            "wrap: the part is {:.4} wide, more than once around ({turn:.4}); scale it down or use a larger radius",
            bb.max.x - bb.min.x
        ));
    }
    let step = turn / segs.clamp(8, 720) as f64;
    let mut cur = triangulate_for_deform(mesh, op_id);
    // A mesh that is mostly finer than the cuts only gets worse from them: there, just the long edges go.
    let long = |m: &PolyMesh, axis: usize, limit: f64| {
        let far = |f: &crate::mesh::Face| {
            let c = |k: usize| m.verts[f.verts[k]].to_array()[axis];
            c(0).max(c(1)).max(c(2)) - c(0).min(c(1)).min(c(2)) > limit
        };
        let n = m.faces.iter().filter(|f| far(f)).count();
        (n > 0, n * 5 > m.faces.len())
    };
    let (any, most) = long(&cur, 0, step * 1.5);
    if any && !most {
        cur = split_long_edges(cur, 0, step * 1.5, op_id);
    } else if any {
        let (from, to) = ((bb.min.x / step).floor() as i64, (bb.max.x / step).ceil() as i64);
        let planes: Vec<f64> = (from..=to).map(|k| k as f64 * step).collect();
        cur = cut_at_planes(cur, 0, &planes, op_id);
    }
    // Past its first and last point the profile runs straight on, so only the points between them bend.
    let inner = &prof.points[1..prof.points.len() - 1];
    let planes: Vec<f64> = inner.iter().map(|p| p.2).filter(|&s| s > bb.min.z && s < bb.max.z).collect();
    let gap = planes.windows(2).map(|w| w[1] - w[0]).fold(f64::INFINITY, f64::min);
    if !planes.is_empty() {
        let (any, most) = if gap.is_finite() { long(&cur, 2, gap * 1.5) } else { (true, true) };
        if any && !most {
            cur = split_long_edges(cur, 2, gap * 1.5, op_id);
        } else if any {
            cur = cut_at_planes(cur, 2, &planes, op_id);
        }
    }
    for v in &mut cur.verts {
        let (r, z, out) = prof.at(v.z);
        let rho = r - v.y * out.0;
        if rho <= 0.0 {
            return Err(format!("wrap: the part reaches the axis {:.4} behind the surface; make it thinner", v.y));
        }
        let (s, c) = (v.x / r).sin_cos();
        *v = Vec3::new(rho * s, -rho * c, z - v.y * out.1);
    }
    Ok(cur)
}

/// Non-linear Simple Deform modifiers (`bend`, `twist`, `taper`) matching Blender's SimpleDeform math.
pub fn deform_simple(
    mesh: &PolyMesh,
    mode: &str,
    axis: char,
    angle_deg: f64,
    factor: f64,
    subdivs: usize,
    op_id: u32,
) -> Result<PolyMesh, String> {
    check_axis(axis)?;
    if mesh.faces.is_empty() {
        return Err("deform: empty mesh".into());
    }
    let m_low = mode.to_lowercase();
    let auto_steps = if subdivs > 0 {
        subdivs.clamp(2, 24)
    } else if m_low == "taper" {
        8
    } else {
        ((angle_deg.abs() / 12.0).ceil() as usize).clamp(8, 24)
    };

    // Subdivide along longitudinal axis for smooth curvature
    let mut out = subdivide_across_axis(mesh, axis, auto_steps, op_id);
    let (shell, n_shells) = shell_ids(&out);
    let vol_before = shell_signed_volumes(&out, &shell, n_shells);
    let bb = out.aabb();
    let c = bb.center();
    let sz = bb.size();

    let (min_t, span_t) = match axis {
        'x' | 'X' => (bb.min.x, sz.x.max(1e-6)),
        'y' | 'Y' => (bb.min.y, sz.y.max(1e-6)),
        _ => (bb.min.z, sz.z.max(1e-6)),
    };

    match m_low.as_str() {
        "twist" => {
            let total_rad = angle_deg.to_radians();
            for v in &mut out.verts {
                let rel = *v - c;
                let u = match axis {
                    'x' | 'X' => (v.x - min_t) / span_t - 0.5,
                    'y' | 'Y' => (v.y - min_t) / span_t - 0.5,
                    _ => (v.z - min_t) / span_t - 0.5,
                };
                let (s, cs) = (u * total_rad).sin_cos();
                *v = match axis {
                    'x' | 'X' => Vec3::new(v.x, c.y + rel.y * cs - rel.z * s, c.z + rel.y * s + rel.z * cs),
                    'y' | 'Y' => Vec3::new(c.x + rel.x * cs + rel.z * s, v.y, c.z - rel.x * s + rel.z * cs),
                    _ => Vec3::new(c.x + rel.x * cs - rel.y * s, c.y + rel.x * s + rel.y * cs, v.z),
                };
            }
        }
        "taper" => {
            let k = factor.clamp(-0.95, 4.0);
            for v in &mut out.verts {
                let rel = *v - c;
                let u = match axis {
                    'x' | 'X' => (v.x - min_t) / span_t,
                    'y' | 'Y' => (v.y - min_t) / span_t,
                    _ => (v.z - min_t) / span_t,
                };
                let sc = (1.0 + k * u).max(0.05);
                *v = match axis {
                    'x' | 'X' => Vec3::new(v.x, c.y + rel.y * sc, c.z + rel.z * sc),
                    'y' | 'Y' => Vec3::new(c.x + rel.x * sc, v.y, c.z + rel.z * sc),
                    _ => Vec3::new(c.x + rel.x * sc, c.y + rel.y * sc, v.z),
                };
            }
        }
        "bend" => {
            let total_rad = angle_deg.to_radians();
            if total_rad.abs() > 1e-5 {
                // Arc radius R = L / theta so arc length along neutral center axis is preserved!
                let radius = span_t / total_rad;
                for v in &mut out.verts {
                    let rel = *v - c;
                    match axis {
                        // Bend along X (curving toward +Z)
                        'x' | 'X' => {
                            let theta = rel.x / radius;
                            let r = radius - rel.z;
                            let (s, cs) = theta.sin_cos();
                            *v = Vec3::new(c.x + r * s, v.y, c.z + radius - r * cs);
                        }
                        // Bend along Y (curving toward +Z)
                        'y' | 'Y' => {
                            let theta = rel.y / radius;
                            let r = radius - rel.z;
                            let (s, cs) = theta.sin_cos();
                            *v = Vec3::new(v.x, c.y + r * s, c.z + radius - r * cs);
                        }
                        // Bend along Z (curving toward +X)
                        _ => {
                            let theta = rel.z / radius;
                            let r = radius - rel.x;
                            let (s, cs) = theta.sin_cos();
                            *v = Vec3::new(c.x + radius - r * cs, v.y, c.z + r * s);
                        }
                    }
                }
            }
        }
        other => return Err(format!("deform: unknown mode '{other}' (expected bend|twist|taper|curve|lattice)")),
    }

    let vol_after = shell_signed_volumes(&out, &shell, n_shells);
    for (fi, &sh) in shell.iter().enumerate() {
        if vol_before[sh] * vol_after[sh] < 0.0 {
            out.flip_face(fi);
        }
    }
    Ok(out)
}

/// Deform a mesh smoothly along a 3D polyline/curve using twist-free parallel transport frames.
pub fn deform_curve(
    mesh: &PolyMesh,
    path: &[Vec3],
    axis: char,
    op_id: u32,
) -> Result<PolyMesh, String> {
    check_axis(axis)?;
    if path.len() < 2 {
        return Err("deform_curve requires at least 2 path points".into());
    }
    if path.len() > 256 {
        return Err("deform_curve exceeds 256 path points".into());
    }
    let mut out = subdivide_across_axis(mesh, axis, path.len().clamp(8, 24), op_id);
    let bb = out.aabb();
    let c = bb.center();
    let sz = bb.size();

    // Arc-length parameterization of path
    let mut cum = vec![0.0f64; path.len()];
    for i in 1..path.len() {
        cum[i] = cum[i - 1] + (path[i] - path[i - 1]).len();
    }
    let total_len = *cum.last().unwrap_or(&0.0);
    if total_len < 1e-6 {
        return Err("deform_curve path has zero length".into());
    }

    // Build parallel-transport frames (T, N, B) along path
    let n = path.len();
    let mut tangents = Vec::with_capacity(n);
    for i in 0..n {
        let t = if i == 0 {
            path[1] - path[0]
        } else if i == n - 1 {
            path[n - 1] - path[n - 2]
        } else {
            path[i + 1] - path[i - 1]
        };
        tangents.push(t.normalized());
    }
    let mut normals = Vec::with_capacity(n);
    let mut binormals = Vec::with_capacity(n);
    let mut cur_n = if tangents[0].z.abs() < 0.9 {
        tangents[0].cross(Vec3::Z).normalized()
    } else {
        tangents[0].cross(Vec3::Y).normalized()
    };
    let mut cur_b = tangents[0].cross(cur_n).normalized();
    normals.push(cur_n);
    binormals.push(cur_b);
    for i in 1..n {
        let ax = tangents[i - 1].cross(tangents[i]);
        let sa = ax.len();
        if sa > 1e-9 {
            let k = ax / sa;
            let ang = sa.atan2(tangents[i - 1].dot(tangents[i]).clamp(-1.0, 1.0));
            let (s, cs) = ang.sin_cos();
            cur_n = (cur_n * cs + k.cross(cur_n) * s + k * (k.dot(cur_n) * (1.0 - cs))).normalized();
            cur_b = tangents[i].cross(cur_n).normalized();
        }
        normals.push(cur_n);
        binormals.push(cur_b);
    }

    let (min_t, span_t) = match axis {
        'x' | 'X' => (bb.min.x, sz.x.max(1e-6)),
        'y' | 'Y' => (bb.min.y, sz.y.max(1e-6)),
        _ => (bb.min.z, sz.z.max(1e-6)),
    };

    for v in &mut out.verts {
        let (u, lx, ly) = match axis {
            'x' | 'X' => ((v.x - min_t) / span_t, v.y - c.y, v.z - c.z),
            'y' | 'Y' => ((v.y - min_t) / span_t, v.x - c.x, v.z - c.z),
            _ => ((v.z - min_t) / span_t, v.x - c.x, v.y - c.y),
        };
        let target_s = u.clamp(0.0, 1.0) * total_len;
        let idx = cum.partition_point(|&s| s < target_s).saturating_sub(1).min(n - 2);
        let seg_l = (cum[idx + 1] - cum[idx]).max(1e-9);
        let frac = ((target_s - cum[idx]) / seg_l).clamp(0.0, 1.0);
        let p = path[idx] * (1.0 - frac) + path[idx + 1] * frac;
        let nn = (normals[idx] * (1.0 - frac) + normals[idx + 1] * frac).normalized();
        let nb = (binormals[idx] * (1.0 - frac) + binormals[idx + 1] * frac).normalized();
        *v = p + nn * lx + nb * ly;
    }

    out.ensure_outward_winding();
    Ok(out)
}

/// Trilinear 3D Free-Form Deformation (FFD Lattice) mapping the mesh AABB into 8 deformed corner points:
/// order: `[000, 100, 010, 110, 001, 101, 011, 111]` in `(x, y, z)` bit order.
pub fn deform_lattice(mesh: &PolyMesh, corners: &[Vec3; 8], op_id: u32) -> Result<PolyMesh, String> {
    if mesh.faces.is_empty() {
        return Err("lattice: empty mesh".into());
    }
    let mut out = subdivide_for_deform(mesh, 'z', 6, op_id);
    let bb = out.aabb();
    let sz = bb.size();
    let sx = sz.x.max(1e-6);
    let sy = sz.y.max(1e-6);
    let sz_l = sz.z.max(1e-6);

    for v in &mut out.verts {
        let u = ((v.x - bb.min.x) / sx).clamp(0.0, 1.0);
        let w = ((v.y - bb.min.y) / sy).clamp(0.0, 1.0);
        let t = ((v.z - bb.min.z) / sz_l).clamp(0.0, 1.0);
        let c00 = corners[0] * (1.0 - u) + corners[1] * u;
        let c10 = corners[2] * (1.0 - u) + corners[3] * u;
        let c01 = corners[4] * (1.0 - u) + corners[5] * u;
        let c11 = corners[6] * (1.0 - u) + corners[7] * u;
        let c0 = c00 * (1.0 - w) + c10 * w;
        let c1 = c01 * (1.0 - w) + c11 * w;
        *v = c0 * (1.0 - t) + c1 * t;
    }
    out.ensure_outward_winding();
    Ok(out)
}

/// Integer hash used by [`fbm3`].
fn noise_hash(x: i64, y: i64, z: i64, seed: u32) -> f64 {
    let mut h = (x as u64).wrapping_mul(0x9E37_79B1_85EB_CA87)
        ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9)
        ^ (seed as u64).wrapping_mul(0x27D4_EB2F_1656_67C5);
    h ^= h >> 31;
    h = h.wrapping_mul(0x7FB5_D329_728E_A185);
    h ^= h >> 27;
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Smooth value noise in `0..1`.
fn value_noise3(p: Vec3, seed: u32) -> f64 {
    let (fx, fy, fz) = (p.x.floor(), p.y.floor(), p.z.floor());
    let (ix, iy, iz) = (fx as i64, fy as i64, fz as i64);
    let s = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (tx, ty, tz) = (s(p.x - fx), s(p.y - fy), s(p.z - fz));
    let mut acc = 0.0;
    for c in 0..8i64 {
        let (dx, dy, dz) = (c & 1, (c >> 1) & 1, (c >> 2) & 1);
        let w = (if dx == 1 { tx } else { 1.0 - tx })
            * (if dy == 1 { ty } else { 1.0 - ty })
            * (if dz == 1 { tz } else { 1.0 - tz });
        acc += w * noise_hash(ix + dx, iy + dy, iz + dz, seed);
    }
    acc
}

/// Fractal value noise centred on zero, roughly in `-1..1`.
pub fn fbm3(p: Vec3, octaves: u32, seed: u32) -> f64 {
    let (mut sum, mut amp, mut total, mut q) = (0.0, 1.0, 0.0, p);
    for o in 0..octaves.clamp(1, 12) {
        sum += amp * (value_noise3(q, seed.wrapping_add(o * 7919)) - 0.5);
        total += amp;
        amp *= 0.5;
        q = q * 2.03;
    }
    2.0 * sum / total
}

/// Push every vertex along its area-weighted normal by fractal noise:
/// `amount * fbm(p * scale)`, so offsets reach about `+-amount` metres.
/// Vertices are shared, so a closed mesh stays closed. Subdivide first
/// (`subsurf`, a finer `icosphere`) for detail finer than the mesh.
pub fn deform_noise(mesh: &PolyMesh, amount: f64, scale: f64, octaves: u32, seed: u32, op_id: u32) -> Result<PolyMesh, String> {
    if mesh.faces.is_empty() {
        return Err("noise: empty mesh".into());
    }
    if !amount.is_finite() || !scale.is_finite() || scale <= 0.0 {
        return Err("noise: amount must be finite and scale positive".into());
    }
    let mut normals = vec![Vec3::ZERO; mesh.verts.len()];
    for (fi, f) in mesh.faces.iter().enumerate() {
        // Newell normal, scaled by face area.
        let n = mesh.face_normal(fi) * mesh.face_area(fi);
        for &v in &f.verts {
            normals[v] += n;
        }
    }
    let mut out = mesh.clone();
    for (v, n) in out.verts.iter_mut().zip(&normals) {
        if n.len_sq() <= 1e-30 {
            continue;
        }
        let d = amount * fbm3(*v * scale, octaves, seed);
        *v += n.normalized() * d;
    }
    for f in &mut out.faces {
        f.op_id = op_id;
    }
    out.ensure_outward_winding();
    Ok(out)
}
