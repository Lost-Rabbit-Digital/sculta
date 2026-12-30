//! `--share-equal`: pieces of the same shape and material take one patch of the atlas.
use sculta_core::math::Vec3;
use sculta_core::primitives::make_sphere;
use sculta_core::{Face, PolyMesh};
use sculta_gamedev::{compile_game_mesh, find_equal_pieces, share_equal_atlas, CompileOptions, GameEngine, Uv0Mode};
use std::f64::consts::FRAC_PI_2;

/// A convex, lopsided tetrahedron with its faces turned outwards.
fn screw() -> PolyMesh {
    let mut m = PolyMesh::new();
    m.verts = vec![Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.5, 0.0), Vec3::new(0.2, 0.4, 0.9)];
    for f in [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]] {
        let lineage = m.alloc_lineage();
        m.faces.push(Face::new(f.to_vec(), lineage, 0));
    }
    m
}

fn at(x: f64) -> Vec3 {
    Vec3::new(x, 0.0, 0.0)
}

/// Add `piece`, moved by `place`, to `into`. A mirrored copy has its faces turned round, so that
/// they still face out, as a mirror image of a closed mesh must.
fn placed(piece: &PolyMesh, place: impl Fn(Vec3) -> Vec3, mirrored: bool, into: &mut PolyMesh) {
    let base = into.verts.len();
    into.verts.extend(piece.verts.iter().map(|&v| place(v)));
    for face in &piece.faces {
        let mut verts: Vec<usize> = face.verts.iter().map(|&v| base + v).collect();
        let mut colors = face.colors.clone();
        if mirrored {
            verts.reverse();
            colors.reverse();
        }
        let lineage = into.alloc_lineage();
        let mut new = Face::new(verts, lineage, 0);
        new.mat_id = face.mat_id;
        new.colors = colors;
        into.faces.push(new);
    }
}

/// Five screws: the first, one turned about Z, one mirrored, and two turned about other axes.
fn five_screws() -> PolyMesh {
    let s = screw();
    let mut m = PolyMesh::new();
    placed(&s, |p| p + at(0.0), false, &mut m);
    placed(&s, |p| p.rotate_z(FRAC_PI_2) + at(2.0), false, &mut m);
    placed(&s, |p| Vec3::new(-p.x, p.y, p.z) + at(4.0), true, &mut m);
    placed(&s, |p| p.rotate_x(0.7) + at(6.0), false, &mut m);
    placed(&s, |p| p.rotate_y(2.1) + at(8.0), false, &mut m);
    m
}

/// Twice the area of a UV triangle, positive or negative with its winding.
fn signed(uv: &[[f32; 2]]) -> f32 {
    (0..uv.len()).map(|i| uv[i][0] * uv[(i + 1) % uv.len()][1] - uv[(i + 1) % uv.len()][0] * uv[i][1]).sum()
}

/// Smallest and largest U and V over the given faces.
fn bounds(uvs: &[Vec<[f32; 2]>], faces: &[usize]) -> [f32; 4] {
    let mut b = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    for &f in faces {
        for uv in &uvs[f] {
            b[0] = b[0].min(uv[0]);
            b[1] = b[1].min(uv[1]);
            b[2] = b[2].max(uv[0]);
            b[3] = b[3].max(uv[1]);
        }
    }
    b
}

/// The outward normal of a face, from its vertices in stored order (Newell's method).
fn normal(m: &PolyMesh, f: usize) -> Vec3 {
    let vs: Vec<Vec3> = m.faces[f].verts.iter().map(|&v| m.verts[v]).collect();
    let mut n = Vec3::new(0.0, 0.0, 0.0);
    for i in 0..vs.len() {
        let (a, b) = (vs[i], vs[(i + 1) % vs.len()]);
        n += Vec3::new((a.y - b.y) * (a.z + b.z), (a.z - b.z) * (a.x + b.x), (a.x - b.x) * (a.y + b.y));
    }
    n
}

#[test]
fn five_equal_screws_share_one_patch() {
    let m = five_screws();
    let eq = find_equal_pieces(&m);
    assert_eq!(eq.copies.len(), 4, "four screws repeat the first");
    assert_eq!(eq.own, vec![0, 1, 2, 3], "only the first screw keeps a patch");
    assert_eq!(eq.copies.iter().filter(|c| c.mirrored).count(), 1);

    let (uvs, _) = share_equal_atlas(&m, &eq, 1024, 4.0);
    let all: Vec<usize> = (0..m.faces.len()).collect();
    let patch = bounds(&uvs, &eq.own);
    let whole = bounds(&uvs, &all);
    for k in 0..4 {
        assert!((whole[k] - patch[k]).abs() < 1e-6, "all five screws fit in the first one's patch: {whole:?} vs {patch:?}");
    }

    // Every screw uses the same triangles of that patch, so the atlas area is one screw's.
    let one: f32 = eq.own.iter().map(|&f| signed(&uvs[f]).abs()).sum();
    let five: f32 = all.iter().map(|&f| signed(&uvs[f]).abs()).sum();
    assert!(one > 0.0);
    assert!((five - 5.0 * one).abs() < 1e-4 * one, "five screws should cover one patch's area each: {five} vs {one}");

    // Winding: each face runs out from its screw, and its UV triangle runs the same way round as the
    // first screw's, including the mirrored one.
    let sign = signed(&uvs[0]).signum();
    for f in all {
        // Each screw has four faces and four vertices, in order.
        let screw_centre = m.verts[(f / 4) * 4..(f / 4) * 4 + 4].iter().fold(Vec3::new(0.0, 0.0, 0.0), |s, &p| s + p) / 4.0;
        let centre = m.faces[f].verts.iter().map(|&v| m.verts[v]).fold(Vec3::new(0.0, 0.0, 0.0), |s, p| s + p) / m.faces[f].verts.len() as f64;
        assert!(normal(&m, f).dot(centre - screw_centre) > 0.0, "face {f} faces inwards in the input");
        let s = signed(&uvs[f]);
        assert!(s.abs() > 1e-9, "face {f} is flat in the atlas");
        assert_eq!(s.signum(), sign, "face {f} runs the other way round in UV space");
    }
}

