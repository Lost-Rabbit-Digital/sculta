//! Faces that no one can see: buried ones are dropped, and ones wound the wrong way are turned.

use crate::noise::Random;
use crate::tree::Tree;
use rayon::prelude::*;
use sculta_core::math::Vec3;
use sculta_core::{PolyMesh, Scene};
use serde::Serialize;
use std::collections::BTreeMap;

// All lengths are in millimetres.

/// Rays start this far off the face.
const SKIN: f64 = 0.8;
const RAYS: usize = 40;
/// A long face under plates is also looked at straight out, this far apart.
const GRID: f64 = 10.0;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Hidden {
    /// Faces that no ray from the open air meets.
    pub dropped: usize,
    /// Faces that only their back was open.
    pub turned: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Fate {
    Keep,
    Turn,
    Drop,
}

/// Look at the parts of one joint at a time, so what a moving part uncovers stays.
pub(crate) fn drop_hidden(scene: &mut Scene) -> Result<Hidden, String> {
    let mm = scene.unit.meters_per_unit() * 1000.0;
    let mut joints: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in scene.part_names() {
        // A part that bends may uncover what it covers, so it is left as it is.
        if let Some([joint]) = scene.rig.bind.get(&name).map(|b| b.bones()) {
            joints.entry(joint.to_string()).or_default().push(name);
        }
    }
    let mut random = Random::new(4);
    let mut rays = Vec::with_capacity(RAYS);
    while rays.len() < RAYS {
        let ray = Vec3::new(random.next(), random.next(), random.next()) * 2.0 - Vec3::new(1.0, 1.0, 1.0);
        if ray.len_sq() > 1e-3 && ray.len_sq() <= 1.0 {
            rays.push(ray.normalized());
        }
    }
    let mut report = Hidden::default();
    for names in joints.values() {
        let meshes: Vec<PolyMesh> = names
            .iter()
            .map(|n| scene.get_part(n).map(|m| m.as_ref().clone()).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        let corners = |mesh: &PolyMesh, f: usize| -> Vec<[Vec3; 3]> {
            mesh.triangulate_face_corners(f).iter().map(|t| t.map(|c| mesh.verts[mesh.faces[f].verts[c]] * mm)).collect()
        };
        let tree = Tree::new(meshes.iter().flat_map(|mesh| {
            (0..mesh.faces.len())
                .flat_map(move |f| corners(mesh, f))
                .filter(|[a, b, c]| (*b - *a).cross(*c - *a).len_sq() > 1e-9)
                .map(|t| (0, t))
        }));
        let free = |start: Vec3, ray: Vec3| {
            let mut free = true;
            tree.hits(start, ray, f64::INFINITY, |_, _| {
                free = false;
                0.0
            });
            free
        };
        let open = |triangles: &[[Vec3; 3]], normal: Vec3| {
            triangles.iter().any(|t| {
                let middle = (t[0] + t[1] + t[2]) * (1.0 / 3.0);
                let from_sky = [middle, middle.lerp(t[0], 0.8), middle.lerp(t[1], 0.8), middle.lerp(t[2], 0.8)].iter().any(|p| {
                    rays.iter().any(|r| {
                        let ray = if r.dot(normal) > 0.0 { *r } else { -*r };
                        ray.dot(normal) > 0.05 && free(*p + normal * SKIN, ray)
                    })
                });
                from_sky || {
                    let (u, v) = (t[1] - t[0], t[2] - t[0]);
                    let steps = |side: Vec3| ((side.len() / GRID) as usize).clamp(2, 150);
                    let (nu, nv) = (steps(u), steps(v));
                    (0..=nu).any(|j| {
                        (0..=nv).any(|k| {
                            let (s, r) = ((j as f64 + 0.5) / (nu + 1) as f64, (k as f64 + 0.5) / (nv + 1) as f64);
                            s + r < 1.0 && free(t[0] + u * s + v * r + normal * SKIN, normal)
                        })
                    })
                }
            })
        };
        let mut fated = Vec::with_capacity(meshes.len());
        for mesh in &meshes {
            let fates: Vec<Fate> = (0..mesh.faces.len())
                .into_par_iter()
                .map(|f| {
                    let triangles = corners(mesh, f);
                    let normal = triangles.iter().fold(Vec3::ZERO, |sum, t| sum + (t[1] - t[0]).cross(t[2] - t[0]));
                    if normal.len_sq() < 1e-9 {
                        return Fate::Drop;
                    }
                    let normal = normal.normalized();
                    if open(&triangles, normal) {
                        Fate::Keep
                    } else if open(&triangles, -normal) {
                        Fate::Turn
                    } else {
                        Fate::Drop
                    }
                })
                .collect();
            fated.push(fates);
        }
        // A joint with nothing left to see keeps its faces: it must not end up without a mesh.
        if fated.iter().flatten().all(|f| *f == Fate::Drop) {
            continue;
        }
        for ((name, mesh), fates) in names.iter().zip(&meshes).zip(fated) {
            if fates.iter().all(|f| *f == Fate::Keep) {
                continue;
            }
            report.turned += fates.iter().filter(|f| **f == Fate::Turn).count();
            report.dropped += fates.iter().filter(|f| **f == Fate::Drop).count();
            if fates.iter().all(|f| *f == Fate::Drop) {
                scene.remove_part(name).map_err(|e| format!("{name}: {e}"))?;
                scene.rig.bind.remove(name);
                continue;
            }
            let mut changed = mesh.clone();
            for (f, fate) in fates.iter().enumerate() {
                if *fate == Fate::Turn {
                    changed.flip_face(f);
                }
            }
            let mut fate = fates.iter();
            changed.faces.retain(|_| fate.next() != Some(&Fate::Drop));
            changed.compact_unused_verts();
            scene.set_part(name.clone(), changed).map_err(|e| format!("{name}: {e}"))?;
        }
    }
    Ok(report)
}
