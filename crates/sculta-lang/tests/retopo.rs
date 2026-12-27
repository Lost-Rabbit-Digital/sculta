//! `retopo`: a budget is met, the shape is kept and a closed part stays closed.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::{MeshInvariants, Scene};
use sculta_lang::{eval_script_typed, Dialect};
use std::collections::BTreeMap;

fn run(script: &str) -> (Scene, Vec<String>) {
    let mut scene = Scene::new();
    let obs = eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    (scene, obs.warnings)
}

/// Every edge used exactly twice, once in each direction.
fn assert_closed(scene: &Scene, part: &str) {
    let mesh = scene.get_part(part).unwrap();
    let mut edges: BTreeMap<(usize, usize), i32> = BTreeMap::new();
    let mut uses: BTreeMap<(usize, usize), u32> = BTreeMap::new();
    for face in &mesh.faces {
        for i in 0..face.verts.len() {
            let (a, b) = (face.verts[i], face.verts[(i + 1) % face.verts.len()]);
            *edges.entry((a.min(b), a.max(b))).or_default() += if a < b { 1 } else { -1 };
            *uses.entry((a.min(b), a.max(b))).or_default() += 1;
        }
    }
    assert!(edges.values().all(|&d| d == 0) && uses.values().all(|&n| n == 2), "{part} is not closed");
}

fn triangles(scene: &Scene, part: &str) -> usize {
    scene.get_part(part).unwrap().faces.iter().map(|f| f.verts.len() - 2).sum()
}

#[test]
fn a_dense_sphere_is_brought_to_budget_and_stays_round_and_closed() {
    let (scene, _) = run("a = sphere(1.0, segs=64, rings=48) | retopo(faces=600)");
    assert_closed(&scene, "a");
    let count = triangles(&scene, "a");
    assert!((350..=600).contains(&count), "{count}");
    let mesh = scene.get_part("a").unwrap();
    assert!(mesh.verts.iter().all(|v| (v.len() - 1.0).abs() < 0.01), "vertices left the surface");
    let inv = MeshInvariants::compute(mesh);
    assert!((inv.volume - 4.18879).abs() < 0.25, "{}", inv.volume);
}

#[test]
fn a_box_keeps_its_corners_and_sharp_edges() {
    let (scene, _) = run("a = box(2, 1, 1) | retopo(faces=200)");
    assert_closed(&scene, "a");
    let mesh = scene.get_part("a").unwrap();
    let inv = MeshInvariants::compute(mesh);
    assert!((inv.volume - 2.0).abs() < 1e-6, "{}", inv.volume);
    let corner = sculta_core::math::Vec3::new(1.0, 0.5, 0.5);
    assert!(mesh.verts.iter().any(|v| (*v - corner).len() < 1e-9));
    assert!(triangles(&scene, "a") <= 200);
}

#[test]
fn quads_and_bad_options() {
    let (scene, _) = run("a = box(1, 1, 1) | retopo(faces=300, quads=true)");
    assert_closed(&scene, "a");
    let mesh = scene.get_part("a").unwrap();
    let quads = mesh.faces.iter().filter(|f| f.verts.len() == 4).count();
    assert!(quads * 2 > mesh.faces.len(), "{quads} of {}", mesh.faces.len());
    let mut fresh = Scene::new();
    assert!(eval_script_typed(&mut fresh, Dialect::Pipe, "a = box(1,1,1) | retopo(faces=2)").is_err());
}

#[test]
fn deep_narrow_ribs_do_not_fold_over() {
    // A fluted column: snapping a relaxed vertex must not jump into the next groove.
    let ring: Vec<String> = (0..84)
        .map(|i| {
            let th = i as f64 * std::f64::consts::TAU / 84.0;
            let r = 0.29 * (1.0 + 0.075 * (th * 14.0).cos());
            format!("({:.4},{:.4})", r * th.cos(), r * th.sin())
        })
        .collect();
    let ring = ring.join(",");
    let (_, warnings) = run(&format!("a = loft([(0, [{ring}]), (0.8, [{ring}]), (1.6, [{ring}])], 84) | retopo(faces=1500)"));
    assert!(!warnings.iter().any(|w| w.contains("self-intersect")), "{warnings:?}");
}

#[test]
fn uvs_are_carried_over_and_stay_inside_their_rect() {
    let (scene, _) = run("a = box(1, 1, 1) | uv_project((0.5, 0.5, 1, 1), project=\"box\") | retopo(faces=200)");
    let mesh = scene.get_part("a").unwrap();
    assert!(mesh.faces.iter().all(|f| f.uvs.len() == f.verts.len()));
    for uv in mesh.faces.iter().flat_map(|f| &f.uvs) {
        assert!(uv.iter().all(|&c| (0.49..=1.01).contains(&c)), "{uv:?}");
    }
}

#[test]
fn a_requested_loop_is_an_unbroken_ring_of_edges() {
    let (scene, _) = run("a = cyl(0.2, 2, segs=24) | retopo(faces=600, loops=[(0, 0, 0.3, 0, 0, 1)])");
    assert_closed(&scene, "a");
    let mesh = scene.get_part("a").unwrap();
    let on = |v: usize| (mesh.verts[v].z - 0.3).abs() < 1e-9;
    let mut ring: BTreeMap<usize, u32> = BTreeMap::new();
    let mut counted = std::collections::BTreeSet::new();
    for face in &mesh.faces {
        for i in 0..face.verts.len() {
            let (a, b) = (face.verts[i], face.verts[(i + 1) % face.verts.len()]);
            if on(a) && on(b) && counted.insert((a.min(b), a.max(b))) {
                *ring.entry(a).or_default() += 1;
                *ring.entry(b).or_default() += 1;
            }
        }
    }
    assert!(ring.len() >= 8 && ring.values().all(|&n| n == 2), "{ring:?}");
}

#[test]
fn a_thin_walled_cup_stays_closed_without_folding_through_itself() {
    // 1 cm walls: the inner and outer rims and floors are closer than an edge, so a vertex must stay on
    // its own side of the wall (the evaluation rejects a self-intersecting result).
    let (scene, _) = run("a = cyl(0.5, 1, segs=96, z0=0) | shell(0.01) | retopo(faces=3000)");
    assert_closed(&scene, "a");
    assert!(triangles(&scene, "a") <= 3000);
}

#[test]
fn scan_options_parse_report_and_reject_bad_values() {
    let mut scene = Scene::new();
    let script = "a = sphere(1.0, segs=64, rings=48) | retopo(faces=600, denoise=1, fill_holes=16, min_shell=0.01)";
    let obs = eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    assert!(obs.text.contains("0 stray shell(s) dropped, 0 hole(s) filled, denoise=1"), "{}", obs.text);
    assert_closed(&scene, "a");
    assert!(triangles(&scene, "a") <= 600);
    for bad in ["denoise=99", "min_shell=1", "fill_holes=-1"] {
        let mut scene = Scene::new();
        let script = format!("a = sphere(1.0) | retopo(faces=600, {bad})");
        assert!(eval_script_typed(&mut scene, Dialect::Pipe, &script).is_err(), "{bad}");
    }
}

#[test]
fn a_budget_held_back_by_creases_is_warned_about() {
    // 64 sharp teeth cannot be described by 100 triangles.
    let (_, warnings) = run("a = gear(64, module=0.1, h=0.2) | retopo(faces=100)");
    assert!(warnings.iter().any(|w| w.contains("well over faces=100")), "{warnings:?}");
}
