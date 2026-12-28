//! What the checks find: parts that float, faces seen from behind, and faces that flicker.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::Scene;
use sculta_hellforge::{check, Checks};
use sculta_lang::{eval_script_typed, Dialect};

fn scene(src: &str) -> Scene {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, src).expect("script evaluates");
    scene
}

fn run(src: &str) -> Checks {
    check(&scene(src))
}

/// The parts of every loose group.
fn loose(src: &str) -> Vec<Vec<String>> {
    run(src).loose.into_iter().map(|l| l.parts).collect()
}

/// The two parts and the area of every flicker.
fn flicker(src: &str) -> Vec<([String; 2], f64)> {
    run(src).flicker.into_iter().map(|f| (f.parts, f.area_mm2)).collect()
}

#[test]
fn a_sound_model_passes() {
    let found = run("units(\"m\")\nhull = box(0.05, 0.4, 0.1)\nknob = cyl(0.01, 0.06, segs=16) | move(0, 0, 0.06)\n");
    assert!(found.loose.is_empty() && found.back_faces.parts.is_empty() && found.flicker.is_empty(), "{found:?}");
    assert!(found.back_faces.rays > 5_000, "{found:?}");
}

#[test]
fn a_part_that_touches_nothing_is_loose() {
    let model = |gap: f64| format!("units(\"mm\")\nhull = box(50, 400, 100)\nknob = box(10, 10, 10, at=(0, 0, {}))\n", 55.0 + gap);
    assert_eq!(loose(&model(1.0)), [["knob"]]);
    assert_eq!(loose(&model(0.5)), [["knob"]]);
    for touching in [0.1, 0.0, -5.0] {
        assert!(loose(&model(touching)).is_empty(), "{touching}");
    }
}

#[test]
fn a_part_inside_another_or_through_it_is_not_loose() {
    assert!(loose("units(\"mm\")\nhull = box(50, 400, 100)\ncore = box(10, 10, 10)\n").is_empty());
    // Crossed bars: no corner of one is near the other.
    assert!(loose("units(\"mm\")\nx = box(100, 10, 10)\ny = box(9, 100, 9)\n").is_empty());
}

#[test]
fn a_loose_piece_of_a_part_is_found_with_its_place() {
    let found = run("units(\"mm\")\nhull = box(50, 400, 100)\nscrews = [box(4, 4, 4, at=(26 + i * 10, 50, 0)) for i in [0, 1]] | mat(\"gold\")\n");
    assert_eq!(found.loose.len(), 1, "{found:?}");
    let piece = &found.loose[0];
    assert_eq!((piece.parts.as_slice(), piece.pieces), (&["screws".to_string()][..], 1));
    let far = [36.0, 50.0, 0.0];
    assert!((0..3).all(|i| (piece.at[i] - far[i]).abs() < 2.1), "{piece:?}");
}

#[test]
fn the_largest_group_is_the_model_even_when_the_loose_one_has_more_pieces() {
    let found = run("units(\"mm\")\nhull = box(50, 400, 100)\nchain = [box(4, 4, 4, at=(60 + i * 3, 0, 0)) | move(0, i % 2, 0) for i in range(6)] | mat(\"gold\")\n");
    assert_eq!(found.loose.len(), 1, "{found:?}");
    assert_eq!(found.loose[0].parts, ["chain"]);
}

#[test]
fn a_missing_face_shows_the_ones_behind_it() {
    let mut scene = scene("units(\"mm\")\nhull = box(50, 400, 100)\nlid = box(40, 40, 20, at=(0, 0, 55))\n");
    let whole = scene.placed_nodes().find(|n| n.name == "lid").unwrap().world_mesh().into_owned();
    let mut open = whole.clone();
    open.faces.retain(|f| !f.verts.iter().all(|&v| whole.verts[v].z > 60.0));
    assert!(open.faces.len() < whole.faces.len());
    scene.set_part("lid", open).unwrap();
    let found = check(&scene);
    assert_eq!(found.back_faces.parts.len(), 1, "{found:?}");
    let hole = &found.back_faces.parts[0];
    assert!(hole.part == "lid" && hole.rays > 20, "{hole:?}");
    // Somewhere on the lid, in the units of the script.
    assert!(hole.at[0].abs() <= 20.1 && hole.at[1].abs() <= 20.1 && (44.9..65.1).contains(&hole.at[2]), "{hole:?}");
}

