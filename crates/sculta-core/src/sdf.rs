//! Signed-distance voxel modelling: smooth unions with a fillet radius (`blend`) and surfaces grown
//! along their normals (`offset`), optionally rounded into a clip region.
//!
//! Every input mesh becomes a narrow-band signed distance field on one shared grid: exact
//! point-to-triangle distance within the band, sign from scanline winding (so inputs must be
//! closed). Fields are combined with the polynomial smooth minimum and the zero level set is
//! extracted with Surface Nets, pinch-repaired like `remesh`, then projected onto the true iso
//! surface. Each output face takes the material of the input it lies closest to.

use crate::math::{Aabb, Vec3};
use crate::mesh::{Material, PolyMesh};
use smallvec::smallvec;

/// Most grid nodes one field may use (about 100 MB per input at 6 bytes a node).
pub const MAX_NODES: usize = 16_000_000;
/// Most grid nodes when the caller has lifted the face limit (about 1 GB of memory while building).
pub const MAX_NODES_LARGE: usize = 100_000_000;
/// Most nodes along one axis.
pub const MAX_AXIS: usize = 640;

/// Polynomial smooth minimum: `min(a, b)` with the corner rounded over a width of `k`.
#[inline]
pub fn smin(a: f64, b: f64, k: f64) -> f64 {
    if k <= 0.0 {
        return a.min(b);
    }
    let h = (k - (a - b).abs()).max(0.0) / k;
    a.min(b) - h * h * k * 0.25
}

/// Polynomial smooth maximum (smooth intersection).
#[inline]
pub fn smax(a: f64, b: f64, k: f64) -> f64 {
    -smin(-a, -b, k)
}

/// A regular grid of sample nodes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: Vec3,
    pub h: f64,
    pub nx: usize,
    pub ny: usize,
    pub nz: usize,
}

impl Grid {
    /// A grid covering `bb` plus `pad` on every side with spacing about `h`. The spacing grows when
    /// the requested one would exceed [`MAX_AXIS`] or [`MAX_NODES`].
    pub fn around(bb: &Aabb, h: f64, pad: f64) -> Grid {
        Self::around_within(bb, h, pad, MAX_NODES)
    }

    /// [`Grid::around`] with a chosen node limit. Above [`MAX_NODES`] only the total counts.
    pub fn around_within(bb: &Aabb, h: f64, pad: f64, max_nodes: usize) -> Grid {
        let max_axis = if max_nodes > MAX_NODES { usize::MAX } else { MAX_AXIS };
        let size = bb.size();
        let mut h = h.max(1e-5);
        loop {
            let n = |s: f64| ((s + 2.0 * pad) / h).ceil() as usize + 3;
            let (nx, ny, nz) = (n(size.x), n(size.y), n(size.z));
            if nx.max(ny).max(nz) <= max_axis && nx.saturating_mul(ny).saturating_mul(nz) <= max_nodes {
                let origin = bb.min - Vec3::new(pad + h, pad + h, pad + h);
                return Grid { origin, h, nx, ny, nz };
            }
            h *= 1.15;
        }
    }

    /// The nodes of this grid within `pad` of `bb`, as a grid of its own, and the index of its first node.
    fn window(&self, bb: &Aabb, pad: f64) -> (Grid, [usize; 3]) {
        let span = |lo: f64, hi: f64, orig: f64, n: usize| {
            let a = (((lo - pad - orig) / self.h).floor() - 1.0).clamp(0.0, (n - 1) as f64) as usize;
            let b = (((hi + pad - orig) / self.h).ceil() + 1.0).clamp(a as f64, (n - 1) as f64) as usize;
            (a, b - a + 1)
        };
        let (x, nx) = span(bb.min.x, bb.max.x, self.origin.x, self.nx);
        let (y, ny) = span(bb.min.y, bb.max.y, self.origin.y, self.ny);
        let (z, nz) = span(bb.min.z, bb.max.z, self.origin.z, self.nz);
        (Grid { origin: self.pos(x, y, z), h: self.h, nx, ny, nz }, [x, y, z])
    }

