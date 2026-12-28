//! Bending parts and clips, on a made-up skeleton with turned, scaled and mirrored joints.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

mod common;

use common::{bounds, close, list, mul, Glb, M};
use sculta_core::Scene;
use sculta_hellforge::{export, Export, Options, Skeleton};
use sculta_lang::{eval_script_typed, Dialect};
use serde_json::{json, Value};

/// One red pixel.
const RED_PNG: &[u8] = b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90\x77\x53\xde\x00\x00\x00\x0c\x49\x44\x41\x54\x78\x9c\x63\xf8\xcf\xc0\x00\x00\x03\x01\x01\x00\xc9\xfe\x92\xef\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\x82";

/// Z-up. The arm joints are turned, `fore` is scaled and `claw` mirrored; `tip` is not in the script.
const SKELETON: &str = r#"{"nodes":[
{"name":"root","children":[1]},
{"name":"hips","translation":[0,0,1],"rotation":[0,0,0.70710678,0.70710678],"children":[2]},
{"name":"upper","translation":[0,-0.2,0],"rotation":[0.5,0.5,0.5,0.5],"children":[3]},
{"name":"fore","translation":[0,0.5,0],"scale":[2,2,2],"children":[4,5]},
{"name":"claw","translation":[0,0.25,0],"scale":[-1,1,1]},
{"name":"tip","translation":[0,0.3,0]}]}"#;

/// `arm` bends along two bones, `belly` and `nail` follow one. The bones are at the joints.
const MODEL: &str = r#"
units("m")
belly = box(0.4, 0.4, 0.4, at=(0, 0, 1)) | mat("shell", color=(0.3, 0.3, 0.3))
arm = tube([(0.2, 0, 1 + i / 8) for i in range(9)], r=0.05) | mat("flesh", color=(0.6, 0.4, 0.1))
nail = box(0.04, 0.04, 0.2, at=(0.2, 0, 2.1)) | mat("shell", color=(0.3, 0.3, 0.3))
bone("hips", "", (0, 0, 1), (0, 0, 1.2))
bone("upper", "hips", (0.2, 0, 1), (0.2, 0, 1.5))
bone("fore", "upper", (0.2, 0, 1.5), (0.2, 0, 2))
bone("claw", "fore", (0.2, 0, 2), (0.2, 0, 2.2))
bind("belly", "hips")
bind("arm", ["upper", "fore"])
bind("nail", "claw")
"#;

/// `walk` ends as it starts. `strike` turns, and slides the hips, and does not come back.
const CLIPS: &str = r#"
key("walk", 0, "upper", (0, 0, 0))
key("walk", 0.4, "upper", (30, 10, 0))
key("walk", 0.8, "upper", (0, 0, 0))
key("strike", 0, "hips", (0, 0, 0, 0, 0, 0))
key("strike", 0.5, "hips", (0, 0, 20, 0.1, 0, 0.3))
key("strike", 0, "fore", (0, 0, 0))
key("strike", 0.5, "fore", (60, 0, 25))
key("strike", 0, "claw", (0, 0, 0))
key("strike", 0.5, "claw", (0, 50, 0))
"#;

fn scene(src: &str) -> Scene {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, src).expect("script evaluates");
    scene
}

fn skeleton() -> Skeleton {
    Skeleton::read(SKELETON.as_bytes(), None, None).unwrap()
}

fn options() -> Options {
    Options { atlas_size: 256, ..Options::default() }
}

fn moving() -> String {
    format!("{MODEL}{CLIPS}")
}

fn run(src: &str, options: &Options) -> Export {
    export(&scene(src), &skeleton(), options).unwrap()
}

fn animations(done: &Export) -> Value {
    serde_json::from_str(done.animations.as_ref().expect("a clip file")).unwrap()
}

