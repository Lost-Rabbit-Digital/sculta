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
