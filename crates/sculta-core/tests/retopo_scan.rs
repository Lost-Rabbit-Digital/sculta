//! `retopo` on scan-like input: noisy, unevenly triangulated, with holes and stray scraps.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::math::Vec3;
use sculta_core::retopo::{retopo, RetopoOptions};
use sculta_core::PolyMesh;
use std::collections::BTreeMap;

/// A repeatable value in [0, 1).
fn noise(seed: &mut u64) -> f64 {
    *seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
    (*seed >> 11) as f64 / (1u64 << 53) as f64
}

fn face(mesh: &mut PolyMesh, v: [usize; 3]) {
    mesh.add_face_with_tags(smallvec::SmallVec::<[usize; 4]>::from_slice(&v), 0, None, &[]);
}

/// A unit sphere of unevenly spaced, radially jittered vertices, with `holes` fans of triangles taken
/// out and `strays` tiny octahedra around it.
fn scan(holes: usize, strays: usize) -> PolyMesh {
    let (segs, rings) = (96usize, 64usize);
    let mut seed = 7;
    let mut mesh = PolyMesh::new();
    let point = |theta: f64, phi: f64, r: f64| {
        Vec3::new(r * phi.sin() * theta.cos(), r * phi.sin() * theta.sin(), r * phi.cos())
    };
    mesh.verts.push(Vec3::new(0.0, 0.0, 1.0));
    for i in 1..rings {
        for j in 0..segs {
            // Denser towards one side, so triangle sizes differ several times over.
            let u = (j as f64 + 0.6 * (noise(&mut seed) - 0.5)) / segs as f64;
            let theta = std::f64::consts::TAU * (u + 0.12 * (std::f64::consts::TAU * u).sin());
            let phi = std::f64::consts::PI * (i as f64 + 0.6 * (noise(&mut seed) - 0.5)) / rings as f64;
            let r = 1.0 + 0.024 * (noise(&mut seed) - 0.5);
            mesh.verts.push(point(theta, phi, r));
        }
    }
    let south = mesh.verts.len();
    mesh.verts.push(Vec3::new(0.0, 0.0, -1.0));
    let at = |i: usize, j: usize| 1 + (i - 1) * segs + j % segs;
    let mut tris = Vec::new();
    for j in 0..segs {
        tris.push([0, at(1, j), at(1, j + 1)]);
        tris.push([south, at(rings - 1, j + 1), at(rings - 1, j)]);
    }
    for i in 1..rings - 1 {
        for j in 0..segs {
            tris.push([at(i, j), at(i + 1, j), at(i + 1, j + 1)]);
            tris.push([at(i, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    let gaps: Vec<usize> = (0..holes).map(|h| at(rings / 4 + h * 7, h * 23)).collect();
    for t in tris {
        if !t.iter().any(|v| gaps.contains(v)) {
            face(&mut mesh, t);
        }
    }
    // The vertex in the middle of each hole is left unused.
    for k in 0..strays {
        let a = k as f64 * 2.4;
        let c = Vec3::new(1.4 * a.cos(), 1.4 * a.sin(), 0.5 - 0.3 * k as f64);
        let base = mesh.verts.len();
        for d in [(1., 0., 0.), (-1., 0., 0.), (0., 1., 0.), (0., -1., 0.), (0., 0., 1.), (0., 0., -1.)] {
            mesh.verts.push(c + Vec3::new(d.0, d.1, d.2) * 0.02);
        }
        for t in [[0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]] {
            face(&mut mesh, t.map(|i| base + i));
        }
    }
    mesh
}

/// (open or overshared edges, connected pieces).
fn topology(mesh: &PolyMesh) -> (usize, usize) {
    let mut uses: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut parent: Vec<usize> = (0..mesh.verts.len()).collect();
    fn root(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i];
        }
        i
    }
    for f in &mesh.faces {
        for k in 0..f.verts.len() {
            let (a, b) = (f.verts[k], f.verts[(k + 1) % f.verts.len()]);
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
            let (x, y) = (root(&mut parent, a), root(&mut parent, b));
            parent[x] = y;
        }
    }
    let mut used: Vec<usize> = mesh.faces.iter().flat_map(|f| f.verts.iter().copied()).collect();
    used.sort_unstable();
    used.dedup();
    let mut roots: Vec<usize> = used.iter().map(|&v| root(&mut parent, v)).collect();
    roots.sort_unstable();
    roots.dedup();
    (uses.values().filter(|&&n| n != 2).count(), roots.len())
}

/// Largest distance of a vertex or face centre from the unit sphere.
fn off_sphere(mesh: &PolyMesh) -> f64 {
    let centres = mesh.faces.iter().map(|f| {
        f.verts.iter().fold(Vec3::new(0.0, 0.0, 0.0), |a, &v| a + mesh.verts[v]) * (1.0 / f.verts.len() as f64)
    });
    mesh.faces
        .iter()
        .flat_map(|f| f.verts.iter().map(|&v| mesh.verts[v]))
        .chain(centres)
        .map(|p| (p.len() - 1.0).abs())
        .fold(0.0, f64::max)
}

fn options() -> RetopoOptions {
    RetopoOptions { faces: 1500, quads: true, ..RetopoOptions::default() }
}

#[test]
fn a_noisy_holed_scan_comes_out_closed_even_and_on_budget() {
    let input = scan(3, 4);
    assert_eq!(topology(&input).1, 5);
    assert!(topology(&input).0 > 0);
    // Without the clean-up the noise reads as creases and the budget is missed.
    let (_, raw) = retopo(&input, &options()).unwrap();
    assert!(raw.triangles > 3000, "{}", raw.triangles);
    let opts = RetopoOptions { denoise: 3, fill_holes: 64, min_shell: 0.01, ..options() };
    let (out, report) = retopo(&input, &opts).unwrap();
    assert_eq!((report.cleaned.shells_dropped, report.cleaned.holes_filled), (4, 3));
    assert_eq!(report.source_triangles, input.faces.len());
    assert!((1200..=1500).contains(&report.triangles), "{}", report.triangles);
    assert_eq!(topology(&out), (0, 1));
    let quads = out.faces.iter().filter(|f| f.verts.len() == 4).count();
    assert!(quads * 5 > out.faces.len() * 3, "{quads} of {}", out.faces.len());
    assert!(off_sphere(&out) < 0.02, "{}", off_sphere(&out));
    let (again, _) = retopo(&input, &opts).unwrap();
    assert_eq!(format!("{:?}{:?}", out.verts, out.faces), format!("{:?}{:?}", again.verts, again.faces));
}

#[test]
fn two_holes_that_touch_at_a_corner_close_into_a_manifold() {
    // Two triangles of an octahedron that share only a vertex.
    let mut mesh = PolyMesh::new();
    for d in [(1., 0., 0.), (-1., 0., 0.), (0., 1., 0.), (0., -1., 0.), (0., 0., 1.), (0., 0., -1.)] {
        mesh.verts.push(Vec3::new(d.0, d.1, d.2));
    }
    for t in [[2, 1, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]] {
        face(&mut mesh, t);
    }
    let (closed, done) = sculta_core::retopo_clean::clean(&mesh, 8, 0.0);
    assert_eq!(done.holes_filled, 1);
    assert_eq!(topology(&closed), (0, 1));
    // A limit below the loop length leaves the hole.
    assert_eq!(sculta_core::retopo_clean::clean(&mesh, 3, 0.0).1.holes_filled, 0);
}
