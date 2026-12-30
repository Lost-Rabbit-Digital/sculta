//! `reach_path`: a planted foot walks a straight line in the exported `.glb`, between keys too.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, reason = "tests")]

use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};
use serde_json::Value;
use std::f64::consts::PI;

// A 0.95 m leg with the hips bobbing and drifting between their keys.
const RIG: &str = r#"
foot = box(0.04, 0.04, 0.04, at=(0, 0, 0)) | mat("skin", color=(0.5, 0.5, 0.5))
bone("Hips", "", (0,0,0.95), (0,0,1.05))
bone("Thigh", "Hips", (0,0,0.95), (0,-0.12,0.5))
bone("Shin", "Thigh", (0,-0.12,0.5), (0,0,0.0))
bind("foot", "Shin")
key("walk", 0.0, "Hips", (0, 0, 0, 0, 0, 0))
key("walk", 0.3, "Hips", (0, 0, 0, 0, 0.1, 0.03))
key("walk", 0.6, "Hips", (0, 0, 0, 0, 0.2, 0))
"#;

const FROM: &str = "(0, -0.3, 0.02)";
const TO: &str = "(0, 0.3, 0.02)";

fn scene(src: &str) -> Result<Scene, String> {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, &format!("{RIG}{src}")).map_err(|e| format!("{e:?}"))?;
    Ok(scene)
}

type Matrix = [[f64; 4]; 4];

fn product(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|i| a[r][i] * b[i][c]).sum()))
}

fn point(m: &Matrix, p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[r][0] * p[0] + m[r][1] * p[1] + m[r][2] * p[2] + m[r][3])
}

fn chunks(glb: &[u8]) -> (Value, &[u8]) {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    (serde_json::from_slice(&glb[20..20 + len]).unwrap(), &glb[28 + len..])
}

fn floats(json: &Value, bin: &[u8], accessor: &Value, per: usize) -> Vec<Vec<f32>> {
    let acc = &json["accessors"][accessor.as_u64().unwrap() as usize];
    let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
    let at = view["byteOffset"].as_u64().unwrap() as usize;
    let count = acc["count"].as_u64().unwrap() as usize;
    bin[at..at + count * per * 4]
        .chunks_exact(per * 4)
        .map(|c| c.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect())
        .collect()
}

/// Global matrix of every node at `time`, the way a viewer plays `clip` (linear keys).
fn globals(json: &Value, bin: &[u8], clip: &str, time: f64) -> Vec<Matrix> {
    let nodes = json["nodes"].as_array().unwrap();
    let numbers = |v: &Value, default: &[f64]| -> Vec<f64> {
        v.as_array().map_or(default.to_vec(), |a| a.iter().map(|x| x.as_f64().unwrap()).collect())
    };
    let mut locals: Vec<[Vec<f64>; 2]> = nodes
        .iter()
        .map(|n| [numbers(&n["translation"], &[0.0; 3]), numbers(&n["rotation"], &[0.0, 0.0, 0.0, 1.0])])
        .collect();
    let animation = json["animations"].as_array().unwrap().iter().find(|a| a["name"] == clip).unwrap();
    for channel in animation["channels"].as_array().unwrap() {
        let sampler = &animation["samplers"][channel["sampler"].as_u64().unwrap() as usize];
        let (slot, width) = if channel["target"]["path"] == "rotation" { (1, 4) } else { (0, 3) };
        let times: Vec<f64> = floats(json, bin, &sampler["input"], 1).iter().map(|v| f64::from(v[0])).collect();
        let values = floats(json, bin, &sampler["output"], width);
        let next = times.iter().position(|t| *t > time).unwrap_or(times.len() - 1).max(1);
        let f = ((time - times[next - 1]) / (times[next] - times[next - 1])).clamp(0.0, 1.0);
        let mut v: Vec<f64> = (0..width)
            .map(|i| f64::from(values[next - 1][i]) * (1.0 - f) + f64::from(values[next][i]) * f)
            .collect();
        if width == 4 {
            let len = v.iter().map(|x| x * x).sum::<f64>().sqrt();
            v.iter_mut().for_each(|x| *x /= len);
        }
        locals[channel["target"]["node"].as_u64().unwrap() as usize][slot] = v;
    }
    let local: Vec<Matrix> = locals
        .iter()
        .map(|[t, q]| {
            let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
            [
                [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - w * z), 2.0 * (x * z + w * y), t[0]],
                [2.0 * (x * y + w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - w * x), t[1]],
                [2.0 * (x * z - w * y), 2.0 * (y * z + w * x), 1.0 - 2.0 * (x * x + y * y), t[2]],
                [0.0, 0.0, 0.0, 1.0],
            ]
        })
        .collect();
    (0..nodes.len())
        .map(|i| {
            let mut m = local[i];
            let mut at = i;
            while let Some(p) = nodes.iter().position(|n| n["children"].as_array().is_some_and(|c| c.contains(&at.into()))) {
                m = product(&local[p], &m);
                at = p;
            }
            m
        })
        .collect()
}

