//! `--ps1`: textures the console could have drawn, and nothing it could not.
#![allow(clippy::unwrap_used, reason = "tests")]

use sculta_core::mesh::Texture;
use sculta_core::{Material, PolyMesh, Scene};
use sculta_gamedev::{audit_game_scene, compile_game_mesh, compile_game_scene, mcp, CompileOptions, GameEngine, QaOptions, QaStatus, TextureSet};
use serde_json::{json, Value};

fn png(side: u32) -> Vec<u8> {
    let image = image::RgbImage::from_fn(side, side / 2, |x, y| image::Rgb([(x * 7 % 256) as u8, (y * 5 % 256) as u8, 77]));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn texture(name: &str, side: u32) -> Texture {
    Texture { name: name.into(), mime: "image/png", data: png(side).into(), sampler: [0; 4], alpha: Default::default() }
}

fn crate_mesh() -> PolyMesh {
    let mut mesh = sculta_core::primitives::make_box(1.0, 1.0, 1.0, 1);
    mesh.materials = vec![Material {
        name: "crate".into(),
        metallic: 1.0,
        roughness: 1.0,
        base_color_tex: Some(texture("wood", 600)),
        normal_tex: Some(texture("wood_n", 64)),
        metallic_roughness_tex: Some(texture("wood_orm", 64)),
        occlusion_tex: Some(texture("wood_orm", 64)),
        ..Default::default()
    }];
    mesh
}

fn options() -> CompileOptions {
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "crate").ps1();
    opts.collider = None;
    opts
}

/// The JSON of a `.glb` and its images, decoded.
fn read(glb: &[u8]) -> (Value, Vec<image::RgbImage>) {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let gltf: Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
    let bin = &glb[28 + len..];
    let images = gltf["images"].as_array().into_iter().flatten().map(|i| {
        let view = &gltf["bufferViews"][i["bufferView"].as_u64().unwrap() as usize];
        let at = view["byteOffset"].as_u64().unwrap_or(0) as usize;
        image::load_from_memory(&bin[at..at + view["byteLength"].as_u64().unwrap() as usize]).unwrap().into_rgb8()
    });
    let images = images.collect();
    (gltf, images)
}

fn assert_console_texture(gltf: &Value, images: &[image::RgbImage]) {
    assert_eq!(images.len(), 1, "colour only: {}", gltf["images"]);
    assert_eq!(images[0].dimensions(), (256, 128));
    let levels: Vec<u8> = (0..32u32).map(|l| ((l * 255 + 15) / 31) as u8).collect();
    assert!(images[0].as_raw().iter().all(|c| levels.contains(c)), "5 bits a channel");
    let sampler = gltf["textures"][0]["sampler"].as_u64().unwrap() as usize;
    assert_eq!(gltf["samplers"][sampler]["magFilter"], 9728);
    let material = &gltf["materials"][0];
    assert!(material.get("normalTexture").is_none() && material.get("occlusionTexture").is_none());
    assert!(material["pbrMetallicRoughness"].get("metallicRoughnessTexture").is_none());
}

#[test]
fn the_models_own_textures_become_small_coarse_and_unfiltered() {
    let (gltf, images) = read(&compile_game_mesh(&crate_mesh(), &options()).unwrap().glb);
    assert_console_texture(&gltf, &images);
    assert_eq!(gltf["materials"][0]["pbrMetallicRoughness"]["metallicFactor"], 0.0, "not bare metal without its map");
    let attributes = &gltf["meshes"][0]["primitives"][0]["attributes"];
    assert!(attributes.get("TANGENT").is_none() && attributes.get("TEXCOORD_1").is_none());

    let mut plain = CompileOptions::for_engine(GameEngine::Godot, "crate");
    plain.collider = None;
    let (_, images) = read(&compile_game_mesh(&crate_mesh(), &plain).unwrap().glb);
    assert_eq!(images[0].width(), 600, "other exports keep their textures");
}

#[test]
fn texture_sets_do_too() {
    let mut mesh = crate_mesh();
    mesh.materials[0] = Material { name: "crate".into(), ..Default::default() };
    let mut opts = options();
    opts.texture_sets = vec![TextureSet { material: "crate".into(), base_color: Some(png(600)), normal: Some(png(64)), orm: Some(png(64)) }];
    let (gltf, images) = read(&compile_game_mesh(&mesh, &opts).unwrap().glb);
    assert_console_texture(&gltf, &images);
}

#[test]
fn baked_maps_are_refused() {
    let mut opts = options();
    opts.bake_maps_res = Some(64);
    assert!(compile_game_mesh(&crate_mesh(), &opts).unwrap_err().to_string().contains("--ps1"));
}

#[test]
fn parts_stay_apart_and_centimetres_become_metres() {
    let mut scene = Scene::new();
    sculta_lang::eval_script(&mut scene, sculta_lang::Dialect::Pipe, "units(\"cm\")\na = box(100,100,100)\nb = box(10,10,10, at=(0,0,80))").unwrap();
    let report = compile_game_scene(&scene, &options()).unwrap().report;
    assert_eq!((report.model_scale, report.parts.len()), (0.01, 2));
}

#[test]
fn check_has_a_small_budget_and_looks_at_texture_sizes() {
    let mut scene = Scene::new();
    scene.set_part("crate", crate_mesh()).unwrap();
    let status = |scene: &Scene, opts: QaOptions, id: &str| {
        let report = audit_game_scene(scene, &opts).unwrap();
        report.checks.into_iter().find(|c| c.id == id).map(|c| c.status)
    };
    let ps1 = || QaOptions::for_engine(GameEngine::Godot).ps1();
    assert_eq!(status(&scene, ps1(), "texture_size"), Some(QaStatus::Warn));
    assert_eq!(status(&scene, QaOptions::for_engine(GameEngine::Godot), "texture_size"), None);

    let mut ball = Scene::new();
    sculta_lang::eval_script(&mut ball, sculta_lang::Dialect::Pipe, "a = sphere(1, segs=48)").unwrap();
    assert_eq!(status(&ball, ps1(), "tri_budget"), Some(QaStatus::Fail));
    assert_eq!(status(&ball, QaOptions::for_engine(GameEngine::Godot), "tri_budget"), Some(QaStatus::Pass));
}

#[test]
fn mcp_takes_ps1() {
    let out = std::env::temp_dir().join(format!("sculta_ps1_mcp_{}.glb", std::process::id()));
    let args = json!({"input": "a = box(1,1,1) | mat(\"crate\", texture=\"wood\")", "out": out, "ps1": true});
    let reply = mcp::handle_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "gamedev_compile", "arguments": args}})).unwrap();
    assert!(out.exists(), "{reply}");
    let (gltf, images) = read(&std::fs::read(&out).unwrap());
    std::fs::remove_file(&out).unwrap();
    assert!(images.len() == 1 && images[0].width() <= 256, "{}", gltf["images"]);
}
