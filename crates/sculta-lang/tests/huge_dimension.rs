use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn err_of(code: &str) -> String {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, code).expect_err("an unreasonable box must be refused")
}

#[test]
fn huge_box_error_points_at_the_size() {
    let msg = err_of("box(1e200,1,1)");
    assert!(msg.contains("negligible volume"), "{msg}");
    assert!(msg.contains("too large or not finite"), "{msg}");
    assert!(msg.contains("1.000e200"), "{msg}");
}
