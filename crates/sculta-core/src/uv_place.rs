//! Hand-placed UVs: project chosen faces into a chosen rectangle of the texture, for trim sheets,
//! decals and painted atlases where the automatic unwrap puts things in the wrong place.
//!
//! UV coordinates follow Blender's editor: `(0, 0)` is the bottom left of the image.

use crate::math::Vec3;
use crate::mesh::PolyMesh;
use std::f64::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Projection {
    /// Flat along one direction.
    #[default]
    Planar,
    /// Each face flat along whichever axis it faces.
    Box,
    /// Wrapped around an axis, with the seam at the back.
    Cylinder,
}

#[derive(Debug, Clone)]
pub struct Placement {
    pub projection: Projection,
    /// Planar: the side looked from (default: where the chosen faces point). Cylinder: the axis
    /// wrapped around (default Z).
    pub axis: Option<Vec3>,
    /// `[u0, v0, u1, v1]`.
    pub rect: [f64; 4],
    /// Quarter turns counter-clockwise.
    pub turns: u8,
    pub flip_u: bool,
    pub flip_v: bool,
    /// Keep the proportions of the faces and centre them, instead of filling the rectangle.
    pub keep_aspect: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            projection: Projection::Planar,
            axis: None,
            rect: [0.0, 0.0, 1.0, 1.0],
            turns: 0,
            flip_u: false,
            flip_v: false,
            keep_aspect: false,
        }
    }
}

fn dominant(n: Vec3) -> Vec3 {
    let (x, y, z) = (n.x.abs(), n.y.abs(), n.z.abs());
    if z >= x && z >= y {
        Vec3::new(0.0, 0.0, 1.0_f64.copysign(n.z))
    } else if x >= y {
        Vec3::new(1.0_f64.copysign(n.x), 0.0, 0.0)
    } else {
        Vec3::new(0.0, 1.0_f64.copysign(n.y), 0.0)
    }
}

/// Image right and up for someone looking at a surface that faces `n`, so nothing is mirrored.
fn plane(n: Vec3) -> (Vec3, Vec3) {
    let up = if n.z.abs() > 0.999 {
        Vec3::new(0.0, 1.0_f64.copysign(n.z), 0.0)
    } else {
        Vec3::new(0.0, 0.0, 1.0)
    };
    let right = up.cross(n).normalized();
    (right, n.cross(right))
}

