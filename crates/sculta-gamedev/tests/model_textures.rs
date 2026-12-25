//! `compile` keeps the UVs and images a model came with.
use sculta_core::import::read_glb_bytes;
use sculta_core::mesh::Texture;
use sculta_core::uv::unwrap_lscm;
use sculta_core::{export::write_glb_bytes, primitives::make_box, Material, PolyMesh, Scene};
use sculta_gamedev::{compile_game_mesh, compile_game_scene, CompileOptions, GameEngine, TextureSet, Uv0Mode};
use serde_json::Value;

fn image(name: &str) -> Texture {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend_from_slice(name.as_bytes());
    Texture { name: name.into(), mime: "image/png", data: data.into(), sampler: [9728, 9728, 33071, 33071], alpha: Default::default() }
}

fn unwrapped_box() -> PolyMesh {
    let mut m = make_box(2.0, 2.0, 2.0, 0);
    unwrap_lscm(&mut m, 40.0, 0.02).expect("unwrap");
    m.materials = vec![Material { name: "wood".into(), ..Material::default() }];
    m
}

fn painted_box() -> PolyMesh {
    let mut m = unwrapped_box();
    let mat = &mut m.materials[0];
    mat.base_color_tex = Some(image("paint"));
    mat.normal_tex = Some(image("bumps"));
    mat.metallic_roughness_tex = Some(image("orm"));
    mat.occlusion_tex = Some(image("orm"));
    mat.emissive_tex = Some(image("glow"));
    mat.emissive = [1.0; 3];
    m
}

fn options() -> CompileOptions {
    CompileOptions::for_engine(GameEngine::Godot, "prop")
}

fn json(glb: &[u8]) -> Value {
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    serde_json::from_slice(&glb[20..20 + len]).expect("glTF JSON")
}

