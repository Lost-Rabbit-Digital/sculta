//! What a low-poly script must keep on its way into a game: copies, markers, LODs and its own unit.
#![allow(clippy::unwrap_used, reason = "tests")]

use sculta_gamedev::{
    audit_game_path_or_inline, batch_compile_paths, compile_game_scene, generate_godot_tscn, load_game_bytes, mcp, split_kit_scene, BatchOptions, CompileOptions,
    CompiledGameAsset, GameEngine, GameQaReport, LoadedGameInput, QaOptions, SplitKitOptions,
};
use serde_json::{json, Value};

const YARD: &str = "style(\"village\")\nbase = kit([chunk((4,4,0.4), wobble=0, chips=0)])\n_c = chunk((0.4,0.6,0.4))\n\
    rock = inst(_c, at=[(0,0,0.35),(1,0,0.35),(-1,0.5,0.35)], rot=[(0,0,0),(0,0,90),(0,0,0)], scale=[(1,1,1),(1,1,1),(2,2,2)], name=\"rock\")\n\
    marker(\"spawn\", at=(0.5,1,2), rot=(0,0,90))";
const HINGED: &str = "units(\"cm\")\nstyle(\"village\")\nbox = kit([chunk((40,40,40))])\nlid = kit([chunk((40,40,8), at=(0,0,22))]) | pivot((0,20,20))";
const LOOSE: &str = "style(\"village\")\na = kit([chunk((1,1,1)), chunk((1,1,1), at=(3,0,0))])";

fn scene(src: &str) -> sculta_core::Scene {
    match load_game_bytes(src.as_bytes(), "sculta").expect("script") {
        LoadedGameInput::Scene(s) => *s,
        LoadedGameInput::Mesh(_) => panic!("expected a scene"),
    }
}

fn lowpoly() -> CompileOptions {
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "yard").lowpoly();
    opts.collider = None;
    opts
}

fn compile(src: &str, opts: &CompileOptions) -> (CompiledGameAsset, Value) {
    let out = compile_game_scene(&scene(src), opts).expect("compile");
    let len = u32::from_le_bytes(out.glb[12..16].try_into().unwrap()) as usize;
    let gltf = serde_json::from_slice(&out.glb[20..20 + len]).unwrap();
    (out, gltf)
}

fn node<'a>(gltf: &'a Value, name: &str) -> &'a Value {
    gltf["nodes"].as_array().unwrap().iter().find(|n| n["name"] == name).unwrap_or_else(|| panic!("no node {name}"))
}

fn numbers(v: &Value) -> Vec<f64> {
    v.as_array().unwrap().iter().map(|n| n.as_f64().unwrap()).collect()
}

/// World bounds of the written file, read back.
fn bounds(glb: &[u8]) -> [[f64; 3]; 2] {
    let parts = sculta_core::import::read_glb_parts(glb, None).expect("read back");
    let mut out = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
    for v in parts.iter().flat_map(|(_, m)| &m.verts) {
        for (k, c) in v.to_array().into_iter().enumerate() {
            out[0][k] = out[0][k].min(c);
            out[1][k] = out[1][k].max(c);
        }
    }
    out
}

fn assert_near(a: &[f64], b: &[f64]) {
    assert!(a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-4), "{a:?} is not {b:?}");
}

#[test]
fn copies_are_in_the_merged_mesh() {
    let mut opts = CompileOptions::for_engine(GameEngine::Godot, "yard");
    let one = compile("style(\"village\")\nrock = chunk((0.4,0.6,0.4))", &opts).0.report.lod0_triangles;
    opts.collider = None;
    let (asset, _) = compile(YARD, &opts);
    assert_eq!(asset.report.lod0_triangles, 4 * one, "the base is a chunk as well");
}

#[test]
fn copies_are_nodes_that_share_a_mesh_and_stand_where_the_script_put_them() {
    let (parts, gltf) = compile(YARD, &lowpoly());
    let mesh = |name: &str| node(&gltf, name)["mesh"].as_u64().unwrap();
    assert_eq!(mesh("rock_0"), mesh("rock_1"));
    assert_eq!(mesh("rock_0"), mesh("rock_2"));
    assert_ne!(mesh("rock_0"), mesh("base"));
    assert_eq!(parts.report.draw_calls_lod0, 4);
    assert_near(&numbers(&node(&gltf, "rock_2")["scale"]), &[2.0; 3]);

    let mut merged = lowpoly();
    merged.separate_parts = false;
    let (merged, _) = compile(YARD, &merged);
    let (a, b) = (bounds(&parts.glb), bounds(&merged.glb));
    assert_near(&a.concat(), &b.concat());
}

