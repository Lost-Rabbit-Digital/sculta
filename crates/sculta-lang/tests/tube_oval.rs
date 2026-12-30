//! Oval tube sections: `r=[(a, b), ...]` with `up=`, and the round tube it must not change.

use sculta_core::invariants::MeshInvariants;
use sculta_core::math::Vec3;
use sculta_core::primitives::make_oval_tube;
use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

/// Builds `a` in strict mode and returns its vertices and invariants.
fn build(script: &str) -> Result<(Vec<Vec3>, MeshInvariants), String> {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    eval_script_typed(&mut scene, Dialect::Pipe, script).map_err(|e| e.to_string())?;
    let mesh = scene.get_part("a").map_err(|e| e.to_string())?;
    Ok((mesh.verts.clone(), MeshInvariants::compute(mesh)))
}

fn extent(verts: impl Iterator<Item = Vec3>, axis: fn(&Vec3) -> f64) -> f64 {
    let (lo, hi) = verts.map(|v| axis(&v)).fold((f64::MAX, f64::MIN), |(lo, hi), x| (lo.min(x), hi.max(x)));
    hi - lo
}

fn assert_watertight(inv: &MeshInvariants) {
    assert!(inv.watertight && inv.consistent_winding, "{inv:?}");
    assert_eq!((inv.non_manifold_edges, inv.boundary_edges, inv.nan_verts), (0, 0, 0), "{inv:?}");
}

#[test]
fn a_straight_oval_tube_is_a_by_b_along_up() {
    // Along +Y with up=Z: the oval is 2a = 0.6 wide across X and 2b = 0.2 tall in Z, at every point.
    let (verts, inv) = build("a = tube([(0,0,0),(0,1,0),(0,2,0)], r=[(0.3, 0.1), (0.3, 0.1), (0.3, 0.1)], up=(0,0,1), segs=24)").unwrap();
    assert_watertight(&inv);
    assert!((extent(verts.iter().copied(), |v| v.x) - 0.6).abs() < 1e-9);
    assert!((extent(verts.iter().copied(), |v| v.z) - 0.2).abs() < 1e-9);
}

#[test]
fn a_bent_oval_tube_keeps_its_wide_side_along_up() {
    // Along +X, then turning to +Y at (2,0,0). up=Z keeps the height at 2b everywhere, and the width
    // across each leg is 2a, measured away from the joint.
    let script = "a = tube([(0,0,0),(1,0,0),(2,0,0),(2,1,0),(2,2,0)], r=[(0.3, 0.1), (0.3, 0.1), (0.3, 0.1), (0.3, 0.1), (0.3, 0.1)], up=(0,0,1), segs=24)";
    let (verts, inv) = build(script).unwrap();
    assert_watertight(&inv);
    assert!((extent(verts.iter().copied(), |v| v.z) - 0.2).abs() < 1e-9, "height");
    let leg1 = verts.iter().copied().filter(|v| v.x > 0.6 && v.x < 1.4);
    assert!((extent(leg1, |v| v.y) - 0.6).abs() < 1e-9, "width of the first leg");
    let leg2 = verts.iter().copied().filter(|v| v.y > 0.6 && v.y < 1.4);
    assert!((extent(leg2, |v| v.x) - 0.6).abs() < 1e-9, "width of the second leg");
}

#[test]
fn oval_sections_taper_per_point() {
    // a (sideways, Y with up=X) shrinks from 0.4 at the root to 0.1 at the tip; b (X, 0.2) stays put.
    let script = "a = tube([(0,0,0),(0,0,1),(0,0,2)], r=[(0.4, 0.2), (0.25, 0.2), (0.1, 0.2)], up=(1,0,0), segs=24)";
    let (verts, inv) = build(script).unwrap();
    assert_watertight(&inv);
    let width = |z0: f64, z1: f64| {
        extent(verts.iter().copied().filter(|v| v.z >= z0 && v.z <= z1), |v| v.y)
    };
    assert!((width(-0.01, 0.01) - 0.8).abs() < 1e-6, "root width {}", width(-0.01, 0.01));
    assert!((width(1.99, 2.01) - 0.2).abs() < 1e-6, "tip width {}", width(1.99, 2.01));
    let height = extent(verts.iter().copied(), |v| v.x);
    assert!((height - 0.4).abs() < 1e-6, "height {height}");
}