    pub fn len(&self) -> usize {
        self.nx * self.ny * self.nz
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn idx(&self, x: usize, y: usize, z: usize) -> usize {
        (z * self.ny + y) * self.nx + x
    }

    #[inline]
    pub fn pos(&self, x: usize, y: usize, z: usize) -> Vec3 {
        self.origin + Vec3::new(x as f64 * self.h, y as f64 * self.h, z as f64 * self.h)
    }

    /// Trilinear sample of a node field at `p` (clamped to the grid).
    pub fn sample(&self, field: &[f32], p: Vec3) -> f64 {
        let g = (p - self.origin) * (1.0 / self.h);
        let cl = |v: f64, n: usize| v.clamp(0.0, (n - 1) as f64 - 1e-9);
        let (gx, gy, gz) = (cl(g.x, self.nx), cl(g.y, self.ny), cl(g.z, self.nz));
        let (x0, y0, z0) = (gx.floor() as usize, gy.floor() as usize, gz.floor() as usize);
        let (x1, y1, z1) = ((x0 + 1).min(self.nx - 1), (y0 + 1).min(self.ny - 1), (z0 + 1).min(self.nz - 1));
        let (fx, fy, fz) = (gx - x0 as f64, gy - y0 as f64, gz - z0 as f64);
        let v = |x, y, z| f64::from(field[self.idx(x, y, z)]);
        let c00 = v(x0, y0, z0) * (1.0 - fx) + v(x1, y0, z0) * fx;
        let c10 = v(x0, y1, z0) * (1.0 - fx) + v(x1, y1, z0) * fx;
        let c01 = v(x0, y0, z1) * (1.0 - fx) + v(x1, y0, z1) * fx;
        let c11 = v(x0, y1, z1) * (1.0 - fx) + v(x1, y1, z1) * fx;
        let c0 = c00 * (1.0 - fy) + c10 * fy;
        let c1 = c01 * (1.0 - fy) + c11 * fy;
        c0 * (1.0 - fz) + c1 * fz
    }

    /// Index of the node nearest `p`.
    pub fn nearest(&self, p: Vec3) -> usize {
        let g = (p - self.origin) * (1.0 / self.h);
        let r = |v: f64, n: usize| (v.round().max(0.0) as usize).min(n - 1);
        self.idx(r(g.x, self.nx), r(g.y, self.ny), r(g.z, self.nz))
    }
}

/// Squared distance from `p` to triangle `abc` (Ericson, Real-Time Collision Detection 5.1.5).
pub fn tri_dist_sq(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> f64 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return ap.len_sq();
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return bp.len_sq();
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (p - (a + ab * v)).len_sq();
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return cp.len_sq();
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (p - (a + ac * w)).len_sq();
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (p - (b + (c - b) * w)).len_sq();
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    (p - (a + ab * v + ac * w)).len_sq()
}

/// A narrow-band signed distance field of one mesh, and the material slot of its nearest face.
pub struct MeshField {
    pub d: Vec<f32>,
    pub mat: Vec<u16>,
}

/// Signed distance to `mesh` at every node of `grid`, exact within `band` of the surface and
/// clamped to `+-band` beyond it. Negative inside. The mesh must be closed for the sign.
pub fn mesh_field(mesh: &PolyMesh, grid: &Grid, band: f64) -> MeshField {
    let n = grid.len();
    let b2 = band * band;
    let mut d2 = vec![b2 as f32; n];
    let mut mat = vec![0u16; n];
    let (o, h) = (grid.origin, grid.h);
    let inv_h = 1.0 / h;
    let range = |lo: f64, hi: f64, orig: f64, cnt: usize| -> (usize, usize) {
        let a = ((lo - orig) * inv_h).ceil().max(0.0) as usize;
        let b = (((hi - orig) * inv_h).floor().max(-1.0) as isize).min(cnt as isize - 1);
        (a, if b < 0 { 0 } else { b as usize + 1 })
    };
    // Rows along x for the inside test: (x of crossing, winding step).
    let mut rows: Vec<Vec<(f64, i8)>> = vec![Vec::new(); grid.ny * grid.nz];
    let (jy, jz) = (1.137e-7 * h, 2.713e-7 * h);
    for fi in 0..mesh.faces.len() {
        let mid = mesh.faces[fi].mat_id;
        for [ia, ib, ic] in mesh.triangulate_face(fi) {
            let (a, b, c) = (mesh.verts[ia], mesh.verts[ib], mesh.verts[ic]);
            let lo = a.min(b).min(c);
            let hi = a.max(b).max(c);
            let (x0, x1) = range(lo.x - band, hi.x + band, o.x, grid.nx);
            let (y0, y1) = range(lo.y - band, hi.y + band, o.y, grid.ny);
            let (z0, z1) = range(lo.z - band, hi.z + band, o.z, grid.nz);
            for z in z0..z1 {
                for y in y0..y1 {
                    let base = grid.idx(0, y, z);
                    for x in x0..x1 {
                        let p = grid.pos(x, y, z);
                        let dd = tri_dist_sq(p, a, b, c) as f32;
                        let i = base + x;
                        if dd < d2[i] {
                            d2[i] = dd;
                            mat[i] = mid;
                        }
                    }
                }
            }
            // Crossings of x-parallel rays through node (y, z) with the triangle.
            let det = (b.y - a.y) * (c.z - a.z) - (b.z - a.z) * (c.y - a.y);
            if det.abs() < 1e-20 {
                continue;
            }
            let step: i8 = if det > 0.0 { 1 } else { -1 };
            // Widened a little: the barycentric test below rejects the extra nodes.
            let eps = 1e-3 * h;
            let (ry0, ry1) = range(lo.y - eps, hi.y + eps, o.y, grid.ny);
            let (rz0, rz1) = range(lo.z - eps, hi.z + eps, o.z, grid.nz);
            for z in rz0..rz1 {
                let pz = o.z + z as f64 * h + jz;
                for y in ry0..ry1 {
                    let py = o.y + y as f64 * h + jy;
                    // Barycentric coordinates of (py, pz) in the yz projection.
                    let u = ((py - a.y) * (c.z - a.z) - (pz - a.z) * (c.y - a.y)) / det;
                    let v = ((b.y - a.y) * (pz - a.z) - (b.z - a.z) * (py - a.y)) / det;
                    if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
                        let x = a.x + u * (b.x - a.x) + v * (c.x - a.x);
                        rows[z * grid.ny + y].push((x, step));
                    }
                }
            }
        }
    }
    let mut d: Vec<f32> = d2.iter().map(|v| v.sqrt()).collect();
    for z in 0..grid.nz {
        for y in 0..grid.ny {
            let row = &mut rows[z * grid.ny + y];
            if row.len() < 2 {
                continue;
            }
            row.sort_unstable_by(|p, q| p.0.total_cmp(&q.0));
            let mut wind = 0i32;
            for k in 0..row.len() - 1 {
                wind += i32::from(row[k].1);
                if wind == 0 {
                    continue;
                }
                let (xa, xb) = range(row[k].0, row[k + 1].0, o.x, grid.nx);
                let base = grid.idx(0, y, z);
                for x in xa..xb {
                    d[base + x] = -d[base + x];
                }
            }
        }
    }
    MeshField { d, mat }
}

/// `f(item)` for every item, spread over threads where the platform has them.
pub(crate) fn par_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len()).max(1);
        if threads > 1 {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let mut out: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
            let results = std::sync::Mutex::new(&mut out);
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= items.len() {
                            break;
                        }
                        let r = f(&items[i]);
                        if let Ok(mut guard) = results.lock() {
                            guard[i] = Some(r);
                        }
                    });
                }
            });
            return out.into_iter().map(|r| r.expect("every index is filled by a worker")).collect();
        }
    }
    items.iter().map(f).collect()
}

/// What an SDF build did, for notes.
#[derive(Clone, Debug, PartialEq)]
pub struct SdfReport {
    /// Voxel size used (larger than requested when the grid would have been too big).
    pub voxel: f64,
    pub nodes: usize,
    pub coarsened: bool,
    /// Share of the inputs' surface that is thinner than the grid can hold and is missing from the
    /// result (0 to 1). Measured for a plain union, and for a soft cut (the body and the cutters,
    /// each against its own field, so the cut itself does not count).
    pub lost: f64,
}