#[test]
fn mirrored_copies_keep_their_place() {
    use sculta_core::{instancing::Trs, math::Vec3};
    let mut s = scene("style(\"village\")\nbase = kit([chunk((4,4,0.4))])");
    let proto = scene("c = chunk((0.4,0.6,0.4), at=(3,0,0))").get_part("c").unwrap().as_ref().clone();
    let mirrored = Trs { scale: [-1.0, 1.0, 1.0], ..Trs::from_translation(Vec3::new(0.0, 0.0, 1.0)) };
    s.add_instances("r", proto, vec![Trs::IDENTITY, mirrored], None).unwrap();
    let mut merged = lowpoly();
    merged.separate_parts = false;
    let [a, b] = [lowpoly(), merged].map(|opts| bounds(&compile_game_scene(&s, &opts).unwrap().glb).concat());
    assert_near(&a, &b);
}

#[test]
fn copies_with_baked_shading_have_their_own_meshes() {
    let mut opts = lowpoly();
    opts.bake_vcolor = Some(sculta_gamedev::BakeOptions::default());
    let (_, gltf) = compile(YARD, &opts);
    assert_ne!(node(&gltf, "rock_0")["mesh"], node(&gltf, "rock_1")["mesh"]);
}

#[test]
fn markers_become_nodes_with_place_and_turn() {
    for mut opts in [lowpoly(), CompileOptions::for_engine(GameEngine::Unity, "yard")] {
        opts.collider = None;
        opts.pivot = sculta_gamedev::PivotMode::Keep;
        opts.scale = 2.0;
        let (asset, gltf) = compile(YARD, &opts);
        let spawn = node(&gltf, "spawn");
        assert_near(&numbers(&spawn["translation"]), &[1.0, 4.0, -2.0]);
        let half = std::f64::consts::FRAC_1_SQRT_2;
        assert_near(&numbers(&spawn["rotation"]), &[0.0, half, 0.0, half]);
        assert_eq!(asset.report.marker_names, ["spawn"]);
    }
}

#[test]
fn moving_parts_hold_their_own_lods() {
    let mut opts = lowpoly();
    opts.lod_ratios = vec![0.5, 0.25];
    let (asset, gltf) = compile(HINGED, &opts);
    let lid = node(&gltf, "lid");
    assert!(lid.get("mesh").is_none());
    let levels: Vec<&Value> = lid["children"].as_array().unwrap().iter().map(|i| &gltf["nodes"][i.as_u64().unwrap() as usize]).collect();
    assert_eq!(levels.iter().map(|n| n["name"].as_str().unwrap()).collect::<Vec<_>>(), ["lid_LOD0", "lid_LOD1", "lid_LOD2"]);
    assert!(levels.iter().all(|n| n.get("translation").is_none()), "the holder carries the hinge");

    let mut plain = lowpoly();
    plain.lod_ratios.clear();
    assert_eq!(lid["translation"], node(&compile(HINGED, &plain).1, "lid")["translation"]);

    let tris: Vec<usize> = asset.report.lods.iter().map(|l| l.triangle_count).collect();
    assert!(tris[0] > tris[1] && tris[1] > tris[2], "{tris:?}");
    let tscn = generate_godot_tscn("yard", "x.glb", &[], &[], &asset.report);
    for (name, parent) in [("lid_LOD0", "lid"), ("box_LOD2", "box")] {
        assert!(tscn.contains(&format!("[node name=\"{name}\" parent=\"Visual/yard_root/{parent}\"]")), "{tscn}");
    }
}

#[test]
fn copies_share_their_lods_too() {
    let mut opts = lowpoly();
    opts.lod_ratios = vec![0.5];
    let (_, gltf) = compile(YARD, &opts);
    let nodes = gltf["nodes"].as_array().unwrap();
    let of = |name: &str| nodes.iter().filter(|n| n["name"] == name).map(|n| n["mesh"].clone()).collect::<Vec<_>>();
    assert_eq!(of("rock_0_LOD1"), of("rock_2_LOD1"));
    assert_ne!(of("rock_0_LOD0"), of("rock_0_LOD1"));
    assert_eq!(gltf["meshes"].as_array().unwrap().len(), 4);
}

#[test]
fn lowpoly_writes_metres_unless_a_scale_is_given() {
    let height = |opts: &CompileOptions| {
        let b = bounds(&compile(HINGED, opts).0.glb);
        b[1][2] - b[0][2]
    };
    assert!((0.4..0.5).contains(&height(&lowpoly())));
    let mut opts = lowpoly();
    opts.scale = 0.1;
    assert!((4.0..5.0).contains(&height(&opts)));
}

