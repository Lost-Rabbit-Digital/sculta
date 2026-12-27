//! Clean-up of scanned input before [`crate::retopo`]: drop stray shells, close small holes and take
//! out noise while keeping real creases. Everything runs in input order on one thread.

use crate::math::Vec3;
use crate::mesh::{Face, PolyMesh};
use std::collections::{BTreeMap, BTreeSet};

/// What [`clean`] did.
#[derive(Debug, Clone, Copy, Default)]
pub struct Cleaned {
    pub shells_dropped: usize,
    pub holes_filled: usize,
}

/// Normal-similarity width of the denoising filter: faces that differ by much more than this
/// (about 30 degrees) barely average, which is what keeps creases.
const NORMAL_SIGMA: f64 = 0.5;

/// `min_shell`: drop connected pieces whose area is below this part of the largest one's.
/// `fill_holes`: close open loops of at most this many edges. Zero turns a step off.
pub fn clean(mesh: &PolyMesh, fill_holes: usize, min_shell: f64) -> (PolyMesh, Cleaned) {
    let mut out = mesh.clone();
    let mut done = Cleaned::default();
    // Before dropping shells: a scrap hanging on by one corner becomes a shell of its own.
    if fill_holes > 0 {
        split_corners(&mut out);
    }
    if min_shell > 0.0 {
        done.shells_dropped = drop_shells(&mut out, min_shell);
    }
    if fill_holes > 0 {
        done.holes_filled = close_holes(&mut out, fill_holes);
    }
    (out, done)
}

fn face_area(mesh: &PolyMesh, face: &Face) -> f64 {
    let p0 = mesh.verts[face.verts[0]];
    (1..face.verts.len() - 1)
        .map(|i| (mesh.verts[face.verts[i]] - p0).cross(mesh.verts[face.verts[i + 1]] - p0).len() * 0.5)
        .sum()
}

fn drop_shells(mesh: &mut PolyMesh, part: f64) -> usize {
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    let mut parent: Vec<usize> = (0..mesh.verts.len()).collect();
    for face in &mesh.faces {
        for &v in &face.verts[1..] {
            let (a, b) = (root(&mut parent, face.verts[0]), root(&mut parent, v));
            parent[a] = b;
        }
    }
    let mut area: BTreeMap<usize, f64> = BTreeMap::new();
    let shell: Vec<usize> = mesh.faces.iter().map(|f| root(&mut parent, f.verts[0])).collect();
    for (face, &s) in mesh.faces.iter().zip(&shell) {
        *area.entry(s).or_default() += face_area(mesh, face);
    }
    let largest = area.values().copied().fold(0.0, f64::max);
    let small: BTreeSet<usize> = area.iter().filter(|&(_, &a)| a < largest * part).map(|(&s, _)| s).collect();
    let mut i = 0;
    mesh.faces.retain(|_| {
        i += 1;
        !small.contains(&shell[i - 1])
    });
    // The vertices left behind would still count towards the bounds.
    let mut index = vec![usize::MAX; mesh.verts.len()];
    let mut verts = Vec::new();
    for face in &mut mesh.faces {
        for v in &mut face.verts {
            if index[*v] == usize::MAX {
                index[*v] = verts.len();
                verts.push(mesh.verts[*v]);
            }
            *v = index[*v];
        }
    }
    mesh.verts = verts;
    small.len()
}

/// Open loops as vertex rings, running the way the faces beside them do. A walk that comes back to a
/// vertex it has passed splits off that ring, so two holes touching at a corner stay two loops.
fn loops(mesh: &PolyMesh) -> Vec<Vec<usize>> {
    let mut directed: BTreeSet<(usize, usize)> = BTreeSet::new();
    for face in &mesh.faces {
        for i in 0..face.verts.len() {
            directed.insert((face.verts[i], face.verts[(i + 1) % face.verts.len()]));
        }
    }
    let mut next: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for &(a, b) in &directed {
        if !directed.contains(&(b, a)) {
            next.entry(a).or_default().push(b);
        }
    }
    let mut out = Vec::new();
    while let Some(&start) = next.keys().next() {
        let mut path = vec![start];
        let mut v = start;
        while let Some(ends) = next.get_mut(&v) {
            let to = ends.remove(0);
            if ends.is_empty() {
                next.remove(&v);
            }
            if let Some(at) = path.iter().position(|&x| x == to) {
                out.push(path.split_off(at));
            }
            path.push(to);
            v = to;
        }
    }
    out
}

