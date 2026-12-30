//! Pieces that are the same shape and material. A piece that is a turned or mirrored copy of an
//! earlier one takes that piece's patch in the atlas, so the atlas holds the shape once.
//!
//! "Equal" means congruent: the same size, the same faces with the same material and colours, and
//! the same vertices up to a rigid turn or a mirror. A scaled, recoloured or nudged piece is not equal.

use crate::uvs::{unwrap_hullyeah_atlas, LightmapUv1Report};
use sculta_core::math::Vec3;
use sculta_core::PolyMesh;
use std::collections::HashMap;

/// Positions closer than this, relative to the piece's size, count as the same place.
const REL_TOL: f64 = 1e-6;

/// Most loop steps spent searching one pair of pieces for a turn. A shape with many symmetric turns
/// (a sphere, say) could otherwise take far too long; a pair that runs out is not shared, which is safe.
const SEARCH_BUDGET: usize = 2_000_000;

/// One piece that repeats an earlier piece, face by face.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PieceCopy {
    /// Faces of the earlier piece whose patch this copy takes.
    pub source_faces: Vec<usize>,
    /// The copy is a mirror image of its source, so its UVs are reflected across the patch.
    pub mirrored: bool,
    pub faces: Vec<CopiedFace>,
}

/// A face of a copy, and the face of the source it copies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopiedFace {
    pub face: usize,
    pub source: usize,
    /// For each corner of the copy's face, the corner of the source face at the same vertex.
    pub corners: Vec<usize>,
}

/// Which faces keep a patch of their own, and which pieces repeat one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EqualPieces {
    /// Faces that are packed into the atlas, in face order.
    pub own: Vec<usize>,
    pub copies: Vec<PieceCopy>,
}

/// Vertex count, face count, face sizes, and per face its material and sorted colour bits. Equal
/// pieces have equal keys, so pieces that differ in colour or material are never compared.
type PieceKey = (usize, usize, Vec<usize>, Vec<(u16, Vec<[u32; 4]>)>);

/// A piece: faces that touch each other through their vertices.
struct Piece {
    faces: Vec<usize>,
    /// Vertices of the piece, in ascending order.
    verts: Vec<usize>,
}

/// Find the pieces of `mesh` that are equal to an earlier piece.
#[must_use]
pub fn find_equal_pieces(mesh: &PolyMesh) -> EqualPieces {
    let pieces = split_pieces(mesh);
    // Only pieces with the same counts and materials can be equal, so compare within those groups.
    let mut reps: HashMap<PieceKey, Vec<usize>> = HashMap::new();
    let mut copies = Vec::new();
    let mut copied = vec![false; mesh.faces.len()];
    for (pi, piece) in pieces.iter().enumerate() {
        let key = piece_key(mesh, piece);
        let group = reps.entry(key).or_default();
        let found = group.iter().find_map(|&r| match_piece(mesh, &pieces[r], piece));
        match found {
            Some(copy) => {
                for cf in &copy.faces {
                    copied[cf.face] = true;
                }
                copies.push(copy);
            }
            None => group.push(pi),
        }
    }
    let own = (0..mesh.faces.len()).filter(|&f| !copied[f]).collect();
    EqualPieces { own, copies }
}

