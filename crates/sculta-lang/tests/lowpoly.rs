//! `style()`, the low-poly pieces, `kit()` and `settle()`.

use sculta_core::{invariants::LintOptions, Scene};
use sculta_lang::{eval_script, Dialect};

fn run(src: &str) -> Result<Scene, String> {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    scene.assets.insert("people.json".into(), include_bytes!("../../../examples/lowpoly/people.json").to_vec());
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
        ("man", include_str!("../../../examples/lowpoly/man.sculta")),
        ("woman", include_str!("../../../examples/lowpoly/woman.sculta")),
        ("dog", DOG),
        ("bird", BIRD),
        ("fish", FISH),
        ("orangutan", ORANGUTAN),
        ("walrus", WALRUS),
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
        ("p = limb([(0,0,0,1)], mat=\"wood\")", "half depth"),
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

#[test]
fn a_piece_that_hangs_in_the_air_is_reported_with_its_place() {
    let scene = run("p = kit([chunk((1,1,1), at=(0,0,0.5)), chunk((0.2,0.2,0.2), mat=\"iron\", at=(0,0,1.3))])").expect("builds");
    let found = scene.loose_pieces();
    assert_eq!(found.len(), 1);
    let text = found[0].to_string();
    assert!(text.contains("iron") && text.contains("1.3") && text.contains("touches nothing"), "{text}");
    assert_eq!(codes(&scene), ["STYLE_FLOATING"]);
}

#[test]
fn the_people_are_one_closed_skin_that_can_walk() {
    for src in [include_str!("../../../examples/lowpoly/man.sculta"), include_str!("../../../examples/lowpoly/woman.sculta")] {
        let scene = run(src).expect("builds");
        // The hands follow the hand bones: none of their weight is on a leg.
        let body = scene.get_part("body").expect("body");
        let far = body.verts.iter().map(|v| v.x).fold(0.0, f64::max);
        let weights = scene.rig.mesh_skin_weights("body", body);
        for (v, w) in body.verts.iter().zip(&weights).filter(|(v, _)| v.x > far - 0.05) {
            let (bone, _) = w.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).expect("weight");
            assert_eq!(scene.rig.bones[bone].name, "LeftHand", "at {v:?}");
        }
        assert!(scene.rig.anims.contains_key("walk") && scene.rig.anims.contains_key("idle"));
    }
}

const DOG: &str = include_str!("../../../examples/lowpoly/dog.sculta");
const BIRD: &str = include_str!("../../../examples/lowpoly/bird.sculta");
const FISH: &str = include_str!("../../../examples/lowpoly/fish.sculta");
const ORANGUTAN: &str = include_str!("../../../examples/lowpoly/orangutan.sculta");
const WALRUS: &str = include_str!("../../../examples/lowpoly/walrus.sculta");

#[test]
fn the_animals_are_rigged_and_leave_nothing_to_paint() {
    for (name, src, clip) in [("dog", DOG, "walk"), ("bird", BIRD, "fly"), ("fish", FISH, "swim"), ("orangutan", ORANGUTAN, "walk"), ("walrus", WALRUS, "shuffle")] {
        let scene = run(src).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(scene.rig.weight_faults(&scene).expect("check"), Vec::<String>::new(), "{name}");
        assert!(scene.rig.anims[clip].duration() > 0.3, "{name}");
        // Painted the same on both sides.
        let body = scene.get_part("body").expect("body");
        let mut side: std::collections::BTreeMap<&str, f64> = std::collections::BTreeMap::new();
        for f in &body.faces {
            // How far the colour leans to one side: area times x, whatever way the facets are cut.
            let p: Vec<_> = f.verts.iter().map(|&v| body.verts[v]).collect();
            let lean = (1..p.len() - 1).map(|i| (p[i] - p[0]).cross(p[i + 1] - p[0]).len() * (p[0].x + p[i].x + p[i + 1].x) / 6.0).sum::<f64>();
            *side.entry(&body.materials[f.mat_id as usize].name).or_default() += lean;
        }
        assert!(side.values().all(|d| d.abs() < 1e-4), "{name}: {side:?}");
    }
}

