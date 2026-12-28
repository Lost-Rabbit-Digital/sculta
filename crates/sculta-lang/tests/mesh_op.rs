//! `mesh(points=, faces=)` builds a surface from the script's own points.
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn eval(script: &str) -> Result<Scene, String> {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, script)?;
    Ok(s)
}

#[test]
fn a_closed_mesh_has_its_volume_and_can_be_cut() {
    let tetra = "t = mesh(points=[(0,0,0),(1,0,0),(0,1,0),(0,0,1)], faces=[[0,2,1],[0,1,3],[0,3,2],[1,2,3]])";
    let s = eval(tetra).expect("closed mesh");
    let m = s.get_part("t").expect("part");
    assert!((m.signed_volume() - 1.0 / 6.0).abs() < 1e-12, "vol {}", m.signed_volume());
    let s = eval(&format!("{tetra} | cut(box(0.4, 0.4, 0.4))")).expect("cut");
    assert!(s.get_part("t").expect("part").signed_volume() < 1.0 / 6.0 - 1e-3);
}

#[test]
fn a_mesh_may_be_open_and_takes_the_placement_arguments() {
    let s = eval("t = mesh([(0,0,0),(1,0,0),(1,1,0),(0,1,0)], [[0,1,2,3]], at=(0,0,2))").expect("open mesh");
    let m = s.get_part("t").expect("part");
    assert_eq!(m.faces.len(), 1);
    assert!(m.verts.iter().all(|v| (v.z - 2.0).abs() < 1e-12));
}

#[test]
fn wrong_faces_are_named() {
    for (faces, says) in [
        ("[[0,1,3]]", "uses point 3, but there are 3"),
        ("[[0,1,1]]", "uses point 1 twice"),
        ("[[0,1]]", "fewer than 3 corners"),
        ("[[0,1,-1]]", "whole number from 0"),
        ("[]", "at least one face"),
    ] {
        let Err(e) = eval(&format!("t = mesh(points=[(0,0,0),(1,0,0),(0,1,0)], faces={faces})")) else {
            panic!("{faces} was accepted");
        };
        assert!(e.contains(says), "{faces}: {e}");
    }
}
