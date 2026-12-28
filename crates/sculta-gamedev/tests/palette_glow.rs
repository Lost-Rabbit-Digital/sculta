//! What a low-poly model needs from `--palette-uv`: its glow and its own vertex colours.

use sculta_core::Scene;
use sculta_gamedev::{compile_game_scene, BakeOptions, CompileOptions, GameEngine, Uv0Mode};
use serde_json::Value;

fn compile(src: &str, bake: bool) -> Value {
    let mut scene = Scene::new();
    sculta_lang::eval_script(&mut scene, sculta_lang::Dialect::Pipe, src).expect("script");
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "p");
    opts.uv0_mode = Uv0Mode::Palette;
    opts.collider = None;
    opts.bake_vcolor = bake.then(BakeOptions::default);
    let glb = compile_game_scene(&scene, &opts).expect("compiles").glb;
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    serde_json::from_slice(&glb[20..20 + len]).expect("json")
}

#[test]
fn glowing_colours_still_glow_in_the_palette() {
    let v = compile("a = box(1) | mat(\"lamp\", color=(1,0.8,0.4), emissive=(1,0.6,0.2), emissive_strength=2)", false);
    let mat = &v["materials"][0];
    assert!(mat["emissiveTexture"]["index"].is_u64(), "{mat}");
    assert_eq!(mat["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"], 2.0);
    let plain = compile("a = box(1) | mat(\"wood\", color=(0.5,0.3,0.2))", false);
    assert!(plain["materials"][0].get("emissiveTexture").is_none());
    assert_eq!(plain["materials"][0]["pbrMetallicRoughness"]["metallicFactor"], 0.0);
    let metal = compile("a = box(1) | mat(\"iron\", color=(0.5,0.5,0.5), metallic=0.8)", false);
    assert_eq!(metal["materials"][0]["pbrMetallicRoughness"]["metallicFactor"], 1.0);
}

#[test]
fn a_models_own_vertex_colours_are_kept() {
    let has = |src: &str, bake| compile(src, bake)["meshes"][0]["primitives"][0]["attributes"].get("COLOR_0").is_some();
    let shaded = "a = kit([chunk((1,1,1))])";
    assert!(has(shaded, false) && has(shaded, true));
    assert!(!has("a = box(1)", false));
}

fn lowpoly(src: &str) -> (Value, sculta_gamedev::CompileReport) {
    let mut scene = Scene::new();
    sculta_lang::eval_script(&mut scene, sculta_lang::Dialect::Pipe, src).expect("script");
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "p").lowpoly();
    opts.collider = None;
    opts.pivot = sculta_gamedev::PivotMode::Keep;
    let out = compile_game_scene(&scene, &opts).expect("compiles");
    let len = u32::from_le_bytes([out.glb[12], out.glb[13], out.glb[14], out.glb[15]]) as usize;
    (serde_json::from_slice(&out.glb[20..20 + len]).expect("json"), out.report)
}

#[test]
fn moving_parts_get_their_own_node_at_their_pivot() {
    let (v, report) = lowpoly(
        "frame = kit([chunk((2,0.2,2), at=(0,0,1))])\n\
         leaf = kit([chunk((0.8,0.1,1.6), at=(0.4,-0.2,0.8))]) | pivot((0,-0.2,0.8))",
    );
    let node = |name: &str| v["nodes"].as_array().expect("nodes").iter().find(|n| n["name"] == name).unwrap_or_else(|| panic!("{name}")).clone();
    // Z up becomes Y up.
    let at: Vec<f64> = node("leaf")["translation"].as_array().expect("translation").iter().map(|c| c.as_f64().expect("number")).collect();
    assert!((at[0]).abs() < 1e-6 && (at[1] - 0.8).abs() < 1e-6 && (at[2] - 0.2).abs() < 1e-6, "{at:?}");
    assert_eq!(report.parts.len(), 2);
    assert_eq!(v["materials"].as_array().map(Vec::len), Some(1), "one palette for all parts");
    // The mesh itself is about its pivot: the leaf spans 0 to 0.8 across.
    let mesh = &v["meshes"][node("leaf")["mesh"].as_u64().expect("mesh") as usize];
    let pos = &v["accessors"][mesh["primitives"][0]["attributes"]["POSITION"].as_u64().expect("accessor") as usize];
    assert!(pos["min"][0].as_f64().expect("min") > -0.05 && pos["max"][0].as_f64().expect("max") < 0.85, "{pos}");
    let attributes = &mesh["primitives"][0]["attributes"];
    assert!(attributes.get("TANGENT").is_none() && attributes.get("TEXCOORD_1").is_none() && attributes.get("COLOR_0").is_some());
}

#[test]
fn only_faces_that_cannot_be_seen_are_left_out() {
    // A small block wholly inside a big one goes; one that sticks out keeps what shows.
    let (_, inside) = lowpoly("a = kit([chunk((2,2,2)), chunk((0.5,0.5,0.5))])");
    assert_eq!((inside.hidden_faces, inside.lod0_triangles), (26, 44));
    let (_, apart) = lowpoly("a = kit([chunk((1,1,1)), chunk((1,1,1), at=(3,0,0))])");
    assert_eq!(apart.hidden_faces, 0);
    // Moving parts are looked at one by one: what one covers of the other stays.
    let (_, parts) = lowpoly("a = kit([chunk((2,2,2))])\nb = kit([chunk((0.5,0.5,0.5))])");
    assert_eq!(parts.hidden_faces, 0);
}