/// Vertices of every mesh of a file: where they rest, and where `clip` has them at `time`.
fn posed(glb: &Glb, clip: &str, time: f64) -> Vec<([f64; 3], [f64; 3])> {
    let (rest, moved) = (glb.worlds(None), glb.worlds(Some((clip, time))));
    let mut out = Vec::new();
    for (i, node) in glb.nodes().iter().enumerate().filter(|(_, n)| !n["mesh"].is_null()) {
        for prim in glb.json["meshes"][node["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap() {
            let points = glb.values::<3>(&prim["attributes"]["POSITION"]);
            if node["skin"].is_null() {
                out.extend(points.iter().map(|p| (at(&rest[i], *p), at(&moved[i], *p))));
                continue;
            }
            let skin = &glb.json["skins"][node["skin"].as_u64().unwrap() as usize];
            let back = glb.values::<16>(&skin["inverseBindMatrices"]);
            let bones: Vec<(M, M)> = skin["joints"].as_array().unwrap().iter().zip(back).map(|(j, b)| {
                let (j, b) = (j.as_u64().unwrap() as usize, std::array::from_fn(|r| std::array::from_fn(|c| b[c * 4 + r])));
                (mul(&rest[j], &b), mul(&moved[j], &b))
            }).collect();
            let (slots, weights) = (glb.slots(&prim["attributes"]["JOINTS_0"]), glb.values::<4>(&prim["attributes"]["WEIGHTS_0"]));
            for ((p, slots), weights) in points.iter().zip(slots).zip(weights) {
                assert!((weights.iter().sum::<f64>() - 1.0).abs() < 1e-6, "{weights:?}");
                let blend = |pick: fn(&(M, M)) -> &M| -> [f64; 3] {
                    let each = slots.iter().zip(weights).map(|(s, w)| at(pick(&bones[*s]), *p).map(|v| v * w));
                    each.fold([0.0; 3], |a, b| std::array::from_fn(|i| a[i] + b[i]))
                };
                out.push((blend(|m| &m.0), blend(|m| &m.1)));
            }
        }
    }
    out
}

fn at(m: &M, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| (0..3).map(|i| m[r][i] * p[i]).sum::<f64>() + m[r][3])
}

/// Both files show every vertex at the same place, resting and at `time` of `clip`.
fn same_motion(a: &Glb, b: &Glb, clip: &str, time: f64) {
    let (a, b) = (posed(a, clip, time), posed(b, clip, time));
    let far = |p: [f64; 3], q: [f64; 3]| (0..3).map(|i| (p[i] - q[i]).abs()).fold(0.0, f64::max);
    for (rest, moved) in &a {
        let same: Vec<_> = b.iter().filter(|(r, _)| far(*r, *rest) < 1e-5).collect();
        assert!(!same.is_empty(), "no vertex rests at {rest:?}");
        let off = same.iter().map(|(_, m)| far(*m, *moved)).fold(f64::INFINITY, f64::min);
        assert!(off < 2e-5, "{clip} at {time}: {off} m apart at {rest:?}");
    }
    assert!(a.iter().any(|(r, m)| far(*r, *m) > 0.05), "nothing moves");
}

#[test]
fn a_part_on_several_bones_becomes_a_skinned_mesh_at_the_top() {
    let done = run(MODEL, &options());
    let g = Glb::new(&done.glb);
    let node = g.node("skin");
    assert_eq!(node["skin"], 0);
    assert!(["translation", "rotation", "scale", "children"].iter().all(|k| node[*k].is_null()), "{node}");
    assert_eq!(g.json["scenes"][0]["nodes"], json!([g.index("root"), g.index("skin")]));
    let points: Vec<_> = g.floats::<3>("skin", "POSITION").iter().map(|q| [q[0], -q[2], q[1]]).collect();
    let b = bounds(&points);
    close(&[b[2], b[5]], &[1.0, 2.0], 1e-6);
    let skin = done.report.meshes.iter().find(|m| m.node == "skin").unwrap();
    assert_eq!((&skin.joint, skin.bones), (&None, 2));
}

#[test]
fn parts_on_one_bone_stay_rigid_beside_the_skin() {
    let g = Glb::new(&run(MODEL, &options()).glb);
    for (node, joint) in [("mesh_hips", "hips"), ("mesh_claw", "claw")] {
        assert_eq!(g.parent_name(node), joint);
        assert!(g.prim(node)["attributes"]["JOINTS_0"].is_null());
    }
}

