//! `eval --rigged`: the skinned `.glb`, and the promise that the ordinary export does not change.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::{GameReady, Scene};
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

/// Unit quaternions of one bone's rotation channel, in sample order, with their times.
fn rotation_track(json: &Value, bin: &[u8], clip: &str, bone: &str) -> (Vec<f32>, Vec<[f32; 4]>) {
    let anim = json["animations"].as_array().unwrap().iter().find(|a| a["name"] == clip).unwrap();
    let node_index = json["nodes"].as_array().unwrap().iter().position(|n| n["name"] == bone).unwrap();
    let channel = anim["channels"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["target"]["path"] == "rotation" && c["target"]["node"] == node_index)
        .unwrap();
    let sampler = &anim["samplers"][channel["sampler"].as_u64().unwrap() as usize];
    let times = floats(json, bin, &sampler["input"], 1).into_iter().map(|v| v[0]).collect();
    let quats = floats(json, bin, &sampler["output"], 4).into_iter().map(|q| [q[0], q[1], q[2], q[3]]).collect();
    (times, quats)
}

/// Total angle the samples turn through, each step taken the short way as glTF LINEAR does.
fn turned_degrees(quats: &[[f32; 4]]) -> f64 {
    quats
        .windows(2)
        .map(|w| {
            let dot: f32 = w[0].iter().zip(w[1]).map(|(a, b)| a * b).sum();
            2.0 * f64::from(dot.abs().min(1.0)).acos().to_degrees()
        })
        .sum()
}

const PROP: &str = r#"
hub = cyl(0.1, 0.2, axis=y, at=(0, 0, 1))
blade = box(1.0, 0.05, 0.1, at=(0, 0, 1))
bone("Prop", "", (0, 0, 1), (0, 0.3, 1))
bind("hub", "Prop")
bind("blade", "Prop")
"#;

#[test]
fn two_keys_0_to_720_export_two_smooth_revolutions() {
    let scene = scene(&format!("{PROP}key(\"run\", 0, \"Prop\", (0, 0, 0))\nkey(\"run\", 2.4, \"Prop\", (0, 720, 0))\n"));
    let out = scene.export_rigged_glb(&scene.rig).unwrap();
    let (json, bin) = chunks(&out.bytes);
    let (times, quats) = rotation_track(&json, bin, "run", "Prop");
    assert!(times.len() > 60, "sampled between the keys: {}", times.len());
    let turned = turned_degrees(&quats);
    assert!((turned - 720.0).abs() < 1.5, "two full turns, got {turned:.2} degrees");
    // No step is near 180 degrees, so no engine can take the wrong way round.
    for w in quats.windows(2) {
        let dot: f32 = w[0].iter().zip(w[1]).map(|(a, b)| a * b).sum();
        assert!(dot > 0.99, "a step of {:.1} degrees", 2.0 * f64::from(dot.min(1.0)).acos().to_degrees());
    }
}

#[test]
fn spin_writes_two_keys_from_rpm_or_turns() {
    let rpm = scene(&format!("{PROP}spin(\"run\", \"Prop\", axis=y, rpm=600, duration=2.4)\n"));
    let keys = &rpm.rig.anims["run"].tracks["Prop"];
    assert_eq!(keys, &vec![vec![0.0, 0.0, 0.0, 0.0], vec![2.4, 0.0, 8640.0, 0.0]], "600 rpm for 2.4 s is 24 turns");

    let turns = scene(&format!("{PROP}spin(\"run\", \"Prop\", z, turns=-2, duration=1, start=0.5, from=30)\n"));
    assert_eq!(turns.rig.anims["run"].tracks["Prop"], vec![vec![0.5, 0.0, 0.0, 30.0], vec![1.5, 0.0, 0.0, -690.0]]);

    let out = turns.export_rigged_glb(&turns.rig).unwrap();
    let (json, bin) = chunks(&out.bytes);
    let (_, quats) = rotation_track(&json, bin, "run", "Prop");
    let turned = turned_degrees(&quats);
    assert!((turned - 720.0).abs() < 1.5, "{turned}");

    for bad in [
        "spin(\"run\", \"Prop\", y, duration=1)",
        "spin(\"run\", \"Prop\", y, rpm=60, turns=1, duration=1)",
        "spin(\"run\", \"Prop\", w, rpm=60, duration=1)",
        "spin(\"run\", \"Prop\", y, rpm=60, duration=0)",
        "spin(\"run\", \"Nope\", y, rpm=60, duration=1)",
    ] {
        let mut s = Scene::new();
        assert!(eval_script_typed(&mut s, Dialect::Pipe, &format!("{PROP}{bad}\n")).is_err(), "{bad}");
    }
}

