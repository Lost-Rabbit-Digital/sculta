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
}

#[test]
fn a_models_own_vertex_colours_are_kept() {
    let has = |src: &str, bake| compile(src, bake)["meshes"][0]["primitives"][0]["attributes"].get("COLOR_0").is_some();
    let shaded = "a = kit([chunk((1,1,1))])";
    assert!(has(shaded, false) && has(shaded, true));
    assert!(!has("a = box(1)", false));
}