/// The foot in model coordinates at `time`: the centre of the skinned part bound to Shin, which
/// sits on the Shin tail. The glb is Y-up, so model (x, y, z) is glb (x, z, -y).
fn foot(glb: &[u8], time: f64) -> [f64; 3] {
    let (json, bin) = chunks(glb);
    let world = globals(&json, bin, "walk", time);
    let skin = &json["skins"][0];
    let binds = floats(&json, bin, &skin["inverseBindMatrices"], 16);
    let joints: Vec<Matrix> = skin["joints"]
        .as_array()
        .unwrap()
        .iter()
        .zip(&binds)
        .map(|(j, b)| {
            let bind: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| f64::from(b[c * 4 + r])));
            product(&world[j.as_u64().unwrap() as usize], &bind)
        })
        .collect();
    let mut sum = [0.0; 3];
    let mut count = 0.0;
    for node in json["nodes"].as_array().unwrap().iter().filter(|n| !n["skin"].is_null()) {
        for prim in json["meshes"][node["mesh"].as_u64().unwrap() as usize]["primitives"].as_array().unwrap() {
            let attributes = &prim["attributes"];
            let positions = floats(&json, bin, &attributes["POSITION"], 3);
            let weights = floats(&json, bin, &attributes["WEIGHTS_0"], 4);
            let acc = &json["accessors"][attributes["JOINTS_0"].as_u64().unwrap() as usize];
            let view = &json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
            let at = view["byteOffset"].as_u64().unwrap() as usize;
            for (i, p) in positions.iter().enumerate() {
                let p: [f64; 3] = std::array::from_fn(|c| f64::from(p[c]));
                let mut v = [0.0; 3];
                for (slot, w) in weights[i].iter().enumerate() {
                    let b = at + (i * 4 + slot) * 2;
                    let moved = point(&joints[usize::from(u16::from_le_bytes([bin[b], bin[b + 1]]))], p);
                    v = std::array::from_fn(|c| v[c] + f64::from(*w) * moved[c]);
                }
                for (s, c) in sum.iter_mut().zip(v) {
                    *s += c;
                }
                count += 1.0;
            }
        }
    }
    let g = sum.map(|s| s / count);
    [g[0], -g[2], g[1]]
}

/// Worst height error and worst slip over `t0..=t1`, sampled every 1/300 s (between the keys as
/// well as on them). The ideal foot moves from `from` to `to` at a steady pace, arched by `lift`:
/// height error is how far off that height it is, slip how far off that spot on the ground it is.
fn errors(glb: &[u8], span: (f64, f64), from: [f64; 3], to: [f64; 3], lift: f64) -> (f64, f64) {
    let (t0, t1) = span;
    let n = ((t1 - t0) * 300.0).round() as usize;
    let (mut height, mut slip) = (0.0_f64, 0.0_f64);
    for i in 0..=n {
        let s = i as f64 / n as f64;
        let p = foot(glb, t0 + (t1 - t0) * s);
        let ideal = [0, 1].map(|c| from[c] + (to[c] - from[c]) * s);
        let ideal_z = from[2] + (to[2] - from[2]) * s + lift * (PI * s).sin();
        height = height.max((p[2] - ideal_z).abs());
        slip = slip.max((p[0] - ideal[0]).hypot(p[1] - ideal[1]));
    }
    (height, slip)
}

