//! #229: an unpainted cutter's walls take the part's colour, square or round. A painted cutter
//! still colours its own walls.

use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

/// The material name of every face of part `a` after `body` runs.
fn face_materials(body: &str) -> Vec<String> {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, body).unwrap_or_else(|e| panic!("{body}: {e}"));
    let m = s.get_part("a").expect("part a");
    m.faces.iter().map(|f| m.materials[usize::from(f.mat_id)].name.clone()).collect()
}

#[test]
fn square_cut_walls_take_the_part_colour() {
    let names = face_materials("a = box(1) | mat(\"red\", color=(1,0,0)) | cut(box(0.3,0.3,3))\n");
    assert!(names.iter().all(|n| n == "red"), "{names:?}");
}

#[test]
fn round_cut_walls_take_the_part_colour() {
    let names = face_materials("a = box(1) | mat(\"red\", color=(1,0,0)) | cut(cyl(0.3,2))\n");
    assert!(names.iter().all(|n| n == "red"), "{names:?}");
}

#[test]
fn painted_cutter_colours_its_own_walls() {
    let names = face_materials(
        "a = box(1) | mat(\"red\", color=(1,0,0)) | cut(box(0.3,0.3,3) | mat(\"blue\", color=(0,0,1)))\n",
    );
    assert!(names.iter().any(|n| n == "blue"), "{names:?}");
    assert!(names.iter().any(|n| n == "red"), "{names:?}");
    assert!(names.iter().all(|n| n == "red" || n == "blue"), "{names:?}");
}
