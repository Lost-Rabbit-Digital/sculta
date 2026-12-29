//! `wrap()` lays flat parts around a turned surface; `sweep()` takes a width and thickness along its path.
use sculta_core::math::Vec3;
use sculta_core::{MeshInvariants, PolyMesh, Scene};
use sculta_lang::{eval_script, Dialect};

fn part(code: &str) -> std::sync::Arc<PolyMesh> {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, code).unwrap_or_else(|e| panic!("{code}\n{e}"));
    let m = std::sync::Arc::clone(s.get_part("a").expect("part a"));
    let inv = MeshInvariants::compute(&m);
    assert!(inv.watertight && inv.signed_volume > 0.0, "{code}: {inv:?}");
    m
}

fn error(code: &str) -> String {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, code).expect_err(code)
}

#[test]
fn a_flat_bar_becomes_a_band_of_the_same_width() {
    // y from -0.2 (towards the viewer) to 0 (on the surface).
    let m = part("a = box(4, 0.2, 1, at=(0,-0.1,0.5)) | wrap(r=2, segs=360)");
    for v in &m.verts {
        let r = v.x.hypot(v.y);
        assert!(r > 2.0 - 1e-6 && r < 2.2 + 1e-6, "radius {r}");
    }
    // 4 units around radius 2 is 2 radians, centred on the front.
    let bb = m.aabb();
    assert!((bb.max.x - 2.2 * 1f64.sin()).abs() < 1e-3 && (bb.min.y + 2.2).abs() < 1e-3, "{bb:?}");
    assert!((m.signed_volume() - (2.2f64.powi(2) - 4.0)).abs() < 1e-3, "{}", m.signed_volume());
}

#[test]
fn what_is_on_the_right_stays_on_the_right() {
    let m = part("a = box(0.4, 0.2, 0.4, at=(1,-0.1,0.2)) | wrap(3)");
    assert!(m.aabb().min.x > 0.0 && m.aabb().max.y < 0.0, "{:?}", m.aabb());
}

#[test]
fn a_profile_can_curl_over_like_a_leaf_tip() {
    // Straight up, then a half circle outwards: the tip ends up hanging, its outside facing back in.
    let m = part(
        "a = box(1, 0.1, 6, at=(0,-0.05,3)) | wrap(profile=[(3,0),(3,3)] + [(4 - cos(i*pi/12), 3 + sin(i*pi/12)) for i in range(1, 13)])",
    );
    let bb = m.aabb();
    assert!((bb.max.z - 4.0).abs() < 0.01, "{bb:?}");
    let outer = m.verts.iter().map(|v| v.x.hypot(v.y)).fold(0.0, f64::max);
    assert!((outer - 5.0).abs() < 0.15, "{outer}");
}

#[test]
fn a_dense_part_is_not_cut_again() {
    let flat = part("a = icosphere(0.3, subdiv=4, at=(0,0,1))");
    let round = part("a = icosphere(0.3, subdiv=4, at=(0,0,1)) | wrap(8, segs=32)");
    assert_eq!(flat.faces.len(), round.faces.len());
}

#[test]
fn wrap_explains_what_does_not_fit() {
    assert!(error("a = box(20,0.1,1) | wrap(r=2)").contains("more than once around"));
    assert!(error("a = box(1,6,1) | wrap(r=2)").contains("reaches the axis"));
    assert!(error("a = box(1,1,1) | wrap()").contains("r= for a cylinder"));
    assert!(error("a = box(1,1,1) | wrap(profile=[(1,0),(1,2),(1,0)])").contains("turns back"));
}

const BAR: &str = "[(-.1,-.1),(.1,-.1),(.1,.1),(-.1,.1)]";

#[test]
fn sweep_scales_width_and_thickness_apart() {
    let m = part(&format!("a = sweep({BAR}, [(0,i,0) for i in range(5)], up=(0,0,1), scale=[(1,1),(2,1),(3,1),(2,1),(1,3)])"));
    let at = |y: f64| {
        let vs: Vec<Vec3> = m.verts.iter().copied().filter(|v| (v.y - y).abs() < 1e-9).collect();
        (vs.iter().map(|v| v.x).fold(0.0, f64::max), vs.iter().map(|v| v.z).fold(0.0, f64::max))
    };
    assert!((at(2.0).0 - 0.3).abs() < 1e-9 && (at(2.0).1 - 0.1).abs() < 1e-9, "{:?}", at(2.0));
    assert!((at(4.0).0 - 0.1).abs() < 1e-9 && (at(4.0).1 - 0.3).abs() < 1e-9, "{:?}", at(4.0));
}

#[test]
fn a_few_scales_spread_over_a_long_path() {
    let m = part(&format!("a = sweep({BAR}, [(0,i*0.1,0) for i in range(41)], scale=[1, 0.2, 1])"));
    let mid = m.verts.iter().filter(|v| (v.y - 2.0).abs() < 1e-9).map(|v| v.x.abs()).fold(0.0, f64::max);
    assert!((mid - 0.02).abs() < 1e-9, "{mid}");
}

#[test]
fn a_flat_spiral_keeps_its_profile_upright() {
    // Tall thin ribbon narrowing towards the eye: every point stays inside the ribbon's height.
    let m = part(
        "a = sweep([(-.03,-.3),(.03,-.3),(.03,.3),(-.03,.3)], [((1-t/90)*cos(t*pi/15), (1-t/90)*sin(t*pi/15), 0) for t in range(61)], up=(0,0,1), scale=[(1,1),(0.6,0.4)])",
    );
    let bb = m.aabb();
    assert!((bb.max.z - 0.3).abs() < 1e-9 && (bb.min.z + 0.3).abs() < 1e-9, "{bb:?}");
}

#[test]
fn up_turns_the_plus_y_side_of_the_profile() {
    // An arrow pointing to +y.
    let m = part("a = sweep([(-.1,0),(.1,0),(0,.5)], [(0,0,0),(1,0,0),(2,1,0)], up=(0,0,1))");
    assert!((m.aabb().max.z - 0.5).abs() < 1e-9 && m.aabb().min.z.abs() < 1e-9, "{:?}", m.aabb());
}

#[test]
fn sweep_explains_a_bad_scale_or_up() {
    let path = "[(0,0,0),(0,0,1),(0,0,2)]";
    assert!(error(&format!("a = sweep({BAR}, {path}, scale=[1,0,1])")).contains("above 0"));
    assert!(error(&format!("a = sweep({BAR}, {path}, scale=2)")).contains("scale is a list"));
    assert!(error(&format!("a = sweep({BAR}, {path}, scale=[1,2], scale_end=2)")).contains("not both"));
    assert!(error(&format!("a = sweep({BAR}, {path}, up=(0,0,1))")).contains("runs along up"));
}

#[test]
fn a_few_long_edges_do_not_recut_a_fine_part() {
    let m = part("a = acanthus(60, 46) | wrap(r=22)");
    let flat = part("a = acanthus(60, 46)");
    assert!(m.faces.len() < 2 * flat.faces.len(), "{} from {}", m.faces.len(), flat.faces.len());
}
