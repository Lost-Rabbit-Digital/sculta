//! Soft-character ops: `blend` (smooth union), `paint` (face decals), `offset` (clothing shells)
//! and smoothed automatic weights (`bind(part, "all", smooth=N)`) on a skinned export.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::invariants::MeshInvariants;
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};
use serde_json::Value;

fn run(src: &str) -> Scene {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, src).unwrap_or_else(|e| panic!("script failed: {e}"));
    s
}

fn closed(s: &Scene, part: &str) -> MeshInvariants {
    let inv = MeshInvariants::compute(s.get_part(part).unwrap());
    assert!(inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0, "{part}: {inv:?}");
    inv
}

const BLOB: &str = r#"
_a = sphere(0.3, segs=48, rings=24) | move(-0.25, 0, 0) | mat("shirt", color=(0.2, 0.5, 0.9))
_b = sphere(0.3, segs=48, rings=24) | move(0.25, 0, 0) | mat("skin", color=(1, 0.8, 0.7))
"#;

#[test]
fn blend_list_fills_the_crease_and_keeps_both_materials() {
    let s = run(&format!("{BLOB}hard = union([_a, _b]) | remesh(0.02)\nsoft = blend([_a, _b], k=0.15, voxel_size=0.02)"));
    let hard = closed(&s, "hard");
    let soft = closed(&s, "soft");
    assert!(soft.volume > hard.volume + 0.002, "fillet adds volume: {} vs {}", soft.volume, hard.volume);
    let m = s.get_part("soft").unwrap();
    let names: Vec<&str> = m.materials.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["shirt", "skin"]);
    for f in 0..m.faces.len() {
        let x = m.face_centroid(f).x;
        if x.abs() > 0.15 {
            assert_eq!(m.faces[f].mat_id, u16::from(x > 0.0), "face at x={x}");
        }
    }
}

#[test]
fn blend_pipe_form_matches_the_list_form() {
    let s = run(&format!("{BLOB}p = _a | blend(_b, k=0.1, voxel_size=0.02)\nl = blend([_a, _b], k=0.1, voxel_size=0.02)"));
    let (p, l) = (closed(&s, "p"), closed(&s, "l"));
    assert!((p.volume - l.volume).abs() < 1e-9);
}

#[test]
fn blend_takes_one_width_per_mesh() {
    let s = run(&format!(
        "{BLOB}hard = blend([_a, _b], k=0.0, voxel_size=0.02)\n\
         soft = blend([_a, _b], k=[0.0, 0.15], voxel_size=0.02)\n\
         same = blend([_a, _b], k=[0.15, 0.15], voxel_size=0.02)\n\
         one = blend([_a, _b], k=0.15, voxel_size=0.02)"
    ));
    let (hard, soft) = (closed(&s, "hard"), closed(&s, "soft"));
    assert!(soft.volume > hard.volume + 0.002, "k=[0, 0.15] fills the join: {} vs {}", soft.volume, hard.volume);
    assert_eq!(closed(&s, "same").volume.to_bits(), closed(&s, "one").volume.to_bits());
    let mut bad = Scene::new();
    assert!(eval_script(&mut bad, Dialect::Pipe, &format!("{BLOB}x = blend([_a, _b], k=[0.1])")).is_err());
}

#[test]
fn blend_rejects_bad_arguments() {
    let mut s = Scene::new();
    assert!(eval_script(&mut s, Dialect::Pipe, &format!("{BLOB}x = blend([_a, _b], k=-1)")).is_err());
    assert!(eval_script(&mut s, Dialect::Pipe, &format!("{BLOB}x = blend([_a, _b], kk=1)")).is_err());
}

#[test]
fn offset_shell_follows_the_body_and_clips_with_a_round_hem() {
    let s = run(
        "_body = sphere(0.3, segs=48, rings=24)\n\
         grown = _body | offset(0.03, voxel_size=0.01)\n\
         shirt = _body | offset(0.02, clip=box(1, 1, 0.3, z0=-0.1), round=0.01, voxel_size=0.01)",
    );
    let g = closed(&s, "grown");
    assert!((g.bbox_max[0] - 0.33).abs() < 0.01, "grown radius {}", g.bbox_max[0]);
    let sh = closed(&s, "shirt");
    assert!(sh.bbox_min[2] > -0.11 && sh.bbox_min[2] < -0.07, "hem {}", sh.bbox_min[2]);
    assert!(sh.bbox_max[2] < 0.21 && sh.bbox_max[2] > 0.17, "top hem {}", sh.bbox_max[2]);
    let mut bad = Scene::new();
    assert!(eval_script(&mut bad, Dialect::Pipe, "x = sphere(1) | offset()").is_err());
}