#[test]
fn crossed_plates_with_flush_tops_flicker_where_they_cross() {
    // The tops cross in the middle of long faces, far from every corner.
    let found = run("units(\"m\")\nx = box(0.2, 0.01, 0.01)\ny = box(0.02, 0.3, 0.01)\n");
    assert_eq!(found.flicker.len(), 1, "{found:?}");
    let spot = &found.flicker[0];
    assert_eq!(spot.parts, ["x", "y"]);
    // Top and bottom, 10 x 20 mm each.
    assert!((spot.area_mm2 - 400.0).abs() < 1.0, "{spot:?}");
    assert!(spot.at[0].abs() <= 0.0101 && spot.at[1].abs() <= 0.0051 && (spot.at[2].abs() - 0.005).abs() < 1e-6, "{spot:?}");
}

#[test]
fn faces_flicker_up_to_a_quarter_of_a_millimetre_apart() {
    let model = |gap: f64| format!("units(\"mm\")\nhull = box(100, 100, 10)\nplate = box(20, 20, 10, at=(0, 0, {gap}))\n");
    let area = |gap: f64| flicker(&model(gap)).iter().map(|(_, a)| *a).sum::<f64>();
    assert!((area(0.2) - 800.0).abs() < 2.0, "{}", area(0.2));
    assert_eq!(area(0.4), 0.0);
}

#[test]
fn faces_that_look_at_each_other_do_not_flicker() {
    assert!(flicker("units(\"mm\")\nhull = box(100, 100, 10)\nblock = box(20, 20, 10, at=(0, 0, 10))\n").is_empty());
}

#[test]
fn covered_faces_do_not_flicker() {
    let tops = "units(\"mm\")\nhull = box(100, 100, 10)\nplate = box(20, 20, 8, at=(0, 0, 1))\n";
    assert_eq!(flicker(tops).len(), 1);
    let covered = flicker(&format!("{tops}lid = box(30, 30, 10, at=(0, 0, 10))\n"));
    assert!(covered.is_empty(), "{covered:?}");
    // Deep in a block, where the way out is long.
    let buried = flicker(&format!("{tops}block = box(300, 300, 300)\n"));
    assert!(buried.is_empty(), "{buried:?}");
}

#[test]
fn only_the_part_of_a_flicker_that_shows_counts() {
    let found = flicker("units(\"mm\")\nhull = box(100, 100, 10)\nplate = box(20, 20, 8, at=(0, 0, 1))\nlid = box(20, 60, 10, at=(10, 0, 10))\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!((found[0].1 - 200.0).abs() < 40.0, "{found:?}");
}

#[test]
fn pieces_of_one_part_can_flicker_too() {
    let mut scene = scene("units(\"mm\")\nhull = box(100, 100, 10)\nplate = box(20, 20, 8, at=(0, 0, 1))\n");
    let mesh = |name: &str| scene.placed_nodes().find(|n| n.name == name).unwrap().world_mesh().into_owned();
    let (mut both, plate) = (mesh("hull"), mesh("plate"));
    let first = both.verts.len();
    both.verts.extend(plate.verts);
    both.faces.extend(plate.faces.into_iter().map(|mut f| {
        f.verts.iter_mut().for_each(|v| *v += first);
        f
    }));
    scene.set_part("hull", both).unwrap();
    scene.remove_part("plate").unwrap();
    let found = check(&scene);
    assert_eq!(found.flicker.len(), 1, "{found:?}");
    assert_eq!(found.flicker[0].parts, ["hull", "hull"]);
}
