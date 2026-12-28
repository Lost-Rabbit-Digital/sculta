//! Tests for fixes ported from wrong-nebula/sculta v0.6.0 (MIT). The numbers in the names are
//! upstream issue numbers.

use sculta_core::invariants::MeshInvariants;
use sculta_core::math::Vec3;

#[test]
fn issue_799_inset_merges_coplanar_regions_on_boolean_and_bisected_faces() {
    use sculta_core::boolean::{boolean_op, BoolOp};
    use sculta_core::ops::inset_faces;
    use sculta_core::primitives::{make_box, make_cylinder};
    use sculta_core::remesh::bisect_mesh;
    use sculta_core::selector::FaceSelector;

    // 1. Box with through-hole: top face is boolean-triangulated into 36 triangles around the bore.
    let base = boolean_op(
        &make_box(2.0, 2.0, 1.0, 1),
        &make_cylinder(0.3, 2.0, 32, 2),
        BoolOp::Difference,
        None,
        3,
    )
    .expect("box cut cyl");
    let top_sel = FaceSelector::parse_simple("top").unwrap();
    assert_eq!(top_sel.select(&base).len(), 36);

    for (amount, depth, expected_vol) in [
        (0.05, -0.05, 3.545),
        (0.005, -0.05, 3.534),
        (0.05, 0.0, 3.719),
    ] {
        let res = inset_faces(&base, &top_sel, amount, depth, 4).expect("merged inset");
        let inv = MeshInvariants::compute(&res);
        assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0);
        assert_eq!(inv.genus, 1);
        assert!(
            (inv.volume - expected_vol).abs() < 0.01,
            "amount={amount} depth={depth}: got vol={}",
            inv.volume
        );
        let rim_count = res
            .faces
            .iter()
            .filter(|f| f.tags.iter().any(|t| t == "rim"))
            .count();
        assert_eq!(
            rim_count, 36,
            "merged outer square (4) + 32-gon bore (32) = 36 rim faces, not 36*3=108 per-triangle rims"
        );
    }

    // Oversized inset that makes the hole border hit the outer border must fail cleanly.
    let err = inset_faces(&base, &top_sel, 0.9, -0.05, 4).unwrap_err();
    assert!(err.contains("offset hole reaches outer border"), "{err}");

    // 2. Bisected box: top face is split into multiple coplanar triangles.
    let half = bisect_mesh(
        &make_box(2.0, 2.0, 1.0, 1),
        Vec3::new(1.0, 0.0, 0.0),
        0.0,
        false,
        2,
    )
    .expect("bisect");
    assert!(top_sel.select(&half).len() > 1, "bisect splits top face");
    let half_inset = inset_faces(&half, &top_sel, 0.05, -0.05, 3).expect("bisected inset");
    let inv = MeshInvariants::compute(&half_inset);
    assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0);
    assert!((inv.volume - 1.907).abs() < 0.01, "got vol={}", inv.volume);
    let rim_count = half_inset
        .faces
        .iter()
        .filter(|f| f.tags.iter().any(|t| t == "rim"))
        .count();
    let inner_count = half_inset
        .faces
        .iter()
        .filter(|f| f.tags.iter().any(|t| t == "inner"))
        .count();
    assert_eq!(rim_count, 4);
    assert_eq!(inner_count, 1);

    // 3. Concave L-shaped boolean-triangulated top face.
    let mut notch = make_box(1.0, 1.0, 2.0, 2);
    notch.translate(Vec3::new(0.5, 0.5, 0.0));
    let l_plate = boolean_op(&make_box(2.0, 2.0, 1.0, 1), &notch, BoolOp::Difference, None, 3)
        .expect("L-plate");
    let l_inset = inset_faces(&l_plate, &top_sel, 0.05, -0.05, 4).expect("concave L inset");
    let l_inv = MeshInvariants::compute(&l_inset);
    assert!(l_inv.watertight && l_inv.non_manifold_edges == 0 && l_inv.boundary_edges == 0);
    let l_rims = l_inset
        .faces
        .iter()
        .filter(|f| f.tags.iter().any(|t| t == "rim"))
        .count();
    assert_eq!(l_rims, 6);
}

