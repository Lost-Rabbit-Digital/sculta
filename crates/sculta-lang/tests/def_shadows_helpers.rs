//! A built-in added to the language must not stop a script that already has a function of that name.

use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn run(src: &str) -> (Scene, Vec<String>) {
    let mut s = Scene::new();
    let seen = eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("{src}: {e}"));
    (s, seen.warnings)
}

#[test]
fn a_def_replaces_a_helper_that_came_later_and_says_so() {
    for name in ["arch", "boards", "bone", "cloth", "door", "limb", "slab", "wheel"] {
        let (s, warnings) = run(&format!("def {name}(w) = box(w, 1, 1)\npart = {name}(3)"));
        let size = s.get_part("part").unwrap().aabb().size();
        assert!((size.x - 3.0).abs() < 1e-9, "{name}: {size:?}");
        assert!(
            warnings.iter().any(|w| w == &format!("line 1: def {name}() replaces the built-in {name}() in this script")),
            "{name}: {warnings:?}"
        );
    }
}

#[test]
fn a_def_named_like_a_later_pipe_op_leaves_the_pipe_alone() {
    for name in ["hull", "paint"] {
        let (s, warnings) = run(&format!("def {name}(w) = box(w, 1, 1)\npart = {name}(3)"));
        assert!((s.get_part("part").unwrap().aabb().size().x - 3.0).abs() < 1e-9, "{name}");
        assert!(warnings.iter().any(|w| w.contains("is still the built-in")), "{name}: {warnings:?}");
    }
    let (s, _) = run("def hull(w) = box(w, 1, 1)\npart = union([box(1,1,1), box(1,1,1, at=(3,0,0))]) | hull()");
    let size = s.get_part("part").unwrap().aabb().size();
    assert!((size.x - 4.0).abs() < 1e-9, "the pipe op should still wrap both boxes: {size:?}");
}

#[test]
fn a_name_of_your_own_gives_no_warning() {
    let (_, warnings) = run("def plank(w) = box(w, 1, 1)\npart = plank(2)");
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn the_core_names_still_cannot_be_redefined() {
    for name in ["box", "cut", "gear", "sin", "atan2", "bevel", "mat", "len", "range", "pi"] {
        let mut s = Scene::new();
        let err = eval_script(&mut s, Dialect::Pipe, &format!("def {name}(x) = x")).unwrap_err();
        assert!(err.contains("cannot redefine built-in"), "{name}: {err}");
    }
}