/// Give each fan of faces at a vertex its own copy, so two holes touching at a corner become one
/// loop and filling it leaves a manifold.
fn split_corners(mesh: &mut PolyMesh) {
    fn root(p: &mut BTreeMap<usize, usize>, mut i: usize) -> usize {
        while p[&i] != i {
            i = p[&i];
        }
        i
    }
    let mut around: Vec<Vec<usize>> = vec![Vec::new(); mesh.verts.len()];
    for (f, face) in mesh.faces.iter().enumerate() {
        for &v in &face.verts {
            around[v].push(f);
        }
    }
    for (v, faces) in around.iter().enumerate() {
        let mut parent: BTreeMap<usize, usize> = faces.iter().map(|&f| (f, f)).collect();
        // Faces at `v` that share an edge through it share its other end.
        let mut ends: BTreeMap<usize, usize> = BTreeMap::new();
        for &f in faces {
            let verts = &mesh.faces[f].verts;
            let at = verts.iter().position(|&x| x == v).unwrap_or(0);
            for other in [verts[(at + 1) % verts.len()], verts[(at + verts.len() - 1) % verts.len()]] {
                match ends.get(&other) {
                    Some(&g) => {
                        let (a, b) = (root(&mut parent, f), root(&mut parent, g));
                        parent.insert(a, b);
                    }
                    None => {
                        ends.insert(other, f);
                    }
                }
            }
        }
        let mut copy: BTreeMap<usize, usize> = BTreeMap::new();
        for &f in faces {
            let fan = root(&mut parent, f);
            let first = copy.is_empty();
            let id = *copy.entry(fan).or_insert_with(|| {
                if first {
                    v
                } else {
                    mesh.verts.push(mesh.verts[v]);
                    mesh.verts.len() - 1
                }
            });
            for x in &mut mesh.faces[f].verts {
                if *x == v {
                    *x = id;
                }
            }
        }
    }
}

/// A fan about the middle of each loop, wound against the faces around it.
fn close_holes(mesh: &mut PolyMesh, longest: usize) -> usize {
    let mut filled = 0;
    // A face and corner for every directed edge, to copy what the faces beside a hole carry.
    let mut beside: BTreeMap<(usize, usize), (usize, usize)> = BTreeMap::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        for i in 0..face.verts.len() {
            beside.insert((face.verts[i], face.verts[(i + 1) % face.verts.len()]), (f, i));
        }
    }
    for ring in loops(mesh) {
        let n = ring.len();
        if n < 3 || n > longest {
            continue;
        }
        // The face on the other side of each edge of the ring.
        let corners: Vec<(usize, usize)> =
            (0..n).filter_map(|i| beside.get(&(ring[i], ring[(i + 1) % n])).copied()).collect();
        if corners.len() != n {
            continue;
        }
        let mid = ring.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &v| a + mesh.verts[v]) * (1.0 / n as f64);
        let centre = mesh.verts.len();
        mesh.verts.push(mid);
        let mean = |at: &dyn Fn(usize, usize) -> Option<[f32; 4]>| -> Option<[f32; 4]> {
            let all: Vec<[f32; 4]> = corners.iter().filter_map(|&(f, i)| at(f, i)).collect();
            (all.len() == n).then(|| std::array::from_fn(|k| all.iter().map(|c| c[k]).sum::<f32>() / n as f32))
        };
        let uv_mid = mean(&|f, i| mesh.faces[f].uvs.get(i).map(|u| [u[0], u[1], 0.0, 0.0]));
        let color_mid = mean(&|f, i| mesh.faces[f].colors.get(i).copied());
        for i in 0..n {
            let (f, k) = corners[i];
            let mut face = mesh.faces[f].clone();
            let other = (k + 1) % face.verts.len();
            face.verts = [ring[(i + 1) % n], ring[i], centre].into_iter().collect();
            face.uvs = match uv_mid {
                Some(m) => [face.uvs[other], face.uvs[k], [m[0], m[1]]].into_iter().collect(),
                None => Default::default(),
            };
            face.colors = match color_mid {
                Some(m) => [face.colors[other], face.colors[k], m].into_iter().collect(),
                None => Default::default(),
            };
            mesh.faces.push(face);
        }
        filled += 1;
    }
    filled
}