#[test]
fn a_material_brush_recolours_whole_faces_on_both_sides() {
    let faces = |ops: &str| {
        let mut scene = Scene::new();
        let src = format!("style(\"animals\")\np = box(2,2,2) | subsurf(2) | mat(\"fur\"){ops}");
        let report = eval_script(&mut scene, Dialect::Pipe, &src).expect("runs");
        let m = scene.get_part("p").expect("part");
        let dark = |f: &&sculta_core::mesh::Face| m.materials[f.mat_id as usize].name == "fur_dark";
        (m.faces.iter().filter(dark).count(), m.faces.len(), !report.warnings.is_empty())
    };
    let one = faces(" | mat(\"fur_dark\", at=(1,0,0), radius=0.5)");
    let two = faces(" | mat(\"fur_dark\", at=(1,0,0), radius=0.5, mirror=true)");
    assert!(one.0 > 0 && one.0 * 2 == two.0 && one.1 == two.1 && !one.2, "{one:?} {two:?}");
    assert!(faces(" | mat(\"fur_dark\", at=(9,0,0), radius=0.5)").2, "a brush that misses warns");
    assert!(run("p = box(1) | mat(\"red\", radius=1)").expect_err("no at").contains("at="));
}

#[test]
fn a_colour_brush_paints_corners_or_whole_faces() {
    let colours = |ops: &str| {
        let scene = run(&format!("p = box(2,2,2) | subsurf(2) | vcolor(color=(1,1,1)) | vcolor(color=(1,0,0), at=(0,0,1), radius=0.8{ops})")).expect("runs");
        let m = scene.get_part("p").expect("part");
        let even = m.faces.iter().all(|f| f.colors.windows(2).all(|w| w[0] == w[1]));
        let red = m.faces.iter().filter(|f| f.colors.iter().any(|c| c[1] < 0.9)).count();
        (even, red, m.faces.len())
    };
    let (soft, flat) = (colours(""), colours(", flat=true"));
    assert!(!soft.0 && flat.0, "{soft:?} {flat:?}");
    assert!(soft.1 > 0 && soft.1 < soft.2 && flat.1 > 0 && flat.1 < flat.2);
}

#[test]
fn weight_brushes_erase_smooth_mirror_and_say_what_is_wrong() {
    let base = "p = box(4,1,1) | subsurf(2)\nbone(\"Hips\", \"\", (0,0,0), (0,0,0.4))\nbone(\"LeftArm\", \"Hips\", (0.2,0,0), (2,0,0))\nbone(\"RightArm\", \"Hips\", (-0.2,0,0), (-2,0,0))\nbind(\"p\", \"all\", smooth=2)\n";
    let brushes = |line: &str| run(&format!("{base}{line}")).map(|s| s.rig.weights.clone());
    let painted = brushes("weight(\"p\", \"LeftArm\", [(1,0,0), (1.5,0,0)], 0.5, mirror=true, mode=\"erase\")").expect("runs");
    let got: Vec<(&str, f64)> = painted.iter().map(|b| (b.bone.as_str(), b.center[0])).collect();
    assert_eq!(got, [("LeftArm", 1.0), ("LeftArm", 1.5), ("RightArm", -1.0), ("RightArm", -1.5)]);
    assert_eq!(brushes("weight(\"p\", \"\", (0,0,0), 1, mode=\"smooth\")").expect("needs no bone").len(), 1);
    for (line, says) in [
        ("weight(\"p\", \"Leg\", (0,0,0), 1)", "unknown bone 'Leg'"),
        ("weight(\"p\", \"\", (0,0,0), 1)", "unknown bone"),
        ("weight(\"p\", \"Hips\", (0,0,0), 1, mode=\"blur\")", "add, erase or smooth"),
    ] {
        let e = brushes(line).expect_err(line);
        assert!(e.contains(says), "{e}");
    }
}

#[test]
fn animal_clips_are_reached_from_a_script_and_explain_mistakes() {
    let dog = |line: &str| run(&format!("{DOG}\n{line}"));
    let scene = dog("motion(\"walk\", \"land/bark\", bones=\"head\")\nmotion_pose(\"rest_pose\", \"land/Lie_Down\", 1.4)").expect("runs");
    assert!(scene.rig.poses.contains_key("rest_pose"));
    for (line, says) in [
        ("motion(\"x\", \"land/Gallop\")", "land/Run"),
        ("motion(\"x\", \"air/Fly\")", "wings"),
        ("animal_rig(head=[(0,0,0),(0,-1,0)])", "spine="),
    ] {
        let e = dog(line).expect_err(line);
        assert!(e.contains(says), "{e}");
    }
    assert!(sculta_lang::spec_topic("animal").expect("topic").contains("Swim_Dolphin*"));
}
