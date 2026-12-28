//! Which faces no one can see. Low-poly models are loose pieces pushed into each other, so many
//! faces end up inside something else and only cost triangles.

use crate::bvh::TriBvh;
use sculta_core::math::Vec3;
use sculta_core::PolyMesh;

const RAYS: usize = 96;
/// Points looked at along a face's longer side, at most.
const MAX_STEPS: usize = 24;

/// For each face, whether any light from outside can reach it. When in doubt a face counts as seen:
/// a hole in the model is worse than a spare triangle.
#[must_use]
pub fn seen_faces(mesh: &PolyMesh) -> Vec<bool> {
    let tree = TriBvh::from_polymesh(mesh);
    let reach = mesh.aabb().size().len().max(1e-9);
    let skin = reach * 2e-5;
    // Evenly spread over the sphere.
    let golden = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    let rays: Vec<Vec3> = (0..RAYS)
        .map(|i| {
            let z = 1.0 - 2.0 * (i as f64 + 0.5) / RAYS as f64;
            let r = (1.0 - z * z).sqrt();
            let a = golden * i as f64;
            Vec3::new(r * a.cos(), r * a.sin(), z)
        })
        .collect();
    let step = reach * 0.012;
    let look = |f: usize| -> bool {
        let normal = mesh.face_normal(f);
        if normal.len_sq() < 0.5 {
            return false;
        }
        mesh.triangulate_face(f).iter().any(|t| {
            let [a, b, c] = t.map(|v| mesh.verts[v]);
            let longest = (b - a).len().max((c - b).len()).max((a - c).len());
            let n = ((longest / step).ceil() as usize).clamp(3, MAX_STEPS);
            (0..=n).any(|i| {
                (0..=n - i).any(|j| {
                    let (u, v) = (i as f64 / n as f64, j as f64 / n as f64);
                    // Just in from the edges, where neighbours meet.
                    let p = a + (b - a) * (u * 0.98 + 0.0066) + (c - a) * (v * 0.98 + 0.0066);
                    rays.iter().any(|r| {
                        let ray = if r.dot(normal) < 0.0 { -*r } else { *r };
                        ray.dot(normal) > 0.02 && !tree.any_hit(p + normal * skin, ray, 0.0, reach * 2.0)
                    })
                })
            })
        })
    };
    let count = mesh.faces.len();
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get).min(count.max(1));
    let mut seen = vec![true; count];
    let share = count.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (k, chunk) in seen.chunks_mut(share).enumerate() {
            let look = &look;
            s.spawn(move || chunk.iter_mut().enumerate().for_each(|(i, out)| *out = look(k * share + i)));
        }
    });
    // Never leave nothing.
    if seen.iter().any(|&s| s) { seen } else { vec![true; count] }
}
