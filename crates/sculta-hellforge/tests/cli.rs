//! The `sculta-hellforge` program.

use std::path::PathBuf;
use std::process::{Command, Output};

const SKELETON: &str = r#"{"nodes":[{"name":"root","children":[1]},{"name":"boss","translation":[0,0,0.05]}]}"#;
const MODEL: &str = "units(\"m\")\nhull = box(0.1, 0.1, 0.1)\nbone(\"boss\", \"\", (0, 0, 0.05), (0, 0, 0.1))\nbind(\"hull\", \"boss\")\n";

fn hellforge(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sculta-hellforge")).args(args).output().expect("run sculta-hellforge")
}

/// A folder of its own per test, with the script and the skeleton in it.
fn folder(test: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
    std::fs::create_dir_all(&dir).expect("test folder");
    std::fs::write(dir.join("gun.sculta"), MODEL).expect("script");
    std::fs::write(dir.join("joints.gltf"), SKELETON).expect("skeleton");
    dir
}

#[test]
fn export_writes_the_model_and_prints_a_report() {
    let dir = folder("export");
    let at = |f: &str| dir.join(f).display().to_string();
    let args = ["export", &at("gun.sculta"), "--skeleton", &at("joints.gltf"), "--out", &at("gun.glb"), "--body", "boss", "--atlas-size", "64"];
    let out = hellforge(&args);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(report["joints"], 2);
    assert_eq!(report["meshes"][0]["node"], "body");
    assert_eq!(report["meshes"][0]["triangles"], 12);
    assert_eq!(report["checks"]["loose"], serde_json::json!([]));
    assert!(std::fs::read(dir.join("gun.glb")).expect("model").starts_with(b"glTF"));
}

#[test]
fn textures_are_written_next_to_the_model() {
    let dir = folder("textures");
    std::fs::write(dir.join("gun.sculta"), format!("{MODEL}hull = hull | mat(\"metal\", color=(0, 0, 0))\n")).expect("script");
    let at = |f: &str| dir.join(f).display().to_string();
    let args = ["export", &at("gun.sculta"), "--skeleton", &at("joints.gltf"), "--out", &at("gun.glb"), "--atlas-size", "64", "--textures"];
    let out = hellforge(&args);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    for (file, start) in [("gun_data.png", "PNG"), ("gun_zones_0.png", "PNG"), ("gun_zones_1.png", "PNG"), ("gun_lut_rows.json", "{")] {
        let data = std::fs::read(dir.join(file)).expect(file);
        assert!(String::from_utf8_lossy(&data[..4]).contains(start), "{file}");
    }
}

#[test]
fn check_needs_no_skeleton_and_prints_what_it_finds() {
    let dir = folder("check");
    std::fs::write(dir.join("gun.sculta"), format!("{MODEL}knob = box(0.01, 0.01, 0.01, at=(0, 0, 0.2))\n")).expect("script");
    let out = hellforge(&["check", &dir.join("gun.sculta").display().to_string()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let found: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!(found["loose"][0]["parts"][0], "knob");
    assert_eq!(found["flicker"], serde_json::json!([]));
}

#[test]
fn joints_prints_bone_lines() {
    let dir = folder("joints");
    let out = hellforge(&["joints", &dir.join("joints.gltf").display().to_string()]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("bone(\"boss\", \"root\", (0, 0, 0.05), (0, 0, 0.07))"));
}

#[test]
fn joints_can_keep_mesh_nodes() {
    let dir = folder("keep");
    let file = dir.join("suit.gltf");
    std::fs::write(&file, r#"{"nodes":[{"name":"boss","children":[1,2]},{"name":"suit_arm","mesh":0},{"name":"trim","mesh":0}]}"#).expect("skeleton");
    let out = hellforge(&["joints", &file.display().to_string(), "--keep", "suit_*"]);
    let lines = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(lines.contains("suit_arm") && !lines.contains("trim"), "{lines}{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn wrong_use_exits_with_2_and_a_failed_export_with_1() {
    for args in [&[][..], &["export"], &["joints", "a", "--axes", "x-up"], &["export", "a", "--colour"], &["joints", "a", "--body"], &["check"], &["check", "a", "--axes", "z-up"]] {
        assert_eq!(hellforge(args).status.code(), Some(2), "{args:?}");
    }
    let out = hellforge(&["joints", "no-such-file.gltf"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("no-such-file.gltf"));
}

const CREATURE: &str = "units(\"m\")\ntail = tube([(0, 0, i / 4) for i in range(9)], r=0.1)\n\
    bone(\"a\", \"\", (0, 0, 0), (0, 0, 1))\nbone(\"b\", \"a\", (0, 0, 1), (0, 0, 2))\nbind(\"tail\", [\"a\", \"b\"])\n\
    key(\"wag\", 0, \"b\", (0, 0, 0))\nkey(\"wag\", 0.5, \"b\", (40, 0, 0))\nkey(\"bow\", 0, \"a\", (0, 0, 0))\nkey(\"bow\", 1, \"a\", (0, 30, 0))\n";

#[test]
fn a_creature_needs_no_skeleton_and_gets_a_clip_file() {
    let dir = folder("creature");
    std::fs::write(dir.join("bug.sculta"), CREATURE).expect("script");
    let at = |f: &str| dir.join(f).display().to_string();
    let out = hellforge(&["export", &at("bug.sculta"), "--out", &at("bug.glb"), "--atlas-size", "64", "--one-mesh", "--joint-scale", "8", "--loop", "wag"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON report");
    assert_eq!((&report["joints"], &report["meshes"][0]["node"]), (&serde_json::json!(3), &serde_json::json!("skin")));
    let clips: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("bug_anims.json")).expect("clip file")).expect("JSON");
    assert_eq!(clips["layers"][0]["states"]["wag"]["loop"], true);
    assert_eq!(clips["layers"][0]["states"]["bow"]["loop"], false);
}

#[test]
fn layers_come_from_a_list_or_from_a_whole_clip_file() {
    let dir = folder("layers");
    std::fs::write(dir.join("bug.sculta"), CREATURE).expect("script");
    let layers = r#"[{"default":"bow","states":{"bow":{"clip":"bow"}}}]"#;
    let at = |f: &str| dir.join(f).display().to_string();
    for text in [layers.to_string(), format!("{{\"bones\":[],\"layers\":{layers}}}")] {
        std::fs::write(dir.join("layers.json"), text).expect("layers");
        let out = hellforge(&["export", &at("bug.sculta"), "--out", &at("bug.glb"), "--atlas-size", "64", "--layers", &at("layers.json")]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let clips: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("bug_anims.json")).expect("clip file")).expect("JSON");
        assert_eq!(clips["layers"].to_string(), layers);
    }
}

#[test]
fn a_joint_scale_is_only_for_joints_of_the_script() {
    let dir = folder("scale");
    let at = |f: &str| dir.join(f).display().to_string();
    let out = hellforge(&["export", &at("gun.sculta"), "--skeleton", &at("joints.gltf"), "--out", &at("gun.glb"), "--joint-scale", "8"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--joint-scale"));
}
