//! Texture recipes named in a shot, and shot materials baked into the model (`sculta shot --cook`).
#![cfg(all(feature = "cook", feature = "recipes"))]

use sculta_cine::cook::cook;
use sculta_cine::{load_scene, parse_shot, render_rgb_on};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Vertices per side of the test sheet.
const N: usize = 9;

/// A hilly sheet 2 m wide, drawn by two nodes: one lying, one mirrored, turned and moved. Its
/// vertices follow two joints, it has a morph target, a second set of UVs and vertex colours.
fn sheet() -> Vec<u8> {
    let (mut pos, mut nrm, mut uv, mut lift, mut joints, mut weights, mut colors) = (vec![], vec![], vec![], vec![], vec![], vec![], vec![]);
    for j in 0..N {
        for i in 0..N {
            let (u, v) = (i as f32 / (N - 1) as f32, j as f32 / (N - 1) as f32);
            let (x, z) = (2.0 * u - 1.0, 2.0 * v - 1.0);
            pos.extend([x, 0.15 * (3.0 * x).sin(), z]);
            let slope = 0.45 * (3.0 * x).cos();
            let len = (1.0 + slope * slope).sqrt();
            nrm.extend([-slope / len, 1.0 / len, 0.0]);
            uv.extend([u, v]);
            lift.extend([0.0, u, 0.0]);
            joints.extend([0u8, 1, 0, 0]);
            weights.extend([1.0 - u, u, 0.0, 0.0]);
            colors.extend([1.0, 0.5 + 0.5 * v, 0.5]);
        }
    }
    let mut idx: Vec<u16> = Vec::new();
    for j in 0..N as u16 - 1 {
        for i in 0..N as u16 - 1 {
            let a = j * N as u16 + i;
            idx.extend([a, a + N as u16, a + 1, a + 1, a + N as u16, a + N as u16 + 1]);
        }
    }
    let count = N * N;
    let (mut bin, mut views, mut accessors) = (Vec::new(), Vec::new(), Vec::new());
    let mut add = |bytes: Vec<u8>, ty: u32, count: usize, kind: &str| {
        views.push(json!({"buffer": 0, "byteOffset": bin.len(), "byteLength": bytes.len()}));
        accessors.push(json!({"bufferView": views.len() - 1, "componentType": ty, "count": count, "type": kind}));
        bin.extend(bytes);
        bin.resize(bin.len().next_multiple_of(4), 0);
    };
    let floats = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    add(floats(&pos), 5126, count, "VEC3");
    add(floats(&nrm), 5126, count, "VEC3");
    add(floats(&uv), 5126, count, "VEC2");
    add(floats(&lift), 5126, count, "VEC3");
    add(joints, 5121, count, "VEC4");
    add(floats(&weights), 5126, count, "VEC4");
    add(floats(&colors), 5126, count, "VEC3");
    add(idx.iter().flat_map(|i| i.to_le_bytes()).collect(), 5123, idx.len(), "SCALAR");
    let still: Vec<f32> = (0..2).flat_map(|_| [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]).collect();
    add(floats(&still), 5126, 2, "MAT4");
    add(floats(&[0.0, 1.0]), 5126, 2, "SCALAR");
    add(floats(&[0.0, 0.0, 0.0, 0.0, 0.5, 0.0]), 5126, 2, "VEC3");
    accessors[0]["min"] = json!([-1, -0.15, -1]);
    accessors[0]["max"] = json!([1, 0.15, 1]);
    let bare = |material: u32| json!({"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2, "TEXCOORD_1": 2, "COLOR_0": 6}, "indices": 7, "material": material});
    let mut skinned = bare(0);
    skinned["attributes"]["JOINTS_0"] = json!(4);
    skinned["attributes"]["WEIGHTS_0"] = json!(5);
    skinned["targets"] = json!([{"POSITION": 3}]);
    let gltf = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0, 1, 2, 3, 5]}],
        "nodes": [
            {"name": "lying", "mesh": 0, "extras": {"door": null}},
            {"name": "standing", "mesh": 0, "translation": [2.2, 0.8, 0], "rotation": [0.5, 0.0, 0.0, 0.8660254], "scale": [-0.8, 0.8, 0.8]},
            {"name": "bent", "mesh": 1, "skin": 0, "extras": {"kept": 1}},
            {"name": "hip", "children": [4]}, {"name": "knee"},
            {"name": "other", "mesh": 2, "translation": [0, -4, 0]}],
        "meshes": [{"primitives": [bare(0)]}, {"primitives": [skinned], "weights": [0.0]}, {"primitives": [bare(1)]}],
        "materials": [{"name": "cloth", "pbrMetallicRoughness": {"baseColorFactor": [0.8, 0.8, 0.8, 1], "metallicFactor": 0, "roughnessFactor": 0.7}},
                      {"name": "left alone", "doubleSided": true}],
        "skins": [{"joints": [3, 4], "inverseBindMatrices": 8}],
        "animations": [{"name": "rise", "channels": [{"sampler": 0, "target": {"node": 4, "path": "translation"}}], "samplers": [{"input": 9, "output": 10}]}],
        "accessors": accessors, "bufferViews": views, "buffers": [{"byteLength": bin.len()}]
    });
    let mut text = gltf.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(4), b' ');
    let mut glb = b"glTF".to_vec();
    for n in [2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4E4F_534A] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(&text);
    for n in [bin.len() as u32, 0x004E_4942] {
        glb.extend(n.to_le_bytes());
    }
    glb.extend(bin);
    glb
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sculta_cook_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    std::fs::write(dir.join("sheet.glb"), sheet()).expect("glb");
    dir
}

