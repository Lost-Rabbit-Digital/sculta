//! Which faces no one can see. Low-poly models are loose pieces pushed into each other, so many
//! faces end up inside something else and only cost triangles.

use sculta_core::PolyMesh;

/// For each face, whether it may be seen. Only a face that lies wholly inside one other closed piece
/// counts as hidden: one behind several boards may show through a crack between them, and a hole in
/// the model is worse than a spare triangle.
#[must_use]
pub fn seen_faces(mesh: &PolyMesh) -> Vec<bool> {
    let seen: Vec<bool> = sculta_core::stylized::buried_faces(mesh).into_iter().map(|b| !b).collect();
    // Never leave nothing.
    if seen.iter().any(|&s| s) { seen } else { vec![true; mesh.faces.len()] }
}