/// Every named node's place in the scene, Y-up metres (joints and markers here are not scaled,
/// and only leaves are turned).
fn world(json: &Value, name: &str) -> [f64; 3] {
    let nodes = json["nodes"].as_array().unwrap();
    let mut at = nodes.iter().position(|n| n["name"] == name).unwrap();
    let mut sum = [0.0; 3];
    loop {
        for (s, t) in sum.iter_mut().zip(nodes[at]["translation"].as_array().into_iter().flatten()) {
            *s += t.as_f64().unwrap();
        }
        let parent = nodes.iter().position(|n| n["children"].as_array().is_some_and(|c| c.iter().any(|i| *i == at)));
        let Some(p) = parent else { return sum };
        at = p;
    }
}

#[test]
fn game_ready_joins_bound_parts_into_one_mesh_material_and_texture() {
    let scene = scene(&format!("{PARTS}{RIG}"));
    let parts = scene.export_rigged_glb(&scene.rig).unwrap();
    let game = scene.export_rigged_glb_with(&scene.rig, Some(&GameReady { atlas_size: 256, roughness_map: false })).unwrap();
    assert_eq!((game.bones, game.clips), (parts.bones, parts.clips));
    assert_eq!(game.unbound, ["base"]);
    let ((pj, pb), (json, bin)) = (chunks(&parts.bytes), chunks(&game.bytes));
    assert_eq!(json["buffers"][0]["byteLength"].as_u64().unwrap() as usize, bin.len());

    // One skinned mesh; the unbound part stays as it was, with its own material.
    let skinned: Vec<&Value> = json["nodes"].as_array().unwrap().iter().filter(|n| !n["skin"].is_null()).collect();
    assert_eq!(skinned.len(), 1);
    assert!(json["nodes"].as_array().unwrap().iter().all(|n| n["name"] != "arm" && n["name"] != "tip"));
    assert!(node(&json, "base")["skin"].is_null());
    assert_eq!(json["meshes"].as_array().unwrap().len(), 2);
    let materials = json["materials"].as_array().unwrap();
    assert_eq!(materials.iter().map(|m| m["name"].as_str().unwrap()).collect::<Vec<_>>(), ["stone", "Character"]);
    let prims = json["meshes"][skinned[0]["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap();
    assert_eq!(prims.len(), 1);
    assert_eq!(prims[0]["material"], 1);

    // One PNG of the size asked for.
    assert_eq!((json["textures"].as_array().unwrap().len(), json["images"].as_array().unwrap().len()), (1, 1));
    let view = &json["bufferViews"][json["images"][0]["bufferView"].as_u64().unwrap() as usize];
    let png = &bin[view["byteOffset"].as_u64().unwrap() as usize..];
    assert_eq!(&png[1..4], b"PNG");
    assert_eq!((&png[16..20], &png[20..24]), (&256u32.to_be_bytes()[..], &256u32.to_be_bytes()[..]));

    // The same points as the separate parts, with whole weights and UVs inside the image.
    let attr = &prims[0]["attributes"];
    let mut got = floats(&json, bin, &attr["POSITION"], 3);
    let mut want: Vec<Vec<f32>> = ["arm", "tip"]
        .iter()
        .flat_map(|p| pj["meshes"][node(&pj, p)["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap())
        .flat_map(|p| floats(&pj, pb, &p["attributes"]["POSITION"], 3))
        .collect();
    for list in [&mut got, &mut want] {
        list.sort_by(|a, b| a.partial_cmp(b).unwrap());
        list.dedup();
    }
    assert_eq!(got, want);
    assert!(floats(&json, bin, &attr["WEIGHTS_0"], 4).iter().all(|w| (w.iter().sum::<f32>() - 1.0).abs() < 1e-5));
    assert!(attr["WEIGHTS_1"].is_null() && attr["JOINTS_1"].is_null(), "four influences at most");
    assert!(floats(&json, bin, &attr["TEXCOORD_0"], 2).iter().flatten().all(|c| (0.0..=1.0).contains(c)));

    // Skeleton and clips do not change.
    let bones = |j: &Value| -> Vec<Value> {
        j["skins"][0]["joints"].as_array().unwrap().iter().map(|i| j["nodes"][i.as_u64().unwrap() as usize]["name"].clone()).collect()
    };
    assert_eq!(bones(&json), bones(&pj));
    assert_eq!(rotation_track(&json, bin, "bend", "Upper"), rotation_track(&pj, pb, "bend", "Upper"));
}

#[test]
fn game_ready_roughness_is_averaged_or_kept_in_a_second_texture() {
    let src = "a = box(1, 1, 1) | mat(\"dull\", color=(1, 0, 0), roughness=0.8)\n\
               b = box(1, 1, 1, at=(3, 0, 0)) | mat(\"shiny\", color=(0, 0, 1), roughness=0.2)\n\
               bone(\"Root\", \"\", (0, 0, 0), (0, 0, 1))\nbind(\"a\", \"Root\")\nbind(\"b\", \"Root\")\n";
    let scene = scene(src);
    let material = |roughness_map: bool| {
        let out = scene.export_rigged_glb_with(&scene.rig, Some(&GameReady { atlas_size: 64, roughness_map })).unwrap();
        let (json, _) = chunks(&out.bytes);
        (json["textures"].as_array().unwrap().len(), json["materials"][0]["pbrMetallicRoughness"].clone())
    };
    let (textures, mean) = material(false);
    assert_eq!(textures, 1);
    assert!((mean["roughnessFactor"].as_f64().unwrap() - 0.5).abs() < 1e-3, "equal areas: {mean}");
    let (textures, map) = material(true);
    assert_eq!(textures, 2);
    assert_eq!((&map["roughnessFactor"], &map["metallicRoughnessTexture"]["index"]), (&1.0.into(), &1.into()));
}

#[test]
fn a_marker_with_a_bone_follows_it_and_keeps_its_place() {
    let grip = "marker(\"Grip\", at=(0.5, -0.2, 1.7), rot=(0, 0, 90), bone=\"Upper\")\nmarker(\"Spawn\", at=(0, 0, 3))\n";
    let scene = scene(&format!("{PARTS}{RIG}{grip}"));
    for game in [None, Some(GameReady { atlas_size: 64, roughness_map: false })] {
        let out = scene.export_rigged_glb_with(&scene.rig, game.as_ref()).unwrap();
        assert_eq!(out.attachments, 1);
        let (json, _) = chunks(&out.bytes);
        let index = json["nodes"].as_array().unwrap().iter().position(|n| n["name"] == "Grip").unwrap();
        assert!(node(&json, "Upper")["children"].as_array().unwrap().contains(&index.into()));
        let roots = json["scenes"][0]["nodes"].as_array().unwrap();
        assert!(!roots.contains(&index.into()), "a node has one parent");
        assert!(!json["skins"][0]["joints"].as_array().unwrap().contains(&index.into()));
        for (got, want) in world(&json, "Grip").iter().zip([0.5, 1.7, 0.2]) {
            assert!((got - want).abs() < 1e-6, "{json}");
        }
        // 90 degrees about model Z is 90 degrees about glTF Y.
        let turn: Vec<f64> = node(&json, "Grip")["rotation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let half = std::f64::consts::FRAC_1_SQRT_2;
        assert!(turn.iter().zip([0.0, half, 0.0, half]).all(|(a, b)| (a - b).abs() < 1e-6), "{turn:?}");
        assert_eq!(world(&json, "Spawn"), [0.0, 3.0, 0.0]);
    }

    for (marker, why) in [("marker(\"Grip\", bone=\"Hand\")", "'Hand'"), ("marker(\"Upper\", bone=\"Root\")", "name of a bone")] {
        let wrong = self::scene(&format!("{PARTS}{RIG}{marker}\n"));
        assert!(wrong.export_rigged_glb(&wrong.rig).err().unwrap().to_string().contains(why));
    }
}

/// Diagonal bones, one straight down, a chain, a marker and a clip that turns and moves them.
/// `ORIENT` is replaced by the option under test.
const DIAGONAL: &str = r#"
units("m")
bone("Hips", "", (0, 0, 0), (0, 0, 0.4) ORIENT)
bone("Spine", "Hips", (0, 0, 0.4), (0, 1, 1.4) ORIENT)
bone("Head", "Spine", (0, 1, 1.4), (0.5, 0.7, 1.9) ORIENT)
bone("Ram", "Hips", (0.3, 0, 0.4), (0.3, 0, -0.6) ORIENT)
hips = box(0.3, 0.3, 0.3, at=(0, 0, 0.2))
ram = tube([(0.3, 0, 0.4), (0.3, 0, -0.6)], r=0.05)
trunk = tube([(0, 0, 0.4), (0, 1, 1.4), (0.5, 0.7, 1.9)], r=0.05)
bind("hips", "Hips")
bind("ram", "Ram")
bind("trunk", ["Spine", "Head"])
marker("Pin", at=(0.2, 1, 1.5), rot=(10, 20, 30), bone="Spine")
spring("Head", "Head")
key("work", 0.0, "Spine", (0, 0, 0))
key("work", 1.0, "Spine", (40, -25, 70, 0.1, 0.2, -0.3))
key("work", 0.0, "Head", (0, 0, 0))
key("work", 1.0, "Head", (0, 80, 15))
key("work", 0.0, "Ram", (0, 0, 0))
key("work", 1.0, "Ram", (-120, 10, 0, 0, 0, 0.5))
"#;

type Matrix = [[f64; 4]; 4];

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|i| a[r][i] * b[i][c]).sum()))
}

fn point(m: &Matrix, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3])
}