#[test]
fn issue_838_839_bevel_all_skips_flat_diagonals_and_rim_warns_skipped_holes() {
    use sculta_core::curves::make_extrude_2d_with_holes;
    use sculta_core::ops::bevel_edges_with_warning;
    use sculta_core::selector::EdgeSelector;

    // A 3 x 1.25 plate, 0.2 thick, with one 0.75 x 0.5 hole wound against the outline.
    let outline = [(0.0, 0.0), (3.0, 0.0), (3.0, 1.25), (0.0, 1.25)];
    let hole = vec![(0.5, 0.375), (0.5, 0.875), (1.25, 0.875), (1.25, 0.375)];
    let plate = make_extrude_2d_with_holes(&outline, &[hole], 0.0, 0.2, 1).expect("plate");
    // Each rim edge loses a triangle of w^2 / 2 per unit length, on the top and on the bottom:
    // w^2 * (outline perimeter + hole perimeter) = 0.02^2 * (8.5 + 2.5).
    let removed = 0.02 * 0.02 * (8.5 + 2.5);
    let orig_vol = MeshInvariants::compute(&plate).volume;

    // #838: EdgeSelector::All and Horizontal skip coplanar (<2 deg) triangulation diagonals,
    // so bevel(all) matches bevel(sharp) on a holed plate.
    let (bev_all, _) = bevel_edges_with_warning(&plate, &EdgeSelector::All, 0.02, 1, 2).expect("all");
    let (bev_sharp, _) =
        bevel_edges_with_warning(&plate, &EdgeSelector::Sharp { min_deg: 35.0 }, 0.02, 1, 2)
            .expect("sharp");
    let inv_all = MeshInvariants::compute(&bev_all);
    let inv_sharp = MeshInvariants::compute(&bev_sharp);
    assert!(inv_all.watertight && inv_all.non_manifold_edges == 0);
    assert_eq!(inv_all.verts, inv_sharp.verts);
    assert_eq!(inv_all.faces, inv_sharp.faces);
    assert!((inv_all.volume - inv_sharp.volume).abs() < 1e-9);
    assert!(((orig_vol - inv_all.volume) - removed).abs() < 1e-4);

    let (bev_h, _) =
        bevel_edges_with_warning(&plate, &EdgeSelector::Horizontal, 0.02, 1, 3).expect("horiz");
    let inv_h = MeshInvariants::compute(&bev_h);
    assert!(inv_h.watertight);
    assert!(((orig_vol - inv_h.volume) - removed).abs() < 1e-4);

    // #839: top_rim / bottom_rim / outer_rim report a helpful warning when skipping hole rims.
    for (sel, expected_sel, expected_hint) in [
        (EdgeSelector::TopRim, "top_rim", "between(top, sides)"),
        (EdgeSelector::BottomRim, "bottom_rim", "between(bottom, sides)"),
        (EdgeSelector::OuterRim, "outer_rim", "between(top, sides)"),
    ] {
        let (m, warn) = bevel_edges_with_warning(&plate, &sel, 0.02, 1, 4).expect("rim bevel");
        assert!(MeshInvariants::compute(&m).watertight);
        let msg = warn.expect("expected skipped-hole warning");
        assert!(
            msg.contains(expected_sel) && msg.contains("skipped 1 hole rim") && msg.contains(expected_hint),
            "unexpected warning: {msg}"
        );
    }
}

#[test]
fn issue_845_obj_import_handles_cr_only_records() {
    use sculta_core::import::read_obj_bytes;

    // One quad, with each of the three record endings that OBJ files use.
    for eol in ["\n", "\r\n", "\r"] {
        let mut obj = ["v 0 0 0.5", "v 2.5 0 0.5", "v 2.5 1.5 0.5", "v 0 1.5 0.5", "f 1 2 3 4"]
            .join(eol);
        obj.push_str(eol);
        let mesh = read_obj_bytes(obj.as_bytes()).unwrap_or_else(|e| panic!("eol={eol:?}: {e}"));
        assert_eq!(mesh.verts.len(), 4, "eol={eol:?}");
        assert_eq!(mesh.faces.len(), 1, "eol={eol:?}");
    }
}