fn shot_text(glb: &str, materials: &Value) -> String {
    json!({"width": 240, "height": 120, "frames": [1, 1], "models": [{"glb": glb}], "background": [0.2, 0.3, 0.4], "model_maps": true,
        "cameras": [{"start": 1, "lens": 40, "eye": [0.9, -3.6, 3.0], "target": [0.9, 0, 0.3]}],
        "world": {"ambient": [0.2, 0.2, 0.2]}, "samples": 4, "materials": materials,
        "lights": [{"type": "sun", "dir": [-1, 0.6, -0.8], "energy": 3}]})
    .to_string()
}

fn picture(dir: &Path, glb: &str, materials: &Value) -> Vec<u8> {
    let shot = parse_shot(&shot_text(glb, materials), None).expect("shot parses");
    shot.validate().expect("shot is valid");
    render_rgb_on(&shot, &load_scene(&shot, dir).expect("scene loads"), 1, 4)
}

fn cooked(dir: &Path, materials: &Value) -> Result<Vec<sculta_cine::cook::Cooked>, String> {
    let shot = parse_shot(&shot_text("sheet.glb", materials), None).expect("shot parses");
    cook(&shot, dir, &dir.join("out"), 512)
}

/// Peak signal to noise, in decibels.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mean = a.iter().zip(b).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>() / a.len() as f64;
    10.0 * (255.0f64.powi(2) / mean.max(1e-9)).log10()
}

fn gltf(path: &Path) -> (Value, Vec<u8>) {
    let glb = std::fs::read(path).expect("glb");
    let text = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    (serde_json::from_slice(&glb[20..20 + text]).expect("json"), glb[28 + text..].to_vec())
}

fn bumpy() -> Value {
    json!({"cloth": {"procedural": {"space": "world", "scale": 3, "detail_scale": 9, "bump": 0.5, "octaves": 2, "colors": [[0.05, 0.1, 0.3], [0.7, 0.5, 0.2]]}}})
}