fn walk_keys(scene: &Scene, bone: &str) -> Vec<Vec<f64>> {
    let mut keys = scene.rig.anims["walk"].tracks[bone].clone();
    keys.sort_by(|a, b| a[0].total_cmp(&b[0]));
    keys
}

#[test]
fn reach_path_keeps_the_foot_on_its_line_between_keys() {
    let (from, to) = ([0.0, -0.3, 0.02], [0.0, 0.3, 0.02]);
    let keyed = scene(&format!(
        "reach_key(\"walk\", 0.0, \"Shin\", {FROM}, bend=(0,-1,0))\nreach_key(\"walk\", 0.6, \"Shin\", {TO}, bend=(0,-1,0))\n"
    ))
    .unwrap();
    let before = errors(&scene_glb(&keyed), (0.0, 0.6), from, to, 0.0);
    eprintln!("reach_key x2: height {:.1} mm, slip {:.1} mm", before.0 * 1e3, before.1 * 1e3);
    let pathed = scene(&format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, {TO}, bend=(0,-1,0), fps=30)\n")).unwrap();
    let after = errors(&scene_glb(&pathed), (0.0, 0.6), from, to, 0.0);
    eprintln!("reach_path 30 fps: height {:.1} mm, slip {:.1} mm", after.0 * 1e3, after.1 * 1e3);
    assert!(before.0 > 0.004, "the two-key baseline should show the arc: {before:?}");
    assert!(after.0 < 0.002 && after.1 < 0.001, "reach_path: {after:?}");
    // Every key is written at the frame times, and the foot is on the ground at the ends.
    assert_eq!(walk_keys(&pathed, "Shin").len(), 19);
}

fn scene_glb(scene: &Scene) -> Vec<u8> {
    scene.export_rigged_glb(&scene.rig).unwrap().bytes
}

#[test]
fn reach_path_lift_arches_the_swing_and_keeps_the_ends_planted() {
    let (from, to) = ([0.0, -0.3, 0.02], [0.0, 0.3, 0.02]);
    let arched = scene(&format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, {TO}, bend=(0,-1,0), lift=0.1)\n")).unwrap();
    let glb = scene_glb(&arched);
    let (height, _) = errors(&glb, (0.0, 0.6), from, to, 0.1);
    assert!(height < 0.004, "arched path off its curve by {height}");
    assert!((foot(&glb, 0.3)[2] - 0.12).abs() < 0.002, "{:?}", foot(&glb, 0.3));
    assert!((foot(&glb, 0.0)[2] - 0.02).abs() < 0.001 && (foot(&glb, 0.6)[2] - 0.02).abs() < 0.001);
}

#[test]
fn reach_path_turns_the_short_way_between_frames() {
    let s = scene(&format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, {TO}, bend=(0,-1,0), fps=30)\n")).unwrap();
    for bone in ["Thigh", "Shin"] {
        let keys = walk_keys(&s, bone);
        for pair in keys.windows(2) {
            for i in 1..4 {
                assert!((pair[1][i] - pair[0][i]).abs() < 90.0, "{bone} jumps at {}: {pair:?}", pair[1][0]);
            }
        }
    }
}

#[test]
fn reach_path_refuses_bad_spans_and_unreachable_targets() {
    let bad = [
        (format!("reach_path(\"walk\", 0.6, 0.0, \"Shin\", {FROM}, {TO})\n"), "t1 must be later than t0"),
        (format!("reach_path(\"walk\", 0.3, 0.3, \"Shin\", {FROM}, {TO})\n"), "t1 must be later than t0"),
        (format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, {TO}, fps=1e300)\n"), "lower fps"),
        (format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, {TO}, fps=0)\n"), "fps must be above 0"),
        (format!("reach_path(\"walk\", 0.0, 0.6, \"Shin\", {FROM}, (0, 3, 0.02))\n"), "but the limb reaches"),
    ];
    for (src, want) in &bad {
        let err = scene(src).err().unwrap_or_else(|| panic!("accepted: {src}"));
        assert!(err.contains(want), "{src}: {err}");
    }
}