#[test]
fn split_and_batch_take_the_lowpoly_settings() {
    let dir = std::env::temp_dir().join(format!("sculta_lowpoly_export_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut template = lowpoly();
    template.refuse_loose = true;
    let split = |src: &str| {
        let opts = SplitKitOptions { compile_template: template.clone(), jobs: 1, emit_tscn: false, emit_manifest: false };
        split_kit_scene(&scene(src), &dir, &opts)
    };
    let names: Vec<String> = split(YARD).unwrap().parts.into_iter().map(|p| p.part_name).collect();
    assert_eq!(names, ["base", "rock"], "one tile for the copied piece");
    split(HINGED).unwrap();
    let b = bounds(&std::fs::read(dir.join("box.glb")).unwrap());
    assert!(b[1][2] < 0.5, "metres: {b:?}");
    assert!(split(LOOSE).unwrap_err().to_string().contains("--allow-loose"));

    let inputs: Vec<_> = [("hinged", HINGED), ("loose", LOOSE)]
        .map(|(name, src)| {
            let path = dir.join(format!("{name}.sculta"));
            std::fs::write(&path, src).unwrap();
            path
        })
        .to_vec();
    let opts = BatchOptions { compile_template: template, jobs: 1, emit_tscn: false, emit_manifest: false, run_qa: true };
    let report = batch_compile_paths(&inputs, &dir, &opts).unwrap();
    assert!(report.items[0].ok && report.items[0].qa_passed == Some(true), "{report:?}");
    assert!(report.items[1].error.as_ref().unwrap().contains("touches nothing"), "{report:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn mcp_compile(args: Value) -> Value {
    mcp::handle_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "gamedev_compile", "arguments": args}})).unwrap()
}

#[test]
fn mcp_takes_lowpoly() {
    let out = std::env::temp_dir().join(format!("sculta_lowpoly_mcp_{}.glb", std::process::id()));
    let reply = mcp_compile(json!({"input": HINGED, "out": out, "lowpoly": true}));
    let report: Value = serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(report["report"]["model_scale"], 0.01);
    assert_eq!(report["report"]["material_count"], 1);
    assert_eq!(report["report"]["parts"].as_array().unwrap().len(), 2);
    std::fs::remove_file(&out).unwrap();

    let refused = mcp_compile(json!({"input": LOOSE, "out": out, "lowpoly": true}));
    assert!(refused.to_string().contains("touches nothing") && !out.exists(), "{refused}");
    mcp_compile(json!({"input": LOOSE, "out": out, "lowpoly": true, "allow_loose": true}));
    std::fs::remove_file(&out).unwrap();
}

#[test]
fn check_reads_the_scripts_unit_and_counts_what_compile_writes() {
    let check = |src: &str, lowpoly: bool| -> GameQaReport {
        let mut opts = QaOptions::for_engine(GameEngine::Godot);
        opts.lowpoly = lowpoly;
        audit_game_path_or_inline(src, &opts).unwrap()
    };
    let hint = |r: &GameQaReport, id: &str| r.checks.iter().find(|c| c.id == id).unwrap().hint.clone();
    let cm = check(HINGED, false);
    assert!((0.4..0.5).contains(&cm.stats.bbox_size[2]), "{:?}", cm.stats.bbox_size);
    assert!(hint(&cm, "scale_sanity").unwrap().contains("--scale 0.01"));
    assert_eq!(hint(&check(HINGED, true), "scale_sanity"), None);

    let many = "style(\"village\")\na = kit([chunk((1,1,1), mat=\"wood\", at=(0,0,0)), chunk((1,1,1), mat=\"stone\", at=(0.8,0,0)), \
        chunk((1,1,1), mat=\"iron\", at=(1.6,0,0)), chunk((1,1,1), mat=\"leaf\", at=(2.4,0,0)), chunk((1,1,1), mat=\"roof\", at=(3.2,0,0))])";
    let plain = check(many, false);
    assert!(plain.stats.draw_calls == 5 && !plain.passed && hint(&plain, "draw_calls").unwrap().contains("--lowpoly"));
    assert!(check(many, true).passed && check(many, true).stats.draw_calls == 1);
    assert_eq!(check(YARD, true).stats.draw_calls, 4);
}

#[test]
fn compiled_files_read_back_without_their_collision_shapes() {
    let mut scene = sculta_core::Scene::new();
    sculta_lang::eval_script(&mut scene, sculta_lang::Dialect::Pipe, "table_col_01 = box(1, 1, 1)\ntop = box(2, 2, 0.2, z0=0.5)").unwrap();
    for engine in [GameEngine::Godot, GameEngine::Unity, GameEngine::Unreal, GameEngine::ThreeJs, GameEngine::Bevy] {
        let mut opts = CompileOptions::for_engine(engine, "table").lowpoly();
        opts.collider = Some(sculta_gamedev::ColliderKind::Box);
        let asset = compile_game_scene(&scene, &opts).unwrap();
        assert!(asset.report.collider_report.is_some(), "{engine:?}");
        let mut names: Vec<String> = sculta_core::import::read_glb_parts(&asset.glb, None).unwrap().into_iter().map(|p| p.0).collect();
        names.sort();
        assert_eq!(names, ["table_col_01", "top"], "{engine:?}");
    }
}