/// How [`build`] combines its inputs.
pub struct SdfSpec<'a> {
    pub inputs: &'a [PolyMesh],
    /// Smooth-union fillet width (0 = hard union).
    pub k: f64,
    /// Grow (> 0) or shrink (< 0) the union along its normals.
    pub offset: f64,
    /// Keep only what lies inside this closed mesh, with the cut edge rounded by `round`.
    pub clip: Option<&'a PolyMesh>,
    pub round: f64,
    /// Requested voxel size (> 0).
    pub voxel: f64,
    /// Most grid nodes, usually [`MAX_NODES`]. A bigger model gets larger voxels.
    pub max_nodes: usize,
    /// One join width per input, in input order (`k` is then ignored, pass the largest of them as `k`).
    /// Empty = `k` for every input. Input `i` is smooth-joined to the inputs before it with `ks[i]`.
    pub ks: &'a [f64],
}

/// Build the zero level set of `smax(smin_k(inputs) - offset, clip, round)`.
pub fn build(spec: &SdfSpec<'_>, op_id: u32) -> Result<(PolyMesh, SdfReport), String> {
    let SdfSpec { inputs, k, offset, clip, round, voxel, max_nodes, ks } = *spec;
    for (name, v) in [("k", k), ("round", round), ("voxel_size", voxel)] {
        if !v.is_finite() || v < 0.0 {
            return Err(format!("{name} must be finite and >= 0 (got {v})"));
        }
    }
    if !offset.is_finite() {
        return Err(format!("offset must be finite (got {offset})"));
    }
    if voxel <= 0.0 {
        return Err("voxel_size must be > 0".into());
    }
    if inputs.is_empty() || inputs.iter().all(|m| m.faces.is_empty()) {
        return Err("no input meshes".into());
    }
    if !ks.is_empty() && ks.len() != inputs.len() {
        return Err(format!("k needs one width per mesh ({} given for {})", ks.len(), inputs.len()));
    }
    if let Some(bad) = ks.iter().find(|v| !v.is_finite() || **v < 0.0) {
        return Err(format!("k must be finite and >= 0 (got {bad})"));
    }
    let kmax = ks.iter().fold(k, |m, &v| m.max(v));
    let mut bb = Aabb::empty();
    for m in inputs {
        for &v in &m.verts {
            bb.include(v);
        }
    }
    let grow = offset.max(0.0) + kmax * 0.25;
    if let Some(c) = clip {
        let cb = c.aabb();
        let r = round;
        bb.min = bb.min.max(cb.min - Vec3::new(r, r, r));
        bb.max = bb.max.min(cb.max + Vec3::new(r, r, r));
        if bb.min.x > bb.max.x || bb.min.y > bb.max.y || bb.min.z > bb.max.z {
            return Err("the clip region does not overlap the mesh".into());
        }
    }
    let grid0 = Grid::around_within(&bb, voxel, grow + 2.0 * voxel, max_nodes);
    let h = grid0.h;
    let band = kmax + offset.abs() + round + 3.0 * h;
    let grid = Grid::around_within(&bb, h, grow + 2.0 * h, max_nodes);
    // Each input only fills the part of the grid around it: many small pieces of a big model
    // would otherwise each need a field the size of the whole.
    let fields: Vec<PartField> = par_map(inputs, |m| {
        let (window, first) = grid.window(&m.aabb(), band);
        PartField { field: mesh_field(m, &window, band), window, first, band }
    });
    let clip_field = clip.map(|c| mesh_field(c, &grid, band).d);

    let n = grid.len();
    let mut field = vec![band as f32; n];
    for (i, f) in fields.iter().enumerate() {
        let k_in = if ks.is_empty() { k } else { ks[i] };
        let (w, [x0, y0, z0]) = (&f.window, f.first);
        for z in 0..w.nz {
            for y in 0..w.ny {
                let (from, to) = (w.idx(0, y, z), grid.idx(x0, y0 + y, z0 + z));
                for x in 0..w.nx {
                    let v = &mut field[to + x];
                    *v = smin(f64::from(*v), f64::from(f.field.d[from + x]), k_in) as f32;
                }
            }
        }
    }
    if offset != 0.0 || clip_field.is_some() {
        for (i, out) in field.iter_mut().enumerate() {
            let mut acc = f64::from(*out) - offset;
            if let Some(c) = &clip_field {
                acc = smax(acc, f64::from(c[i]), round);
            }
            *out = acc as f32;
        }
    }
    let lost = if offset >= 0.0 && clip.is_none() { lost_share(inputs, &grid, &field) } else { 0.0 };
    if offset >= 0.0 && clip.is_none() {
        drop_specks(&grid, &mut field);
    }
    let mut out = surface(&grid, &mut field, op_id, "sdf")?;
    assign_materials(&mut out, inputs, &fields, false);
    out.smooth_angle_deg = inputs.iter().find_map(|m| m.smooth_angle_deg).or(Some(75.0));
    out.weighted_normals = inputs.iter().any(|m| m.weighted_normals);
    let report = SdfReport { voxel: h, nodes: n, coarsened: h > voxel * 1.0001, lost };
    Ok((out, report))
}

