//! Short fibres on a material (`fuzz`), and the focus blur that shows their outlines.

use sculta_cine::{parse_shot, render_rgb_on, shot::Shot, sky::Sky, srgb_to_linear, Scene};
use sculta_core::primitives::{make_box, make_sphere};

const SHOT: &str = r#"{
  "width": 160, "height": 120, "frames": [1, 1], "models": [], "samples": 8,
  "cameras": [{"start": 1, "lens": 50, "eye": [0, -4, 0], "target": [0, 0, 0] CAMERA}],
  "world": {"ambient": [0.2, 0.2, 0.2]},
  "lights": [{"type": "sun", "dir": [0, 1, 0], "energy": 3}],
  "materials": {MATERIALS}
}"#;

fn shot(camera: &str, materials: &str) -> Result<Shot, String> {
    let s = parse_shot(&SHOT.replace("CAMERA", camera).replace("MATERIALS", materials), None)?;
    s.validate().map(|()| s)
}

/// A ball of radius 0.5 whose material the shot's settings have been laid over.
fn ball(s: &Shot) -> Scene {
    let mut scene = Scene::new();
    scene.sky = Sky::flat([0.0; 3]);
    scene.add_mesh("ball", None, &make_sphere(0.5, 64, 40, 0));
    let m = &mut scene.mats[0];
    m.base = [0.5; 3];
    m.fuzz = s.materials.get("plush").and_then(|m| m.fuzz.clone());
    scene
}

fn covered(rgb: &[u8]) -> usize {
    rgb.chunks_exact(3).filter(|p| p[0] > 0).count()
}

#[test]
fn fibres_soften_the_outline_and_no_more_than_their_length() {
    let draw = |fuzz: &str| {
        let s = shot("", fuzz).expect("valid shot");
        render_rgb_on(&s, &ball(&s), 1, 4)
    };
    let bald = draw("");
    let plush = draw(r#""plush": {"fuzz": {"length": 0.04, "spacing": 0.012, "layers": 10}}"#);
    // Pixels across the ball grow by twice the length at most: 0.5 to 0.54 m of radius.
    let grown = covered(&plush) as f32 / covered(&bald) as f32;
    assert!(grown > 1.04 && grown < 1.21, "{grown}");
    // The fringe is broken up: along it some pixels are far darker than others.
    let ring: Vec<f32> = (0..360).map(|a| {
        let (s, c) = (a as f32).to_radians().sin_cos();
        // 50 mm lens on 36 mm: 222 pixels to the unit at distance 1, so 29.5 for the outline at half the fibres' length.
        let (x, y) = (80.0 + 29.6 * c, 60.0 + 29.6 * s);
        srgb_to_linear(f32::from(plush[3 * (y as usize * 160 + x as usize)]) / 255.0)
    }).collect();
    let (least, most) = ring.iter().fold((f32::MAX, 0.0f32), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(most > 3.0 * least.max(0.01), "{least} to {most}");
    // The same picture on any number of threads.
    let s = shot("", r#""plush": {"fuzz": {"length": 0.04, "spacing": 0.012, "layers": 10}}"#).expect("valid shot");
    assert_eq!(render_rgb_on(&s, &ball(&s), 1, 1), plush);
}

#[test]
fn fibres_keep_their_place_when_the_part_moves() {
    // The same view of the ball after both have moved: not a pixel differs.
    let look = |x: f32| {
        let text = format!(r#"{{
          "width": 120, "height": 90, "frames": [1, 1], "models": [], "samples": 4,
          "groups": {{"g": {{"loc": [{x}, 0, 0]}}}},
          "cameras": [{{"start": 1, "lens": 80, "eye": [{x}, -4, 0], "target": [{x}, 0, 0]}}],
          "lights": [{{"type": "sun", "dir": [0, 1, 0], "energy": 3, "shadow": false}}],
          "materials": {{"plush": {{"fuzz": {{"length": 0.03, "spacing": 0.02}}}}}}
        }}"#);
        let s = parse_shot(&text, None).expect("shot parses");
        let mut scene = ball(&s);
        std::sync::Arc::make_mut(&mut scene.parts[0]).group = Some("g".into());
        render_rgb_on(&s, &scene, 1, 2)
    };
    assert_eq!(look(0.0), look(2.0));
}

#[test]
fn fuzz_that_cannot_be_drawn_is_refused() {
    for bad in [r#""length": 0"#, r#""spacing": 0"#, r#""layers": 0"#, r#""layers": 99"#, r#""uneven": 1.5"#, r#""sheen": -1"#, r#""lenght": 1"#] {
        let e = shot("", &format!(r#""plush": {{"fuzz": {{{bad}}}}}"#));
        assert!(e.is_err(), "{bad} passed");
    }
}

#[test]
fn a_sharp_shape_sends_no_rings_into_the_blur_behind_it() {
    // The ball ends 84 pixels from the middle; the wall's blur reaches 9 pixels.
    let img = before_a_wall("");
    let red = |x: usize| i32::from(img[3 * (180 * 480 + x)]);
    assert!(red(320) > 200, "the ball is there");
    let far = red(400);
    for x in 326..334 {
        assert!((red(x) - far).abs() <= 3, "pixel {x} is {} beside a wall of {far}", red(x));
    }
}

#[test]
fn nor_does_one_that_the_camera_sweeps_past() {
    // Eight pixels to either side while the shutter is open, so the ball's smear ends 92 from the middle.
    let img = before_a_wall(r#""shutter": 0.5,"#);
    let red = |x: usize| i32::from(img[3 * (180 * 480 + x)]);
    assert!(red(325) > 40 && red(154) > 40, "it smears: {} and {}", red(325), red(154));
    let far = red(400);
    for x in (335..343).chain(137..145) {
        assert!((red(x) - far).abs() <= 3, "pixel {x} is {} beside a wall of {far}", red(x));
    }
}

/// A glowing ball in focus before a black wall far out of it, the camera moving when there is a shutter.
fn before_a_wall(shutter: &str) -> Vec<u8> {
    let text = SHOT.replace(r#""width": 160, "height": 120"#, &format!(r#"{shutter} "width": 480, "height": 360"#));
    let text = if shutter.is_empty() { text } else { text.replace(r#""eye": [0, -4, 0], "target": [0, 0, 0]"#, r#""eye": [[0, [-0.19, -4, 0]], [2, [0.19, -4, 0]]], "target": [[0, [-0.19, 0, 0]], [2, [0.19, 0, 0]]]"#) };
    let text = text.replace("CAMERA", r#", "focus": 3.97, "aperture": 0.3"#).replace("MATERIALS", "");
    let s = parse_shot(&text, None).expect("shot parses");
    let mut scene = ball(&s);
    scene.mats[0].emissive = [4.0; 3];
    scene.add_mesh("wall", None, &make_box(80.0, 0.1, 80.0, 0));
    let wall = std::sync::Arc::make_mut(&mut scene.parts[1]);
    wall.pos.iter_mut().for_each(|p| p[1] += 30.0);
    wall.center[1] += 30.0;
    (scene.mats[1].base, scene.mats[1].roughness) = ([0.0; 3], 1.0);
    render_rgb_on(&s, &scene, 1, 2)
}