/// The atlas for `equal`. The pieces that keep a patch are unwrapped on their own. Each copy then
/// takes its source's UVs, at the same corners, and a mirrored copy has them reflected across the
/// source's width, so that its triangles run the same way round in UV space as the source's.
#[must_use]
pub fn share_equal_atlas(mesh: &PolyMesh, equal: &EqualPieces, res: u32, gutter_px: f64) -> (Vec<Vec<[f32; 2]>>, LightmapUv1Report) {
    let mut own = mesh.clone();
    own.faces = equal.own.iter().map(|&f| mesh.faces[f].clone()).collect();
    own.compact_unused_verts();
    let (own_uvs, report) = unwrap_hullyeah_atlas(&own, 45.0, res, gutter_px);
    let mut uvs: Vec<Vec<[f32; 2]>> = vec![Vec::new(); mesh.faces.len()];
    for (&f, uv) in equal.own.iter().zip(own_uvs) {
        uvs[f] = uv;
    }
    for copy in &equal.copies {
        let (lo, hi) = patch_width(&uvs, &copy.source_faces);
        for cf in &copy.faces {
            let copied: Vec<[f32; 2]> = {
                let src = &uvs[cf.source];
                cf.corners
                    .iter()
                    .map(|&c| {
                        let [u, v] = src[c];
                        if copy.mirrored { [lo + hi - u, v] } else { [u, v] }
                    })
                    .collect()
            };
            uvs[cf.face] = copied;
        }
    }
    (uvs, report)
}

/// The smallest and largest U of the faces' UVs, so that a reflection keeps them in place.
fn patch_width(uvs: &[Vec<[f32; 2]>], faces: &[usize]) -> (f32, f32) {
    let mut lo = f32::INFINITY;
    let mut hi = f32::NEG_INFINITY;
    for &f in faces {
        for uv in &uvs[f] {
            lo = lo.min(uv[0]);
            hi = hi.max(uv[0]);
        }
    }
    (lo, hi)
}

fn split_pieces(mesh: &PolyMesh) -> Vec<Piece> {
    let mut parent: Vec<usize> = (0..mesh.verts.len()).collect();
    for f in &mesh.faces {
        for w in f.verts.windows(2) {
            let (a, b) = (find_root(&mut parent, w[0]), find_root(&mut parent, w[1]));
            parent[a.max(b)] = a.min(b);
        }
    }
    let mut index_of_root: HashMap<usize, usize> = HashMap::new();
    let mut pieces: Vec<Piece> = Vec::new();
    for (fi, f) in mesh.faces.iter().enumerate() {
        let Some(&v) = f.verts.first() else { continue };
        let root = find_root(&mut parent, v);
        let pi = *index_of_root.entry(root).or_insert_with(|| {
            pieces.push(Piece { faces: Vec::new(), verts: Vec::new() });
            pieces.len() - 1
        });
        pieces[pi].faces.push(fi);
        pieces[pi].verts.extend(f.verts.iter().copied());
    }
    for p in &mut pieces {
        p.verts.sort_unstable();
        p.verts.dedup();
    }
    pieces
}

fn find_root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn piece_key(mesh: &PolyMesh, piece: &Piece) -> PieceKey {
    let mut sizes: Vec<usize> = piece.faces.iter().map(|&f| mesh.faces[f].verts.len()).collect();
    sizes.sort_unstable();
    let mut per_face: Vec<(u16, Vec<[u32; 4]>)> = piece
        .faces
        .iter()
        .map(|&f| {
            let face = &mesh.faces[f];
            // Sorted within the face, since a mirrored copy lists its corners the other way round.
            let mut bits: Vec<[u32; 4]> = face.colors.iter().map(|c| c.map(f32::to_bits)).collect();
            bits.sort_unstable();
            (face.mat_id, bits)
        })
        .collect();
    per_face.sort_unstable();
    (piece.verts.len(), piece.faces.len(), sizes, per_face)
}