/// A smooth subtraction: the zero level set of `smax(body, -cutters, k)`, so the hollow's rim is
/// rounded over `k` where the hard Boolean cut leaves an edge. `inputs[0]` is the body and
/// `inputs[1..]` the cutters, which are unioned (their fields combine with `min`). The result never
/// grows past the body. `voxel` is the grid size (0 = chosen from the body and `k`).
pub fn soft_cut(inputs: &[PolyMesh], k: f64, voxel: f64, max_nodes: usize, op_id: u32) -> Result<(PolyMesh, SdfReport), String> {
    if !k.is_finite() || k <= 0.0 {
        return Err(format!("k must be finite and > 0 (got {k})"));
    }
    if !voxel.is_finite() || voxel < 0.0 {
        return Err(format!("voxel_size must be finite and >= 0 (got {voxel})"));
    }
    let Some(body) = inputs.first() else {
        return Err("no input meshes".into());
    };
    if body.faces.is_empty() {
        return Err("no input meshes".into());
    }
    let bb = body.aabb();
    let diag = bb.size().len().max(1e-4);
    let voxel = if voxel > 0.0 { voxel } else { (diag / 100.0).min(k * 0.5).max(diag / 400.0) };
    let grow = k * 0.25;
    let grid0 = Grid::around_within(&bb, voxel, grow + 2.0 * voxel, max_nodes);
    let h = grid0.h;
    let band = k + 3.0 * h;
    let grid = Grid::around_within(&bb, h, grow + 2.0 * h, max_nodes);
    let fields: Vec<PartField> = par_map(inputs, |m| {
        let (window, first) = grid.window(&m.aabb(), band);
        PartField { field: mesh_field(m, &window, band), window, first, band }
    });
    // Far from a part its field is the full band, so an empty region is "outside" for every part.
    let n = grid.len();
    let mut body_d = vec![band as f32; n];
    let mut cutter_d = vec![band as f32; n];
    for (i, f) in fields.iter().enumerate() {
        let target = if i == 0 { &mut body_d } else { &mut cutter_d };
        let (w, [x0, y0, z0]) = (&f.window, f.first);
        for z in 0..w.nz {
            for y in 0..w.ny {
                let (from, to) = (w.idx(0, y, z), grid.idx(x0, y0 + y, z0 + z));
                for x in 0..w.nx {
                    let (v, d) = (&mut target[to + x], f.field.d[from + x]);
                    *v = if i == 0 { d } else { v.min(d) };
                }
            }
        }
    }
    // Each part is measured against its own field, so the subtraction itself does not count as loss.
    let lost = lost_share(&inputs[..1], &grid, &body_d).max(if inputs.len() > 1 {
        lost_share(&inputs[1..], &grid, &cutter_d)
    } else {
        0.0
    });
    let mut field: Vec<f32> = body_d
        .iter()
        .zip(&cutter_d)
        .map(|(&b, &c)| smax(f64::from(b), -f64::from(c), k) as f32)
        .collect();
    let mut out = surface(&grid, &mut field, op_id, "sdf")?;
    // A wall belongs to the cutter it lies on, so distances are unsigned: a body that contains the
    // wall must not win over the cutter's own surface.
    assign_materials(&mut out, inputs, &fields, true);
    out.smooth_angle_deg = body.smooth_angle_deg.or(Some(75.0));
    out.weighted_normals = body.weighted_normals;
    let report = SdfReport { voxel: h, nodes: n, coarsened: h > voxel * 1.0001, lost };
    Ok((out, report))
}

/// The field of one input on its own part of the shared grid.
struct PartField {
    field: MeshField,
    window: Grid,
    /// Index of the window's first node in the shared grid.
    first: [usize; 3],
    band: f64,
}

impl PartField {
    /// Signed distance at `p` and the material slot there. Outside the window it is the full band.
    fn at(&self, p: Vec3) -> (f64, usize) {
        let w = &self.window;
        let g = (p - w.origin) * (1.0 / w.h);
        let within = |v: f64, n: usize| v >= 0.0 && v <= (n - 1) as f64;
        let mat = self.field.mat[w.nearest(p)] as usize;
        if within(g.x, w.nx) && within(g.y, w.ny) && within(g.z, w.nz) {
            (w.sample(&self.field.d, p), mat)
        } else {
            (self.band, mat)
        }
    }
}

/// Remove crumbs and fill pinholes of a few nodes. A wall about as thin as a voxel breaks up into
/// them, and they are too small to be a shape. Nothing changes when there is nothing bigger.
fn drop_specks(grid: &Grid, field: &mut [f32]) {
    const MOST: usize = 27;
    const SMALL: u8 = 1;
    const BIG: u8 = 2;
    let (row, layer) = (grid.nx, grid.nx * grid.ny);
    let n = field.len();
    let mut seen = vec![0u8; n];
    let mut specks: Vec<usize> = Vec::new();
    let mut big_inside = false;
    let mut group: Vec<usize> = Vec::with_capacity(MOST + 8);
    for seed in 0..n {
        if seen[seed] != 0 {
            continue;
        }
        let inside = field[seed] < 0.0;
        group.clear();
        group.push(seed);
        seen[seed] = SMALL;
        let (mut next, mut big) = (0, false);
        while next < group.len() && !big {
            let i = group[next];
            next += 1;
            let (x, y) = (i % row, (i / row) % grid.ny);
            let around = [
                (x > 0).then(|| i - 1),
                (x + 1 < grid.nx).then(|| i + 1),
                (y > 0).then(|| i - row),
                (y + 1 < grid.ny).then(|| i + row),
                (i >= layer).then(|| i - layer),
                (i + layer < n).then(|| i + layer),
            ];
            for j in around.into_iter().flatten() {
                if (field[j] < 0.0) != inside || seen[j] == SMALL {
                    continue;
                }
                if seen[j] == BIG {
                    big = true;
                    break;
                }
                seen[j] = SMALL;
                group.push(j);
            }
            big |= group.len() > MOST;
        }
        if big {
            for &i in &group {
                seen[i] = BIG;
            }
            big_inside |= inside;
        } else {
            specks.extend_from_slice(&group);
        }
    }
    if big_inside {
        let tiny = (1e-4 * grid.h) as f32;
        for i in specks {
            field[i] = if field[i] < 0.0 { tiny } else { -tiny };
        }
    }
}

/// Share of the inputs' area where the grid has no inside node next to the surface. A surface
/// through a cell always has corners on both sides, unless the piece is thinner than the cell.
fn lost_share(inputs: &[PolyMesh], grid: &Grid, field: &[f32]) -> f64 {
    let (mut all, mut lost) = (0.0, 0.0);
    for m in inputs {
        for fi in 0..m.faces.len() {
            for t in m.triangulate_face(fi) {
                let [a, b, c] = t.map(|v| m.verts[v]);
                let across = (b - a).cross(c - a);
                let area = across.len() * 0.5;
                if area <= 0.0 {
                    continue;
                }
                // Just under the surface, so a face lying in a plane of nodes looks at the cell inside.
                let a = a - across.normalized() * (0.1 * grid.h);
                let (b, c) = (b - m.verts[t[0]] + a, c - m.verts[t[0]] + a);
                let n = ((area.sqrt() / (2.0 * grid.h)).ceil() as usize).clamp(1, 16);
                let mut out = 0usize;
                for i in 0..n {
                    for j in 0..n {
                        // Even samples of a square, folded onto the triangle.
                        let (mut u, mut v) = ((i as f64 + 0.5) / n as f64, (j as f64 + 0.25) / n as f64);
                        if u + v > 1.0 {
                            (u, v) = (1.0 - u, 1.0 - v);
                        }
                        let p = a + (b - a) * u + (c - a) * v;
                        let g = (p - grid.origin) * (1.0 / grid.h);
                        let (x, y, z) = (g.x as usize, g.y as usize, g.z as usize);
                        if x + 1 >= grid.nx || y + 1 >= grid.ny || z + 1 >= grid.nz {
                            continue;
                        }
                        let empty = (0..8).all(|c| field[grid.idx(x + (c & 1), y + ((c >> 1) & 1), z + (c >> 2))] >= 0.0);
                        out += usize::from(empty);
                    }
                }
                all += area;
                lost += area * out as f64 / (n * n) as f64;
            }
        }
    }
    if all > 0.0 { lost / all } else { 0.0 }
}

