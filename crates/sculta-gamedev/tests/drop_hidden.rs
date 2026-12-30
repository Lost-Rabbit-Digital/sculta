//! `--drop-hidden`: faces nothing outside can see are left out, judged alone for each separate part.

use sculta_core::Scene;
use sculta_gamedev::{compile_game_scene, CompileOptions, GameEngine};

fn compile(src: &str, drop_hidden: bool, separate_parts: bool) -> sculta_gamedev::CompiledGameAsset {
    let mut scene = Scene::new();
    sculta_lang::eval_script(&mut scene, sculta_lang::Dialect::Pipe, src).expect("script");
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "hid");
    opts.collider = None;
    opts.drop_hidden = drop_hidden;
    opts.separate_parts = separate_parts;
    compile_game_scene(&scene, &opts).expect("compiles")
}

const BOX_IN_BOX: &str = "hull = box(1, 1, 1)\nengine = box(0.5, 0.5, 0.5)\n";

#[test]
fn off_by_default() {
    assert!(!CompileOptions::for_engine(GameEngine::Godot, "hid").drop_hidden);
    let kept = compile(BOX_IN_BOX, false, false);
    assert_eq!((kept.report.hidden_faces, kept.report.lod0_triangles), (0, 24));
}

#[test]
fn box_inside_a_box_drops_its_twelve_triangles() {
    let c = compile(BOX_IN_BOX, true, false);
    assert_eq!(c.report.hidden_faces, 6, "six faces of the small box");
    assert_eq!(c.report.lod0_triangles, 12, "the big box alone");
}

#[test]
fn open_cup_keeps_its_inner_faces() {
    let cup = "cup = box(1, 1, 1) | shell(0.1, open_top=true)\n";
    let kept = compile(cup, false, false);
    let dropped = compile(cup, true, false);
    assert_eq!(dropped.report.hidden_faces, 0);
    assert_eq!(dropped.report.lod0_triangles, kept.report.lod0_triangles);
}

#[test]
fn part_is_not_thinned_by_another_moving_part() {
    // Judged alone, the engine (a separate node) keeps all its faces even though the hull covers them.
    let parts = compile(BOX_IN_BOX, true, true);
    assert_eq!(parts.report.hidden_faces, 0);
    assert_eq!(parts.report.lod0_triangles, 24);
    // Whole-mesh compile still drops them: nothing in that model moves.
    assert_eq!(compile(BOX_IN_BOX, true, false).report.hidden_faces, 6);
}