#[test]
fn one_mesh_takes_the_rigid_parts_into_the_skin() {
    let done = run(&moving(), &Options { one_mesh: true, ..options() });
    let g = Glb::new(&done.glb);
    let meshes: Vec<_> = g.nodes().iter().filter(|n| !n["mesh"].is_null()).map(|n| n["name"].clone()).collect();
    assert_eq!(meshes, ["skin"]);
    assert_eq!(g.json["skins"][0]["joints"].as_array().unwrap().len(), 4);
    same_motion(&g, &Glb::new(&run(&moving(), &options()).glb), "strike", 0.3);
}

#[test]
fn the_skin_binds_at_the_exact_joints() {
    let g = Glb::new(&run(MODEL, &options()).glb);
    let skin = &g.json["skins"][0];
    let worlds = g.worlds(None);
    let back = g.values::<16>(&skin["inverseBindMatrices"]);
    for (joint, back) in skin["joints"].as_array().unwrap().iter().zip(back) {
        let back: M = std::array::from_fn(|r| std::array::from_fn(|c| back[c * 4 + r]));
        let one = mul(&worlds[joint.as_u64().unwrap() as usize], &back);
        for (r, row) in one.iter().enumerate() {
            close(row, &std::array::from_fn::<f64, 4, _>(|c| f64::from(u8::from(r == c))), 1e-6);
        }
    }
}

#[test]
fn clips_move_the_exact_joints_as_the_script_moves_its_bones() {
    let src = moving();
    let theirs = Glb::new(&scene(&src).export_rigged_glb(&scene(&src).rig).unwrap().bytes);
    let ours = Glb::new(&run(&src, &options()).glb);
    for (clip, time) in [("walk", 0.2), ("walk", 0.4), ("strike", 0.1), ("strike", 0.5)] {
        same_motion(&ours, &theirs, clip, time);
    }
}

#[test]
fn a_clip_plays_the_same_when_the_skeleton_has_another_order_of_parents() {
    // `claw` hangs from the hips here, so its keys must hold what the arm does to it.
    let other = SKELETON.replace("\"children\":[4,5]", "\"children\":[5]").replace("\"children\":[2]", "\"children\":[2,4]");
    let other = Skeleton::read(other.as_bytes(), None, None).unwrap();
    let src = moving().replace("(0.2, 0, 2), (0.2, 0, 2.2)", "(-0.25, 0, 1), (-0.25, 0, 1.2)");
    let theirs = Glb::new(&scene(&src).export_rigged_glb(&scene(&src).rig).unwrap().bytes);
    let ours = Glb::new(&export(&scene(&src), &other, &options()).unwrap().glb);
    same_motion(&ours, &theirs, "strike", 0.5);
}

/// The clip file as HellForge plays it: Z-up joints, moved by keys in their parent's space.
fn game_world(done: &Export, clip: &str, time: f64, joint: &str) -> M {
    let g = Glb::new(&done.glb);
    let clips = animations(done);
    let keys = &clips["clips"][clip]["keys"];
    let mut i = g.index(joint);
    let mut out: Option<M> = None;
    loop {
        let n = &g.nodes()[i];
        let name = n["name"].as_str().unwrap();
        let (t, q, s) = (list(&n["translation"], [0.0; 3]), list(&n["rotation"], [0.0, 0.0, 0.0, 1.0]), list(&n["scale"], [1.0; 3]));
        let key = |path: &str| -> Option<Vec<f64>> {
            let all = keys[name][path].as_array()?;
            let row = all.iter().rfind(|k| k[0].as_f64().unwrap() <= time + 1e-6)?;
            Some(row.as_array().unwrap()[1..].iter().map(|v| v.as_f64().unwrap()).collect())
        };
        let t = key("position").unwrap_or(vec![t[0], -t[2], t[1]]);
        let q = key("rotation").unwrap_or(vec![q[0], -q[2], q[1], q[3]]);
        let s = key("scale").unwrap_or(vec![s[0], s[2], s[1]]);
        let local = common::local(&json!({"translation": t, "rotation": q, "scale": s}));
        out = Some(out.map_or(local, |below| mul(&local, &below)));
        match g.parent(i) {
            Some(p) => i = p,
            None => return out.unwrap(),
        }
    }
}