/// Each face gets the material of the input whose surface it lies closest to (the smallest
/// signed distance at its centroid), and of that input's nearest face.
fn assign_materials(out: &mut PolyMesh, inputs: &[PolyMesh], fields: &[PartField], unsigned: bool) {
    if inputs.iter().all(|m| m.materials.is_empty()) {
        out.materials.clear();
        return;
    }
    let mut mats: Vec<Material> = Vec::new();
    let mut slot = |m: Material| -> u16 {
        match mats.iter().position(|e| e.name == m.name) {
            Some(i) => i as u16,
            None => {
                mats.push(m);
                (mats.len() - 1) as u16
            }
        }
    };
    // Remap table: input -> its material slot -> output slot.
    let remap: Vec<Vec<u16>> = inputs
        .iter()
        .map(|m| {
            if m.materials.is_empty() {
                vec![slot(Material::default())]
            } else {
                m.materials.iter().map(|mt| slot(mt.clone())).collect()
            }
        })
        .collect();
    // Distance to the nearest input carrying each output material, sampled at a point.
    let nslots = mats.len();
    let group_dist = |p: Vec3| -> Vec<f64> {
        let mut d = vec![f64::INFINITY; nslots];
        for (i, f) in fields.iter().enumerate() {
            let table = &remap[i];
            let (dist, mat) = f.at(p);
            let dist = if unsigned { dist.abs() } else { dist };
            let slot = table.get(mat).or(table.first()).copied().unwrap_or(0) as usize;
            d[slot] = d[slot].min(dist);
        }
        d
    };
    let argmin = |d: &[f64]| d.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |(i, _)| i) as u16;
    let vdist: Vec<Vec<f64>> = out.verts.iter().map(|&p| group_dist(p)).collect();
    let label: Vec<u16> = vdist.iter().map(|d| argmin(d)).collect();
    split_by_labels(out, &label, &vdist);
    out.materials = mats;
}

/// Give every face the material `label` of its vertices, splitting faces whose vertices disagree
/// along the line where the two materials' distances are equal, so material borders follow the
/// shapes instead of stepping from face to face.
fn split_by_labels(out: &mut PolyMesh, label: &[u16], vdist: &[Vec<f64>]) {
    use std::collections::HashMap;
    let mut edge_vert: HashMap<(usize, usize), usize> = HashMap::new();
    let old = std::mem::take(&mut out.faces);
    let mut faces = Vec::with_capacity(old.len() + old.len() / 8);
    let mut split = |out: &mut PolyMesh, a: usize, b: usize| -> usize {
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        *edge_vert.entry((lo, hi)).or_insert_with(|| {
            let (la, lb) = (label[lo] as usize, label[hi] as usize);
            let s_lo = vdist[lo][la] - vdist[lo][lb];
            let s_hi = vdist[hi][la] - vdist[hi][lb];
            let t = if s_lo.is_finite() && s_hi.is_finite() && (s_lo - s_hi).abs() > 1e-12 {
                (s_lo / (s_lo - s_hi)).clamp(0.05, 0.95)
            } else {
                0.5
            };
            let p = out.verts[lo] + (out.verts[hi] - out.verts[lo]) * t;
            out.add_vert(p)
        })
    };
    for face in old {
        let first = label[face.verts[0]];
        if face.verts.iter().all(|&v| label[v] == first) {
            let mut f = face;
            f.mat_id = first;
            faces.push(f);
            continue;
        }
        let n = face.verts.len();
        // Fan-triangulate (Surface Nets quads are near planar), then split each triangle.
        for k in 1..n - 1 {
            let tri = [face.verts[0], face.verts[k], face.verts[k + 1]];
            let ls = tri.map(|v| label[v]);
            let push = |verts: Vec<usize>, mat: u16, faces: &mut Vec<crate::mesh::Face>, out: &mut PolyMesh| {
                if verts.len() < 3 {
                    return;
                }
                let mut f = face.clone();
                f.verts = verts.into_iter().collect();
                f.uvs.clear();
                f.colors.clear();
                f.mat_id = mat;
                f.lineage = out.alloc_lineage();
                faces.push(f);
            };
            if ls[0] == ls[1] && ls[1] == ls[2] {
                push(tri.to_vec(), ls[0], &mut faces, out);
            } else if ls[0] != ls[1] && ls[1] != ls[2] && ls[0] != ls[2] {
                // Three materials meet: one region per corner around the centroid.
                let c = out.add_vert((out.verts[tri[0]] + out.verts[tri[1]] + out.verts[tri[2]]) * (1.0 / 3.0));
                let m: [usize; 3] = std::array::from_fn(|i| split(out, tri[i], tri[(i + 1) % 3]));
                for i in 0..3 {
                    push(vec![tri[i], m[i], c, m[(i + 2) % 3]], ls[i], &mut faces, out);
                }
            } else {
                // Two materials: walk the triangle, cutting each edge whose ends differ.
                let mut polys: [(Vec<usize>, u16); 2] = [(Vec::new(), ls[0]), (Vec::new(), 0)];
                polys[1].1 = if ls[1] != ls[0] { ls[1] } else { ls[2] };
                for i in 0..3 {
                    let (a, b) = (tri[i], tri[(i + 1) % 3]);
                    let side = usize::from(ls[i] != polys[0].1);
                    polys[side].0.push(a);
                    if ls[i] != ls[(i + 1) % 3] {
                        let m = split(out, a, b);
                        polys[0].0.push(m);
                        polys[1].0.push(m);
                    }
                }
                for (verts, mat) in polys {
                    push(verts, mat, &mut faces, out);
                }
            }
        }
    }
    out.faces = faces;
}

