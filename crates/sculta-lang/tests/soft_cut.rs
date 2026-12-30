//! `cut(b, k=)`: a smooth subtraction, `smax(body, -cutter, k)`, that rounds the rim of the hollow
//! where the hard `cut` leaves an edge. Without `k` the hard Boolean is used, unchanged.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::invariants::MeshInvariants;
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn run(src: &str) -> Scene {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("script failed: {e}"));
    s
}

fn closed(s: &Scene, part: &str) -> MeshInvariants {
    let inv = MeshInvariants::compute(s.get_part(part).unwrap());
    assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0, "{part}: {inv:?}");
    inv
}

const BODY: &str = "_body = box(1, 1, 1)\n_tool = sphere(0.3, segs=48, rings=24) | move(0.5, 0, 0)\n";

#[test]
fn soft_cut_is_watertight_in_strict_mode() {
    let s = run(&format!("{BODY}soft = _body | cut(_tool, k=0.05)\n"));
    let inv = closed(&s, "soft");
    assert!(inv.volume > 0.0);
}

#[test]
fn soft_cut_removes_a_little_more_than_the_hard_cut() {
    // smax(body, -cutter, k) is never below max(body, -cutter), so the soft hollow is never smaller.
    let s = run(&format!("{BODY}hard = _body | cut(_tool)\nsoft = _body | cut(_tool, k=0.05)\n"));
    let (hard, soft) = (closed(&s, "hard"), closed(&s, "soft"));
    assert!(soft.volume < hard.volume - 1e-4, "soft {} vs hard {}", soft.volume, hard.volume);
    assert!(soft.volume > hard.volume - 0.02, "the rim moves by about k: soft {} vs hard {}", soft.volume, hard.volume);
}

#[test]
fn soft_cut_list_and_at_placements_are_one_pass() {
    let s = run(&format!(
        "{BODY}two = _body | cut(_tool, at=[(0, 0, 0), (0, 0.6, 0)], k=0.03)\n\
         list = _body | cut([_tool, _tool | move(0, 0.6, 0)], k=0.03)\n\
         kw = _body | cut(other=_tool, k=0.05)\n\
         pipe = _body | cut(_tool, k=0.05)\n"
    ));
    let two = closed(&s, "two");
    let list = closed(&s, "list");
    assert!(two.volume < 1.0 - 0.01, "two placements cut two hollows: {}", two.volume);
    assert!((two.volume - list.volume).abs() < 1e-3, "at= and a list of tools agree: {} vs {}", two.volume, list.volume);
    assert_eq!(closed(&s, "kw").volume.to_bits(), closed(&s, "pipe").volume.to_bits());
}

#[test]
fn soft_cut_rejects_bad_arguments() {
    for bad in [
        "cut(_tool, k=0)",
        "cut(_tool, k=-0.1)",
        "cut(_tool, k=[0.1])",
        "cut(_tool, k=\"x\")",
        "add(_tool, k=0.1)",
        "intersect(_tool, k=0.1)",
        "cut(_tool, voxel_size=0.01)",
        "cut(_tool, voxel=0.01)",
        "cut(_tool, k=0.05, voxel_size=-1)",
    ] {
        let mut s = Scene::new();
        let src = format!("{BODY}x = _body | {bad}\n");
        assert!(eval_script(&mut s, Dialect::Pipe, &src).is_err(), "should fail: {bad}");
    }
}

#[test]
fn soft_cut_walls_take_the_part_colour_unless_the_cutter_is_painted() {
    fn names(src: &str) -> Vec<String> {
        let mut s = Scene::new();
        eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("{src}: {e}"));
        let m = s.get_part("a").expect("part a");
        m.faces.iter().map(|f| m.materials[usize::from(f.mat_id)].name.clone()).collect()
    }
    let plain = names("a = box(1) | mat(\"red\", color=(1,0,0)) | cut(sphere(0.3, segs=32), k=0.02)\n");
    assert!(plain.iter().all(|n| n == "red"), "{plain:?}");
    let painted = names(
        "a = box(1) | mat(\"red\", color=(1,0,0)) | cut(sphere(0.3, segs=32) | mat(\"blue\", color=(0,0,1)), k=0.02)\n",
    );
    assert!(painted.iter().any(|n| n == "blue"), "{painted:?}");
    assert!(painted.iter().all(|n| n == "red" || n == "blue"), "{painted:?}");
}

#[test]
fn soft_cut_voxel_size_sets_the_grid() {
    let s = run(&format!(
        "{BODY}coarse = _body | cut(_tool, k=0.05, voxel_size=0.05)\nfine = _body | cut(_tool, k=0.05, voxel_size=0.02)\n"
    ));
    let (coarse, fine) = (closed(&s, "coarse"), closed(&s, "fine"));
    assert!(fine.faces > 4 * coarse.faces, "a finer grid has more faces: {} vs {}", fine.faces, coarse.faces);
}

#[test]
fn soft_cut_warns_when_a_thin_part_is_lost() {
    // A 1 cm fin on a 5 cm grid has no grid node inside it, so the fin is lost. A plain body is not.
    let warn = |body: &str| {
        let mut s = Scene::new();
        let src = format!("{body}soft = _body | cut(sphere(0.2, segs=24), k=0.05, voxel_size=0.05)\n");
        eval_script(&mut s, Dialect::Pipe, &src).unwrap_or_else(|e| panic!("{src}: {e}")).warnings
    };
    let fin = warn("_body = union([box(1), box(0.01, 0.8, 0.8) | move(0.7, 0, 0)])\n");
    assert!(fin.iter().any(|w| w.contains("thinner than the voxels")), "{fin:?}");
    let plain = warn("_body = box(1)\n");
    assert!(!plain.iter().any(|w| w.contains("thinner than the voxels")), "{plain:?}");
}
