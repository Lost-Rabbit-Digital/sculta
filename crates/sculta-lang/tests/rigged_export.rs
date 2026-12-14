//! `eval --rigged`: the skinned `.glb`, and the promise that the ordinary export does not change.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};
use serde_json::Value;

const PARTS: &str = r#"
base = box(1, 1, 0.2, at=(0, 0, -0.1)) | mat("stone", color=(0.5, 0.5, 0.5))
arm = box(0.2, 0.2, 2.0, at=(0, 0, 1.0)) | mat("iron", color=(0.3, 0.3, 0.3))
tip = box(0.3, 0.3, 0.3, at=(0, 0, 2.15)) | pivot("base")
"#;

const RIG: &str = r#"
bone("Root", "", (0, 0, 0), (0, 0, 1))
bone("Upper", "Root", (0, 0, 1), (0, 0, 2))
bind("arm", ["Root", "Upper"])
bind("tip", "Upper")
spring("Upper", "Upper", stiffness=2.0)
key("bend", 0.0, "Upper", (0, 0, 0))
key("bend", 1.0, "Upper", (90, 0, 0, 0, 0, 0.5))
"#;

fn scene(src: &str) -> Scene {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, src).expect("script evaluates");
    scene
}

fn chunks(glb: &[u8]) -> (Value, &[u8]) {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    assert_eq!(u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize, glb.len());
    (serde_json::from_slice(&glb[20..20 + len]).unwrap(), &glb[28 + len..])
}

fn floats(json: &Value, bin: &[u8], accessor: &Value, per: usize) -> Vec<Vec<f32>> {
    let acc = &json["accessors"][accessor.as_u64().unwrap() as usize];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
    let at = view["byteOffset"].as_u64().unwrap() as usize;
    let count = acc["count"].as_u64().unwrap() as usize;
    bin[at..at + count * per * 4]
        .chunks_exact(per * 4)
        .map(|c| c.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect())
        .collect()
}

fn node<'a>(json: &'a Value, name: &str) -> &'a Value {
    json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == name).unwrap()
}

#[test]
fn ordinary_export_is_byte_identical_with_and_without_a_rig() {
    let plain = scene(PARTS).export_scene_glb_bytes(true).unwrap();
    let rigged = scene(&format!("{PARTS}{RIG}")).export_scene_glb_bytes(true).unwrap();
    assert_eq!(plain, rigged);
}

#[test]
fn rigged_export_has_skeleton_weights_and_clips() {
    let scene = scene(&format!("{PARTS}{RIG}"));
    let out = scene.export_rigged_glb(&scene.rig).unwrap();
    assert_eq!((out.bones, out.clips), (2, 1));
    assert_eq!(out.unbound, ["base"]);
    let (json, bin) = chunks(&out.bytes);
    assert_eq!(json["buffers"][0]["byteLength"].as_u64().unwrap() as usize, bin.len());

    // Joints sit at the bone heads, parent-relative, Y-up.
    assert_eq!(node(&json, "Upper")["translation"], serde_json::json!([0.0, 1.0, 0.0]));
    assert_eq!(node(&json, "Root")["children"].as_array().unwrap().len(), 1);
    assert_eq!(json["skins"][0]["joints"].as_array().unwrap().len(), 2);
    assert!(node(&json, "base")["skin"].is_null());
    assert!(node(&json, "tip").get("translation").is_none(), "skinned vertices are in world space");

    for part in ["arm", "tip"] {
        let mesh = node(&json, part)["mesh"].as_u64().unwrap() as usize;
        assert_eq!(node(&json, part)["skin"], 0);
        for prim in json["meshes"][mesh]["primitives"].as_array().unwrap() {
            let weights = floats(&json, bin, &prim["attributes"]["WEIGHTS_0"], 4);
            assert!(weights.iter().all(|w| (w.iter().sum::<f32>() - 1.0).abs() < 1e-5));
            assert!(!prim["attributes"]["JOINTS_0"].is_null());
        }
    }

    let anim = &json["animations"][0];
    assert_eq!(anim["name"], "bend");
    let channels = anim["channels"].as_array().unwrap();
    assert_eq!(channels.len(), 2, "rotation and, because a key has an offset, translation");
    let last = |path: &str, per: usize| {
        let channel = channels.iter().find(|c| c["target"]["path"] == path).unwrap();
        let sampler = &anim["samplers"][channel["sampler"].as_u64().unwrap() as usize];
        floats(&json, bin, &sampler["output"], per).pop().unwrap()
    };
    let half = std::f32::consts::FRAC_1_SQRT_2;
    for (got, want) in last("rotation", 4).iter().zip([half, 0.0, 0.0, half]) {
        assert!((got - want).abs() < 1e-6);
    }
    assert_eq!(last("translation", 3), [0.0, 1.5, 0.0]);
}

#[test]
fn rigged_export_refuses_a_missing_rig_and_bad_names() {
    let plain = scene(PARTS);
    assert!(plain.export_rigged_glb(&plain.rig).err().unwrap().to_string().contains("no rig"));
    let wrong = scene(&format!("{PARTS}bone(\"a\", \"\", (0,0,0), (0,0,1))\nbind(\"nope\", \"a\")"));
    assert!(wrong.export_rigged_glb(&wrong.rig).err().unwrap().to_string().contains("'nope'"));
    let mut bad = Scene::new();
    assert!(eval_script_typed(&mut bad, Dialect::Pipe, "spring(\"x\", \"y\")").is_err());
}

#[test]
fn springs_file_takes_end_length_from_the_end_bone() {
    let mut scene = Scene::new();
    let script = "unit('cm')\n\
                  tail = box(10, 90, 10, at=(0, 45, 0))\n\
                  bone('A', '', (0, 0, 0), (0, 60, 0))\n\
                  bone('B', 'A', (0, 60, 0), (0, 90, 0))\n\
                  bind('tail', ['A', 'B'])\n\
                  spring('A', 'B')\n\
                  spring('A', 'A', end_length=0.02)\n";
    eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    let path = std::env::temp_dir().join(format!("sculta-springs-{}.glb", std::process::id()));
    scene.export_rigged_glb_path(&scene.rig, &path).expect("rigged export");
    let side = path.with_extension("glb.springs.json");
    let springs: Value = serde_json::from_slice(&std::fs::read(&side).expect("springs file")).expect("json");
    let length = |i: usize| springs[i]["end_length"].as_f64().expect("end_length");
    assert!((length(0) - 0.3).abs() < 1e-9, "{springs}");
    assert!((length(1) - 0.02).abs() < 1e-9, "{springs}");
    // Bones run along Sculta +Y, which is Godot -Z; joints have no rest rotation, so that axis
    // is what springs.gd must aim the extended end along.
    assert_eq!(springs[0]["end_axis"], "-Z", "{springs}");
    assert_eq!(springs[1]["end_axis"], "-Z", "{springs}");
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(side);
}
