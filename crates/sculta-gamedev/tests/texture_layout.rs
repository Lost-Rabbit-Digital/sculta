//! `--texture-layout unity` writes the glTF metallic-roughness map in Unity's Standard-shader channels.
use image::{ImageFormat, RgbImage, RgbaImage};
use sculta_core::mesh::{Texture, TextureAlpha};
use sculta_core::uv::unwrap_lscm;
use sculta_core::{primitives::make_box, Material, PolyMesh};
use sculta_gamedev::{compile_game_mesh, unity_metallic_smoothness, CompileOptions, GameEngine};
use serde_json::{json, Value};

/// glTF ORM texels `[R=occlusion, G=roughness, B=metalness]`, row by row.
const ORM: [[u8; 3]; 4] = [[255, 0, 0], [0, 255, 255], [30, 60, 90], [128, 128, 128]];

fn orm_png() -> Vec<u8> {
    let mut png = Vec::new();
    let pixels: Vec<u8> = ORM.concat();
    RgbImage::from_raw(2, 2, pixels)
        .expect("2x2 image")
        .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
        .expect("png");
    png
}

fn orm_texture(name: &str) -> Texture {
    Texture { name: name.into(), mime: "image/png", data: orm_png().into(), sampler: [9728, 9728, 33071, 33071], alpha: TextureAlpha::Opaque }
}

fn boxed(orm: Option<Texture>) -> PolyMesh {
    let mut m = make_box(2.0, 2.0, 2.0, 0);
    unwrap_lscm(&mut m, 40.0, 0.02).expect("unwrap");
    m.materials = vec![Material { name: "wood".into(), metallic_roughness_tex: orm, ..Material::default() }];
    m
}

fn compiled_glb(mesh: &PolyMesh) -> Vec<u8> {
    let opts = CompileOptions { collider: None, lod_ratios: Vec::new(), ..CompileOptions::for_engine(GameEngine::Godot, "prop") };
    compile_game_mesh(mesh, &opts).expect("compile").glb
}

fn pixels(png: &[u8]) -> Vec<[u8; 4]> {
    let out: RgbaImage = image::load_from_memory(png).expect("decodes").to_rgba8();
    out.pixels().map(|p| p.0).collect()
}

/// A GLB by hand: the JSON document and one binary chunk.
fn glb_with(mut doc: Value, bin: &[u8]) -> Vec<u8> {
    doc["asset"] = json!({ "version": "2.0" });
    doc["buffers"] = json!([{ "byteLength": bin.len() }]);
    let mut json_bytes = serde_json::to_vec(&doc).expect("json");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let mut bin_bytes = bin.to_vec();
    while !bin_bytes.len().is_multiple_of(4) {
        bin_bytes.push(0);
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin_bytes.len();
    let mut glb = b"glTF".to_vec();
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&bin_bytes);
    glb
}

#[test]
fn unity_layout_moves_metal_to_red_occlusion_to_green_and_smoothness_to_alpha() {
    let mut mesh = boxed(Some(orm_texture("wood_orm")));
    mesh.materials[0].occlusion_tex = Some(orm_texture("wood_orm"));
    mesh.materials[0].metallic = 1.0;
    mesh.materials[0].roughness = 1.0;
    let files = unity_metallic_smoothness(&compiled_glb(&mesh)).expect("repack");
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].0, "wood_metallic_smoothness.png");
    // [metal, occlusion, 0, 255 - roughness] for each glTF texel [ao, rough, metal].
    assert_eq!(pixels(&files[0].1), vec![[0, 255, 0, 255], [255, 0, 0, 0], [90, 30, 0, 195], [128, 128, 0, 127]]);
}

#[test]
fn green_is_full_when_no_occlusion_map_uses_the_image() {
    let mut mesh = boxed(Some(orm_texture("wood_orm")));
    mesh.materials[0].metallic = 1.0;
    mesh.materials[0].roughness = 1.0;
    let glb = compiled_glb(&mesh);
    let files = unity_metallic_smoothness(&glb).expect("repack");
    assert_eq!(pixels(&files[0].1), vec![[0, 255, 0, 255], [255, 255, 0, 0], [90, 255, 0, 195], [128, 255, 0, 127]]);
}

#[test]
fn material_factors_scale_metal_and_roughness_as_gltf_does() {
    let mut mesh = boxed(Some(orm_texture("wood_orm")));
    mesh.materials[0].occlusion_tex = Some(orm_texture("wood_orm"));
    mesh.materials[0].metallic = 0.5;
    mesh.materials[0].roughness = 0.5;
    let files = unity_metallic_smoothness(&compiled_glb(&mesh)).expect("repack");
    // Metal is B * 0.5; smoothness is 1 - G * 0.5 / 255.
    assert_eq!(pixels(&files[0].1), vec![[0, 255, 0, 255], [128, 0, 0, 128], [45, 30, 0, 225], [64, 128, 0, 191]]);
}

#[test]
fn two_factor_sets_on_one_image_write_two_files() {
    // Two materials name the same ORM image, with different metallicFactor.
    let doc = json!({
        "scenes": [{ "nodes": [] }], "scene": 0,
        "materials": [
            { "pbrMetallicRoughness": { "metallicRoughnessTexture": { "index": 0 }, "metallicFactor": 1.0, "roughnessFactor": 1.0 } },
            { "pbrMetallicRoughness": { "metallicRoughnessTexture": { "index": 0 }, "metallicFactor": 0.5, "roughnessFactor": 1.0 } }
        ],
        "textures": [{ "source": 0 }],
        "images": [{ "name": "wood_orm", "bufferView": 0, "mimeType": "image/png" }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": orm_png().len() }]
    });
    let files = unity_metallic_smoothness(&glb_with(doc, &orm_png())).expect("repack");
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["wood_metallic_smoothness.png", "wood_metallic_smoothness_2.png"]);
    assert_eq!(pixels(&files[0].1)[1][0], 255);
    assert_eq!(pixels(&files[1].1)[1][0], 128);
}

#[test]
fn a_model_without_a_metallic_roughness_map_writes_nothing() {
    let glb = compiled_glb(&boxed(None));
    assert!(unity_metallic_smoothness(&glb).expect("repack").is_empty());
}

#[test]
fn anything_but_a_glb_is_an_error() {
    assert!(unity_metallic_smoothness(b"not a model").is_err());
}