#[test]
fn the_clip_file_holds_the_same_motion_on_the_games_axes() {
    let done = run(&moving(), &options());
    let g = Glb::new(&done.glb);
    for joint in ["hips", "upper", "fore", "claw", "tip"] {
        let theirs = g.worlds(Some(("strike", 0.5)))[g.index(joint)];
        let ours = game_world(&done, "strike", 0.5, joint);
        // Z-up (x, y, z) is Y-up (x, z, -y).
        close(&[ours[0][3], ours[2][3], -ours[1][3]], &[theirs[0][3], theirs[1][3], theirs[2][3]], 2e-5);
        close(&[ours[0][0], ours[2][0], -ours[1][0]], &[theirs[0][0], theirs[1][0], theirs[2][0]], 2e-5);
        close(&[ours[0][2], ours[2][2], -ours[1][2]], &[theirs[0][1], theirs[1][1], theirs[2][1]], 2e-5);
    }
}

#[test]
fn only_joints_that_move_are_in_the_clip_file() {
    let clips = animations(&run(&moving(), &options()));
    assert_eq!(clips["bones"], json!(["hips", "upper", "fore", "claw"]));
    let walk = &clips["clips"]["walk"];
    assert_eq!(walk["length"], 0.8);
    assert_eq!(walk["keys"].as_object().unwrap().keys().collect::<Vec<_>>(), ["upper"]);
    assert!(walk["keys"]["upper"]["position"].is_null() && walk["keys"]["upper"]["scale"].is_null(), "{walk}");
    let rows = walk["keys"]["upper"]["rotation"].as_array().unwrap();
    assert_eq!((rows[0][0].as_f64(), rows[rows.len() - 1][0].as_f64()), (Some(0.0), Some(0.8)));
    // Whole milliseconds, as HellForge stores them.
    assert!(rows.iter().all(|r| (r[0].as_f64().unwrap() * 1000.0).fract().abs() < 1e-9), "{rows:?}");
}

#[test]
fn every_clip_is_a_state_that_an_event_of_its_name_starts() {
    let clips = animations(&run(&moving(), &Options { loops: vec!["walk".into()], ..options() }));
    let layer = &clips["layers"][0];
    assert_eq!(clips["layers"].as_array().unwrap().len(), 1);
    assert_eq!(layer["states"]["walk"]["clip"], "walk");
    assert_eq!((&layer["states"]["walk"]["loop"], &layer["states"]["strike"]["loop"]), (&json!(true), &json!(false)));
    assert_eq!(layer["states"]["strike"]["on"], json!({"strike": ["strike", 0.5], "walk": ["walk", 0.5]}));
    // The first clip that repeats is what the model does by itself.
    assert_eq!(layer["default"], "walk");
}

#[test]
fn layers_of_your_own_are_kept() {
    let layers = json!([{"default": "still", "states": {"still": {"empty": true, "on": {"fire": "strike"}}, "strike": {"clip": "strike"}}}]);
    let clips = animations(&run(&moving(), &Options { layers: Some(layers.clone()), ..options() }));
    assert_eq!(clips["layers"], layers);
}

#[test]
fn a_loop_of_a_clip_that_does_not_exist_is_refused() {
    let e = export(&scene(&moving()), &skeleton(), &Options { loops: vec!["wlak".into()], ..options() }).expect_err("refused");
    assert!(e.contains("wlak") && e.contains("walk"), "{e}");
}

#[test]
fn a_model_without_clips_has_no_clip_file() {
    let done = run(MODEL, &options());
    assert!(done.animations.is_none() && done.report.clips.is_empty());
    assert!(Glb::new(&done.glb).json["animations"].is_null());
}

