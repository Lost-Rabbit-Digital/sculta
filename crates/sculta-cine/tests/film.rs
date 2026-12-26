//! What a shot has for the look of film: retimed takes, smooth motion blur, sun shafts,
//! sky light, grading, camera kicks, prints in the snow and cloth that swings.

use sculta_cine::{render_rgb, shot::Shot, Scene};

fn parsed(json: &str) -> Shot {
    serde_json::from_str(json).expect("shot parses")
}

fn shot(json: &str) -> Shot {
    let s = parsed(json);
    s.validate().expect("shot is valid");
    s
}

/// `extra` goes in front of the shot's other settings.
fn with(base: &str, extra: &str) -> String {
    base.replacen('{', &format!("{{{extra},"), 1)
}

fn scene() -> Scene {
    let mut scene = Scene::new();
    scene.add_mesh("floor", Some("floor".into()), &sculta_core::primitives::make_box(20.0, 20.0, 0.2, 0));
    scene.add_mesh("cube", Some("mover".into()), &sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0));
    scene
}

const CORNER: &str = r#"{
  "width": 160, "height": 120, "frames": [1, 1],
  "models": [],
  "groups": {"floor": {"loc": [0, 0, -1.1]}, "mover": {}},
  "cameras": [{"start": 1, "lens": 40, "eye": [9, 0, 5], "target": [0, 0, -0.5]}],
  "world": {"color": [0.5, 0.5, 0.5], "ambient": [0.6, 0.6, 0.6]}
}"#;

/// A bright box crossing a black frame, 3 m a frame.
const DASH: &str = r#"{
  "width": 160, "height": 90, "frames": [1, 9], "samples": 4, "shutter": 0.5,
  "models": [],
  "groups": {"floor": {"visible": false}, "mover": {"loc": [[1, [0, -12, 0]], [9, [0, 12, 0]]]}},
  "cameras": [{"start": 1, "lens": 35, "eye": [20, 0, 0], "target": [0, 0, 0]}],
  "world": {"color": [0, 0, 0], "ambient": [0.8, 0.8, 0.8]}
}"#;

fn px(rgb: &[u8], w: usize, x: usize, y: usize) -> [i32; 3] {
    let i = 3 * (y * w + x);
    [0, 1, 2].map(|k| i32::from(rgb[i + k]))
}

fn mean(rgb: &[u8]) -> f32 {
    rgb.iter().map(|&v| f32::from(v)).sum::<f32>() / rgb.len() as f32
}

