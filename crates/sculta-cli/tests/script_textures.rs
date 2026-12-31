//! `mat(..., texture=)`: recipes, folders and images on parts, from script to `.glb`.
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BRICK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/textures/brick.tcgraph");

/// A new, empty folder with the brick recipe in it.
fn folder(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("script_textures_{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create folder");
    std::fs::copy(BRICK, dir.join("brick.tcgraph")).expect("copy recipe");
    dir
}

fn sculta(dir: &Path, script: &str, args: &[&str]) -> Output {
    std::fs::write(dir.join("p.sculta"), script).expect("write script");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sculta"));
    cmd.current_dir(dir).arg("eval").args(args).arg("p.sculta").output().expect("run sculta")
}

fn export(dir: &Path, script: &str, args: &[&str]) -> Vec<u8> {
    let out = sculta(dir, script, &[&["--scene", "-o", "p.glb"], args].concat());
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    std::fs::read(dir.join("p.glb")).expect("read glb")
}

fn error(dir: &Path, script: &str, args: &[&str]) -> String {
    let out = sculta(dir, script, args);
    assert!(!out.status.success(), "{script} should fail");
    format!("{}{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout))
}

fn json(glb: &[u8]) -> Value {
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    serde_json::from_slice(&glb[20..20 + len]).expect("glTF JSON")
}

fn count(v: &Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

/// Every face's UVs with the corners they belong to.
fn corners(glb: &[u8]) -> Vec<([f64; 3], [f64; 2])> {
    let mut out = Vec::new();
    for (_, mesh) in sculta_core::import::read_glb_parts(glb, None).expect("read back") {
        for f in &mesh.faces {
            assert_eq!(f.uvs.len(), f.verts.len(), "a face has no UVs");
            out.extend(f.verts.iter().zip(&f.uvs).map(|(&v, uv)| {
                let p = mesh.verts[v];
                ([p.x, p.y, p.z], uv.map(f64::from))
            }));
        }
    }
    out
}

const WALL: &str = "wall = box(3, 0.2, 2) | mat(\"brick\", texture=\"brick.tcgraph\", tile=1.5, texture_size=64)\n";

#[test]
fn a_recipe_becomes_a_complete_repeating_material() {
    let dir = folder("recipe");
    let glb = export(&dir, WALL, &[]);
    let doc = json(&glb);
    let mat = &doc["materials"][0];
    let pbr = &mat["pbrMetallicRoughness"];
    for map in [&pbr["baseColorTexture"], &pbr["metallicRoughnessTexture"], &mat["normalTexture"], &mat["occlusionTexture"]] {
        assert!(map["index"].is_u64(), "a map is missing: {mat}");
    }
    assert_eq!(count(&doc["images"]), 3);
    for factor in ["metallicFactor", "roughnessFactor"] {
        assert_eq!(pbr[factor].as_f64().unwrap_or(1.0), 1.0, "{factor} dims its map");
    }
    // 3 by 2 units at 1.5 a repeat.
    let front: Vec<_> = corners(&glb).into_iter().filter(|(p, _)| (p[1] + 0.1).abs() < 1e-6).collect();
    let span = |i: usize| {
        let of = |pick: fn(f64, f64) -> f64, from| front.iter().map(|(_, uv)| uv[i]).fold(from, pick);
        of(f64::max, f64::MIN) - of(f64::min, f64::MAX)
    };
    assert!((span(0) - 2.0).abs() < 1e-5 && (span(1) - 2.0 / 1.5).abs() < 1e-5, "{} {}", span(0), span(1));
    assert_eq!(glb, export(&dir, WALL, &[]), "two runs differ");
}

#[test]
fn the_picture_stands_upright_and_unmirrored_on_every_wall() {
    let dir = folder("upright");
    let all = corners(&export(&dir, WALL, &[]));
    for face in all.chunks(3) {
        let e = |i: usize| {
            let (p, q) = (face[i], face[0]);
            ([p.0[0] - q.0[0], p.0[1] - q.0[1], p.0[2] - q.0[2]], [p.1[0] - q.1[0], p.1[1] - q.1[1]])
        };
        let (a, b) = (e(1), e(2));
        // Counter-clockwise from outside in space must be so in the V-up image too.
        let area = a.1[0] * b.1[1] - a.1[1] * b.1[0];
        assert!(area > 0.0, "mirrored");
        for (d, uv) in [a, b] {
            if d[0].abs() + d[1].abs() < 1e-9 {
                assert!(uv[1] * d[2] > 0.0, "upside down");
            }
        }
    }
}

#[test]
fn parts_share_images_and_a_seed_makes_new_ones() {
    let dir = folder("shared");
    let two = format!("{WALL}post = box(1, 1, 1, at=(5, 0, 0)) | mat(\"other\", texture=\"brick.tcgraph\", texture_size=64)\n");
    assert_eq!(count(&json(&export(&dir, &two, &[]))["images"]), 3);
    let seeded = two.replace("post = box(1, 1, 1, at=(5, 0, 0)) | mat(\"other\",", "post = box(1, 1, 1, at=(5, 0, 0)) | mat(\"other\", seed=3,");
    assert_eq!(count(&json(&export(&dir, &seeded, &[]))["images"]), 6);
}

#[test]
fn cut_faces_and_instances_are_covered() {
    let dir = folder("cut");
    let script = "slab = box(2, 2, 1) | mat(\"brick\", texture=\"brick.tcgraph\", texture_size=32) | cut(box(1, 1, 3) | mat(\"brick\", texture=\"brick.tcgraph\", texture_size=32))\n\
                  _peg = box(0.2, 0.2, 0.2) | mat(\"brick\", texture=\"brick.tcgraph\", texture_size=32)\n\
                  inst(_peg, at=[(3, 0, 0), (4, 0, 0)])\n";
    assert!(!corners(&export(&dir, script, &[])).is_empty());
}

#[test]
fn authored_uvs_stay_unless_tile_is_given() {
    let dir = folder("authored");
    let part = |tile: &str| format!("p = box(4, 4, 4) | uv_project(rect=(0, 0, 0.5, 0.5), project=\"box\") | mat(\"m\", texture=\"brick.tcgraph\", texture_size=32{tile})\n");
    let most = |script: &str| corners(&export(&dir, script, &[])).iter().flat_map(|c| c.1).fold(0.0, |a: f64, b| a.max(b.abs()));
    assert!(most(&part("")) <= 0.5 + 1e-6);
    assert!(most(&part(", tile=1")) > 1.0);
}

#[test]
fn a_folder_or_an_image_works_too() {
    let dir = folder("folder");
    let glb = export(&dir, WALL, &["--external-textures"]);
    let maps = dir.join("maps");
    std::fs::create_dir(&maps).expect("create maps");
    for map in ["basecolor", "normal", "orm"] {
        std::fs::rename(dir.join(format!("brick_64px_{map}.png")), maps.join(format!("sign_{map}.png"))).expect("move map");
    }
    let again = json(&export(&dir, "p = box(1) | mat(\"m\", texture=\"maps\")\n", &[]));
    assert_eq!(count(&again["images"]), 3);
    let one = json(&export(&dir, "p = box(1) | mat(\"m\", texture=\"maps/sign_basecolor.png\")\n", &[]));
    assert_eq!(count(&one["images"]), 1);
    assert_eq!(json(&glb)["images"][0]["uri"], "brick_64px_basecolor.png");
}

#[test]
fn external_textures_leave_the_geometry_alone() {
    let dir = folder("external");
    let inside = export(&dir, WALL, &[]);
    let outside = export(&dir, WALL, &["--external-textures"]);
    let doc = json(&outside);
    for image in doc["images"].as_array().expect("images") {
        assert!(image["bufferView"].is_null());
        let png = std::fs::read(dir.join(image["uri"].as_str().expect("uri"))).expect("image file");
        assert!(png.starts_with(b"\x89PNG"));
        assert!(inside.windows(png.len()).any(|w| w == png), "the image changed");
    }
    assert!(outside.len() * 2 < inside.len());
    let strip = |glb: &[u8]| {
        sculta_core::import::read_glb_parts(glb, None).expect("read back").into_iter().map(|(n, m)| (n, m.verts, m.faces.len())).collect::<Vec<_>>()
    };
    assert!(strip(&inside) == strip(&outside));
}

#[test]
fn mistakes_are_explained() {
    let dir = folder("mistakes");
    for (args, needle) in [
        ("tile=2", "needs texture="),
        ("texture=\"brick.tcgraph\", tile=0", "above 0"),
        ("texture=\"brick.tcgraph\", seed=1.5", "whole number"),
        ("texture=\"brick.tcgraph\", texture_size=100000", "4096"),
        ("texture=\"gone.tcgraph\"", "gone.tcgraph"),
        ("texture=\"p.sculta\"", "not a PNG or JPEG"),
        ("texture=\".\"", "no *basecolor.png"),
    ] {
        let said = error(&dir, &format!("p = box(1) | mat(\"m\", {args})\n"), &[]);
        assert!(said.contains(needle), "{args}: {said}");
    }
}

#[test]
fn file_limits_hold_for_textures_and_what_recipes_open() {
    let dir = folder("limits");
    let inner = dir.join("in");
    std::fs::create_dir(&inner).expect("create folder");
    export(&dir, WALL, &["--external-textures"]);
    let use_of = |file: &str| format!("p = box(1) | mat(\"m\", texture=\"{file}\", texture_size=16)\n");
    let no_fs = error(&dir, &use_of("brick.tcgraph"), &["--no-fs"]);
    assert!(no_fs.contains("sandboxed"), "{no_fs}");
    let root = ["--fs-root", "in"];
    assert!(error(&dir, &use_of("brick.tcgraph"), &root).contains("escapes"));
    let peek = "size 16\nnode 1 bitmap file=\"../brick_64px_basecolor.png\"\noutput basecolor 1\n";
    std::fs::write(inner.join("peek.tcgraph"), peek).expect("write recipe");
    let said = error(&dir, &use_of("in/peek.tcgraph"), &root);
    assert!(said.contains("outside the allowed folders"), "{said}");
    std::fs::copy(dir.join("brick_64px_basecolor.png"), inner.join("own.png")).expect("copy image");
    std::fs::write(inner.join("own.tcgraph"), peek.replace("../brick_64px_basecolor.png", "own.png")).expect("write recipe");
    let out = sculta(&dir, &use_of("in/own.tcgraph"), &root);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn built_in_surfaces_need_only_a_name() {
    let dir = folder("surfaces");
    let mut script = String::new();
    for (i, name) in sculta_core::map_files::SURFACE_NAMES.iter().enumerate() {
        script += &format!("p{i} = box(1, 1, 1, at=({i} * 2, 0, 0)) | mat(\"m{i}\", texture=\"{name}\", texture_size=32)\n");
    }
    assert_eq!(count(&json(&export(&dir, &script, &["--no-fs"]))["images"]), 30);
    // Wood states a repeat of 1 m, stone of 2 m; both hold in any unit.
    let width = |script: &str| {
        let us: Vec<f64> = corners(&export(&dir, script, &[])).iter().map(|c| c.1[0]).collect();
        us.iter().copied().fold(f64::MIN, f64::max) - us.iter().copied().fold(f64::MAX, f64::min)
    };
    let wall = |name: &str| format!("w = box(4, 4, 4) | mat(\"m\", texture=\"{name}\", texture_size=32)\n");
    assert!((width(&wall("wood")) - 4.0).abs() < 1e-5);
    assert!((width(&wall("stone")) - 2.0).abs() < 1e-5);
    assert!((width(&format!("units(\"cm\")\n{}", wall("wood")).replace("4, 4, 4", "400, 400, 400")) - 4.0).abs() < 1e-5);
}

#[test]
fn colour_goes_into_a_surface_and_retro_stays_sharp() {
    let dir = folder("colour");
    let script = |more: &str| format!("p = box(1) | mat(\"m\", texture=\"paint\"{more})\n");
    let blue = export(&dir, &script(", color=(0.1, 0.2, 0.9), texture_size=32"), &[]);
    let red = export(&dir, &script(", color=(0.9, 0.1, 0.1), texture_size=32"), &[]);
    for glb in [&blue, &red] {
        let factor = &json(glb)["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"];
        assert!(factor.is_null() || factor.as_array().expect("factor").iter().all(|c| c.as_f64() == Some(1.0)), "tinted twice: {factor}");
    }
    assert_ne!(blue, red);
    let retro = json(&export(&dir, &script(", style=\"retro\""), &[]));
    assert_eq!(count(&retro["images"]), 1);
    assert_eq!(retro["samplers"][0]["magFilter"], 9728);
    for (style, filter) in [(", style=\"retro\"", 9728), ("", 9729)] {
        let rig = "\nbone(\"Root\", \"\", (0,0,0), (0,0,1))\nbind(\"p\", \"Root\")\n";
        let joined = json(&export(&dir, &format!("{}{rig}", script(style)), &["--rigged", "--game-ready", "--atlas-size", "256"]));
        assert_eq!(joined["samplers"][0]["magFilter"], filter, "the atlas is shown as its images were");
    }
    assert!(error(&dir, &script(", style=\"anime\""), &[]).contains("retro"));
}

#[test]
fn one_folder_can_serve_several_materials() {
    let dir = folder("several");
    let maps = dir.join("maps");
    std::fs::create_dir_all(&maps).expect("create folder");
    let png = |tail: &[u8]| [b"\x89PNG\r\n\x1a\n".as_slice(), tail].concat();
    std::fs::write(maps.join("mesh_wood_albedo.png"), png(b"light")).expect("write");
    std::fs::write(maps.join("mesh_dark_wood_albedo.png"), png(b"dark")).expect("write");
    let script = "a = box(1) | mat(\"wood\", texture=\"maps\")\nb = box(1, at=(3,0,0)) | mat(\"dark_wood\", texture=\"maps\")\n";
    let doc = json(&export(&dir, script, &["--external-textures"]));
    // Files of their own names, or one would replace the other.
    assert_eq!(std::fs::read(dir.join("maps_wood_basecolor.png")).expect("wood"), png(b"light"));
    assert_eq!(std::fs::read(dir.join("maps_dark_wood_basecolor.png")).expect("dark wood"), png(b"dark"));
    assert_eq!(count(&doc["images"]), 2);
    assert!(error(&dir, "a = box(1) | mat(\"stone\", texture=\"maps\")", &[]).contains("none named 'stone'"));
}