#[test]
fn the_report_lists_the_clips() {
    let done = run(&moving(), &Options { loops: vec!["walk".into()], ..options() });
    let walk = done.report.clips.iter().find(|c| c.name == "walk").unwrap();
    assert_eq!((walk.seconds, walk.joints, walk.loops), (0.8, 1, true));
    assert!(walk.keys >= 24, "{}", walk.keys);
}

#[test]
fn without_a_skeleton_file_the_bones_become_the_joints() {
    let src = format!("{}\nmarker(\"mouth\", at=(0.2, 0, 2.2), bone=\"claw\")\n", moving());
    let done = export(&scene(&src), &Skeleton::from_script(1.0).unwrap(), &options()).unwrap();
    let g = Glb::new(&done.glb);
    for (joint, parent) in [("upper", "hips"), ("fore", "upper"), ("claw", "fore"), ("mouth", "claw")] {
        assert_eq!(g.parent_name(joint), parent);
    }
    assert_eq!((done.report.joints, done.report.added_joints.len()), (5, 0));
    assert!(g.parent(g.index("hips")).is_none());
    close(&list::<3>(&g.node("fore")["translation"], [9.0; 3]), &[0.0, 0.5, 0.0], 1e-6);
}

#[test]
fn a_joint_scale_makes_the_keys_small_and_leaves_the_model_alone() {
    let plain = export(&scene(&moving()), &Skeleton::from_script(1.0).unwrap(), &options()).unwrap();
    let small = export(&scene(&moving()), &Skeleton::from_script(8.0).unwrap(), &options()).unwrap();
    let g = Glb::new(&small.glb);
    assert_eq!(g.parent_name("hips"), "model_scale");
    assert_eq!(g.node("model_scale")["scale"], json!([8.0, 8.0, 8.0]));
    assert!(g.node("fore")["scale"].is_null());
    close(&list::<3>(&g.node("fore")["translation"], [9.0; 3]), &[0.0, 0.0625, 0.0], 1e-6);
    same_motion(&g, &Glb::new(&plain.glb), "strike", 0.5);
    let far = |done: &Export| {
        let rows = animations(done)["clips"]["strike"]["keys"]["hips"]["position"].as_array().unwrap().clone();
        rows[rows.len() - 1][3].as_f64().unwrap()
    };
    assert!((far(&plain) - 1.3).abs() < 1e-5 && (far(&small) - 1.3 / 8.0).abs() < 1e-5);
}

#[test]
fn a_clip_that_reaches_too_far_names_the_way_out() {
    let src = moving().replace("(0, 0, 20, 0.1, 0, 0.3)", "(0, 0, 20, 0.1, 0, 30)");
    let e = export(&scene(&src), &Skeleton::from_script(1.0).unwrap(), &options()).expect_err("refused");
    assert!(["strike", "hips", "joint scale"].iter().all(|w| e.contains(w)), "{e}");
    export(&scene(&src), &Skeleton::from_script(4.0).unwrap(), &options()).unwrap();
}

#[test]
fn a_joint_scale_that_flattens_is_refused() {
    for bad in [0.0, -1.0, f64::NAN] {
        assert!(Skeleton::from_script(bad).is_err(), "{bad}");
    }
}

/// A model with UVs of its own and two materials in one part.
const PAINTED: &str = r#"
units("m")
_low = box(0.2, 0.2, 0.5, at=(0, 0, 0.25)) | mat("shell", color=(0.3, 0.3, 0.3))
_high = box(0.2, 0.2, 0.5, at=(0, 0, 0.75)) | mat("flesh", color=(0.6, 0.4, 0.1))
tail = union(_low, _high) | unwrap()
bone("a", "", (0, 0, 0), (0, 0, 0.5))
bone("b", "a", (0, 0, 0.5), (0, 0, 1))
bind("tail", ["a", "b"])
key("wag", 0, "b", (0, 0, 0))
key("wag", 0.5, "b", (40, 0, 0))
"#;