/// Whether `b` is `a` turned or mirrored, and the copy's faces if it is.
fn match_piece(mesh: &PolyMesh, a: &Piece, b: &Piece) -> Option<PieceCopy> {
    let pa: Vec<Vec3> = a.verts.iter().map(|&v| mesh.verts[v]).collect();
    let pb: Vec<Vec3> = b.verts.iter().map(|&v| mesh.verts[v]).collect();
    let (ca, cb) = (centroid(&pa), centroid(&pb));
    let diag = bounds_diagonal(&pa);
    if !diag.is_finite() || diag <= 0.0 || pa.len() < 3 {
        return None;
    }
    let tol = REL_TOL * diag;

    // Three vertices of `a` that are far apart and not in a line. Their distances from each other and
    // from the centre must match those in `b`, which narrows the turns to try.
    let i0 = argmax(&pa, |p| (p - ca).len())?;
    let i1 = argmax(&pa, |p| (p - pa[i0]).len())?;
    let i2 = argmax(&pa, |p| (p - pa[i0]).cross(pa[i1] - pa[i0]).len())?;
    let area2 = (pa[i1] - pa[i0]).cross(pa[i2] - pa[i0]).len();
    if area2 <= tol * diag {
        return None;
    }
    let near = |x: f64, y: f64| (x - y).abs() <= tol;
    let (d0, d1, d2) = ((pa[i0] - ca).len(), (pa[i1] - ca).len(), (pa[i2] - ca).len());
    let (d01, d02, d12) = ((pa[i1] - pa[i0]).len(), (pa[i2] - pa[i0]).len(), (pa[i2] - pa[i1]).len());

    let a_local: HashMap<usize, usize> = a.verts.iter().enumerate().map(|(i, &v)| (v, i)).collect();
    let b_local: HashMap<usize, usize> = b.verts.iter().enumerate().map(|(i, &v)| (v, i)).collect();
    let nb = pb.len();
    let frame_a = frame(pa[i0], pa[i1], pa[i2], false);
    let mut budget = SEARCH_BUDGET;
    for j0 in 0..nb {
        if !near((pb[j0] - cb).len(), d0) {
            continue;
        }
        for j1 in 0..nb {
            budget = budget.checked_sub(1)?;
            if j1 == j0 || !near((pb[j1] - pb[j0]).len(), d01) || !near((pb[j1] - cb).len(), d1) {
                continue;
            }
            for j2 in 0..nb {
                budget = budget.checked_sub(1)?;
                if j2 == j0 || j2 == j1 || !near((pb[j2] - pb[j0]).len(), d02) || !near((pb[j2] - pb[j1]).len(), d12) || !near((pb[j2] - cb).len(), d2) {
                    continue;
                }
                for mirrored in [false, true] {
                    let frame_b = frame(pb[j0], pb[j1], pb[j2], mirrored);
                    let map = |p: Vec3| -> Vec3 {
                        let d = p - pa[i0];
                        pb[j0] + frame_b[0] * frame_a[0].dot(d) + frame_b[1] * frame_a[1].dot(d) + frame_b[2] * frame_a[2].dot(d)
                    };
                    if let Some(to_b) = map_vertices(&pa, &pb, map, tol) {
                        if let Some(faces) = map_faces(mesh, a, b, &to_b, &a_local, &b_local, mirrored) {
                            return Some(PieceCopy { source_faces: a.faces.clone(), mirrored, faces });
                        }
                    }
                }
            }
        }
    }
    None
}

/// Each vertex of `a` lands on a different vertex of `b`, and no vertex of `b` is left over.
fn map_vertices(pa: &[Vec3], pb: &[Vec3], map: impl Fn(Vec3) -> Vec3, tol: f64) -> Option<Vec<usize>> {
    let mut used = vec![false; pb.len()];
    let mut to_b = Vec::with_capacity(pa.len());
    for &p in pa {
        let q = map(p);
        let (j, d) = pb.iter().enumerate().map(|(j, &r)| (j, (r - q).len())).fold((usize::MAX, f64::INFINITY), |best, c| if c.1 < best.1 { c } else { best });
        if j == usize::MAX || d > tol || used[j] {
            return None;
        }
        used[j] = true;
        to_b.push(j);
    }
    Some(to_b)
}

