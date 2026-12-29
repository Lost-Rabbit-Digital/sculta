//! `split()` halves with pins, and the `snap_ball()` / `snap_socket()` pair.
use sculta_core::boolean::{boolean_op, BoolOp};
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn run(code: &str) -> Result<(Scene, String), String> {
    let mut s = Scene::new();
    s.strict_manifold = true;
    let text = eval_script(&mut s, Dialect::Pipe, code)?.text;
    Ok((s, text))
}

fn overlap(s: &Scene, a: &str, b: &str) -> f64 {
    let (a, b) = (s.get_part(a).expect("part"), s.get_part(b).expect("part"));
    boolean_op(a, b, BoolOp::Intersect, None, 1).map_or(0.0, |m| m.signed_volume())
}

#[test]
fn split_replaces_the_part_with_two_halves() {
    let (s, _) = run("body = box(40,30,60) | cut(cyl(8,80))\nsplit(\"body\", axis=x, pins=4, pin_r=2, pin_h=5, clearance=0.15, wall=0.8)").expect("splits");
    assert!(s.get_part("body").is_err());
    assert!(overlap(&s, "body_a", "body_b") < 1e-6);
    let (a, b) = (s.get_part("body_a").expect("a").aabb(), s.get_part("body_b").expect("b").aabb());
    assert!((a.max.x - 5.0).abs() < 1e-6 && b.min.x.abs() < 1e-6, "{a:?} {b:?}");
}

#[test]
fn split_takes_a_mesh_with_a_name_and_reports_mistakes() {
    let (s, _) = run("split(sphere(10), name=\"ball\", pins=1)").expect("splits");
    assert!(s.get_part("ball_a").is_ok() && s.get_part("ball_b").is_ok());
    assert!(run("split(sphere(10))").expect_err("needs a name").contains("name="));
    assert!(run("a = box(10,1,10)\nsplit(\"a\", axis=x, pin_r=2)").expect_err("no room").contains("pins fit"));
    assert!(run("a = box(10,1,10)\nsplit(\"a\", axis=x, at=9)").expect_err("misses").contains("misses the part"));
}

const PAIR: &str = "arm = box(16,16,8,z0=-8) | add(cyl(3.5,2)) | add(snap_ball(5))\n";

#[test]
fn ball_and_socket_in_the_same_place_fit() {
    let (s, text) = run(&format!("{PAIR}body = box(24,24,24,z0=0) | cut(snap_socket(5))")).expect("joint");
    assert!(overlap(&s, "arm", "body") < 1e-6);
    assert!(!text.contains("snap socket is only"), "{text}");
}

#[test]
fn a_thin_wall_around_a_socket_is_reported() {
    let (_, text) = run("body = box(11,24,24,z0=0) | cut(snap_socket(5))").expect("builds");
    assert!(text.contains("wall around a snap socket"), "{text}");
}

#[test]
fn joints_can_be_turned_and_moved() {
    let (s, _) = run("body = box(40,40,40) | cut(snap_socket(5, rot=(0,-90,0), at=(20,0,0)))\npin = snap_ball(5, rot=(0,-90,0), at=(20,0,0))").expect("turned");
    assert!(overlap(&s, "pin", "body") < 1e-6);
    let pin = s.get_part("pin").expect("pin").aabb();
    assert!(pin.max.x < 20.0 + 1e-6 && pin.min.x > 0.0, "{pin:?}");
}

#[test]
fn a_joint_refuses_the_sizes_it_does_not_use() {
    assert!(run("a = snap_ball(5, clearance=0.5)").expect_err("refused").contains("does not change snap_ball; set it on snap_socket"));
    assert!(run("a = snap_socket(5, slot=2)").expect_err("refused").contains("set it on snap_ball"));
}

#[test]
fn the_test_plate_builds() {
    let (s, _) = run("units(\"mm\")\nplate = snap_test(5)").expect("plate");
    assert!(s.get_part("plate").is_ok());
}