#[test]
fn scaled_recoloured_or_nudged_pieces_do_not_share() {
    let s = screw();
    let mut m = PolyMesh::new();
    placed(&s, |p| p, false, &mut m);
    placed(&s, |p| p * 1.2 + at(2.0), false, &mut m);
    let first_of_recoloured = m.faces.len();
    placed(&s, |p| p + at(4.0), false, &mut m);
    for f in &mut m.faces[first_of_recoloured..] {
        f.colors = vec![[1.0, 0.0, 0.0, 1.0]; f.verts.len()];
    }
    let mut nudged = s.clone();
    nudged.verts[3].x += 1e-3;
    placed(&nudged, |p| p + at(6.0), false, &mut m);
    placed(&s, |p| p.rotate_z(0.3) + at(8.0), false, &mut m);

    let eq = find_equal_pieces(&m);
    assert_eq!(eq.copies.len(), 1, "only the turned plain screw is equal to the first");
    assert_eq!(eq.copies[0].source_faces, vec![0, 1, 2, 3]);
    assert_eq!(eq.copies[0].faces.iter().map(|c| c.face).collect::<Vec<_>>(), vec![16, 17, 18, 19]);
}

#[test]
fn share_equal_needs_the_atlas_and_no_baked_maps() {
    let m = five_screws();
    let with = |mode: Uv0Mode| CompileOptions { share_equal: true, uv0_mode: mode, ..CompileOptions::for_engine(GameEngine::Godot, "screws") };
    for mode in [Uv0Mode::Box, Uv0Mode::Palette, Uv0Mode::TrimSheet] {
        match compile_game_mesh(&m, &with(mode)) {
            Err(e) => assert!(e.to_string().contains("--share-equal"), "{e}"),
            Ok(_) => panic!("{mode:?} must reject --share-equal"),
        }
    }
    let baked = CompileOptions { bake_maps_res: Some(256), ..with(Uv0Mode::Atlas) };
    match compile_game_mesh(&m, &baked) {
        Err(e) => assert!(e.to_string().contains("--bake-maps"), "{e}"),
        Ok(_) => panic!("baked maps must reject --share-equal"),
    }
}

#[test]
fn report_counts_shared_pieces_and_works_with_drop_hidden() {
    let m = five_screws();
    let opts = CompileOptions { share_equal: true, uv0_mode: Uv0Mode::Atlas, ..CompileOptions::for_engine(GameEngine::Godot, "screws") };
    let shared = compile_game_mesh(&m, &opts).expect("compile").report;
    assert_eq!(shared.shared_equal_pieces, Some(4));
    let plain = compile_game_mesh(&m, &CompileOptions { share_equal: false, ..opts.clone() }).expect("compile").report;
    assert_eq!(plain.shared_equal_pieces, None);
    let both = compile_game_mesh(&m, &CompileOptions { drop_hidden: true, ..opts }).expect("compile").report;
    assert_eq!(both.shared_equal_pieces, Some(4));
}

/// A copy of `mesh` with every face in one vertex colour.
fn coloured(mut mesh: PolyMesh, rgba: [f32; 4]) -> PolyMesh {
    for f in &mut mesh.faces {
        f.colors = vec![rgba; f.verts.len()];
    }
    mesh
}

#[test]
fn same_shape_in_another_vertex_colour_is_rejected_quickly() {
    let mut m = PolyMesh::new();
    placed(&coloured(make_sphere(0.5, 48, 32, 0), [1.0, 0.0, 0.0, 1.0]), |p| p, false, &mut m);
    placed(&coloured(make_sphere(0.5, 48, 32, 0), [0.0, 1.0, 0.0, 1.0]), |p| p + at(2.0), false, &mut m);
    let started = std::time::Instant::now();
    let eq = find_equal_pieces(&m);
    let took = started.elapsed();
    assert!(eq.copies.is_empty(), "red and green spheres must not share");
    assert!(took.as_secs_f64() < 5.0, "took {took:?}");
}

#[test]
fn identical_sphere_search_is_bounded() {
    let mut m = PolyMesh::new();
    placed(&coloured(make_sphere(0.5, 48, 32, 0), [1.0, 0.0, 0.0, 1.0]), |p| p, false, &mut m);
    placed(&coloured(make_sphere(0.5, 48, 32, 0), [1.0, 0.0, 0.0, 1.0]), |p| p + at(2.0), false, &mut m);
    let started = std::time::Instant::now();
    let eq = find_equal_pieces(&m);
    let took = started.elapsed();
    // Whether it shares or runs out of budget, it must not take long.
    assert!(eq.copies.len() <= 1);
    assert!(took.as_secs_f64() < 60.0, "took {took:?}");
}
