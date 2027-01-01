//! The opt-in photoreal style, against scenes whose light can be worked out by hand.

use sculta_cine::{linear_to_srgb, parse_shot, render_rgb, render_rgb_on, shot::Shot, sky::Sky, srgb_to_linear, Scene};
use sculta_core::{mesh::PolyMesh, primitives::{make_box, make_sphere}};

const SHOT: &str = r#"{
  "width": 32, "height": 24, "frames": [1, 2], "models": [],
  "cameras": [{"start": 1, "lens": 60, "eye": EYE, "target": [0, 0, 0]}],
  "style": "photoreal" STYLE
}"#;

fn shot(eye: &str, extra: &str) -> Shot {
    let s = parse_shot(&SHOT.replace("EYE", eye).replace("STYLE", extra), None).expect("shot parses");
    s.validate().expect("shot is valid");
    s
}

fn scene(sky: [f32; 3], parts: Vec<(&str, PolyMesh)>) -> Scene {
    let mut s = Scene::new();
    s.sky = Sky::flat(sky);
    for (name, m) in parts {
        s.add_mesh(name, None, &m);
    }
    s
}

/// A face `size` metres square in the plane z = 0, seen from above, twice as a thin slab.
fn floor(size: f64) -> PolyMesh {
    let mut m = make_box(size, size, 0.02, 0);
    for v in &mut m.verts {
        v.z -= 0.01;
    }
    m
}

/// Mean linear colour over the picture.
fn mean(img: &[u8]) -> [f32; 3] {
    let n = (img.len() / 3) as f32;
    [0, 1, 2].map(|k| img.iter().skip(k).step_by(3).map(|&v| srgb_to_linear(f32::from(v) / 255.0)).sum::<f32>() / n)
}

fn near(got: [f32; 3], want: f32, within: f32, what: &str) {
    assert!(got.iter().all(|g| (g / want - 1.0).abs() < within), "{what}: {got:?}, expected {want}");
}

const RAW: &str = r#", "photoreal": {"samples": 256, "denoise": false, "clamp": 0}"#;

#[test]
fn a_lossless_ball_in_even_light_cannot_be_seen() {
    for (metallic, roughness, transmission) in [(0.0, 0.0, 0.0), (0.0, 0.5, 0.0), (0.0, 1.0, 0.0), (1.0, 0.05, 0.0), (1.0, 0.5, 0.0), (1.0, 1.0, 0.0), (0.5, 0.4, 0.0), (0.0, 0.0, 1.0)] {
        let mut s = scene([0.5; 3], vec![("ball", make_sphere(1.0, 24, 16, 0))]);
        let m = &mut s.mats[0];
        (m.base, m.metallic, m.roughness, m.transmission) = ([1.0; 3], metallic, roughness, transmission);
        let img = render_rgb_on(&shot("[0, -5, 0]", RAW), &s, 1, 4);
        near(mean(&img), 0.5, 0.015, &format!("metallic {metallic}, roughness {roughness}, transmission {transmission}"));
        // Not only on average: the middle of the ball, too.
        let c = 3 * (12 * 32 + 16);
        near([0, 1, 2].map(|k| srgb_to_linear(f32::from(img[c + k]) / 255.0)), 0.5, 0.08, "its middle");
    }
}