/// The global matrix of every node at `time`, as a viewer would play `clip`.
fn globals(json: &Value, bin: &[u8], clip: Option<&str>, time: f64) -> Vec<Matrix> {
    let nodes = json["nodes"].as_array().unwrap();
    let numbers = |v: &Value, default: &[f64]| -> Vec<f64> {
        v.as_array().map_or(default.to_vec(), |a| a.iter().map(|x| x.as_f64().unwrap()).collect())
    };
    let mut locals: Vec<[Vec<f64>; 2]> = nodes
        .iter()
        .map(|n| [numbers(&n["translation"], &[0.0; 3]), numbers(&n["rotation"], &[0.0, 0.0, 0.0, 1.0])])
        .collect();
    let animation = clip.map(|c| json["animations"].as_array().unwrap().iter().find(|a| a["name"] == c).unwrap());
    for channel in animation.iter().flat_map(|a| a["channels"].as_array().unwrap()) {
        let sampler = &animation.unwrap()["samplers"][channel["sampler"].as_u64().unwrap() as usize];
        let (slot, width) = if channel["target"]["path"] == "rotation" { (1, 4) } else { (0, 3) };
        let times: Vec<f64> = floats(json, bin, &sampler["input"], 1).iter().map(|v| f64::from(v[0])).collect();
        let values = floats(json, bin, &sampler["output"], width);
        let next = times.iter().position(|t| *t > time).unwrap_or(times.len() - 1).max(1);
        let f = ((time - times[next - 1]) / (times[next] - times[next - 1])).clamp(0.0, 1.0);
        // Neighbouring keys are a few degrees apart, so a normalised blend is close to slerp.
        let mut v: Vec<f64> = (0..width)
            .map(|i| f64::from(values[next - 1][i]) * (1.0 - f) + f64::from(values[next][i]) * f)
            .collect();
        if width == 4 {
            let len = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            v.iter_mut().for_each(|x| *x /= len);
        }
        locals[channel["target"]["node"].as_u64().unwrap() as usize][slot] = v;
    }
    let mut out: Vec<Matrix> = locals
        .iter()
        .map(|[t, q]| {
            let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
            [
                [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y), t[0]],
                [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x), t[1]],
                [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y), t[2]],
                [0.0, 0.0, 0.0, 1.0],
            ]
        })
        .collect();
    let local = out.clone();
    for (i, m) in out.iter_mut().enumerate() {
        let mut at = i;
        while let Some(p) = nodes.iter().position(|n| n["children"].as_array().is_some_and(|c| c.contains(&at.into()))) {
            *m = product(&local[p], m);
            at = p;
        }
    }
    out
}

