use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};
use serde_json::{json, Value};

fn scene(code: &str) -> Scene {
    let mut s = Scene::new();
    eval_script(&mut s, Dialect::Pipe, code).expect("valid decal script");
    s
}

fn gltf(bytes: &[u8]) -> Value {
    let len = u32::from_le_bytes(bytes[12..16].try_into().expect("chunk length"));
    serde_json::from_slice(&bytes[20..20 + len as usize]).expect("glTF JSON")
}

fn node<'a>(doc: &'a Value, name: &str) -> &'a Value {
    doc["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|n| n["name"] == name)
        .expect("named node")
}

#[test]
fn glb_instance_copies_keep_their_prototype_decal_anchors() {
    let s = scene(
        r#"
        body = box(10,10,10) | decal_anchor("logo", size=(4,4,1), at=(0,0,5), normal=(0,0,1))
        inst(body, at=[(30,0,0)], name="copy")
    "#,
    );
    let doc = gltf(&s.export_scene_glb_bytes(true).unwrap());
    assert_eq!(
        node(&doc, "body")["extras"]["sculta"]["decal_anchors"][0]["name"],
        json!("logo")
    );
    assert_eq!(
        node(&doc, "copy")["extras"]["sculta"]["decal_anchors"][0]["name"],
        json!("logo"),
        "instance node lost its decal anchor"
    );
    let decals = doc["asset"]["extras"]["sculta_decals"].as_array().expect("asset decals");
    assert!(
        decals.iter().any(|d| d["part"] == json!("copy") && d["name"] == json!("logo")),
        "asset sculta_decals has no entry for the instance: {decals:?}"
    );
}

fn assert_vec(v: &Value, want: [f64; 3], what: &str) {
    let got: Vec<f64> = v
        .as_array()
        .expect("vector")
        .iter()
        .map(|x| x.as_f64().expect("number"))
        .collect();
    for i in 0..3 {
        assert!(
            (got[i] - want[i]).abs() < 1e-9,
            "{what}: got {got:?}, want {want:?}"
        );
    }
}

fn asset_decal<'a>(doc: &'a Value, part: &str) -> &'a Value {
    doc["asset"]["extras"]["sculta_decals"]
        .as_array()
        .expect("asset decals")
        .iter()
        .find(|d| d["part"] == part)
        .unwrap_or_else(|| panic!("no asset decal for {part}"))
}

#[test]
fn moved_rotated_and_scaled_copies_get_world_decals() {
    // mm model. The copy: local (2,0,5) -> scale (4,0,5) -> rotate 90 about Z (0,4,5) -> move (30,4,5).
    // The mirror: (2,0,5) -> scale (-2,0,5) -> move (-2,50,5).
    let s = scene(
        r#"
        units("mm")
        body = box(10,10,10) | decal_anchor("logo", size=(4,4,1), at=(2,0,5), normal=(0,0,1), up=(0,1,0))
        inst(body, at=[(30,0,0)], rot=(0,0,90), scale=(2,1,1), name="copy")
    "#,
    );
    // yup: glTF (x, z, -y), metres (mm * 0.001).
    let doc = gltf(&s.export_scene_glb_bytes(true).unwrap());
    assert_vec(&asset_decal(&doc, "copy")["origin"], [0.030, 0.005, -0.004], "copy origin yup");
    assert_vec(&asset_decal(&doc, "copy")["normal"], [0.0, 1.0, 0.0], "copy normal yup");
    assert_vec(&asset_decal(&doc, "copy")["up"], [-1.0, 0.0, 0.0], "copy up yup");
    assert_vec(&asset_decal(&doc, "copy")["size"], [0.008, 0.004, 0.001], "copy size yup");
    // Node extras stay local to the prototype; the node TRS places them.
    assert_vec(&node(&doc, "copy")["extras"]["sculta"]["decal_anchors"][0]["origin"], [0.002, 0.005, 0.0], "copy node origin is local");
    assert_vec(&node(&doc, "copy")["translation"], [0.030, 0.0, 0.0], "copy node translation");

    // Z-up: glTF (x, y, z) in metres.
    let z = gltf(&s.export_scene_glb_bytes(false).unwrap());
    assert_vec(&asset_decal(&z, "copy")["origin"], [0.030, 0.004, 0.005], "copy origin zup");
    assert_vec(&asset_decal(&z, "copy")["normal"], [0.0, 0.0, 1.0], "copy normal zup");
    assert_vec(&asset_decal(&z, "copy")["up"], [-1.0, 0.0, 0.0], "copy up zup");
}