#[test]
fn a_cooked_model_looks_as_it_does_in_the_shot() {
    let dir = folder("alike");
    let looks = [
        ("procedural", bumpy()),
        ("tiles", json!({"cloth": {"color": [1, 1, 1], "tiles": [{"from": "brick", "size": 0.8, "texture_size": 256}]}})),
        ("wear", json!({"cloth": {"wear": {"color": [0.3, 0.05, 0.02], "grime": [0.0, 0.9], "streaks": 0.5, "roughness": 1.0}}})),
        ("object space", json!({"cloth": {"procedural": {"scale": 3, "bump": 0, "colors": [[0.1, 0.1, 0.1], [0.6, 0.6, 0.6]]}}})),
    ];
    for (name, look) in looks {
        cooked(&dir, &look).expect(name);
        let (shot, game) = (picture(&dir, "sheet.glb", &look), picture(&dir, "out/sheet.glb", &json!({})));
        let plain = picture(&dir, "sheet.glb", &json!({}));
        let (alike, before) = (psnr(&shot, &game), psnr(&shot, &plain));
        assert!(alike > 27.0 && alike > before + 6.0, "{name}: {alike:.1} dB, untextured {before:.1} dB");
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn holes_and_glow_from_a_textures_folder_are_cooked() {
    let dir = folder("holes");
    std::fs::create_dir_all(dir.join("tex")).expect("folder");
    // Four by four squares: every other one a hole, and one column glowing.
    let image = |name: &str, texel: &dyn Fn(u32, u32) -> [u8; 4]| {
        let mut img = image::RgbaImage::new(64, 64);
        img.enumerate_pixels_mut().for_each(|(x, y, p)| p.0 = texel(x / 16, y / 16));
        img.save(dir.join("tex").join(name)).expect("png");
    };
    image("mesh_cloth_baseColor.png", &|x, y| [200, 60 * y as u8, 40, if (x + y) % 2 == 0 { 255 } else { 0 }]);
    image("mesh_cloth_emissive.png", &|x, _| if x == 2 { [0, 255, 80, 255] } else { [0, 0, 0, 255] });
    let picture = |glb: &str, textures: bool| {
        let mut shot: Value = serde_json::from_str(&shot_text(glb, &json!({}))).expect("json");
        if textures {
            shot["models"][0]["textures"] = json!({"dir": "tex", "emissive": true});
            shot["materials"] = json!({"cloth": {"alpha_mode": "mask", "emissive_strength": 3, "wear": {"color": [0, 0, 0.4], "grime": [0, 0.6]}}});
        }
        let shot = parse_shot(&shot.to_string(), None).expect("shot parses");
        if textures {
            cook(&shot, &dir, &dir.join("out"), 1024).expect("cooks");
        }
        render_rgb_on(&shot, &load_scene(&shot, &dir).expect("scene loads"), 1, 4)
    };
    let alike = psnr(&picture("sheet.glb", true), &picture("out/sheet.glb", false));
    assert!(alike > 25.0, "{alike:.1} dB");
    let (new, _) = gltf(&dir.join("out/sheet.glb"));
    assert_eq!((&new["materials"][0]["alphaMode"], &new["materials"][0]["alphaCutoff"]), (&json!("MASK"), &json!(0.5)));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn bumps_of_a_cooked_model_lean_the_way_the_shots_do() {
    // The same model with its bumps left out, or turned round, is further from the shot.
    let dir = folder("bumps");
    let look = json!({"cloth": {"procedural": {"space": "world", "scale": 3, "detail_scale": 6, "bump": 1.0, "octaves": 1}}});
    cooked(&dir, &look).expect("cooks");
    let shot = picture(&dir, "sheet.glb", &look);
    let right = psnr(&shot, &picture(&dir, "out/sheet.glb", &json!({})));
    let (mut json, bin) = gltf(&dir.join("out/sheet.glb"));
    let mut write = |scale: f32| {
        json["materials"][0]["normalTexture"]["scale"] = json!(scale);
        let mut text = json.to_string().into_bytes();
        text.resize(text.len().next_multiple_of(4), b' ');
        let mut glb = b"glTF".to_vec();
        for n in [2, (28 + text.len() + bin.len()) as u32, text.len() as u32, 0x4E4F_534A] {
            glb.extend(n.to_le_bytes());
        }
        glb.extend(&text);
        glb.extend((bin.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&bin);
        std::fs::write(dir.join("out/turned.glb"), glb).expect("glb");
        psnr(&shot, &picture(&dir, "out/turned.glb", &json!({})))
    };
    let (flat, turned) = (write(0.0), write(-1.0));
    assert!(right > flat + 6.0 && flat > turned, "{right:.1} dB, flat {flat:.1} dB, turned round {turned:.1} dB");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn cooking_keeps_nodes_skins_clips_and_other_materials() {
    let dir = folder("keeps");
    let made = cooked(&dir, &bumpy()).expect("cooks");
    assert_eq!((made.len(), made[0].materials.len(), made[0].notes.len()), (1, 1, 0));
    let ((old, _), (new, bin)) = (gltf(&dir.join("sheet.glb")), gltf(&dir.join("out/sheet.glb")));
    for (a, b) in old["nodes"].as_array().expect("nodes").iter().zip(new["nodes"].as_array().expect("nodes")) {
        let (mut a, mut b) = (a.clone(), b.clone());
        (a["mesh"], b["mesh"]) = (json!(0), json!(0));
        assert_eq!(a, b);
    }
    assert_eq!(new["materials"][1], old["materials"][1]);
    assert_eq!(new["animations"][0]["name"], "rise");
    // The two nodes that shared a mesh lie in different places of the image.
    assert_ne!(new["nodes"][0]["mesh"], new["nodes"][1]["mesh"]);
    // Nothing is left over, and every number points at something.
    let len = |kind: &str| new[kind].as_array().map_or(0, Vec::len);
    let views: std::collections::BTreeSet<u64> =
        ["accessors", "images"].iter().flat_map(|k| new[k].as_array().expect("list")).map(|a| a["bufferView"].as_u64().expect("view")).collect();
    assert_eq!(views.len(), len("bufferViews"));
    assert_eq!((len("meshes"), len("textures"), len("samplers")), (4, 3, 1));

    // Every vertex is still tied to the joints it was tied to, by the place it has.
    let read = |a: &Value, per: usize| -> Vec<Vec<f32>> {
        let a = &new["accessors"][a.as_u64().expect("accessor") as usize];
        let at = new["bufferViews"][a["bufferView"].as_u64().expect("view") as usize]["byteOffset"].as_u64().expect("offset") as usize;
        let count = a["count"].as_u64().expect("count") as usize;
        let whole = a["componentType"] == 5121;
        let one = |i: usize| if whole { f32::from(bin[at + i]) } else { f32::from_le_bytes([0, 1, 2, 3].map(|k| bin[at + 4 * i + k])) };
        (0..count).map(|v| (0..per).map(|c| one(v * per + c)).collect()).collect()
    };
    let bent = &new["meshes"][new["nodes"][2]["mesh"].as_u64().expect("mesh") as usize]["primitives"][0];
    let at = &bent["attributes"];
    assert!(at["COLOR_0"].is_null() && at["TEXCOORD_1"].is_u64(), "{at}");
    let (pos, joints, weights) = (read(&at["POSITION"], 3), read(&at["JOINTS_0"], 4), read(&at["WEIGHTS_0"], 4));
    let lift = read(&bent["targets"][0]["POSITION"], 3);
    for i in 0..pos.len() {
        let u = 0.5 * (pos[i][0] + 1.0);
        assert_eq!(joints[i], [0.0, 1.0, 0.0, 0.0]);
        assert!((weights[i][1] - u).abs() < 1e-5 && (lift[i][1] - u).abs() < 1e-5, "{i}: {u} {:?} {:?}", weights[i], lift[i]);
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_displaced_part_is_cooked_in_its_new_shape_and_a_skinned_one_is_refused() {
    let dir = folder("displaced");
    let look = json!({"left alone": {"procedural": {"displace": 0.3, "colors": [[0.1, 0.1, 0.1], [0.6, 0.6, 0.6]]}}});
    cooked(&dir, &look).expect("cooks");
    let (new, _) = gltf(&dir.join("out/sheet.glb"));
    let mesh = &new["meshes"][new["nodes"][5]["mesh"].as_u64().expect("mesh") as usize]["primitives"][0];
    let count = |a: &Value| new["accessors"][a.as_u64().expect("accessor") as usize]["count"].as_u64().expect("count") as usize;
    assert_eq!(count(&mesh["indices"]), 16 * 6 * (N - 1) * (N - 1));
    // It stays where its node puts it: 4 m down, which its own corners know nothing of.
    let high = &new["accessors"][mesh["attributes"]["POSITION"].as_u64().expect("accessor") as usize]["max"][1];
    assert!(high.as_f64().expect("max").abs() < 1.0, "{high}");
    let err = cooked(&dir, &json!({"cloth": {"procedural": {"displace": 0.3}}})).err().expect("a skin cannot be displaced");
    assert!(err.contains("part bent") && err.contains("skin"), "{err}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn plain_changes_go_into_the_material_without_images() {
    let dir = folder("plain");
    cooked(&dir, &json!({"cloth": {"color": [1, 0, 0], "roughness": 0.25, "emissive": [2, 1, 0], "transmission": 0.5}})).expect("cooks");
    let (new, _) = gltf(&dir.join("out/sheet.glb"));
    let m = &new["materials"][0];
    assert_eq!(m["pbrMetallicRoughness"]["baseColorFactor"], json!([1.0, 0.0, 0.0, 1.0]));
    assert_eq!(m["pbrMetallicRoughness"]["roughnessFactor"], json!(0.25));
    assert_eq!((&m["emissiveFactor"], &m["extensions"]["KHR_materials_emissive_strength"]["emissiveStrength"]), (&json!([1.0, 0.5, 0.0]), &json!(2.0)));
    assert_eq!(new["extensionsUsed"], json!(["KHR_materials_emissive_strength", "KHR_materials_transmission"]));
    assert!(new["images"].is_null() && new["nodes"][0]["mesh"] == new["nodes"][1]["mesh"]);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_model_is_never_cooked_over_itself() {
    let dir = folder("itself");
    let shot = parse_shot(&shot_text("sheet.glb", &bumpy()), None).expect("shot parses");
    let err = cook(&shot, &dir, &dir, 512).err().expect("the model would be lost");
    assert!(err.contains("another folder"), "{err}");
    assert_eq!(std::fs::read(dir.join("sheet.glb")).expect("glb"), sheet());
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn shots_use_the_recipes_scripts_do() {
    let dir = folder("recipes");
    let tiled = |tile: Value| picture(&dir, "sheet.glb", &json!({"cloth": {"color": [1, 1, 1], "tiles": [tile]}}));
    let wood = tiled(json!({"from": "wood", "texture_size": 256}));
    assert_ne!(wood, tiled(json!({"from": "stone", "texture_size": 256})));
    assert_ne!(wood, tiled(json!({"from": "wood", "texture_size": 256, "seed": 3})));
    // Left out, the size is the one the recipe states.
    let mut made = sculta_core::Material::default();
    let what = sculta_core::map_files::TextureUse { source: "wood", size: Some(256), ..Default::default() };
    sculta_core::Scene::new().texture_material(&mut made, &what).expect("wood is built in");
    let meters = made.tile.expect("a size")[0];
    assert_eq!(wood, tiled(json!({"from": "wood", "texture_size": 256, "size": meters})));
    // One image does too, and a folder with the name of a surface still means the folder.
    std::fs::write(dir.join("one.png"), &made.base_color_tex.expect("a colour").data).expect("png");
    assert_ne!(tiled(json!({"from": "one.png"})), wood);
    std::fs::create_dir_all(dir.join("wood")).expect("folder");
    let shot = parse_shot(&shot_text("sheet.glb", &json!({"cloth": {"tiles": [{"from": "wood"}]}})), None).expect("shot parses");
    let err = load_scene(&shot, &dir).err().expect("an empty folder");
    assert!(err.contains("no images named like"), "{err}");
    std::fs::remove_dir_all(dir).ok();
}