/// Every skinned vertex of the file at `time`.
fn skinned(glb: &[u8], clip: Option<&str>, time: f64) -> Vec<[f64; 3]> {
    let (json, bin) = chunks(glb);
    let world = globals(&json, bin, clip, time);
    let skin = &json["skins"][0];
    let binds = floats(&json, bin, &skin["inverseBindMatrices"], 16);
    let joints: Vec<Matrix> = skin["joints"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&binds)
        .map(|(j, b)| {
            let bind = std::array::from_fn(|r| std::array::from_fn(|c| f64::from(b[c * 4 + r])));
            product(&world[j.as_u64().unwrap() as usize], &bind)
        })
        .collect();
    let mut out = Vec::new();
    for node in json["nodes"].as_array().unwrap().iter().filter(|n| !n["skin"].is_null()) {
        for prim in json["meshes"][node["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap() {
            let attributes = &prim["attributes"];
            let positions = floats(&json, bin, &attributes["POSITION"], 3);
            let weights = floats(&json, bin, &attributes["WEIGHTS_0"], 4);
            let acc = &json["accessors"][attributes["JOINTS_0"].as_u64().unwrap() as usize];
            let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
            let at = view["byteOffset"].as_u64().unwrap() as usize;
            for (i, p) in positions.iter().enumerate() {
                let p: [f64; 3] = std::array::from_fn(|c| f64::from(p[c]));
                let mut v = [0.0; 3];
                for (slot, w) in weights[i].iter().enumerate() {
                    let b = at + (i * 4 + slot) * 2;
                    let moved = point(&joints[usize::from(u16::from_le_bytes([bin[b], bin[b + 1]]))], p);
                    v = std::array::from_fn(|c| v[c] + f64::from(*w) * moved[c]);
                }
                out.push(v);
            }
        }
    }
    out
}

fn assert_same_motion(plain: &[u8], turned: &[u8], clip: &str) {
    for (name, time) in [(None, 0.0), (Some(clip), 0.0), (Some(clip), 0.17), (Some(clip), 0.5), (Some(clip), 0.83), (Some(clip), 1.0)] {
        let (a, b) = (skinned(plain, name, time), skinned(turned, name, time));
        assert!(!a.is_empty());
        assert_eq!(a.len(), b.len());
        for (p, q) in a.iter().zip(&b) {
            assert!(p.iter().zip(q).all(|(x, y)| (x - y).abs() < 2e-6), "{name:?} at {time}: {p:?} {q:?}");
        }
    }
}

#[test]
fn orient_turns_the_joints_without_changing_the_motion() {
    let plain = scene(&DIAGONAL.replace("ORIENT", ""));
    let turned = scene(&DIAGONAL.replace("ORIENT", ", orient=true"));
    for game in [None, Some(GameReady { atlas_size: 64, roughness_map: false })] {
        let a = plain.export_rigged_glb_with(&plain.rig, game.as_ref()).unwrap().bytes;
        let b = turned.export_rigged_glb_with(&turned.rig, game.as_ref()).unwrap().bytes;
        assert_same_motion(&a, &b, "work");
        let ((ja, ba), (jb, bb)) = (chunks(&a), chunks(&b));
        let index = |json: &Value, name: &str| json["nodes"].as_array().unwrap().iter().position(|n| n["name"] == name).unwrap();
        // The marker keeps its place and turn through the clip.
        for time in [0.0, 0.5, 1.0] {
            let (ma, mb) = (globals(&ja, ba, Some("work"), time), globals(&jb, bb, Some("work"), time));
            let (ma, mb) = (ma[index(&ja, "Pin")], mb[index(&jb, "Pin")]);
            assert!(ma.iter().flatten().zip(mb.iter().flatten()).all(|(x, y)| (x - y).abs() < 2e-6), "{ma:?} {mb:?}");
        }
        // +Y of each joint points from head to tail.
        let world = globals(&jb, bb, None, 0.0);
        for bone in &turned.rig.bones {
            let d: [f64; 3] = std::array::from_fn(|i| bone.tail[i] - bone.head[i]);
            let len = d.iter().map(|v| v * v).sum::<f64>().sqrt();
            let want = [d[0] / len, d[2] / len, -d[1] / len];
            let m = world[index(&jb, &bone.name)];
            for (row, want) in m.iter().zip(want) {
                assert!((row[1] - want).abs() < 1e-6, "{} {m:?}", bone.name);
            }
        }
    }
}

#[test]
fn orient_names_the_spring_axis_and_leaves_hitboxes_on_the_model_axes() {
    let written = |orient: &str, name: &str| {
        let scene = scene(&DIAGONAL.replace("ORIENT", orient));
        let path = std::env::temp_dir().join(format!("sculta_{name}_{}.glb", std::process::id()));
        scene.export_rigged_glb_path(&scene.rig, &path).unwrap();
        let read = |suffix: &str| std::fs::read_to_string(format!("{}{suffix}", path.display())).unwrap();
        let out = (read(".springs.json"), read(".hitboxes.json"));
        for suffix in ["", ".springs.json", ".hitboxes.json"] {
            std::fs::remove_file(format!("{}{suffix}", path.display())).unwrap();
        }
        out
    };
    let (plain, turned) = (written("", "plain"), written(", orient=true", "turned"));
    assert_eq!(plain.1, turned.1);
    let axis = |springs: &str| serde_json::from_str::<Value>(springs).unwrap()[0]["end_axis"].clone();
    assert_eq!(axis(&turned.0), "+Y");
}

#[test]
fn orient_converts_a_retargeted_clip() {
    let source = scene(
        r#"
bone("Hips", "", (0, 0, 1), (0, 0, 1.2))
bone("Spine", "Hips", (0, 0, 1.2), (0, 0, 1.6))
bone("Head", "Spine", (0, 0, 1.6), (0, 0, 1.9))
torso = box(0.2, 0.2, 0.6, at=(0, 0, 1.4))
bind("torso", ["Hips", "Spine", "Head"])
key("work", 0.0, "Spine", (0, 0, 0))
key("work", 1.0, "Spine", (30, 20, 40))
key("work", 0.0, "Head", (0, 0, 0))
key("work", 1.0, "Head", (-20, 0, 60))
"#,
    );
    let source = source.export_rigged_glb(&source.rig).unwrap().bytes;
    let taken = |orient: &str| {
        let mut scene = Scene::new();
        scene.insert_asset("work.glb".to_string(), source.clone());
        let script = DIAGONAL.replace("ORIENT", orient);
        let script = script.split("key(").next().unwrap();
        eval_script_typed(&mut scene, Dialect::Pipe, &format!("{script}retarget(\"work\", from=\"work.glb\")\n")).unwrap();
        assert!(!scene.rig.anims["work"].loaded.is_empty(), "retarget writes joint-space channels");
        scene.export_rigged_glb(&scene.rig).unwrap().bytes
    };
    assert_same_motion(&taken(""), &taken(", orient=true"), "work");
}

#[test]
fn orient_is_refused_where_it_has_no_meaning() {
    let flat = scene("a = box(1, 1, 1)\nbone(\"a\", \"\", (0,0,0), (0,0,0), orient=true)\nbind(\"a\", \"a\")");
    assert!(flat.export_rigged_glb(&flat.rig).err().unwrap().to_string().contains("tail is at its head"));
    let made = scene(&DIAGONAL.replace("ORIENT", ""));
    let glb = made.export_rigged_glb(&made.rig).unwrap().bytes;
    for line in ["bone(\"Hips\", \"\", (0,0,0), (0,0,1), orient=true)", "bone(\"New\", \"Hips\", (0,0,0), (0,1,1), orient=true)"] {
        let mut scene = Scene::new();
        scene.insert_asset("made.glb".to_string(), glb.clone());
        let script = format!("units(\"m\")\nload_rig(\"made.glb\")\n{line}\n");
        let refused = eval_script_typed(&mut scene, Dialect::Pipe, &script)
            .map_err(|e| e.to_string())
            .and_then(|_| scene.export_rigged_glb(&scene.rig).map(|_| ()).map_err(|e| e.to_string()));
        assert!(refused.err().unwrap().contains("orient"));
    }
}

/// A thin string pulled at its middle: `tube()` gives it an extra ring near each end for Booleans,
/// which must not reach the skin, or its weights kink the straight runs (issue #130).
#[test]
fn a_skinned_tube_has_no_end_rings_to_kink_it() {
    let path = "[(0, 0, 0.462), (0, 0, 0), (0, 0, -0.462)]";
    let tip = "box(0.01, 0.01, 0.01, at=(0, 0, 0.458))";
    let rig = r#"
bone("Root", "", (0, 0, -0.07), (0, 0, 0.07))
bone("T", "Root", (0, 0, 0.462), (0, 0, 0.30))
bone("M", "Root", (0, 0, 0), (0, -0.03, 0))
bind("s", ["T", "M"], falloff=3, influences=2)
key("draw", 0, "M", (0, 0, 0))
key("draw", 1, "M", (0, 0, 0, 0, -0.3, 0))
"#;
    // The ring stands 40 radii, 0.1, in from each end.
    let ringed = |heights: Vec<f64>| heights.iter().any(|z| (z.abs() - 0.362).abs() < 1e-4);
    for part in [
        format!("tube({path}, r=0.0025)"),
        format!("tube({path}, r=0.0025) | cut({tip})"),
        format!("union([tube({path}, r=0.0025), box(0.01, 0.01, 0.01, at=(0.2, 0, 0))])"),
    ] {
        let scene = scene(&format!("s = {part}{rig}"));
        assert!(ringed(scene.get_part("s").unwrap().verts.iter().map(|v| v.z).collect()), "{part}");
        let (posed, _) = scene.rig.posed_mesh(&scene, &Default::default()).unwrap();
        assert!(!ringed(posed.verts.iter().map(|v| v.z).collect()), "{part}");
        assert!(sculta_core::invariants::MeshInvariants::compute(&posed).watertight, "{part}");
        for game in [None, Some(&GameReady::default())] {
            let glb = scene.export_rigged_glb_with(&scene.rig, game).unwrap().bytes;
            let (json, bin) = chunks(&glb);
            for mesh in json["meshes"].as_array().unwrap() {
                for prim in mesh["primitives"].as_array().unwrap() {
                    let at = floats(&json, bin, &prim["attributes"]["POSITION"], 3);
                    // The file is Y-up.
                    assert!(!ringed(at.iter().map(|p| f64::from(p[1])).collect()), "{part}");
                }
            }
        }
    }
}

/// Rotation by `deg` about `axis` (any length), written out here rather than taken from the rig.
fn turn_about(axis: [f64; 3], deg: f64, p: [f64; 3]) -> [f64; 3] {
    let len = axis.iter().map(|v| v * v).sum::<f64>().sqrt();
    let u = axis.map(|v| v / len);
    let (s, c) = deg.to_radians().sin_cos();
    let dot = u[0] * p[0] + u[1] * p[1] + u[2] * p[2];
    let cross = [u[1] * p[2] - u[2] * p[1], u[2] * p[0] - u[0] * p[2], u[0] * p[1] - u[1] * p[0]];
    std::array::from_fn(|i| p[i] * c + cross[i] * s + u[i] * dot * (1.0 - c))
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

const SLANTED: &str = r#"
rotor = box(0.5, 0.04, 0.04, at=(0.25, 0, 0))
bone("R", "", (0, 0, 0), (0.5, 0.3, -0.7))
bone("C", "R", (0.5, 0.3, -0.7), (0.9, 0.2, -0.5))
bind("rotor", "R")
"#;

#[test]
fn spin_about_a_slanted_axis_stays_on_the_turn() {
    let axes = [
        (0.0, 1.0, 0.0),
        (1.0, 0.0, 0.0),
        (0.0, 0.0, 1.0),
        (1.0, 0.0, -1.0),
        (1.0, 1.0, 1.0),
        (0.05, 1.0, 0.0),
        (0.3, 0.9, 0.3),
        (0.2, -0.9, 0.1),
    ];
    // About a unit from the head, the scale of the 1.1-long bone that exposed the Euler flip in the rejected attempt.
    let (tail, child_tail) = ([0.5, 0.3, -0.7], [0.9, 0.2, -0.5]);
    for (x, y, z) in axes {
        for turns in [1.0, -2.5, 3.0] {
            let s = scene(&format!("{SLANTED}spin(\"run\", \"R\", axis=({x}, {y}, {z}), turns={turns}, duration=1)\n"));
            // 1440 samples a turn, all between the keys (one key a degree).
            let samples = (1440.0 * f64::abs(turns)).round() as usize;
            let mut worst = 0.0f64;
            for i in 0..=samples {
                let t = i as f64 / samples as f64;
                let bones = s.rig.posed_bones(&s.rig.pose_named("run", t).unwrap()).unwrap();
                let angle = 360.0 * turns * t;
                let axis = [x, y, z];
                let (r, c) = (&bones[0], &bones[1]);
                worst = worst
                    .max(dist(r.1.to_array(), [0.0; 3]))
                    .max(dist(r.2.to_array(), turn_about(axis, angle, tail)))
                    .max(dist(c.1.to_array(), turn_about(axis, angle, tail)))
                    .max(dist(c.2.to_array(), turn_about(axis, angle, child_tail)));
            }
            assert!(worst < 0.01, "axis ({x}, {y}, {z}) turns {turns}: worst miss {worst}");
        }
    }
}

#[test]
fn spin_about_a_slanted_axis_exports_the_same_turn() {
    let s = scene(&format!("{SLANTED}spin(\"run\", \"R\", axis=(1, 0, -1), turns=1, duration=1)\n"));
    let out = s.export_rigged_glb(&s.rig).unwrap();
    let (json, bin) = chunks(&out.bytes);
    let (times, quats) = rotation_track(&json, bin, "run", "R");
    // glTF is Y-up: a Z-up point (x, y, z) is (x, z, -y).
    let up = |p: [f64; 3]| [p[0], p[2], -p[1]];
    let mut worst = 0.0f64;
    for (t, q) in times.iter().zip(&quats) {
        let [x, y, z, w] = q.map(f64::from);
        let m = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
            [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
            [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        let v = up([0.5, 0.3, -0.7]);
        let got: [f64; 3] = std::array::from_fn(|i| (0..3).map(|j| m[i][j] * v[j]).sum());
        let want = up(turn_about([1.0, 0.0, -1.0], 360.0 * f64::from(*t), [0.5, 0.3, -0.7]));
        worst = worst.max(dist(got, want));
    }
    assert!(!times.is_empty());
    assert!(worst < 0.01, "exported worst miss {worst}");
}