/// Surface Nets extraction of `field < 0`, pinch-repaired for a closed 2-manifold, with each
/// vertex projected onto the trilinear zero level set.
pub fn surface(grid: &Grid, field: &mut [f32], op_id: u32, tag: &str) -> Result<PolyMesh, String> {
    let Grid { nx, ny, nz, h, .. } = *grid;
    if nx < 3 || ny < 3 || nz < 3 {
        return Err("grid too small".into());
    }
    let idx = |x: usize, y: usize, z: usize| (z * ny + y) * nx + x;
    let mut inside: Vec<bool> = field.iter().map(|&v| v < 0.0).collect();
    for z in 0..nz {
        for y in 0..ny {
            for x in 0..nx {
                if x == 0 || y == 0 || z == 0 || x == nx - 1 || y == ny - 1 || z == nz - 1 {
                    inside[idx(x, y, z)] = false;
                }
            }
        }
    }
    crate::remesh::repair_pinches(&mut inside, nx, ny, nz);
    let tiny = (1e-4 * h) as f32;
    for (v, &ins) in field.iter_mut().zip(&inside) {
        if ins && *v >= 0.0 {
            *v = -tiny;
        } else if !ins && *v < 0.0 {
            *v = tiny;
        }
    }

    const EDGES: [(usize, usize); 12] =
        [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];
    let mut out = PolyMesh::new();
    let mut centres: Vec<Vec3> = Vec::new();
    let mut cell_vert = vec![u32::MAX; nx * ny * nz];
    for z in 0..nz - 1 {
        for y in 0..ny - 1 {
            for x in 0..nx - 1 {
                let corner = |c: usize| idx(x + (c & 1), y + ((c >> 1) & 1), z + ((c >> 2) & 1));
                let mut mask = 0u8;
                for c in 0..8 {
                    if inside[corner(c)] {
                        mask |= 1 << c;
                    }
                }
                if mask == 0 || mask == 255 {
                    continue;
                }
                let mut sum = Vec3::ZERO;
                let mut cnt = 0.0;
                for &(a, b) in &EDGES {
                    if ((mask >> a) & 1) == ((mask >> b) & 1) {
                        continue;
                    }
                    let (fa, fb) = (f64::from(field[corner(a)]), f64::from(field[corner(b)]));
                    let t = (fa / (fa - fb)).clamp(0.0, 1.0);
                    let pa = grid.pos(x + (a & 1), y + ((a >> 1) & 1), z + ((a >> 2) & 1));
                    let pb = grid.pos(x + (b & 1), y + ((b >> 1) & 1), z + ((b >> 2) & 1));
                    sum += pa + (pb - pa) * t;
                    cnt += 1.0;
                }
                centres.push(grid.pos(x, y, z) + Vec3::splat(0.5 * h));
                cell_vert[idx(x, y, z)] = out.add_vert(sum / cnt) as u32;
            }
        }
    }
    for z in 1..nz - 1 {
        for y in 1..ny - 1 {
            for x in 1..nx - 1 {
                let s0 = inside[idx(x, y, z)];
                let mut quad = |cells: [usize; 4], flip: bool| {
                    let v: Vec<u32> = cells.iter().map(|&c| cell_vert[c]).collect();
                    if v.contains(&u32::MAX) {
                        return;
                    }
                    let q = if flip {
                        smallvec![v[0] as usize, v[3] as usize, v[2] as usize, v[1] as usize]
                    } else {
                        smallvec![v[0] as usize, v[1] as usize, v[2] as usize, v[3] as usize]
                    };
                    out.add_face(q, op_id, Some(tag));
                };
                if s0 != inside[idx(x + 1, y, z)] {
                    quad([idx(x, y - 1, z - 1), idx(x, y, z - 1), idx(x, y, z), idx(x, y - 1, z)], !s0);
                }
                if s0 != inside[idx(x, y + 1, z)] {
                    quad([idx(x - 1, y, z - 1), idx(x - 1, y, z), idx(x, y, z), idx(x, y, z - 1)], !s0);
                }
                if s0 != inside[idx(x, y, z + 1)] {
                    quad([idx(x - 1, y - 1, z), idx(x, y - 1, z), idx(x, y, z), idx(x - 1, y, z)], !s0);
                }
            }
        }
    }
    if out.faces.is_empty() {
        return Err("the result is empty (nothing inside, or voxel_size too large)".into());
    }
    // Pull each vertex onto the zero level set along the field gradient.
    let e = 0.5 * h;
    for v in &mut out.verts {
        let start = *v;
        for _ in 0..3 {
            let p = *v;
            let f = grid.sample(field, p);
            let g = Vec3::new(
                grid.sample(field, p + Vec3::new(e, 0.0, 0.0)) - grid.sample(field, p - Vec3::new(e, 0.0, 0.0)),
                grid.sample(field, p + Vec3::new(0.0, e, 0.0)) - grid.sample(field, p - Vec3::new(0.0, e, 0.0)),
                grid.sample(field, p + Vec3::new(0.0, 0.0, e)) - grid.sample(field, p - Vec3::new(0.0, 0.0, e)),
            ) * (1.0 / (2.0 * e));
            let g2 = g.len_sq();
            if g2 < 0.04 {
                break;
            }
            *v = p - g * (f / g2);
        }
        let moved = *v - start;
        let limit = 0.6 * h;
        if moved.len() > limit {
            *v = start + moved.normalized() * limit;
        }
    }
    untangle(&mut out, &centres, h);
    out.ensure_outward_winding();
    Ok(out)
}

