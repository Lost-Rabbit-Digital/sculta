//! #228: `mat(..., faces=SEL)` that picks no face paints nothing, so the script now warns and
//! names the part, the material and the selector. A selector that picks faces stays silent.

use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn warnings(body: &str) -> Vec<String> {
    let mut s = Scene::new();
    s.strict_manifold = false;
    let obs = eval_script(&mut s, Dialect::Pipe, body).unwrap_or_else(|e| panic!("{body}: {e}"));
    obs.warnings.into_iter().filter(|w| w.contains("matches no face")).collect()
}

#[test]
fn selector_that_matches_no_face_warns_with_part_material_and_selector() {
    let w = warnings("a = box(1) | mat(\"red\", color=(1,0,0), faces=\"nx>5\")\n");
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("on part 'a'"), "{}", w[0]);
    assert!(w[0].contains("mat(\"red\")"), "{}", w[0]);
    assert!(w[0].contains("faces=\"nx>5\""), "{}", w[0]);
}

#[test]
fn selector_that_matches_faces_is_silent() {
    for sel in ["top", "sides", "tag:top", "z>0", "all"] {
        let body = format!("a = box(1) | mat(\"red\", color=(1,0,0), faces=\"{sel}\")\n");
        assert!(warnings(&body).is_empty(), "{sel}: {:?}", warnings(&body));
    }
}

#[test]
fn unparseable_selector_that_matches_no_tag_warns() {
    let w = warnings("a = box(1) | mat(\"red\", color=(1,0,0), faces=\"x>abc\")\n");
    assert_eq!(w.len(), 1, "{w:?}");
}