/// Every face of `a` lands on a face of `b`, with the same material and colours, and the same
/// winding: kept when the piece is turned, reversed when it is mirrored.
fn map_faces(
    mesh: &PolyMesh,
    a: &Piece,
    b: &Piece,
    to_b: &[usize],
    a_local: &HashMap<usize, usize>,
    b_local: &HashMap<usize, usize>,
    mirrored: bool,
) -> Option<Vec<CopiedFace>> {
    let mut b_by_verts: HashMap<Vec<usize>, usize> = HashMap::new();
    for &bf in &b.faces {
        let mut key: Vec<usize> = mesh.faces[bf].verts.iter().map(|v| b_local[v]).collect();
        key.sort_unstable();
        if b_by_verts.insert(key, bf).is_some() {
            return None;
        }
    }
    let mut used = vec![false; mesh.faces.len()];
    let mut out = Vec::with_capacity(a.faces.len());
    for &af in &a.faces {
        let fa = &mesh.faces[af];
        let mapped: Vec<usize> = fa.verts.iter().map(|v| to_b[a_local[v]]).collect();
        let mut key = mapped.clone();
        key.sort_unstable();
        let &bf = b_by_verts.get(&key)?;
        if used[bf] {
            return None;
        }
        used[bf] = true;
        let fb = &mesh.faces[bf];
        if fb.mat_id != fa.mat_id || fb.verts.len() != fa.verts.len() {
            return None;
        }
        let b_seq: Vec<usize> = fb.verts.iter().map(|v| b_local[v]).collect();
        if !same_cycle(&mapped, &b_seq, mirrored) {
            return None;
        }
        // For each corner of the copy, the corner of the source at the same vertex.
        let corners: Vec<usize> = b_seq.iter().map(|bv| mapped.iter().position(|m| m == bv)).collect::<Option<_>>()?;
        if !same_colors(&fa.colors, &fb.colors, &corners, fa.verts.len()) {
            return None;
        }
        out.push(CopiedFace { face: bf, source: af, corners });
    }
    Some(out)
}

/// `seq` and `other` go round the same loop, in the same direction, or in opposite directions when
/// `reversed`. A mirrored piece's faces must run the other way round to face outwards.
fn same_cycle(seq: &[usize], other: &[usize], reversed: bool) -> bool {
    let k = seq.len();
    (0..k).any(|r| {
        (0..k).all(|i| {
            let j = if reversed { (r + k - i) % k } else { (r + i) % k };
            other[j] == seq[i]
        })
    })
}

fn same_colors(a: &[[f32; 4]], b: &[[f32; 4]], corners: &[usize], n: usize) -> bool {
    match (a.len() == n, b.len() == n) {
        (false, false) => true,
        (true, true) => corners.iter().enumerate().all(|(ci, &cj)| a[cj] == b[ci]),
        _ => false,
    }
}

fn centroid(points: &[Vec3]) -> Vec3 {
    let sum = points.iter().fold(Vec3::new(0.0, 0.0, 0.0), |s, &p| s + p);
    sum / points.len() as f64
}

fn bounds_diagonal(points: &[Vec3]) -> f64 {
    let mut lo = points[0];
    let mut hi = points[0];
    for &p in points {
        lo = lo.min(p);
        hi = hi.max(p);
    }
    (hi - lo).len()
}

/// Index of the point with the largest key; the first one if several tie.
fn argmax(points: &[Vec3], key: impl Fn(Vec3) -> f64) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, &p) in points.iter().enumerate() {
        let k = key(p);
        if best.is_none_or(|(_, bk)| k > bk) {
            best = Some((i, k));
        }
    }
    best.map(|(i, _)| i)
}

/// Unit axes of a triangle's frame: along its first edge, across it in the plane, and its normal.
/// A mirrored frame flips the normal, which makes the map from one frame to the other a reflection.
fn frame(p0: Vec3, p1: Vec3, p2: Vec3, mirrored: bool) -> [Vec3; 3] {
    let x = (p1 - p0).normalized();
    let n = (p1 - p0).cross(p2 - p0).normalized();
    let y = n.cross(x);
    [x, y, if mirrored { -n } else { n }]
}