/// Sorted UVs of the visual mesh, rounded so the two writers can be compared.
fn uvs(mesh: &PolyMesh) -> Vec<[i64; 2]> {
    let mut all: Vec<_> = mesh.faces.iter().flat_map(|f| &f.uvs).map(|uv| uv.map(|c| (f64::from(c) * 1e4).round() as i64)).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The compiled model read back, without its collider and LODs.
fn compiled(mesh: &PolyMesh, opts: &CompileOptions) -> (Value, PolyMesh) {
    let opts = CompileOptions { collider: None, lod_ratios: Vec::new(), ..opts.clone() };
    let glb = compile_game_mesh(mesh, &opts).expect("compile").glb;
    (json(&glb), read_glb_bytes(&glb).expect("read back"))
}

#[test]
fn compile_keeps_authored_uvs_unless_box_uv_is_asked_for() {
    let mesh = unwrapped_box();
    let set = TextureSet { material: "wood".into(), base_color: Some(image("x").data.to_vec()), ..TextureSet::default() };
    let kept = CompileOptions { texture_sets: vec![set], ..options() };
    assert_eq!(uvs(&compiled(&mesh, &kept).1), uvs(&mesh), "a painted texture set needs the unwrap it was painted on");
    let boxed = CompileOptions { box_uv_meters: Some(1.0), ..kept };
    assert_ne!(uvs(&compiled(&mesh, &boxed).1), uvs(&mesh));
}

#[test]
fn faces_without_uvs_are_still_box_projected() {
    let plain = make_box(2.0, 2.0, 2.0, 0);
    let one_metre = CompileOptions { box_uv_meters: Some(1.0), ..options() };
    let want = uvs(&compiled(&plain, &one_metre).1);
    assert_eq!(uvs(&compiled(&plain, &options()).1), want);

    // One face without UVs does not cost the others theirs.
    let mut mixed = unwrapped_box();
    mixed.faces[0].uvs.clear();
    let authored = uvs(&mixed);
    let got = uvs(&compiled(&mixed, &options()).1);
    assert!(authored.iter().all(|uv| got.contains(uv)));
}

#[test]
fn compile_keeps_every_image_of_the_model() {
    let source = write_glb_bytes(&painted_box(), true).expect("export");
    let loaded = read_glb_bytes(&source).expect("import");
    let (doc, back) = compiled(&loaded, &options());
    let images: Vec<_> = doc["images"].as_array().expect("images").iter().map(|i| i["name"].as_str().unwrap_or("")).collect();
    assert_eq!(images.len(), 4, "the shared ORM image is written once: {images:?}");
    let mat = back.materials.iter().find(|m| m.name == "wood").expect("wood");
    let names = mat.images().map(|t| t.map(|t| (t.name.clone(), t.data.to_vec(), t.sampler)));
    let want = painted_box().materials[0].images().map(|t| t.map(|t| (t.name.clone(), t.data.to_vec(), t.sampler)));
    assert_eq!(names, want);
    assert_eq!(uvs(&back), uvs(&loaded));
}

#[test]
fn a_texture_set_replaces_the_models_own_image() {
    let set = TextureSet { material: "wood".into(), base_color: Some(image("new").data.to_vec()), ..TextureSet::default() };
    let (_, back) = compiled(&painted_box(), &CompileOptions { texture_sets: vec![set], ..options() });
    let mat = back.materials.iter().find(|m| m.name == "wood").expect("wood");
    assert_eq!(mat.base_color_tex.as_ref().map(|t| t.data.to_vec()), Some(image("new").data.to_vec()));
    assert_eq!(mat.normal_tex.as_ref().map(|t| t.data.to_vec()), Some(image("bumps").data.to_vec()));
}

#[test]
fn parts_with_the_same_material_values_keep_their_own_images() {
    let mut scene = Scene::new();
    for name in ["left", "right"] {
        let mut m = unwrapped_box();
        m.materials[0].base_color_tex = Some(image(name));
        scene.set_part(name, m).expect("part");
    }
    let glb = compile_game_scene(&scene, &options()).expect("compile").glb;
    assert_eq!(json(&glb)["images"].as_array().map(Vec::len), Some(2));
}

#[test]
fn other_uv_modes_still_replace_the_uvs() {
    let opts = CompileOptions { uv0_mode: Uv0Mode::Atlas, ..options() };
    let (_, back) = compiled(&unwrapped_box(), &opts);
    assert!(back.faces.iter().all(|f| f.uvs.len() == f.verts.len()));
}

#[test]
fn texture_folder_accepts_the_gltf_orm_name() {
    let dir = std::env::temp_dir().join(format!("sculta_orm_name_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    std::fs::write(dir.join("mesh_wood_OcclusionRoughnessMetallic.png"), image("orm").data).expect("write");
    let set = TextureSet::from_dir("wood", &dir);
    std::fs::remove_dir_all(&dir).expect("clean up");
    assert_eq!(set.expect("set").orm.as_deref(), Some(&*image("orm").data));
}

#[test]
fn a_folder_may_hold_the_maps_of_several_materials() {
    let dir = std::env::temp_dir().join(format!("sculta_shared_maps_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    let write = |name: &str| std::fs::write(dir.join(name), image(name).data).expect("write");
    for name in ["mesh_wood_albedo.png", "mesh_dark_wood_albedo.png", "mesh_dark_wood_normal.png", "Metal_01_baseColor.png"] {
        write(name);
    }
    let set = |material: &str| TextureSet::from_dir(material, &dir);
    let is = |map: &Option<Vec<u8>>, name: &str| assert_eq!(map.as_deref(), Some(&*image(name).data), "{name}");
    let wood = set("wood").expect("wood");
    is(&wood.base_color, "mesh_wood_albedo.png");
    assert!(wood.normal.is_none(), "the normal map is dark_wood's");
    let dark = set("dark_wood").expect("dark_wood");
    is(&dark.base_color, "mesh_dark_wood_albedo.png");
    is(&dark.normal, "mesh_dark_wood_normal.png");
    is(&set("Metal 01").expect("metal").base_color, "Metal_01_baseColor.png");

    let unknown = set("stone").expect_err("no such material");
    assert!(unknown.contains("mesh_dark_wood, mesh_wood, metal_01"), "{unknown}");
    write("wood_basecolor.png");
    let twice = set("wood").expect_err("two colour maps");
    assert!(twice.contains("more than one basecolor.png file for 'wood'"), "{twice}");
    std::fs::remove_dir_all(&dir).expect("clean up");
}

fn floats<const N: usize>(doc: &Value, bin: &[u8], accessor: &Value) -> Vec<[f32; N]> {
    let acc = &doc["accessors"][accessor.as_u64().expect("accessor") as usize];
    assert_eq!(acc["componentType"], 5126);
    let view = &doc["bufferViews"][acc["bufferView"].as_u64().expect("view") as usize];
    let at = |v: &Value| v["byteOffset"].as_u64().unwrap_or(0) as usize;
    let stride = view["byteStride"].as_u64().map_or(N * 4, |s| s as usize);
    (0..acc["count"].as_u64().expect("count") as usize)
        .map(|i| std::array::from_fn(|k| {
            let o = at(view) + at(acc) + i * stride + k * 4;
            f32::from_le_bytes([bin[o], bin[o + 1], bin[o + 2], bin[o + 3]])
        }))
        .collect()
}

fn indices(doc: &Value, bin: &[u8], accessor: &Value) -> Vec<usize> {
    let acc = &doc["accessors"][accessor.as_u64().expect("accessor") as usize];
    let view = &doc["bufferViews"][acc["bufferView"].as_u64().expect("view") as usize];
    let start = view["byteOffset"].as_u64().unwrap_or(0) as usize + acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let size = if acc["componentType"] == 5123 { 2 } else { 4 };
    (0..acc["count"].as_u64().expect("count") as usize)
        .map(|i| (0..size).rev().fold(0, |n, k| n << 8 | bin[start + i * size + k] as usize))
        .collect()
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// glTF normal maps are +Y up, so `cross(normal, tangent) * w` has to point up the image: against
/// growing V. Blender's exporter and MikkTSpace on flipped V agree.
fn assert_bitangents_point_up_the_image(glb: &[u8]) {
    let doc = json(glb);
    let json_len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    let bin = &glb[28 + json_len..];
    let prim = &doc["meshes"][0]["primitives"][0];
    let attrs = &prim["attributes"];
    let pos = floats::<3>(&doc, bin, &attrs["POSITION"]);
    let nrm = floats::<3>(&doc, bin, &attrs["NORMAL"]);
    let tan = floats::<4>(&doc, bin, &attrs["TANGENT"]);
    let uv = floats::<2>(&doc, bin, &attrs["TEXCOORD_0"]);
    let idx = indices(&doc, bin, &prim["indices"]);
    let mut checked = 0;
    for t in idx.as_chunks::<3>().0 {
        let edge = |i: usize| -> [f32; 3] { std::array::from_fn(|k| pos[t[i]][k] - pos[t[0]][k]) };
        let step = |i: usize| -> [f32; 2] { std::array::from_fn(|k| uv[t[i]][k] - uv[t[0]][k]) };
        let (e1, e2, d1, d2) = (edge(1), edge(2), step(1), step(2));
        let det = d1[0] * d2[1] - d2[0] * d1[1];
        if det.abs() < 1e-9 {
            continue;
        }
        let along = |a: f32, b: f32| -> [f32; 3] { std::array::from_fn(|k| (a * e1[k] + b * e2[k]) / det) };
        let (du, dv) = (along(d2[1], -d1[1]), along(-d2[0], d1[0]));
        for &c in t {
            let tangent = [tan[c][0], tan[c][1], tan[c][2]];
            assert!(dot(tangent, du) > 0.0, "the tangent runs along U");
            assert!(dot(cross(nrm[c], tangent), dv) * tan[c][3] < 0.0, "the bitangent points up the image");
        }
        checked += 1;
    }
    assert_eq!(checked, 12, "every triangle of the box");
}

#[test]
fn tangents_suit_gltf_normal_maps_in_both_exporters() {
    let plain = unwrapped_box();
    let mut mirrored = unwrapped_box();
    mirrored.faces.iter_mut().flat_map(|f| &mut f.uvs).for_each(|uv| uv[0] = 1.0 - uv[0]);
    let opts = CompileOptions { collider: None, lod_ratios: Vec::new(), ..options() };
    for mesh in [plain, mirrored] {
        assert_bitangents_point_up_the_image(&write_glb_bytes(&mesh, true).expect("export"));
        assert_bitangents_point_up_the_image(&compile_game_mesh(&mesh, &opts).expect("compile").glb);
    }
}

#[test]
fn a_baked_normal_map_leans_the_way_the_detail_does() {
    // A flat box, and the same box with its top tilted: the top's normal leans to -X and -Y.
    let low = make_box(2.0, 2.0, 0.5, 0);
    let mut high = low.clone();
    let top = low.verts.iter().map(|v| v.z).fold(f64::MIN, f64::max);
    for v in high.verts.iter_mut().filter(|v| v.z > top - 1e-6) {
        v.z += 0.05 * v.x + 0.1 * v.y;
    }
    // Only the top face has room in the image, with its left at -X and its upper edge at +Y.
    let uvs: Vec<Vec<[f32; 2]>> = low.faces.iter().map(|f| {
        let flat = f.verts.iter().all(|&v| low.verts[v].z > top - 1e-6);
        f.verts.iter().map(|&v| {
            let p = low.verts[v];
            if flat { [(p.x * 0.5 + 0.5) as f32, (0.5 - p.y * 0.5) as f32] } else { [0.0; 2] }
        }).collect()
    }).collect();
    let png = sculta_gamedev::bake_pbr_maps(&low, &uvs, &high, 64).expect("bake").normal_png;
    let image = image::load_from_memory(&png).expect("PNG").to_rgb8();
    let [r, g, b] = image.get_pixel(32, 32).0.map(|c| f64::from(c) / 127.5 - 1.0);
    assert!((r + 0.05).abs() < 0.02 && (g + 0.1).abs() < 0.02 && b > 0.9, "red leans right, green up the image: {r} {g} {b}");
}

#[test]
fn box_projected_walls_show_the_image_upright_and_unmirrored() {
    // Seen from outside, U grows to the right and glTF's V grows downwards.
    for box_uv_meters in [None, Some(0.5)] {
        let opts = CompileOptions { collider: None, box_uv_meters, ..options() };
        let glb = compile_game_mesh(&make_box(2.0, 2.0, 2.0, 0), &opts).expect("compile").glb;
        let doc = json(&glb);
        let json_len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
        let bin = &glb[28 + json_len..];
        let prim = &doc["meshes"][0]["primitives"][0];
        let pos = floats::<3>(&doc, bin, &prim["attributes"]["POSITION"]);
        let nrm = floats::<3>(&doc, bin, &prim["attributes"]["NORMAL"]);
        let uv = floats::<2>(&doc, bin, &prim["attributes"]["TEXCOORD_0"]);
        let mut walls = 0;
        for t in indices(&doc, bin, &prim["indices"]).as_chunks::<3>().0 {
            let n = nrm[t[0]];
            if n[1].abs() > 0.5 {
                continue;
            }
            let right = cross([0.0, 1.0, 0.0], n);
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                let step: [f32; 3] = std::array::from_fn(|k| pos[t[b]][k] - pos[t[a]][k]);
                let [du, dv]: [f32; 2] = std::array::from_fn(|k| (uv[t[b]][k] - uv[t[a]][k]) * box_uv_meters.unwrap_or(1.0) as f32);
                assert!((dv + step[1]).abs() < 1e-4, "V runs down the wall");
                assert!((du - dot(step, right)).abs() < 1e-4, "U runs right");
            }
            walls += 1;
        }
        assert_eq!(walls, 8);
    }
}
