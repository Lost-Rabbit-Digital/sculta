//! Nested comprehensions and self-overlapping tubes.

use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

fn faces(script: &str) -> Result<usize, String> {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, script).map_err(|e| e.to_string())?;
    Ok(scene.get_part("a").map_err(|e| e.to_string())?.verts.len())
}

#[test]
fn two_for_clauses_and_nested_lists_make_the_same_grid() {
    let cube = "box(0.1, 0.1, 0.1, at=(i, j, 0))";
    let flat = faces(&format!("a = union([{cube} for i in range(3) for j in range(2)])")).unwrap();
    assert_eq!(flat, 48, "six separate cubes");
    assert_eq!(faces(&format!("a = union([[{cube} for i in range(3)] for j in range(2)])")).unwrap(), flat);
    // The inner clause may depend on the outer variable.
    assert_eq!(faces(&format!("a = union([{cube} for i in range(3) for j in range(i + 1)])")).unwrap(), flat);
}

#[test]
fn a_tube_may_pass_through_itself_only_when_asked() {
    let path = "[(1,0,0),(0,1,0),(-1,0,0),(0,-1,0),(1,0,0),(0.98,0.2,0)]";
    assert!(faces(&format!("a = tube({path}, 0.1)")).is_err());
    assert!(faces(&format!("a = tube({path}, 0.1, overlap=true)")).unwrap() > 0);
}

#[test]
fn too_many_for_clauses_are_an_error_not_a_stack_overflow() {
    let script = |clauses: usize| format!("n = len([1 {}])\na = box(n, 1, 1)", "for i in [1] ".repeat(clauses));
    assert!(faces(&script(8)).is_ok());
    let err = faces(&script(2000)).unwrap_err();
    assert!(err.contains("nesting exceeds limit"), "{err}");
}

#[test]
fn a_list_of_radii_tapers_a_tube() {
    let mut scene = Scene::new();
    let horn = "a = tube([(0,0,0),(0,0,1),(0.3,0,2)], r=[0.4, 0.2, 0.05], segs=32)";
    eval_script_typed(&mut scene, Dialect::Pipe, horn).unwrap();
    let mesh = scene.get_part("a").unwrap();
    let reach = |z0: f64, z1: f64| {
        mesh.verts.iter().filter(|v| v.z >= z0 && v.z <= z1).map(|v| v.x.hypot(v.y)).fold(0.0, f64::max)
    };
    assert!((reach(-0.01, 0.01) - 0.4).abs() < 1e-6);
    assert!((reach(0.9, 1.1) - 0.2).abs() < 0.02);
    for wrong in ["r=[0.4, 0.2]", "r=[0.4, 0, 0.1]", "r=[0.4, 0.2, 0.1], closed=true"] {
        assert!(faces(&format!("a = tube([(0,0,0),(0,0,1),(0.3,0,2)], {wrong})")).is_err(), "{wrong}");
    }
}