#[test]
fn an_edit_cuts_and_slows_the_scene() {
    let s = shot(&with(DASH, r#""edit": [{"from": 2, "to": 4}, {"from": 5, "to": 7, "speed": 0.5}]"#));
    let at: Vec<f32> = s.edited().iter().map(|m| m.at).collect();
    assert_eq!(at, [2.0, 3.0, 5.0, 5.5, 6.0, 6.5]);
    assert_eq!(s.written(), [1, 6], "the finished film counts its own frames");
    // A frame of the edit is the scene's frame, and slow motion shows what lies between two.
    let (plain, scene) = (shot(DASH), scene());
    assert_eq!(render_rgb(&s, &scene, 2), render_rgb(&plain, &scene, 3));
    let between = render_rgb(&s, &scene, 4);
    assert_ne!(between, render_rgb(&plain, &scene, 5));
    assert_ne!(between, render_rgb(&plain, &scene, 6));
    // A ramp slows evenly and never stops.
    let ramp = shot(&with(DASH, r#""edit": [{"from": 1, "to": 9, "speed": [[1, 1], [5, 0.25]]}]"#));
    let steps: Vec<f32> = ramp.edited().windows(2).map(|w| w[1].at - w[0].at).collect();
    assert!(steps.windows(2).all(|w| w[1] <= w[0] + 1e-4) && steps.iter().all(|s| *s > 0.2), "{steps:?}");
    assert!(parsed(&with(DASH, r#""edit": [{"from": 4, "to": 4}]"#)).validate().is_err(), "an empty take");
}

#[test]
fn smooth_motion_blur_has_no_copies() {
    let scene = scene();
    // The row through the box: how often it turns from brighter to darker or back by more than noise.
    let turns = |how: &str| {
        let rgb = render_rgb(&shot(&with(DASH, &format!(r#""motion_blur": "{how}""#))), &scene, 5);
        let row: Vec<i32> = (0..160).map(|x| px(&rgb, 160, x, 45)[1]).collect();
        let (mut n, mut up, mut last) = (0, true, 0);
        for v in row {
            if (up && v < last - 6) || (!up && v > last + 6) {
                n += 1;
                up = !up;
                last = v;
            } else if (up && v > last) || (!up && v < last) {
                last = v;
            }
        }
        (n, mean(&rgb))
    };
    let ((stepped, a), (smooth, b)) = (turns("samples"), turns("smooth"));
    assert!(smooth <= 1, "one rise and one fall: {smooth} turns");
    assert!(stepped >= smooth, "{stepped} {smooth}");
    assert!((a - b).abs() < 0.12 * a, "as much light in all: {a} {b}");
    // Nothing moves: the same picture.
    let still = |how: &str| render_rgb(&shot(&with(CORNER, &format!(r#""samples": 4, "shutter": 0.5, "motion_blur": "{how}""#))), &scene, 1);
    assert_eq!(still("samples"), still("smooth"));
    assert!(parsed(&with(DASH, r#""motion_blur": "comic""#)).validate().is_err());
}

#[test]
fn smooth_blur_draws_fast_puffs_as_streaks() {
    let scene = Scene::new();
    // Columns lit by one spark crossing the view.
    let lit = |how: &str| {
        let rgb = render_rgb(
            &shot(&with(
                &DASH.replace(r#""floor": {"visible": false}, "#, ""),
                &format!(
                    r#""fps": 24, "motion_blur": "{how}", "particles": [{{"pos": [0, -6, 0], "frames": [1, 1], "rate": 1, "life": 20,
                       "velocity": [0, 60, 0], "drag": 0, "size": [0.04, 0.04], "alpha": [1, 1], "color": [[1, 1, 1], [1, 1, 1]], "glow": 30}}]"#
                ),
            )),
            &scene,
            4,
        );
        (0..160).filter(|&x| (40..50).any(|y| px(&rgb, 160, x, y)[1] > 12)).collect::<Vec<_>>()
    };
    let (dots, streak) = (lit("samples"), lit("smooth"));
    let gaps = |c: &[usize]| c.windows(2).filter(|w| w[1] > w[0] + 1).count();
    assert!(gaps(&dots) >= 2, "one dot a sub-frame: {dots:?}");
    assert!(streak.len() > dots.len() && gaps(&streak) == 0, "{streak:?}");
}

#[test]
fn the_sun_draws_shafts_past_a_shadow() {
    let scene = scene();
    // The camera looks towards a low sun, half hidden by the box.
    let render = |sun: f32| {
        render_rgb(
            &shot(&with(
                &CORNER.replace("[0.5, 0.5, 0.5]", "[0, 0, 0]").replace("[9, 0, 5]", "[9, 0, 0]").replace("[0, 0, -0.5]", "[0, 0, 0]"),
                &format!(
                    r#""samples": 8, "fog": {{"color": [0, 0, 0], "density": 0.05, "sun": {sun}}},
                       "lights": [{{"type": "sun", "dir": [1, 0, -0.02], "energy": 6, "shadow": true}}]"#
                ),
            )),
            &scene,
            1,
        )
    };
    let (dark, lit) = (render(0.0), render(1.0));
    let gain = |x: usize, y: usize| px(&lit, 160, x, y)[1] - px(&dark, 160, x, y)[1];
    assert!(gain(8, 30) > 20, "the open air lights up: {}", gain(8, 30));
    assert!(gain(80, 60) < gain(8, 30) / 2, "less in the shadow of the box: {} {}", gain(80, 60), gain(8, 30));
}

#[test]
fn sky_light_comes_from_where_the_sky_is_bright() {
    let sky = |sky_light: f32| {
        let s = CORNER.replace(
            r#""world": {"color": [0.5, 0.5, 0.5], "#,
            &format!(r#""world": {{"daylight": {{"elevation": 8, "azimuth": 0, "sun": false}}, "sky_light": {sky_light}, "#),
        );
        let s = shot(&s.replace(r#""floor": {"loc": [0, 0, -1.1]}, "#, "").replace("[9, 0, 5]", "[6, 5, 4]"));
        let mut scene = sculta_cine::load_scene(&s, std::path::Path::new(".")).expect("the sky loads");
        scene.add_mesh("cube", Some("mover".into()), &sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0));
        render_rgb(&s, &scene, 1)
    };
    let spread = |rgb: &[u8]| {
        let v: Vec<i32> = [(80, 40), (62, 72), (98, 72)].iter().map(|&(x, y)| px(rgb, 160, x, y).iter().sum()).collect();
        v.iter().max().expect("spots") - v.iter().min().expect("spots")
    };
    let (flat, shaped) = (spread(&sky(0.0)), spread(&sky(1.0)));
    assert!(flat <= 3, "one ambient colour lights every side alike: {flat}");
    assert!(shaped > 15, "the sky lights each side its own way: {shaped}");
}

#[test]
fn a_grade_tints_shadows_and_highlights_apart() {
    let mut scene = scene();
    scene.mats.iter_mut().for_each(|m| m.base = [0.5; 3]);
    let lit = with(CORNER, r#""lights": [{"type": "sun", "dir": [1, 0, -0.4], "energy": 4}]"#).replace("[0.6, 0.6, 0.6]", "[0.05, 0.05, 0.05]");
    let render = |post: &str| render_rgb(&shot(&with(&lit, &format!(r#""post": {{{post}}}"#))), &scene, 1);
    let plain = render("");
    let graded = render(r#""grade": {"shadows": [0.8, 1, 1.3], "highlights": [1.2, 1, 0.8]}"#);
    let warm = |rgb: &[u8], i: usize| i32::from(rgb[3 * i]) - i32::from(rgb[3 * i + 2]);
    let (mut dark, mut bright) = (0, 0);
    for i in 0..160 * 120 {
        match plain[3 * i + 1] {
            8..=60 => dark += (warm(&graded, i) - warm(&plain, i)).signum(),
            200..=250 => bright += (warm(&graded, i) - warm(&plain, i)).signum(),
            _ => {}
        }
    }
    assert!(dark < 0 && bright > 0, "cool shadows, warm highlights: {dark} {bright}");
    let grey = render(r#""grade": {"saturation": 0, "shadows": [1, 1, 1], "highlights": [1, 1, 1]}"#);
    assert!(grey.chunks(3).all(|p| p[0].abs_diff(p[2]) <= 1));
}

#[test]
fn a_kick_jolts_the_camera_and_dies_away() {
    let cam = |shake: &str| {
        shot(&format!(
            r#"{{"width": 64, "height": 48, "fps": 24, "frames": [1, 100], "models": [],
              "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 1], "target": [0, 0, 1], "shake": {shake}}}]}}"#
        ))
    };
    let s = cam(r#"{"angle": 0, "offset": 0, "kicks": [[20, 2]]}"#);
    let turn = |f: f32| {
        let (a, b) = (sculta_cine::view_at_time(&s, 1, 1.0, [0.0; 2]).fwd, sculta_cine::view_at_time(&s, 1, f, [0.0; 2]).fwd);
        let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt().asin().to_degrees()
    };
    assert!(turn(19.9) < 1e-3, "nothing before the blow");
    let most = |a: i32, b: i32| (a * 10..b * 10).map(|f| turn(f as f32 / 10.0)).fold(0.0f32, f32::max);
    let (hit, later, gone) = (most(20, 24), most(28, 34), most(45, 60));
    assert!(hit > 0.4 && hit < 2.5, "{hit}");
    assert!(later < 0.6 * hit && gone < 1e-3, "{hit} {later} {gone}");
}

#[test]
fn prints_appear_and_dent() {
    let scene = scene();
    let low = with(CORNER, r#""lights": [{"type": "sun", "dir": [-1, 0.3, -0.3], "energy": 3}]"#).replace(r#""mover": {}"#, r#""mover": {"visible": false}"#);
    let render = |extra: &str, f: i32| {
        let print = format!(r#""decals": [{{"pos": [3, 0, -1], "radius": [1, 1], "depth": 0.4, "color": [0.5, 0.5, 0.5]{extra}}}]"#);
        render_rgb(&shot(&with(&low, &print).replace(r#""frames": [1, 1]"#, r#""frames": [1, 9]"#)), &scene, f)
    };
    let clean = render_rgb(&shot(&low), &scene, 1);
    let late = |f| render(r#", "from": 5"#, f);
    assert_eq!(late(4), clean, "not there yet");
    assert_ne!(late(5), clean);
    // Without colour of its own, a dent still shows by its lit and shaded walls.
    let dent = render(r#", "alpha": 0, "dent": 0.3"#, 1);
    let (mut up, mut down) = (0, 0);
    for (a, b) in dent.iter().zip(&clean) {
        up += usize::from(i32::from(*a) > i32::from(*b) + 5);
        down += usize::from(i32::from(*a) < i32::from(*b) - 5);
    }
    assert!(up > 20 && down > 20, "one wall catches the light, the other loses it: {up} {down}");
}

#[test]
fn puffs_can_be_born_in_a_box() {
    let s = shot(&with(CORNER, r#""fps": 24, "particles": [{"pos": [0, 0, 5], "frames": [1, 2], "rate": 300, "life": 9, "size": [0.1, 0.1], "radius": [4, 2, 0.5]}]"#));
    let puffs = sculta_cine::particles::at(&s, 2.0);
    let far = |k: usize| puffs.iter().map(|p| (p.pos[k] - [0.0, 0.0, 5.0][k]).abs()).fold(0.0f32, f32::max);
    for (k, r) in [4.0, 2.0, 0.5].into_iter().enumerate() {
        assert!(far(k) <= r + 0.05 && far(k) > 0.85 * r, "axis {k}: {} of {r}", far(k));
    }
}

#[test]
fn puffs_can_be_pictures_from_a_sheet() {
    use sculta_cine::particles::{at, Sheet};
    // Two pictures side by side: the first shows in its left half only, the second is empty.
    let px: Vec<[u8; 4]> = (0..32 * 16).map(|i| [128, 128, 128, if i % 32 < 8 { 255 } else { 0 }]).collect();
    let sheet = std::sync::Arc::new(Sheet::new(32, 16, &px, [2, 1]));
    let text = |play: &str| with(CORNER, &format!(r#""fps": 24, "particles": [{{"pos": [0, -2, 1], "frames": [1, 1], "rate": 1, "life": 20, "size": [0.6, 0.6],
        "alpha": [1, 1], "color": [[1, 0, 0], [1, 0, 0]], "glow": 3, "sheet": {{"image": "x.png", "grid": [2, 1], "mirror": false{play}}}}}]"#));
    let s = shot(&text(""));
    let shown = |f: f32| at(&s, f)[0].pic.expect("a picture").at;
    assert!(shown(2.0) < 0.1 && shown(19.0) > 0.85, "once through the sheet in a life: {} {}", shown(2.0), shown(19.0));
    let held = shot(&text(r#", "play": 0"#));
    let pic = |f: f32| at(&held, f)[0].pic.expect("a picture").at;
    assert!(pic(2.0) == pic(19.0) && pic(2.0).fract() == 0.0, "play 0 holds one picture");
    let mut scene = scene();
    scene.sheets = vec![Some(std::sync::Arc::clone(&sheet))];
    let on = at(&s, 1.5)[0].pic.expect("a picture");
    let (left, right) = (sheet.sample(&on, -0.5, 0.0, 8.0), sheet.sample(&on, 0.5, 0.0, 8.0));
    assert!(left[3] > 0.9 && right[3] < 0.05, "{left:?} {right:?}");
    assert!((left[0] / left[3] - 1.0).abs() < 0.02, "brightness is evened out to 1: {left:?}");
    let missing = r#""particles": [{"pos": [0,0,0], "frames": [1,1], "rate": 1, "life": 2, "size": [1,1], "sheet": {"image": "nowhere.png"}}]"#;
    let e = sculta_cine::load_scene(&shot(&with(CORNER, missing)), std::path::Path::new(".")).err().expect("no such file");
    assert!(e.contains("nowhere.png"), "{e}");
}

#[test]
fn quick_shading_is_close_to_full() {
    let scene = scene();
    let render = |how: &str| {
        let s = with(CORNER, &format!(r#""shading": "{how}", "samples": 16, "lights": [{{"type": "sun", "dir": [-1, 0.3, -0.6], "energy": 3, "shadow": true}}]"#));
        render_rgb(&shot(&s), &scene, 1)
    };
    let (full, quick) = (render("full"), render("quick"));
    let mse = full.iter().zip(&quick).map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2)).sum::<f64>() / full.len() as f64;
    let psnr = 10.0 * (255.0f64.powi(2) / mse.max(1e-9)).log10();
    assert!(psnr > 42.0, "{psnr}");
}

#[test]
fn springs_let_bones_swing_behind_the_clip() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let dir = std::env::temp_dir().join(format!("sculta-springs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp folder");
    std::fs::copy(data.join("bend.glb"), dir.join("bend.glb")).expect("copy the rig");
    let sidecar = |stiffness: f32, gravity: f32| {
        let json = format!(r#"[{{"root": "Upper", "end": "Upper", "stiffness": {stiffness}, "drag": 0.4, "gravity": {gravity}, "end_length": 1, "end_axis": "+Y"}}]"#);
        std::fs::write(dir.join("bend.glb.springs.json"), json).expect("write springs");
    };
    let tip = |springs: &str, f: f32| {
        let s = shot(&format!(
            r#"{{"width": 32, "height": 24, "fps": 24, "frames": [1, 49], "models": [{{"glb": "bend.glb", "clip": {{"name": "bend"{springs}}}}}],
              "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 1.4], "target": [0, 0, 1.2]}}]}}"#
        ));
        let mut scene = sculta_cine::load_scene(&s, &dir).expect("the rig loads");
        sculta_cine::skin::pose(&mut scene, 24.0, f);
        scene.parts.iter().find(|p| p.name == "tip").expect("part").center
    };
    let far = |a: [f32; 3], b: [f32; 3]| (0..3).map(|k| (a[k] - b[k]).powi(2)).sum::<f32>().sqrt();
    sidecar(1000.0, 0.0);
    let clip = tip("", 19.0);
    assert!(far(tip(r#", "springs": {}"#, 19.0), clip) < 0.05, "a stiff bone follows the clip");
    sidecar(3.0, 0.0);
    let lag = far(tip(r#", "springs": {}"#, 19.0), clip);
    assert!(lag > 0.05 && lag < 1.5, "a loose one comes after it: {lag}");
    sidecar(0.0, 9.0);
    let hangs = tip(r#", "springs": {"wind": [0.5, 0, 0]}"#, 1.0);
    assert!(hangs[2] < 0.0, "a heavy, limp one hangs: {hangs:?}");
    let kept = tip(r#", "springs": {"wind": [0.5, 0, 0], "floor": 0.6}"#, 1.0);
    assert!(kept[2] > 0.45, "above the floor: {kept:?}");
    // In a list of clips each swings on its own, and only those that ask for it.
    sidecar(3.0, 0.0);
    let second = |springs: &str| {
        let s = shot(&format!(
            r#"{{"width": 32, "height": 24, "fps": 24, "frames": [1, 97],
              "models": [{{"glb": "bend.glb", "clips": [{{"name": "bend", "start": 1}}, {{"name": "bend", "start": 49{springs}}}]}}],
              "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 1.4], "target": [0, 0, 1.2]}}]}}"#
        ));
        let mut scene = sculta_cine::load_scene(&s, &dir).expect("the rig loads");
        [19.0, 67.0].map(|f| {
            sculta_cine::skin::pose(&mut scene, 24.0, f);
            scene.parts.iter().find(|p| p.name == "tip").expect("part").center
        })
    };
    let ([first, plain], [same, loose]) = (second(""), second(r#", "springs": {}"#));
    assert!(far(first, same) < 1e-5, "the first clip has no springs");
    assert!((far(loose, plain) - lag).abs() < 0.01, "the second swings as it does alone");
    std::fs::remove_dir_all(&dir).expect("clean up");
}
