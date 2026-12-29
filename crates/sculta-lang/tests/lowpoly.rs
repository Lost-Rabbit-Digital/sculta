//! `style()`, the low-poly pieces, `kit()` and `settle()`.

use sculta_core::{invariants::LintOptions, Scene};
use sculta_lang::{eval_script, Dialect};

fn run(src: &str) -> Result<Scene, String> {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    scene.assets.insert("handheld.json".into(), include_bytes!("../../../examples/lowpoly/handheld.json").to_vec());
    eval_script(&mut scene, Dialect::Pipe, src)?;
    Ok(scene)
}

fn codes(scene: &Scene) -> Vec<String> {
    scene.lint(LintOptions::default()).findings.into_iter().map(|f| f.code).collect()
}

#[test]
fn the_examples_build_strictly_and_keep_to_their_style() {
    let pistol = include_str!("../../../examples/lowpoly/pistol.sculta");
    for (name, src) in [
        ("pistol", pistol),
        ("ak47", include_str!("../../../examples/lowpoly/ak47.sculta")),
        ("yard", include_str!("../../../examples/lowpoly/yard.sculta")),
        ("cottage", include_str!("../../../examples/lowpoly/cottage.sculta")),
        ("barrel", include_str!("../../../examples/lowpoly/barrel.sculta")),
    ] {
        let scene = run(src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(codes(&scene).is_empty(), "{name}: {:?}", scene.lint(LintOptions::default()).findings);
        assert!(scene.eval_warnings.is_empty(), "{name}: {:?}", scene.eval_warnings);
    }
}

#[test]
fn kit_pieces_may_overlap_and_plain_shells_may_not() {
    let two = "_a = chunk((1,1,1))\n_b = chunk((1,1,1), at=(0.5,0,0))\n";
    let scene = run(&format!("{two}p = kit([_a, _b])")).expect("kit");
    assert!(codes(&scene).is_empty(), "{:?}", codes(&scene));
    // The same two blocks as one plain mesh are still refused.
    let mut m = sculta_core::primitives::make_box(1.0, 1.0, 1.0, 0);
    let mut other = m.clone();
    other.translate(sculta_core::math::Vec3::new(0.5, 0.2, 0.1));
    m.append_mesh(&other);
    let mut plain = Scene::new();
    plain.strict_manifold = true;
    assert!(plain.set_part("p", m).is_err());
}

#[test]
fn a_bare_material_name_is_a_colour_of_the_style() {
    let of = |src: &str| run(src).expect("runs").get_part("p").expect("part").materials.iter().find(|m| m.name == "roof").expect("roof").color;
    assert_eq!(of("style(\"village\")\np = box(1) | mat(\"roof\")")[0], 0.80);
    assert_eq!(of("p = box(1) | mat(\"roof\")")[0], 0.78, "without a style nothing changes");
    assert_eq!(of("style(\"village\")\np = box(1) | mat(\"roof\", color=(0,0,1))")[2], 1.0, "a colour given wins");
}

#[test]
fn equal_pieces_differ_by_place_and_repeat_by_seed() {
    let shape = |src: &str| {
        let scene = run(src).expect("runs");
        let m = scene.get_part("p").expect("part");
        let c = m.aabb().center();
        m.verts.iter().map(|v| ((*v - c).x * 1e6) as i64).collect::<Vec<_>>()
    };
    assert_eq!(shape("p = chunk((1,1,1), at=(1,0,0))"), shape("p = chunk((1,1,1), at=(1,0,0))"));
    assert_ne!(shape("p = chunk((1,1,1), at=(1,0,0))"), shape("p = chunk((1,1,1), at=(2,0,0))"));
    assert_ne!(shape("p = chunk((1,1,1))"), shape("p = chunk((1,1,1), seed=1)"));
}

#[test]
fn mistakes_are_explained() {
    for (src, says) in [
        ("style(\"nope\")", "village"),
        ("p = chunk((1,1,1), mat=\"pink\")", "palette:"),
        ("p = chunk((1,0,1))", "above 0"),
        ("p = timber((0,0,0), (0,0,0))", "apart"),
        ("p = kit([])", "empty list"),
        ("p = turned([(1,0),(1,0)])", "rise"),
        ("p = kit([chunk((1,1,1))]) | settle(eave=9)", "eave"),
        ("p = gable_roof((2,3))", "rise"),
        ("p = slab([(0,0),(1,0)], 0.1)", "3 points"),
        ("p = patch((1,1), shape=\"blob\")", "splash or skirt"),
        ("p = arch((2,0.5))", "half as high"),
    ] {
        let e = run(src).err().unwrap_or_else(|| panic!("{src} should fail"));
        assert!(e.contains(says), "{src}: {e}");
    }
}

#[test]
fn a_style_file_is_found_beside_the_script() {
    let mut scene = Scene::new();
    scene.script_dir = Some(Box::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/lowpoly").into()));
    eval_script(&mut scene, Dialect::Pipe, "style(\"handheld.json\")\np = chunk((1,1,1), mat=\"steel\")").expect("found");
    assert_eq!(scene.style.as_ref().map(|s| s.name.as_str()), Some("handheld"));
}
