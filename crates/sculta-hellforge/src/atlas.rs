//! One texture layout for all parts. Equal pieces share a patch.

use crate::copies::{pieces, Match, Piece};
use crate::export::AtlasReport;
use sculta_core::{halves, overlapping_islands, Material, PolyMesh};
use sculta_gamedev::unwrap_hullyeah_atlas;
use std::collections::HashMap;
use std::sync::Arc;

/// Gap between two islands, in pixels.
const GAP: f64 = 4.0;
/// Largest angle between faces of one island, in degrees.
const MAX_ANGLE: f64 = 45.0;
/// The packer is made for models a few units large.
const PACK_SIZE: f64 = 10.0;
/// How often islands that run over themselves are cut in two.
const MAX_SPLITS: usize = 10;

/// A piece of a part.
struct Loose {
    part: usize,
    faces: Vec<usize>,
    /// The patch it lies on, and how if another piece has made that patch.
    patch: usize,
    on: Option<Match>,
}

/// Lay out `parts` on a texture of `size` pixels. Lengths are in units of `metres`.
///
/// Also returns, per part and face, whether the face made its patch. The others lie on the patch
/// of an equal piece.
pub fn unwrap(parts: &mut [(&str, &mut Arc<PolyMesh>)], size: u32, metres: f64) -> Result<(AtlasReport, Vec<Vec<bool>>), String> {
    if !size.is_power_of_two() || !(64..=8192).contains(&size) {
        return Err(format!("the atlas size must be a power of two from 64 to 8192, not {size}"));
    }
    let mut materials: Vec<Material> = Vec::new();
    let mut patches: Vec<Piece> = Vec::new();
    let mut alike: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
    let mut loose: Vec<Loose> = Vec::new();
    for (part, (_, mesh)) in parts.iter().enumerate() {
        let own = mesh.materials.iter().map(|m| {
            let known = materials.iter().position(|known| known == m).unwrap_or_else(|| {
                materials.push(m.clone());
                materials.len() - 1
            });
            u16::try_from(known + 1).map_err(|_| "the model has too many materials".to_string())
        });
        let own = own.collect::<Result<Vec<u16>, _>>()?;
        for faces in pieces(mesh) {
            let piece = Piece::new(mesh, &faces, &own);
            let known = alike.entry((piece.verts.len(), piece.faces.len())).or_default();
            let found = known.iter().find_map(|&p| Some((p, piece.matches(&patches[p])?)));
            let (patch, on) = match found {
                Some((patch, on)) => (patch, Some(on)),
                None => {
                    known.push(patches.len());
                    patches.push(piece);
                    (patches.len() - 1, None)
                }
            };
            loose.push(Loose { part, faces, patch, on });
        }
    }

    let (sheet, first_faces) = sheet(&patches);
    let (uvs, mut report) = lay_flat(sheet, size, metres)?;
    let mut meshes: Vec<PolyMesh> = parts.iter().map(|(_, mesh)| (***mesh).clone()).collect();
    let mut own_patch: Vec<Vec<bool>> = meshes.iter().map(|m| vec![false; m.faces.len()]).collect();
    for piece in &loose {
        let patch = &uvs[first_faces[piece.patch]..];
        for (i, &f) in piece.faces.iter().enumerate() {
            own_patch[piece.part][f] = piece.on.is_none();
            meshes[piece.part].faces[f].uvs = match &piece.on {
                None => patch[i].clone(),
                Some(on) => on[i].1.iter().map(|&corner| patch[on[i].0][corner]).collect(),
            };
        }
    }
    report.shared_copies = loose.iter().filter(|p| p.on.is_some()).count();
    for ((_, part), mesh) in parts.iter_mut().zip(meshes) {
        **part = Arc::new(mesh);
    }
    Ok((report, own_patch))
}

/// All patches as one mesh, and the first face of each.
fn sheet(patches: &[Piece]) -> (PolyMesh, Vec<usize>) {
    let mut out = PolyMesh::new();
    let mut first_faces = Vec::with_capacity(patches.len());
    for patch in patches {
        first_faces.push(out.faces.len());
        let start = out.verts.len();
        out.verts.extend(&patch.verts);
        for (corners, material) in &patch.faces {
            let f = out.add_face(corners.iter().map(|v| v + start).collect::<Vec<_>>(), 0, None);
            out.faces[f].mat_id = *material;
        }
    }
    (out, first_faces)
}

type FaceUvs = Vec<Vec<[f32; 2]>>;

/// UVs per face of `sheet` with no place used twice.
fn lay_flat(mut sheet: PolyMesh, size: u32, metres: f64) -> Result<(FaceUvs, AtlasReport), String> {
    let area: f64 = (0..sheet.faces.len()).map(|f| sheet.face_area(f)).sum::<f64>() * metres * metres;
    let bounds = sheet.aabb().size();
    let scale = PACK_SIZE / bounds.x.max(bounds.y).max(bounds.z).max(1e-12);
    for v in &mut sheet.verts {
        *v = *v * scale;
    }
    // An island never crosses from one material to another, so a new number cuts it.
    let mut next = sheet.faces.iter().map(|f| f.mat_id).max().unwrap_or(0);
    for _ in 0..=MAX_SPLITS {
        let (uvs, done) = unwrap_hullyeah_atlas(&sheet, MAX_ANGLE, size, GAP);
        for (face, uv) in sheet.faces.iter_mut().zip(&uvs) {
            face.uvs.clone_from(uv);
        }
        let folded = overlapping_islands(&sheet);
        if folded.is_empty() {
            let report = AtlasReport {
                fill: done.utilization,
                islands: done.chart_count,
                shared_copies: 0,
                pixels_per_metre: f64::from(size) * (done.utilization / area.max(1e-12)).sqrt(),
            };
            return Ok((uvs, report));
        }
        for island in folded {
            next = next.checked_add(1).ok_or("the atlas has too many islands")?;
            for f in &halves(&sheet, &island)[1] {
                sheet.faces[*f].mat_id = next;
            }
        }
    }
    Err("some faces cannot be laid flat in the atlas without running over each other".into())
}
