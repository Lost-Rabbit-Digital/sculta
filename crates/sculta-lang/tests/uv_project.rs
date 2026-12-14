//! `uv_project`: chosen faces land in the chosen rectangle.

use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

fn uvs(script: &str) -> Vec<Vec<[f32; 2]>> {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    scene.get_part("a").expect("part a").faces.iter().map(|f| f.uvs.clone()).collect()
}

fn bounds(faces: &[Vec<[f32; 2]>]) -> [f32; 4] {
    faces.iter().flatten().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, uv| {
        [b[0].min(uv[0]), b[1].min(uv[1]), b[2].max(uv[0]), b[3].max(uv[1])]
    })
}

fn placed(faces: Vec<Vec<[f32; 2]>>) -> Vec<Vec<[f32; 2]>> {
    faces.into_iter().filter(|f| !f.is_empty()).collect()
}

#[test]
fn only_the_selected_face_is_placed_and_fills_the_rect() {
    let faces = placed(uvs(r#"a = box(2,1,1) | uv_project((0.25, 0.5, 0.75, 1.0), "top")"#));
    assert_eq!(faces.len(), 1);
    assert_eq!(bounds(&faces), [0.25, 0.5, 0.75, 1.0]);
}

#[test]
fn keep_aspect_centres_and_quarter_turns_swap_the_sides() {
    let keep = placed(uvs(r#"a = box(2,1,1) | uv_project(faces="top", fit="keep")"#));
    assert_eq!(bounds(&keep), [0.0, 0.25, 1.0, 0.75]);
    let turned = placed(uvs(r#"a = box(2,1,1) | uv_project(faces="top", fit="keep", rotate=90)"#));
    assert_eq!(bounds(&turned), [0.25, 0.0, 0.75, 1.0]);
}

#[test]
fn a_cylinder_wraps_once_and_bad_input_is_an_error() {
    let faces = placed(uvs(r#"a = cyl(0.5, 2, segs=8) | uv_project(faces="sides", project="cylinder")"#));
    assert_eq!(faces.len(), 8);
    assert_eq!(bounds(&faces), [0.0, 0.0, 1.0, 1.0]);
    // No face stretches the whole way across the seam.
    assert!(faces.iter().all(|f| bounds(std::slice::from_ref(f))[2] - bounds(std::slice::from_ref(f))[0] < 0.2));
    for bad in [
        r#"a = box(1,1,1) | uv_project((1,0,0,1))"#,
        r#"a = box(1,1,1) | uv_project(faces="tag:nothing")"#,
        r#"a = box(1,1,1) | uv_project(rotate=45)"#,
    ] {
        let mut scene = Scene::new();
        assert!(eval_script_typed(&mut scene, Dialect::Pipe, bad).is_err(), "{bad}");
    }
}

#[test]
fn end_caps_do_not_shrink_a_cylinder_wrap() {
    let faces = placed(uvs(r#"a = cyl(0.5, 2, segs=8) | uv_project(project="cylinder")"#));
    let sides: Vec<_> = faces.iter().filter(|f| f.len() == 4).cloned().collect();
    assert_eq!(bounds(&sides), [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(bounds(&faces), [0.0, 0.0, 1.0, 1.0]);
}