/// Give the chosen faces UVs inside `place.rect`. Other faces keep theirs.
pub fn place_uvs(mesh: &mut PolyMesh, faces: &[usize], place: &Placement) -> Result<(), String> {
    let [u0, v0, u1, v1] = place.rect;
    if !place.rect.iter().all(|v| v.is_finite()) || u1 <= u0 || v1 <= v0 {
        return Err("rect must be (u0, v0, u1, v1) with u1 > u0 and v1 > v0".into());
    }
    if faces.is_empty() {
        return Err("no faces selected".into());
    }
    let axis = match place.axis {
        Some(a) if a.len_sq() < 1e-18 => return Err("axis must not be zero".into()),
        Some(a) => Some(a.normalized()),
        None => None,
    };
    let facing = axis.unwrap_or_else(|| {
        let sum = faces.iter().fold(Vec3::new(0.0, 0.0, 0.0), |acc, &f| acc + mesh.face_normal(f));
        // Faces that cancel out (a whole box) have no one direction: look from the front.
        if sum.len() < 1e-6 {
            Vec3::new(0.0, -1.0, 0.0)
        } else {
            sum.normalized()
        }
    });
    let pole = axis.unwrap_or(Vec3::new(0.0, 0.0, 1.0));
    let mut centre = Vec3::new(0.0, 0.0, 0.0);
    let mut corners = 0.0;
    for &f in faces {
        for &v in &mesh.faces[f].verts {
            centre += mesh.verts[v];
            corners += 1.0;
        }
    }
    let centre = centre * (1.0 / f64::max(corners, 1.0));
    // Around the pole: zero at the front (-Y), so the wrap is at the back.
    let (front, side) = {
        let want = Vec3::new(0.0, -1.0, 0.0);
        let mut front = want - pole * want.dot(pole);
        if front.len() < 1e-6 {
            front = Vec3::new(0.0, 0.0, -1.0) - pole * -pole.z;
        }
        let front = front.normalized();
        (front, pole.cross(front))
    };

    let mut groups: Vec<(usize, Vec<[f64; 2]>)> = Vec::with_capacity(faces.len());
    let mut radius = 0.0;
    for &f in faces {
        let points: Vec<Vec3> = mesh.faces[f].verts.iter().map(|&v| mesh.verts[v]).collect();
        let coords = match place.projection {
            Projection::Planar | Projection::Box => {
                let n = if place.projection == Projection::Box { dominant(mesh.face_normal(f)) } else { facing };
                let (right, up) = plane(n);
                points.iter().map(|p| [p.dot(right), p.dot(up)]).collect()
            }
            Projection::Cylinder => {
                let turn = |p: Vec3| {
                    let d = p - centre;
                    d.dot(side).atan2(d.dot(front)) / (2.0 * PI)
                };
                let middle = points.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &p| a + p) * (1.0 / points.len() as f64);
                let base = turn(middle);
                points
                    .iter()
                    .map(|&p| {
                        let d = p - centre;
                        radius += (d - pole * d.dot(pole)).len() / corners;
                        // A corner on the axis has no angle of its own.
                        let around = if (d - pole * d.dot(pole)).len() < 1e-9 { base } else { turn(p) };
                        // Keep a face that straddles the seam in one piece.
                        [around - (around - base).round(), p.dot(pole)]
                    })
                    .collect()
            }
        };
        groups.push((f, coords));
    }
    if place.projection == Projection::Cylinder {
        // Turns into arc length, so `keep_aspect` means square texels.
        for (_, coords) in &mut groups {
            for c in coords {
                c[0] *= 2.0 * PI * radius.max(1e-9);
            }
        }
    }

    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    // End caps have no sensible angle around a cylinder, so they do not set the range there.
    let cap = |f: usize| place.projection == Projection::Cylinder && mesh.face_normal(f).dot(pole).abs() > 0.9;
    let only_caps = faces.iter().all(|&f| cap(f));
    for c in groups.iter().filter(|g| only_caps || !cap(g.0)).flat_map(|g| &g.1) {
        for i in 0..2 {
            lo[i] = lo[i].min(c[i]);
            hi[i] = hi[i].max(c[i]);
        }
    }
    let span = [(hi[0] - lo[0]).max(1e-12), (hi[1] - lo[1]).max(1e-12)];
    let odd = place.turns % 2 == 1;
    let turned = if odd { [span[1], span[0]] } else { span };
    let size = [u1 - u0, v1 - v0];
    let (scale, offset) = if place.keep_aspect {
        let k = (size[0] / turned[0]).min(size[1] / turned[1]);
        let used = [turned[0] * k, turned[1] * k];
        (used, [(size[0] - used[0]) * 0.5, (size[1] - used[1]) * 0.5])
    } else {
        (size, [0.0, 0.0])
    };

    for (f, coords) in groups {
        mesh.faces[f].uvs = coords
            .iter()
            .map(|c| {
                let mut s = ((c[0] - lo[0]) / span[0]).clamp(0.0, 1.0);
                let mut t = ((c[1] - lo[1]) / span[1]).clamp(0.0, 1.0);
                for _ in 0..place.turns % 4 {
                    (s, t) = (1.0 - t, s);
                }
                if place.flip_u {
                    s = 1.0 - s;
                }
                if place.flip_v {
                    t = 1.0 - t;
                }
                [(u0 + offset[0] + s * scale[0]) as f32, (v0 + offset[1] + t * scale[1]) as f32]
            })
            .collect();
    }
    Ok(())
}