#[test]
fn sun_and_lamp_light_a_dull_floor_as_much_as_they_should() {
    let mut s = scene([0.0; 3], vec![("floor", floor(40.0))]);
    let m = &mut s.mats[0];
    // Without a reflection on top, light sent on is base x irradiance / pi.
    (m.base, m.roughness, m.ior) = ([0.5; 3], 1.0, 1.0);
    let sun = shot("[0, 0, 4]", &format!(r#", "lights": [{{"type": "sun", "dir": [0, 1, -1], "energy": 3}}] {RAW}"#));
    let want = 0.5 * 3.0 * 0.5f32.sqrt() / std::f32::consts::PI;
    near(mean(&render_rgb(&sun, &s, 1)), want, 0.02, "sun");
    let lamp = shot("[0, 0, 0.2]", &format!(r#", "lights": [{{"type": "point", "pos": [0, 0, 5], "energy": 600}}] {RAW}"#));
    let pi = std::f32::consts::PI;
    near(mean(&render_rgb(&lamp, &s, 1)), 0.5 * 600.0 / (4.0 * pi * pi * 25.0), 0.02, "lamp");
}

/// A room without openings, seen from inside.
fn closed_room() -> PolyMesh {
    let mut m = make_box(4.0, 4.0, 4.0, 0);
    for f in &mut m.faces {
        f.verts.reverse();
    }
    m
}

#[test]
fn light_bounces_in_a_closed_glowing_room_until_it_adds_up() {
    let mut s = scene([9.0; 3], vec![("room", closed_room())]);
    let m = &mut s.mats[0];
    (m.base, m.roughness, m.ior, m.emissive) = ([0.6; 3], 1.0, 1.0, [0.2; 3]);
    let at = |bounces: usize| {
        let set = format!(r#", "photoreal": {{"samples": 256, "denoise": false, "clamp": 0, "bounces": {bounces}}}"#);
        mean(&render_rgb_on(&shot("[1, 1, 1]", &set), &s, 1, 4))
    };
    // Every wall sends on 0.6 of what every wall sends out: 0.2 (1 + 0.6 + 0.36 + ...).
    near(at(0), 0.2 * 1.6, 0.03, "light straight from the walls");
    near(at(1), 0.2 * (1.0 + 0.6 + 0.36), 0.03, "one bounce");
    near(at(40), 0.2 / 0.4, 0.03, "all bounces");
}

#[test]
fn a_glow_with_keyed_strength_lights_the_room_by_its_frame() {
    let mut s = scene([9.0; 3], vec![("room", closed_room())]);
    let m = &mut s.mats[0];
    (m.base, m.roughness, m.ior, m.emissive) = ([0.6; 3], 1.0, 1.0, [0.2; 3]);
    let set = format!(r#", "photoreal": {{"samples": 256, "denoise": false, "clamp": 0, "bounces": 1}}, "materials": {{"{}": {{"emissive_strength": [[1, 4], [2, 1]]}}}}"#, m.name);
    let shot = shot("[1, 1, 1]", &set);
    let at = |f: i32| mean(&render_rgb_on(&shot, &s, f, 4));
    // Both what the camera sees of the walls and what they light each other with.
    near(at(1), 0.2 * (1.0 + 0.6 + 0.36), 0.03, "at its most");
    near(at(2), 0.25 * 0.2 * (1.0 + 0.6 + 0.36), 0.03, "a quarter of that");
}

/// A dark box with a window in its +X side, and the floor under it.
fn cell() -> PolyMesh {
    use sculta_core::math::Vec3;
    let mut m = make_box(4.0, 4.0, 3.0, 0);
    // Walls as separate slabs around the opening.
    let slabs: [([f64; 3], [f64; 3]); 9] = [
        ([4.4, 4.4, 0.2], [0.0, 0.0, -1.6]),
        ([4.4, 4.4, 0.2], [0.0, 0.0, 1.6]),
        ([4.4, 0.2, 3.0], [0.0, 2.1, 0.0]),
        ([4.4, 0.2, 3.0], [0.0, -2.1, 0.0]),
        ([0.2, 4.0, 3.0], [-2.1, 0.0, 0.0]),
        ([0.2, 4.0, 1.0], [2.1, 0.0, -1.0]),
        ([0.2, 4.0, 1.0], [2.1, 0.0, 1.0]),
        ([0.2, 1.5, 1.0], [2.1, 1.25, 0.0]),
        ([0.2, 1.5, 1.0], [2.1, -1.25, 0.0]),
    ];
    m.verts.clear();
    m.faces.clear();
    for (size, at) in slabs {
        let b = make_box(size[0], size[1], size[2], 0);
        let first = m.verts.len();
        m.verts.extend(b.verts.iter().map(|&v| v + Vec3::new(at[0], at[1], at[2])));
        m.faces.extend(b.faces.into_iter().map(|mut f| {
            for v in &mut f.verts {
                *v += first;
            }
            f
        }));
    }
    m
}

#[test]
fn a_portal_makes_a_window_smoother_not_brighter() {
    let mut s = scene([4.0; 3], vec![("cell", cell())]);
    (s.mats[0].base, s.mats[0].roughness) = ([0.7; 3], 0.6);
    let render = |samples: usize, portal: &str| {
        let set = format!(r#", "photoreal": {{"samples": {samples}, "denoise": false, "clamp": 0 {portal}}}"#);
        render_rgb_on(&shot("[1.5, -1, 0.5]", &set), &s, 1, 4)
    };
    let portal = r#", "portals": [{"pos": [2.1, 0, 0], "size": [1, 1], "dir": [-1, 0, 0]}]"#;
    let (long, with, without) = (render(4096, portal), render(64, portal), render(64, ""));
    let unlike = |a: &[u8]| a.iter().zip(&long).map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2)).sum::<f64>();
    let (a, b) = (mean(&with), mean(&render(4096, "")));
    assert!((a[1] / b[1] - 1.0).abs() < 0.03, "as bright: {a:?} {b:?}");
    assert!(unlike(&with) * 3.0 < unlike(&without), "smoother: {} {}", unlike(&with), unlike(&without));
}

#[test]
fn light_worked_out_ahead_is_as_bright_as_followed_to_the_end() {
    let mut s = scene([4.0; 3], vec![("cell", cell())]);
    (s.mats[0].base, s.mats[0].roughness) = ([0.8, 0.8, 0.5], 0.6);
    for haze in ["", r#", "haze": {"density": 0.15, "anisotropy": 0.4, "box": [[-2, -2, -1.5], [2, 2, 1.5]]}"#] {
        let render = |cache: bool| {
            let set = format!(
                r#", "lights": [{{"type": "sun", "dir": [-1, 0.2, -0.4], "energy": 20}}], "photoreal": {{"samples": 512, "denoise": false, "clamp": 0, "bounces": 10,
                "cache": {cache}, "portals": [{{"pos": [2.1, 0, 0], "size": [1, 1], "dir": [-1, 0, 0]}}] {haze}}}"#
            );
            mean(&render_rgb_on(&shot("[1.5, -1, 0.5]", &set), &s, 1, 4))
        };
        let (quick, full) = (render(true), render(false));
        for k in 0..3 {
            assert!((quick[k] / full[k] - 1.0).abs() < 0.03, "{quick:?} {full:?} with haze `{haze}`");
        }
    }
}

#[test]
fn sunlight_comes_through_a_pane_of_glass() {
    let at = |glass: bool, ior: f32| {
        let mut parts = vec![("floor", floor(20.0))];
        if glass {
            let mut pane = floor(20.0);
            for v in &mut pane.verts {
                v.z += 2.0;
            }
            parts.push(("pane", pane));
        }
        let mut s = scene([0.0; 3], parts);
        (s.mats[0].base, s.mats[0].roughness, s.mats[0].ior) = ([0.5; 3], 1.0, 1.0);
        if glass {
            (s.mats[1].base, s.mats[1].roughness, s.mats[1].transmission, s.mats[1].ior) = ([1.0; 3], 0.0, 1.0, ior);
        }
        let set = r#", "lights": [{"type": "sun", "dir": [0, 0, -1], "energy": 3}], "photoreal": {"samples": 256, "denoise": false, "clamp": 0, "bounces": 0}"#;
        mean(&render_rgb(&shot("[0, 0, 1]", set), &s, 1))[1]
    };
    let bare = at(false, 1.5);
    // Four per cent is lost at each of the two faces.
    assert!((at(true, 1.5) / bare - 0.96 * 0.96).abs() < 0.02, "{} of {bare}", at(true, 1.5));
    assert!((at(true, 1.0) / bare - 1.0).abs() < 0.02);
}

#[test]
fn haze_scatters_light_without_making_or_losing_any() {
    let mut s = scene([0.5; 3], vec![("ball", make_sphere(0.5, 16, 12, 0))]);
    (s.mats[0].base, s.mats[0].roughness) = ([1.0; 3], 1.0);
    let set = |color: &str, density: f32| {
        let h = format!(r#", "photoreal": {{"samples": 256, "denoise": false, "clamp": 0, "bounces": 64,
            "haze": {{"density": {density}, "color": {color}, "box": [[-2, -2, -2], [2, 2, 2]]}}}}"#);
        mean(&render_rgb_on(&shot("[0, -5, 0]", &h), &s, 1, 4))
    };
    near(set("[1, 1, 1]", 0.4), 0.5, 0.02, "all of it scattered on");
    // Black haze only takes away: 4 m of it past the ball, and everything behind is even.
    let black = set("[0, 0, 0]", 0.1)[1];
    assert!(black > 0.5 * (-0.45f32).exp() && black < 0.5 * (-0.3f32).exp(), "{black}");
}

#[test]
fn a_beam_shows_in_haze_and_not_in_clear_air() {
    let s = scene([0.0; 3], vec![("cell", cell())]);
    let look = |haze: &str| {
        let set = format!(r#", "lights": [{{"type": "sun", "dir": [-1, 0, -0.4], "energy": 20}}], "photoreal": {{"samples": 64, "bounces": 0, "haze": {{"density": {haze}}}}}"#);
        mean(&render_rgb_on(&shot("[0.5, -1.9, 0.9]", &set), &s, 1, 4))[1]
    };
    assert!(look("0.2") > look("0") + 0.005, "{} {}", look("0.2"), look("0"));
}

#[test]
fn the_filter_keeps_the_brightness_and_takes_the_noise() {
    let mut s = scene([4.0; 3], vec![("cell", cell())]);
    s.mats[0].base = [0.7; 3];
    let render = |samples: usize, denoise: bool| {
        let set = format!(r#", "photoreal": {{"samples": {samples}, "denoise": {denoise}, "clamp": 0, "portals": [{{"pos": [2.1, 0, 0], "size": [1, 1], "dir": [-1, 0, 0]}}]}}"#);
        render_rgb_on(&shot("[1.5, -1, 0.5]", &set), &s, 1, 4)
    };
    let (long, raw, filtered) = (render(4096, false), render(32, false), render(32, true));
    let unlike = |a: &[u8]| a.iter().zip(&long).map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2)).sum::<f64>();
    assert!(unlike(&filtered) * 3.0 < unlike(&raw), "{} {}", unlike(&filtered), unlike(&raw));
    let (a, b) = (mean(&filtered), mean(&long));
    assert!((a[1] / b[1] - 1.0).abs() < 0.03, "{a:?} {b:?}");
}

#[test]
fn the_style_is_opt_in_and_threads_do_not_change_the_picture() {
    let plain = SHOT.replace("EYE", "[0, -5, 0]").replace(r#""style": "photoreal" STYLE"#, r#""background": [0.5, 0.5, 0.5], "photoreal": {"samples": 4}"#);
    let off = parse_shot(&plain, None).expect("parses");
    assert!(off.real.is_none(), "settings alone do not turn it on");
    let on = parse_shot(&plain, Some("photoreal")).expect("parses");
    assert_eq!(on.real.as_ref().map(|r| (r.samples, r.bounces)), Some((4, 8)));
    assert!(parse_shot(&plain, Some("ps1")).expect("parses").retro.is_some());
    assert!(parse_shot(&SHOT.replace("EYE", "[0, -5, 0]").replace("STYLE", ""), Some("ps1")).is_err(), "one style at a time");
    assert!(parse_shot(&SHOT.replace("EYE", "[0, -5, 0]").replace("STYLE", r#", "photoreal": {"samples": 0}"#), None).is_err());
    let s = scene([0.5; 3], vec![("ball", make_sphere(1.0, 24, 16, 0))]);
    assert_eq!(render_rgb_on(&on, &s, 1, 1), render_rgb_on(&on, &s, 1, 3));
    assert_ne!(render_rgb(&on, &s, 1), render_rgb(&off, &s, 1));
    assert!(linear_to_srgb(0.5) > 0.7);
}

#[test]
fn ao_darkens_contact_and_nothing_else() {
    let s = scene([1.0; 3], vec![("floor", floor(8.0)), ("block", make_box(1.0, 1.0, 2.0, 0))]);
    let render = |ao: &str| render_rgb(&shot("[0, -0.01, 12]", &format!("{RAW}{ao}")), &s, 1);
    let (clean, dark) = (render(""), render(r#", "ao": {"radius": 1}"#));
    let left = |x: f32| {
        let i = 3 * (12 * 32 + (16.0 + x * 32.0 / 12.0 * 60.0 / 36.0) as usize);
        let at = |img: &[u8]| srgb_to_linear(f32::from(img[i]) / 255.0);
        at(&dark) / at(&clean)
    };
    assert!(left(0.8) < 0.85, "{}", left(0.8));
    assert!((left(2.0) - 1.0).abs() < 0.02, "{}", left(2.0));
}

#[test]
fn dirt_gathers_in_corners_and_nowhere_else() {
    // A block on a wide floor, from straight above.
    let render = |dirt: bool| {
        let mut s = scene([1.0; 3], vec![("floor", floor(8.0)), ("block", make_box(1.0, 1.0, 2.0, 0))]);
        if dirt {
            s.mats[0].wear = Some(serde_json::from_str(r#"{"color": [0, 0, 0], "corners": 1}"#).expect("wear parses"));
        }
        render_rgb(&shot("[0, -0.01, 12]", RAW), &s, 1)
    };
    let (clean, dirty) = (render(false), render(true));
    // Of the light at `x` metres along the middle row, how much is left.
    let left = |x: f32| {
        let at = |img: &[u8]| {
            let i = 3 * (12 * 32 + (16.0 + x * 32.0 / 12.0 * 60.0 / 36.0) as usize);
            srgb_to_linear(f32::from(img[i]) / 255.0)
        };
        at(&dirty) / at(&clean)
    };
    assert!(left(0.8) < 0.8, "{}", left(0.8));
    assert!((left(2.0) - 1.0).abs() < 0.02, "{}", left(2.0));
}