/// Bilateral normal filtering (Zheng et al. 2011), then vertices moved to fit the filtered normals
/// (Sun et al. 2007), `rounds` times. Vertices on an open border stay. It wants evenly shaped
/// triangles: thin ones have noisy normals that outvote nothing and can fold.
pub fn denoise(mesh: &mut PolyMesh, rounds: usize) {
    let mut tris: Vec<[usize; 3]> = Vec::new();
    for fi in 0..mesh.faces.len() {
        for c in mesh.triangulate_face_corners(fi) {
            tris.push(c.map(|k| mesh.faces[fi].verts[k]));
        }
    }
    let mut around: Vec<Vec<usize>> = vec![Vec::new(); mesh.verts.len()];
    for (t, v) in tris.iter().enumerate() {
        for &i in v {
            around[i].push(t);
        }
    }
    let held: BTreeSet<usize> = loops(mesh).into_iter().flatten().collect();
    let near: Vec<Vec<usize>> = tris
        .iter()
        .map(|v| v.iter().flat_map(|&i| around[i].iter().copied()).collect::<BTreeSet<_>>().into_iter().collect())
        .collect();
    let zero = Vec3::new(0.0, 0.0, 0.0);
    for _ in 0..rounds {
        let cross: Vec<Vec3> = tris
            .iter()
            .map(|t| (mesh.verts[t[1]] - mesh.verts[t[0]]).cross(mesh.verts[t[2]] - mesh.verts[t[0]]))
            .collect();
        let middle: Vec<Vec3> =
            tris.iter().map(|t| (mesh.verts[t[0]] + mesh.verts[t[1]] + mesh.verts[t[2]]) * (1.0 / 3.0)).collect();
        let (sum, count) = near.iter().enumerate().fold((0.0, 0usize), |(s, c), (i, ns)| {
            (s + ns.iter().map(|&j| (middle[i] - middle[j]).len()).sum::<f64>(), c + ns.len())
        });
        let reach = (sum / count.max(1) as f64).max(1e-12);
        let mut normals: Vec<Vec3> = cross.iter().map(|c| c.normalized()).collect();
        for _ in 0..6 {
            normals = near
                .iter()
                .enumerate()
                .map(|(i, ns)| {
                    ns.iter()
                        .filter(|&&j| j != i)
                        .fold(zero, |a, &j| {
                            let apart = (middle[i] - middle[j]).len_sq() / (2.0 * reach * reach);
                            let unlike = (normals[i] - normals[j]).len_sq() / (2.0 * NORMAL_SIGMA * NORMAL_SIGMA);
                            a + normals[j] * (cross[j].len() * (-apart - unlike).exp())
                        })
                        .normalized()
                })
                .collect();
        }
        for _ in 0..8 {
            for v in 0..mesh.verts.len() {
                if around[v].is_empty() || held.contains(&v) {
                    continue;
                }
                let p = mesh.verts[v];
                let pull = around[v].iter().fold(zero, |a, &t| {
                    let c = (mesh.verts[tris[t][0]] + mesh.verts[tris[t][1]] + mesh.verts[tris[t][2]]) * (1.0 / 3.0);
                    a + normals[t] * normals[t].dot(c - p)
                });
                // Never fold a triangle: a sliver can turn right over on a small move.
                let to = p + pull * (1.0 / around[v].len() as f64);
                let keeps = around[v].iter().all(|&t| {
                    let facing = |at: Vec3| {
                        let q = tris[t].map(|i| if i == v { at } else { mesh.verts[i] });
                        (q[1] - q[0]).cross(q[2] - q[0]).normalized().dot(normals[t])
                    };
                    facing(to) >= facing(p).min(0.7)
                });
                if keeps {
                    mesh.verts[v] = to;
                }
            }
        }
    }
}