#[test]
fn own_uvs_and_materials_can_be_kept() {
    let model = scene(PAINTED);
    let theirs = Glb::new(&model.export_rigged_glb(&model.rig).unwrap().bytes);
    let done = export(&model, &Skeleton::from_script(1.0).unwrap(), &Options { own_uvs: true, ..options() }).unwrap();
    let g = Glb::new(&done.glb);
    let names = |g: &Glb| g.json["materials"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(names(&g), ["shell", "flesh"]);
    let uvs = |g: &Glb, node: &str| {
        let mut out = Vec::new();
        for p in g.json["meshes"][g.node(node)["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap() {
            let (at, uv) = (g.values::<3>(&p["attributes"]["POSITION"]), g.values::<2>(&p["attributes"]["TEXCOORD_0"]));
            let name = g.json["materials"][p["material"].as_u64().unwrap() as usize]["name"].as_str().unwrap().to_string();
            out.extend(at.iter().zip(uv).map(|(p, uv)| (name.clone(), p.map(|v| (v * 1e5) as i64), uv.map(|v| (v * 1e5) as i64))));
        }
        out.sort();
        out.dedup();
        out
    };
    assert_eq!(uvs(&g, "skin"), uvs(&theirs, "tail"));
}

#[test]
fn every_part_can_be_a_mesh_of_its_own() {
    let done = run(&moving(), &Options { part_meshes: true, ..options() });
    let g = Glb::new(&done.glb);
    let script = scene(&moving());
    let mut parts: Vec<String> = script.rig.bind.keys().cloned().collect();
    let mut nodes: Vec<String> =
        g.nodes().iter().filter(|n| !n["mesh"].is_null()).map(|n| n["name"].as_str().unwrap().to_string()).collect();
    parts.sort();
    nodes.sort();
    assert_eq!(nodes, parts);
    let bending: Vec<_> = g.nodes().iter().filter_map(|n| n["skin"].as_u64()).collect();
    assert_eq!(bending, (0..g.json["skins"].as_array().unwrap().len() as u64).collect::<Vec<_>>());
    let both = Options { part_meshes: true, one_mesh: true, ..options() };
    assert!(export(&script, &Skeleton::from_script(1.0).unwrap(), &both).is_err());
}

#[test]
fn images_of_the_materials_can_stay_in_the_file() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let picture = dir.join("red.png");
    std::fs::write(&picture, RED_PNG).unwrap();
    let src = format!(
        "units(\"m\")\nbone(\"root\", \"\", (0, 0, 0), (0, 0, 1))\na = box(1) | unwrap() | mat(\"skin\", texture=\"{0}\")\n\
         b = box(1, at=(3, 0, 0)) | unwrap() | mat(\"skin2\", texture=\"{0}\")\nbind(\"a\", \"root\")\nbind(\"b\", \"root\")\n",
        picture.display()
    );
    let model = scene(&src);
    let joints = Skeleton::from_script(1.0).unwrap();
    let done = export(&model, &joints, &Options { own_uvs: true, images: true, ..options() }).unwrap();
    let g = Glb::new(&done.glb);
    for m in g.json["materials"].as_array().unwrap() {
        let texture = m["pbrMetallicRoughness"]["baseColorTexture"]["index"].as_u64().unwrap() as usize;
        let image = &g.json["images"][g.json["textures"][texture]["source"].as_u64().unwrap() as usize];
        let view = &g.json["bufferViews"][image["bufferView"].as_u64().unwrap() as usize];
        let at = view["byteOffset"].as_u64().unwrap() as usize;
        assert_eq!(&g.bin[at..at + 4], b"\x89PNG", "{image}");
    }
    let plain = export(&model, &joints, &Options { own_uvs: true, ..options() }).unwrap();
    assert!(Glb::new(&plain.glb).json["images"].is_null());
    assert!(export(&model, &joints, &Options { images: true, ..options() }).is_err());
}

#[test]
fn textures_cannot_be_baked_onto_uvs_of_your_own() {
    let both = Options { own_uvs: true, textures: true, ..options() };
    let e = export(&scene(PAINTED), &Skeleton::from_script(1.0).unwrap(), &both).expect_err("refused");
    assert!(e.contains("UVs"), "{e}");
}

/// Export the moving model onto `joints`, load the file, and export it onto its own joints.
fn round_trip(joints: &Skeleton, file: &str) -> (Export, Export) {
    let first = export(&scene(&moving()), joints, &Options { one_mesh: true, ..options() }).unwrap();
    let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(file);
    std::fs::write(&file, &first.glb).unwrap();
    let src = format!("units(\"m\")\nload_rig(\"{}\")\n", file.display());
    let joints = Skeleton::read(&first.glb, None, None).unwrap();
    let again = export(&scene(&src), &joints, &Options { one_mesh: true, own_uvs: true, ..options() }).unwrap();
    assert!(again.report.added_joints.is_empty() && again.report.moved.is_empty(), "{:?}", again.report);
    (first, again)
}

#[test]
fn a_finished_model_can_be_loaded_and_exported_again() {
    let (first, again) = round_trip(&skeleton(), "again.glb");
    let (a, b) = (Glb::new(&first.glb), Glb::new(&again.glb));
    same_motion(&a, &b, "strike", 0.35);
    same_motion(&b, &a, "walk", 0.4);
    let (a, b) = (animations(&first), animations(&again));
    assert_eq!(a["bones"], b["bones"]);
    let last = |v: &Value| v["clips"]["strike"]["keys"]["fore"]["rotation"].as_array().unwrap().last().unwrap().clone();
    let row = |v: Value| v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect::<Vec<_>>();
    close(&row(last(&a)), &row(last(&b)), 1e-5);
}

#[test]
fn a_loaded_skeleton_may_hang_from_a_moved_and_turned_node() {
    let file = SKELETON
        .replace(r#"{"name":"root","#, r#"{"name":"root","translation":[0,0,0.4],"rotation":[0,0,0.70710678,0.70710678],"#)
        .replace(r#""translation":[0,0,1],"rotation":[0,0,0.70710678,0.70710678]"#, r#""translation":[0,0,0.6]"#);
    let (first, again) = round_trip(&Skeleton::read(file.as_bytes(), None, None).unwrap(), "hung.glb");
    same_motion(&Glb::new(&first.glb), &Glb::new(&again.glb), "strike", 0.5);
}

/// A finished suit: its limbs are meshes on nodes that the mod moves, and a hose is skinned to them.
const SUIT: &str = r#"{"nodes":[
{"name":"root","children":[1]},
{"name":"boss","children":[2,3,4,5]},
{"name":"suit_arm","translation":[0,0,0.5],"mesh":0},
{"name":"suit_leg","translation":[0,0,-0.5],"mesh":0},
{"name":"suit_hand","translation":[0,0,-0.5],"mesh":0},
{"name":"mesh_boss","mesh":0},
{"name":"hose","mesh":0,"skin":0}],"skins":[{"joints":[1,3]}]}"#;

#[test]
fn a_mesh_node_that_a_skin_follows_is_a_joint() {
    let lines = Skeleton::read(SUIT.as_bytes(), None, Some(sculta_hellforge::Axes::YUp)).unwrap().bone_lines();
    assert!(lines.contains("\"suit_leg\""), "{lines}");
    assert!(["suit_arm", "mesh_boss", "hose"].iter().all(|n| !lines.contains(&format!("\"{n}\""))), "{lines}");
}

#[test]
fn mesh_nodes_can_be_kept_as_joints_by_name() {
    let keep = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        Skeleton::read_keeping(SUIT.as_bytes(), None, Some(sculta_hellforge::Axes::YUp), &names).map(|s| s.bone_lines())
    };
    let lines = keep(&["suit_a*"]).unwrap();
    assert!(lines.contains("\"suit_arm\"") && !lines.contains("\"suit_hand\""), "{lines}");
    assert!(keep(&["suit_hand"]).unwrap().contains("\"suit_hand\""));
    assert!(keep(&["suit_foot"]).unwrap_err().contains("suit_foot"));
}

#[test]
fn shapes_are_counted_as_left_out() {
    let src = format!("{MODEL}\nshape(\"fat\", \"belly\", belly | scale(1.1, 1, 1))\n");
    assert_eq!(run(&src, &options()).report.shapes_left_out, 1);
}