#[test]
fn paint_makes_named_material_regions_and_stays_watertight() {
    let s = run(
        "head = sphere(0.25, segs=64, rings=32) | mat(\"skin\", color=(1, 0.8, 0.7))\n\
           | paint(\"dot\", at=[(-0.08, 0, 0.03), (0.08, 0, 0.03)], size=0.05, mat=\"eye\", color=(0.1, 0.1, 0.1))\n\
           | paint(\"smile\", at=(0, 0, -0.07), size=(0.08, 0.02), width=0.01, mat=\"mouth\")\n\
           | paint(\"ring\", at=(0.08, 0, 0.03), size=0.08, width=0.008, mat=\"glasses\")\n\
           | paint(\"oval\", at=(0.15, 0, -0.04), size=(0.06, 0.03), mat=\"blush\", depth=0.002)",
    );
    closed(&s, "head");
    let m = s.get_part("head").unwrap();
    let names: Vec<&str> = m.materials.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["skin", "eye", "mouth", "glasses", "blush"]);
    for slot in 1..names.len() as u16 {
        assert!(m.faces.iter().any(|f| f.mat_id == slot), "{} painted nothing", names[slot as usize]);
    }
    // Painted only on the front (-Y) side.
    for f in 0..m.faces.len() {
        if m.faces[f].mat_id != 0 {
            assert!(m.face_centroid(f).y < -0.15);
        }
    }
}

#[test]
fn paint_errors_explain_themselves() {
    let mut s = Scene::new();
    let shape = eval_script(&mut s, Dialect::Pipe, "x = sphere(1) | paint(\"star\", at=(0,0,0), size=0.1)").unwrap_err();
    assert!(shape.contains("unknown paint shape"), "{shape}");
    let at = eval_script(&mut s, Dialect::Pipe, "x = sphere(1) | paint(\"dot\", size=0.1)").unwrap_err();
    assert!(at.contains("needs at="), "{at}");
    let miss = eval_script(&mut s, Dialect::Pipe, "x = sphere(1) | paint(\"dot\", at=(5,0,5), size=0.1)").unwrap_err();
    assert!(miss.contains("misses"), "{miss}");
}

fn chunks(glb: &[u8]) -> (Value, &[u8]) {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    (serde_json::from_slice(&glb[20..20 + len]).unwrap(), &glb[28 + len..])
}

fn attr<T>(json: &Value, bin: &[u8], index: &Value, per: usize, size: usize, read: impl Fn(&[u8]) -> T) -> Vec<Vec<T>> {
    let acc = &json["accessors"][index.as_u64().unwrap() as usize];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
    let at = view["byteOffset"].as_u64().unwrap() as usize;
    let count = acc["count"].as_u64().unwrap() as usize;
    bin[at..at + count * per * size].chunks_exact(per * size).map(|c| c.chunks_exact(size).map(&read).collect()).collect()
}

#[test]
fn smoothed_auto_weights_on_a_blended_body_export_as_a_skin() {
    let s = run(
        "_hip = sphere(0.2, segs=32, rings=16) | move(0, 0, 0.9)\n\
         _l = tube([(0.1, 0, 0.9), (0.1, 0, 0.1)], r=0.07, segs=32)\n\
         _r = tube([(-0.1, 0, 0.9), (-0.1, 0, 0.1)], r=0.07, segs=32)\n\
         body = blend([_hip, _l, _r], k=0.05, voxel_size=0.02)\n\
         bone(\"pelvis\", \"\", (0, 0, 0.9), (0, 0, 1.05))\n\
         bone(\"thigh_l\", \"pelvis\", (0.1, 0, 0.85), (0.1, 0, 0.45))\n\
         bone(\"calf_l\", \"thigh_l\", (0.1, 0, 0.45), (0.1, 0, 0.1))\n\
         bone(\"thigh_r\", \"pelvis\", (-0.1, 0, 0.85), (-0.1, 0, 0.45))\n\
         bone(\"calf_r\", \"thigh_r\", (-0.1, 0, 0.45), (-0.1, 0, 0.1))\n\
         bind(\"body\", \"all\", smooth=8)",
    );
    assert_eq!(s.rig.bind["body"].bones().len(), 5, "\"all\" binds every bone");
    let out = s.export_rigged_glb(&s.rig).unwrap();
    let (json, bin) = chunks(&out.bytes);
    assert_eq!(json["skins"][0]["joints"].as_array().unwrap().len(), 5);
    assert!(!json["skins"][0]["inverseBindMatrices"].is_null());
    let body = json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "body").unwrap();
    let mesh = body["mesh"].as_u64().unwrap() as usize;
    let names: Vec<String> = s.rig.bones.iter().map(|b| b.name.clone()).collect();
    let mut blended = 0;
    for prim in json["meshes"][mesh]["primitives"].as_array().unwrap() {
        let a = &prim["attributes"];
        let pos = attr(&json, bin, &a["POSITION"], 3, 4, |b| f32::from_le_bytes(b.try_into().unwrap()));
        let w = attr(&json, bin, &a["WEIGHTS_0"], 4, 4, |b| f32::from_le_bytes(b.try_into().unwrap()));
        let j = attr(&json, bin, &a["JOINTS_0"], 4, 2, |b| u16::from_le_bytes(b.try_into().unwrap()));
        for ((p, w), j) in pos.iter().zip(&w).zip(&j) {
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            if w.iter().filter(|&&x| x > 0.05).count() > 1 {
                blended += 1;
            }
            // glTF x is model x. A vertex well down the left leg never takes a right-leg bone.
            if p[0] > 0.08 && p[1] < 0.6 {
                for (k, &wk) in w.iter().enumerate() {
                    if wk > 0.0 {
                        assert!(!names[j[k] as usize].ends_with("_r"), "left leg vertex {p:?} on {}", names[j[k] as usize]);
                    }
                }
            }
        }
    }
    assert!(blended > 20, "smoothing blends weights across joints ({blended} vertices)");
}