#[test]
fn round_tubes_are_unchanged_by_the_oval_path() {
    // Same vertices as before this change: radius 0.4 at every point, no up=.
    let (verts, _) = build("a = tube([(0,0,0),(0,0,1)], r=[0.4, 0.4], segs=8)").unwrap();
    let ring0: Vec<f64> = verts.iter().filter(|v| v.z == 0.0).map(|v| v.x.hypot(v.y)).collect();
    assert_eq!(ring0.len(), 8);
    assert!(ring0.iter().all(|r| (r - 0.4).abs() < 1e-12));
    assert!(build("a = tube([(0,0,0),(0,0,1)], r=0.4, up=(0,0,1))").is_err(), "up= needs oval sections");
}

#[test]
fn bad_oval_input_is_rejected_with_a_reason() {
    let path = [Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 2.0, 0.0)];
    let up = Vec3::new(0.0, 0.0, 1.0);
    let ok = [(0.3, 0.1); 3];
    assert!(make_oval_tube(&path, &ok, up, 12, false, 1).is_ok());
    for bad in [(0.0, 0.1), (0.3, -0.1), (f64::NAN, 0.1), (0.3, f64::INFINITY)] {
        let sections = [(0.3, 0.1), bad, (0.3, 0.1)];
        let err = make_oval_tube(&path, &sections, up, 12, false, 1).unwrap_err();
        assert!(err.contains("oval section 1"), "{bad:?}: {err}");
    }
    let err = make_oval_tube(&path, &ok, Vec3::new(0.0, 0.0, 0.0), 12, false, 1).unwrap_err();
    assert!(err.contains("up="), "{err}");
    let err = make_oval_tube(&path, &ok, Vec3::new(0.0, 1.0, 0.0), 12, false, 1).unwrap_err();
    assert!(err.contains("runs along up="), "{err}");
    let err = make_oval_tube(&path, &ok[..2], up, 12, false, 1).unwrap_err();
    assert!(err.contains("2 oval sections for 3 path points"), "{err}");
}

#[test]
fn oval_script_errors_name_the_mistake() {
    let err = |script: &str| build(script).unwrap_err();
    assert!(err("a = tube([(0,0,0),(0,1,0)], r=[(0.3, 0.1), (0.3, 0.1)], up=(0,1,0))").contains("runs along up="));
    assert!(err("a = tube([(0,0,0),(0,1,0)], r=[(0.3, 0.1), (0.3, 0.1)], closed=true)").contains("closed"));
    assert!(err("a = tube([(0,0,0),(0,1,0)], r=[(0.3, 0.1), 0.2])").contains("not a mix"));
    assert!(err("a = tube([(0,0,0),(0,1,0),(0,2,0)], r=[(0.3, 0.1), (0.3, 0.1)])").contains("oval sections"));
}

#[test]
fn overlap_is_needed_for_an_oval_path_that_crosses_itself() {
    // The same crossing path that a round tube refuses without overlap=true.
    let path = "[(1,0,0),(0,1,0),(-1,0,0),(0,-1,0),(1,0,0),(0.98,0.2,0)]";
    let sections = "r=[(0.1, 0.05), (0.1, 0.05), (0.1, 0.05), (0.1, 0.05), (0.1, 0.05), (0.1, 0.05)]";
    let refused = build(&format!("a = tube({path}, {sections}, up=(0,0,1))")).unwrap_err();
    assert!(refused.contains("overlap=true"), "{refused}");
    // Strict mode still refuses the result's self-intersection, so build it without strict to get the mesh.
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, &format!("a = tube({path}, {sections}, up=(0,0,1), overlap=true)")).unwrap();
    assert!(!scene.get_part("a").unwrap().faces.is_empty());
}