/// Where the shape is thinner than a cell, vertices pulled onto the surface can pass each other.
/// Move the vertices of such faces back towards the middle of their own cells until nothing
/// crosses. With every vertex in the middle the faces are squares of the grid, which never cross,
/// so this always ends.
fn untangle(out: &mut PolyMesh, centres: &[Vec3], h: f64) {
    const ROUNDS: usize = 40;
    let mut tries = vec![0u8; centres.len()];
    let mut check: Option<Vec<bool>> = None;
    for round in 0..ROUNDS {
        let bad = crate::boolean::self_intersecting_faces(out, check.as_deref());
        if bad.is_empty() {
            // Every pair was just looked at: the strict check need not do it again.
            out.add_certificates(true, false);
            return;
        }
        let mut moved = vec![false; centres.len()];
        for fi in bad {
            for &v in &out.faces[fi].verts {
                moved[v] = true;
            }
        }
        for (v, _) in moved.iter().enumerate().filter(|(_, m)| **m) {
            let off = out.verts[v] - centres[v];
            tries[v] = tries[v].saturating_add(1);
            out.verts[v] = match tries[v] {
                // Inside its own cell first, then half as far from the middle each time.
                1 => {
                    let lim = 0.48 * h;
                    centres[v] + Vec3::new(off.x.clamp(-lim, lim), off.y.clamp(-lim, lim), off.z.clamp(-lim, lim))
                }
                2..=4 => centres[v] + off * 0.5,
                _ => centres[v],
            };
        }
        if round + 2 == ROUNDS {
            out.verts.copy_from_slice(centres);
        }
        check = Some(out.faces.iter().map(|f| f.verts.iter().any(|&v| moved[v])).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::invariants::MeshInvariants;
    use crate::primitives::{make_box, make_sphere};

    fn sphere_at(r: f64, at: Vec3) -> PolyMesh {
        let mut m = make_sphere(r, 32, 16, 1);
        m.translate(at);
        m
    }

    fn closed(m: &PolyMesh) {
        let inv = MeshInvariants::compute(m);
        assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.non_manifold_verts == 0 && inv.consistent_winding, "not closed: {inv:?}");
    }

    #[test]
    fn smin_rounds_the_corner_and_matches_min_far_away() {
        assert_eq!(smin(1.0, 3.0, 0.5), 1.0);
        assert!((smin(1.0, 1.0, 0.4) - 0.9).abs() < 1e-12);
        assert_eq!(smin(1.0, 2.0, 0.0), 1.0);
        assert!((smax(1.0, 1.0, 0.4) - 1.1).abs() < 1e-12);
    }

    #[test]
    fn triangle_distance_regions() {
        let (a, b, c) = (Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0));
        assert!((tri_dist_sq(Vec3::new(0.2, 0.2, 2.0), a, b, c) - 4.0).abs() < 1e-12);
        assert!((tri_dist_sq(Vec3::new(-1.0, -1.0, 0.0), a, b, c) - 2.0).abs() < 1e-12);
        assert!((tri_dist_sq(Vec3::new(0.5, -1.0, 0.0), a, b, c) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn field_sign_and_distance_of_a_sphere() {
        let m = sphere_at(0.5, Vec3::ZERO);
        let bb = m.aabb();
        let g = Grid::around(&bb, 0.05, 0.2);
        let f = mesh_field(&m, &g, 0.3);
        let centre = g.sample(&f.d, Vec3::ZERO);
        assert!(centre <= -0.29, "centre should be deep inside, got {centre}");
        let out = g.sample(&f.d, Vec3::new(0.6, 0.0, 0.0));
        assert!((out - 0.1).abs() < 0.03, "0.1 outside, got {out}");
    }

    #[test]
    fn blend_is_watertight_and_fills_the_join() {
        let a = sphere_at(0.3, Vec3::new(-0.25, 0.0, 0.0));
        let b = sphere_at(0.3, Vec3::new(0.25, 0.0, 0.0));
        let spec = |k| SdfSpec { inputs: &[], k, offset: 0.0, clip: None, round: 0.0, voxel: 0.02, max_nodes: MAX_NODES, ks: &[] };
        let inputs = [a, b];
        let hard = build(&SdfSpec { inputs: &inputs, ..spec(0.0) }, 7).expect("hard union");
        let soft = build(&SdfSpec { inputs: &inputs, ..spec(0.15) }, 7).expect("smooth union");
        closed(&hard.0);
        closed(&soft.0);
        // The waist at x = 0 is thicker when blended: the crease is filled.
        let waist = |m: &PolyMesh| {
            m.verts.iter().filter(|v| v.x.abs() < 0.02).map(|v| (v.y * v.y + v.z * v.z).sqrt()).fold(0.0, f64::max)
        };
        let (wh, ws) = (waist(&hard.0), waist(&soft.0));
        assert!(ws > wh + 0.02, "smooth waist {ws} should exceed hard waist {wh}");
        assert!(soft.0.signed_volume() > hard.0.signed_volume());
    }

    #[test]
    fn blend_keeps_each_inputs_material() {
        let mut a = sphere_at(0.3, Vec3::new(0.0, 0.0, -0.2));
        a.assign_material(Material { name: "shirt".into(), ..Material::default() }, None);
        let mut b = sphere_at(0.3, Vec3::new(0.0, 0.0, 0.3));
        b.assign_material(Material { name: "skin".into(), ..Material::default() }, None);
        let inputs = [a, b];
        let (m, _) = build(&SdfSpec { inputs: &inputs, k: 0.1, offset: 0.0, clip: None, round: 0.0, voxel: 0.02, max_nodes: MAX_NODES, ks: &[] }, 1)
            .expect("blend");
        let names: Vec<&str> = m.materials.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["shirt", "skin"]);
        closed(&m);
        for fi in 0..m.faces.len() {
            let z = m.face_centroid(fi).z;
            let want = if z < -0.1 { 0 } else if z > 0.25 { 1 } else { continue };
            assert_eq!(m.faces[fi].mat_id, want, "face at z={z}");
        }
    }

    #[test]
    fn offset_grows_by_distance_and_clip_rounds_the_hem() {
        let body = make_box(0.4, 0.4, 0.4, 1);
        let inputs = [body];
        let (grown, _) =
            build(&SdfSpec { inputs: &inputs, k: 0.0, offset: 0.05, clip: None, round: 0.0, voxel: 0.01, max_nodes: MAX_NODES, ks: &[] }, 1)
                .expect("offset");
        closed(&grown);
        let bb = grown.aabb();
        assert!((bb.max.x - 0.25).abs() < 0.01, "grown half width {}", bb.max.x);
        let mut region = make_box(1.0, 1.0, 0.3, 1);
        region.translate(Vec3::new(0.0, 0.0, 0.2));
        let (shirt, _) = build(
            &SdfSpec { inputs: &inputs, k: 0.0, offset: 0.03, clip: Some(&region), round: 0.02, voxel: 0.01, max_nodes: MAX_NODES, ks: &[] },
            1,
        )
        .expect("clipped");
        closed(&shirt);
        let sb = shirt.aabb();
        assert!(sb.min.z > 0.03 && sb.min.z < 0.08, "hem z {}", sb.min.z);
        assert!(sb.max.z < 0.24, "top follows the body: {}", sb.max.z);
    }

    #[test]
    fn grid_coarsens_instead_of_exploding() {
        let bb = Aabb { min: Vec3::ZERO, max: Vec3::new(100.0, 100.0, 100.0) };
        let g = Grid::around(&bb, 0.001, 0.0);
        assert!(g.len() <= MAX_NODES && g.nx <= MAX_AXIS);
    }
    #[test]
    fn walls_thinner_than_a_voxel_never_cross() {
        // Tilted fins, crossing plates and cones that end in a point, at many voxel sizes.
        for step in 0..12 {
            let voxel = 0.05 + 0.013 * f64::from(step);
            let mut inputs = Vec::new();
            for i in 0..6 {
                let mut fin = make_box(1.6, 0.04 + 0.01 * f64::from(i), 1.2, 1);
                fin.rotate_deg(9.0 * f64::from(i), 0.0, 31.0 * f64::from(i));
                inputs.push(fin);
            }
            let spec =
                SdfSpec { inputs: &inputs, k: 0.001, offset: 0.0, clip: None, round: 0.0, voxel, max_nodes: MAX_NODES, ks: &[] };
            let (m, _) = build(&spec, 1).expect("fins");
            closed(&m);
            assert!(!crate::boolean::has_self_intersections(&m), "faces cross at voxel {voxel}");
        }
    }

    #[test]
    fn reports_what_was_too_thin_for_the_grid() {
        let mut plate = make_box(2.0, 2.0, 0.01, 1);
        plate.translate(Vec3::new(0.0, 0.0, 0.713));
        let inputs = [make_box(1.0, 1.0, 1.0, 1), plate];
        let lost = |voxel| {
            let spec =
                SdfSpec { inputs: &inputs, k: 0.0, offset: 0.0, clip: None, round: 0.0, voxel, max_nodes: MAX_NODES, ks: &[] };
            build(&spec, 1).expect("builds").1.lost
        };
        assert!(lost(0.1) > 0.3, "{}", lost(0.1));
        let spec = SdfSpec {
            inputs: &inputs[..1],
            k: 0.0,
            offset: 0.0,
            clip: None,
            round: 0.0,
            voxel: 0.1,
            max_nodes: MAX_NODES,
            ks: &[],
        };
        assert!(build(&spec, 1).expect("box").1.lost < 0.02);
    }

    #[test]
    fn crumbs_go_and_small_shapes_stay() {
        // A sheet about as thin as a voxel, tilted against the grid, breaks up at its edge.
        let mut sheet = make_box(3.0, 3.0, 0.045, 1);
        sheet.rotate_deg(4.0, 7.0, 0.0);
        let inputs = [make_box(1.0, 1.0, 1.0, 1), sheet];
        let shells = |inputs: &[PolyMesh]| {
            let spec =
                SdfSpec { inputs, k: 0.0, offset: 0.0, clip: None, round: 0.0, voxel: 0.05, max_nodes: MAX_NODES, ks: &[] };
            let (m, _) = build(&spec, 1).expect("builds");
            closed(&m);
            MeshInvariants::compute(&m).components
        };
        assert!(shells(&inputs) < 40, "{} shells", shells(&inputs));
        assert_eq!(shells(&[make_box(1.0, 1.0, 1.0, 1), sphere_at(0.12, Vec3::new(1.0, 0.0, 0.0))]), 2);
        assert_eq!(shells(&[sphere_at(0.08, Vec3::ZERO)]), 1);
    }

    #[test]
    fn per_input_k_widens_only_its_own_join() {
        let inputs = [sphere_at(0.3, Vec3::ZERO), sphere_at(0.2, Vec3::new(0.5, 0.0, 0.0))];
        let vol = |ks: &[f64]| {
            let k = ks.iter().fold(0.0_f64, |m, &v| m.max(v));
            let spec = SdfSpec { inputs: &inputs, k, offset: 0.0, clip: None, round: 0.0, voxel: 0.01, max_nodes: MAX_NODES, ks };
            let (m, _) = build(&spec, 1).expect("spheres");
            closed(&m);
            m.signed_volume()
        };
        let hard = vol(&[0.0, 0.0]);
        let soft = vol(&[0.0, 0.15]);
        assert!(soft > hard + 0.001, "soft {soft} hard {hard}");
        // A plain k and the same k for every input give the same mesh.
        let plain = {
            let spec = SdfSpec { inputs: &inputs, k: 0.15, offset: 0.0, clip: None, round: 0.0, voxel: 0.01, max_nodes: MAX_NODES, ks: &[] };
            let (m, _) = build(&spec, 1).expect("spheres");
            m.signed_volume()
        };
        assert_eq!(vol(&[0.15, 0.15]), plain);
        let bad = SdfSpec { inputs: &inputs, k: 0.1, offset: 0.0, clip: None, round: 0.0, voxel: 0.01, max_nodes: MAX_NODES, ks: &[0.1] };
        assert!(matches!(build(&bad, 1), Err(e) if e.contains("one width per mesh")));
    }

    #[test]
    fn small_pieces_far_apart_match_a_single_build() {
        let near = [sphere_at(0.2, Vec3::ZERO)];
        let far = [sphere_at(0.2, Vec3::ZERO), sphere_at(0.2, Vec3::new(3.0, 1.0, 0.5))];
        let vol = |inputs: &[PolyMesh]| {
            let spec =
                SdfSpec { inputs, k: 0.05, offset: 0.0, clip: None, round: 0.0, voxel: 0.02, max_nodes: MAX_NODES, ks: &[] };
            let (m, _) = build(&spec, 1).expect("spheres");
            closed(&m);
            m.signed_volume()
        };
        assert!((vol(&far) - 2.0 * vol(&near)).abs() < 0.002);
    }
}