#[test]
fn a_shell_bound_from_the_body_bends_with_it() {
    let s = run(
        "_hip = sphere(0.2, segs=32, rings=16) | move(0, 0, 0.9)\n\
         _l = tube([(0.1, 0, 0.9), (0.1, 0, 0.1)], r=0.07, segs=32)\n\
         _r = tube([(-0.1, 0, 0.9), (-0.1, 0, 0.1)], r=0.07, segs=32)\n\
         body = blend([_hip, _l, _r], k=0.05, voxel_size=0.02) | mat(\"skin\")\n\
         shorts = body | offset(0.02, clip=box(1, 1, 0.5, z0=0.5), voxel_size=0.02) | mat(\"pants\")\n\
         bone(\"pelvis\", \"\", (0, 0, 0.9), (0, 0, 1.05))\n\
         bone(\"thigh_l\", \"pelvis\", (0.1, 0, 0.85), (0.1, 0, 0.45))\n\
         bone(\"calf_l\", \"thigh_l\", (0.1, 0, 0.45), (0.1, 0, 0.1))\n\
         bone(\"thigh_r\", \"pelvis\", (-0.1, 0, 0.85), (-0.1, 0, 0.45))\n\
         bone(\"calf_r\", \"thigh_r\", (-0.1, 0, 0.45), (-0.1, 0, 0.1))\n\
         bind(\"body\", \"all\", smooth=8)\n\
         bind(\"shorts\", from=\"body\")",
    );
    assert_eq!(s.rig.transfer["shorts"], "body");
    assert_eq!(s.rig.bind["shorts"], s.rig.bind["body"]);
    let out = s.export_rigged_glb(&s.rig).unwrap();
    let (json, bin) = chunks(&out.bytes);
    let node = json["nodes"].as_array().unwrap().iter().find(|n| n["name"] == "shorts").unwrap();
    let mesh = node["mesh"].as_u64().unwrap() as usize;
    let names: Vec<String> = s.rig.bones.iter().map(|b| b.name.clone()).collect();
    for prim in json["meshes"][mesh]["primitives"].as_array().unwrap() {
        let a = &prim["attributes"];
        let pos = attr(&json, bin, &a["POSITION"], 3, 4, |b| f32::from_le_bytes(b.try_into().unwrap()));
        let w = attr(&json, bin, &a["WEIGHTS_0"], 4, 4, |b| f32::from_le_bytes(b.try_into().unwrap()));
        let j = attr(&json, bin, &a["JOINTS_0"], 4, 2, |b| u16::from_le_bytes(b.try_into().unwrap()));
        for ((p, w), j) in pos.iter().zip(&w).zip(&j) {
            assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-4);
            // The left leg of the shorts follows the left thigh, as the skin under it does.
            if p[0] > 0.12 && p[1] < 0.65 {
                let on_left: f32 = w.iter().zip(j).filter(|(_, &k)| names[k as usize].ends_with("_l")).map(|(x, _)| *x).sum();
                assert!(on_left > 0.5, "shorts vertex {p:?} mostly on the left leg ({on_left})");
            }
        }
    }
    let bad = sculta_lang::eval_script(&mut Scene::new(), Dialect::Pipe, "a = sphere(1)\nbone(\"b\", \"\", (0,0,0), (0,0,1))\nbind(\"a\", from=\"nope\")");
    assert!(bad.is_err(), "the source part must be bound first");
}
