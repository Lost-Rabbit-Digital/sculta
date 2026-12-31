use sculta_cine::{frame_path, render_rgb, shot::Shot, Scene};

fn shot(json: &str) -> Shot {
    let s: Shot = serde_json::from_str(json).expect("shot parses");
    s.validate().expect("shot is valid");
    s
}

fn cube_scene() -> Scene {
    let mut scene = Scene::new();
    let mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
    scene.add_mesh("cube", Some("mover".into()), &mesh);
    scene
}

const SHOT: &str = r#"{
  "width": 64, "height": 48, "frames": [1, 10],
  "models": [],
  "groups": {"mover": {"loc": [[1, [0, 0, 0]], [10, [0, 0, 100]]]}},
  "cameras": [{"start": 1, "lens": 50, "eye": [10, 0, 0], "target": [0, 0, 0]}],
  "lights": [{"type": "sun", "dir": [-1, 0.2, -0.3], "energy": 3}]
}"#;

#[test]
fn keyed_group_moves_part_out_of_view() {
    let s = shot(SHOT);
    let scene = cube_scene();
    let centre = |rgb: &[u8]| {
        let i = 3 * (24 * 64 + 32);
        [rgb[i], rgb[i + 1], rgb[i + 2]]
    };
    let first = render_rgb(&s, &scene, 1);
    let last = render_rgb(&s, &scene, 10);
    assert_ne!(centre(&first), [0, 0, 0], "cube covers the centre at frame 1");
    assert_eq!(centre(&last), [0, 0, 0], "cube has flown out of view by frame 10");
}

#[test]
fn camera_shake_wobbles_smoothly_about_the_keyed_camera() {
    let cam = |shake: &str| {
        shot(&format!(
            r#"{{"width": 64, "height": 48, "fps": 24, "frames": [1, 200], "models": [],
              "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 1], "target": [0, 0, 1]{shake}}}]}}"#
        ))
    };
    let still = cam("");
    let shaky = cam(r#", "shake": {"angle": [[1, 1], [100, 1], [101, 0]], "offset": 0.05, "speed": 3, "seed": 4}"#);
    let base = sculta_cine::view_at_time(&still, 1, 1.0, [0.0; 2]);
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut turns = Vec::new();
    for k in 0..400 {
        let f = 1.0 + k as f32 * 0.25;
        let v = sculta_cine::view_at_time(&shaky, 1, f, [0.0; 2]);
        // Still a right-handed orthonormal frame.
        assert!((dot(v.fwd, v.fwd) - 1.0).abs() < 1e-4 && dot(v.fwd, v.up).abs() < 1e-4 && dot(v.right, v.up).abs() < 1e-4);
        let turn = dot(v.fwd, base.fwd).clamp(-1.0, 1.0).acos().to_degrees();
        // Smooth: steps a tenth of a frame apart turn by small, nearly equal amounts.
        let step = |a: f32, b: f32| {
            let (p, q) = (sculta_cine::view_at_time(&shaky, 1, a, [0.0; 2]), sculta_cine::view_at_time(&shaky, 1, b, [0.0; 2]));
            let (a, b) = (p.fwd, q.fwd);
            let c = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
            dot(c, c).sqrt().atan2(dot(a, b)).to_degrees()
        };
        let (d1, d2) = (step(f, f + 0.1), step(f + 0.1, f + 0.2));
        assert!(d1 < 0.3 && (d1 - d2).abs() < 0.01, "jumps at {f}: {d1} then {d2}");
        if f <= 100.0 {
            turns.push(turn);
        } else if f >= 101.0 {
            assert!(turn < 1e-3, "angle keyed to 0 stops the turning at {f}: {turn}");
        }
    }
    let rms = (turns.iter().map(|t| t * t).sum::<f32>() / turns.len() as f32).sqrt();
    let most = turns.iter().copied().fold(0.0f32, f32::max);
    assert!(rms > 0.2 && rms < 1.5 && most < 3.0, "rms {rms}, most {most} degrees for angle 1");
    // The same seed gives the same wobble; frames without shake are untouched.
    let a = sculta_cine::view_at_time(&shaky, 1, 30.0, [0.0; 2]);
    assert_eq!(a.fwd, sculta_cine::view_at_time(&shaky, 1, 30.0, [0.0; 2]).fwd);
    assert_eq!(base.fwd, sculta_cine::view_at_time(&still, 1, 30.0, [0.0; 2]).fwd);
}

#[test]
fn camera_cuts_switch_at_their_start_frame() {
    let s = shot(&SHOT.replace(
        r#"[{"start": 1,"#,
        r#"[{"start": 5, "lens": 50, "eye": [-10, 0, 0], "target": [-20, 0, 0]}, {"start": 1,"#,
    ));
    assert_eq!(s.camera_at(4).start, 1);
    assert_eq!(s.camera_at(5).start, 5);
    let scene = Scene::new();
    assert_eq!(render_rgb(&s, &scene, 5).len(), 64 * 48 * 3);
}

#[test]
fn frame_patterns_expand() {
    assert_eq!(frame_path("f_%04d.png", 7).to_string_lossy(), "f_0007.png");
    assert_eq!(frame_path("f_####.png", 12).to_string_lossy(), "f_0012.png");
    assert_eq!(frame_path("still.png", 3).to_string_lossy(), "still.png");
}

#[test]
fn mip_chain_samples_texels_and_averages() {
    use sculta_cine::{sky::Image, tex::Mipped};
    // 2x2: left column red, right column blue (rows top-down).
    let px = vec![[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]];
    let m = Mipped::new(Image { w: 2, h: 2, px });
    let left = m.sample([0.25, 0.5], 0.0);
    let right = m.sample([0.75, 0.5], 0.0);
    assert!(left[0] > 0.99 && left[2] < 0.01, "{left:?}");
    assert!(right[2] > 0.99 && right[0] < 0.01, "{right:?}");
    let avg = m.sample([0.25, 0.5], 1.0);
    assert!((avg[0] - 0.5).abs() < 1e-3 && (avg[2] - 0.5).abs() < 1e-3, "{avg:?}");
}

#[test]
fn nearest_filter_shows_whole_texels() {
    use sculta_cine::{sky::Image, tex::Mipped};
    // 2x2, rows top-down: red green / blue white.
    let texels = vec![[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 1.0, 1.0]];
    let m = Mipped::new(Image { w: 2, h: 2, px: texels });
    // V points up, so the image's top row is v > 0.5. Near a texel's edge nothing blends in.
    assert_eq!(m.nearest([0.49, 0.51]), [1.0, 0.0, 0.0]);
    assert_eq!(m.nearest([0.51, 0.99]), [0.0, 1.0, 0.0]);
    assert_eq!(m.nearest([0.01, 0.49]), [0.0, 0.0, 1.0]);
    assert_eq!(m.nearest([0.99, 0.01]), [1.0, 1.0, 1.0]);
    // Repeats like `sample`, either way.
    assert_eq!(m.nearest([-0.51, 1.51]), m.nearest([0.49, 0.51]));

    // A half black, half white image across each face, as base colour and as glow.
    let mut data = Vec::new();
    let mut enc = png::Encoder::new(&mut data, 2, 1);
    enc.set_color(png::ColorType::Rgb);
    enc.write_header().expect("png header").write_image_data(&[0, 0, 0, 255, 255, 255]).expect("png data");
    let tex = sculta_core::mesh::Texture { name: "t".into(), mime: "image/png", data: data.into(), sampler: [0; 4], alpha: Default::default() };
    let scene_with = |f: &dyn Fn(&mut sculta_core::mesh::Material)| {
        let mut mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
        mesh.materials = vec![sculta_core::mesh::Material { name: "m".into(), color: [1.0; 4], ..Default::default() }];
        for face in &mut mesh.faces {
            face.uvs = face.verts.iter().map(|&v| [0.5 * mesh.verts[v].y as f32 + 0.5, 0.5]).collect();
        }
        f(&mut mesh.materials[0]);
        let mut scene = Scene::new();
        scene.add_mesh("cube", Some("mover".into()), &mesh);
        scene
    };
    let base = scene_with(&|m| m.base_color_tex = Some(tex.clone()));
    let glow = scene_with(&|m| {
        m.color = [0.0, 0.0, 0.0, 1.0];
        m.emissive = [1.0; 3];
        m.emissive_tex = Some(tex.clone());
    });
    let linear = shot(SHOT);
    let nearest = shot(&SHOT.replace(r#""models""#, r#""texture_filter": "nearest", "models""#));
    for scene in [&base, &glow] {
        // Pixels across the face's middle that are neither the black texel nor the white one.
        let blends = |s: &Shot| {
            let img = render_rgb(s, scene, 1);
            let row: Vec<u32> = (28..36).map(|x| lit(px(&img, 64, x, 24))).collect();
            let (lo, hi) = (row.iter().min().copied().unwrap_or(0), row.iter().max().copied().unwrap_or(0));
            assert!(hi > lo + 200, "both texels are in view: {row:?}");
            row.iter().filter(|&&v| v > lo + (hi - lo) / 5 && v < hi - (hi - lo) / 5).count()
        };
        assert_eq!(blends(&nearest), 0, "hard edges");
        assert!(blends(&linear) >= 2, "smooth by default: {}", blends(&linear));
    }
    // A change of filter is a change of picture to `--changed`.
    let key = |s: &Shot| sculta_cine::Renderer::bare(s, &base).frame_key(1);
    assert_ne!(key(&linear), key(&nearest));
    let bad: Shot = serde_json::from_str(&SHOT.replace(r#""models""#, r#""texture_filter": "cubic", "models""#)).expect("parses");
    assert!(bad.validate().is_err_and(|e| e.contains("cubic")));
}

#[test]
fn lens_effects_and_grain() {
    let scene = corner_scene();
    let with = |post: &str| shot(&CORNER.replace(r#""frames": [1, 1]"#, &format!(r#""frames": [1, 2], "post": {{{post}}}"#)));
    let plain = render_rgb(&with(""), &scene, 1);
    let at = |img: &[u8], x: usize, y: usize| -> i32 { (0..3).map(|k| img[3 * (y * 160 + x) + k] as i32).sum() };
    // Vignette: the corners darken, the middle does not.
    let vig = render_rgb(&with(r#""vignette": 0.6"#), &scene, 1);
    assert!((at(&vig, 80, 60) - at(&plain, 80, 60)).abs() <= 3);
    let corners = |img: &[u8]| -> i32 { [(2, 2), (157, 2), (2, 117), (157, 117)].iter().map(|&(x, y)| at(img, x, y)).sum() };
    assert!(corners(&plain) > 100 && corners(&vig) < corners(&plain) * 3 / 4, "{} vs {}", corners(&vig), corners(&plain));
    // Chromatic aberration moves red and blue only.
    let ca = render_rgb(&with(r#""chromatic": 3"#), &scene, 1);
    assert_ne!(ca, plain);
    assert!(ca.chunks_exact(3).zip(plain.chunks_exact(3)).all(|(a, b)| a[1] == b[1]), "green stays put");
    // Grain: new every frame, the same for the same frame, and about zero on average.
    let grainy = with(r#""grain": 0.05, "grain_size": 1.5"#);
    let (g1, g2) = (render_rgb(&grainy, &scene, 1), render_rgb(&grainy, &scene, 2));
    assert_eq!(render_rgb(&with(""), &scene, 2), plain, "the scene itself does not change");
    assert_ne!(g1, g2);
    assert_eq!(g1, render_rgb(&grainy, &scene, 1));
    assert!((mean(&g1) - mean(&plain)).abs() < 1.0, "{} vs {}", mean(&g1), mean(&plain));
    // All three off is the default.
    assert_eq!(render_rgb(&with(r#""vignette": 0, "chromatic": 0, "grain": 0"#), &scene, 1), plain);
}

#[test]
fn agx_maps_black_to_black_and_compresses_highlights() {
    let black = sculta_cine::post::agx([0.0; 3], false);
    assert!(black.iter().all(|&c| c < 0.01), "{black:?}");
    let hot = sculta_cine::post::agx([50.0; 3], false);
    assert!(hot.iter().all(|&c| c <= 1.05 && c > 0.8), "{hot:?}");
    let mid = sculta_cine::post::agx([0.18; 3], false);
    assert!(mid[0] > 0.05 && mid[0] < 0.5, "{mid:?}");
}

#[test]
fn faded_translucent_part_blends_over_the_background() {
    // A cube with a material that fades out along X: blended, so the pixel lies
    // between the background and the emissive colour.
    let mut scene = Scene::new();
    let mut mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
    mesh.materials = vec![sculta_core::mesh::Material {
        name: "glow".into(),
        color: [0.0, 0.0, 0.0, 1.0],
        emissive: [1.0, 1.0, 1.0],
        double_sided: true,
        ..Default::default()
    }];
    scene.add_mesh("cube", None, &mesh);
    scene.mats[0].fade = Some(sculta_cine::shot::Fade { axis: "x".into(), from: [0.0, 0.5], to: [1.0, 0.5] });
    let s = shot(r#"{
      "width": 32, "height": 32, "frames": [1, 1], "models": [], "samples": 4,
      "cameras": [{"start": 1, "lens": 50, "eye": [10, 0, 0], "target": [0, 0, 0]}]
    }"#);
    let rgb = render_rgb(&s, &scene, 1);
    let c = rgb[3 * (16 * 32 + 16)];
    assert!(c > 60 && c < 250, "half-transparent white over black, got {c}");
}

fn px(rgb: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
    let i = 3 * (y * w + x);
    [rgb[i], rgb[i + 1], rgb[i + 2]]
}

fn lit(p: [u8; 3]) -> u32 {
    p.iter().map(|&c| c as u32).sum()
}

const STILL: &str = r#"{
  "width": 64, "height": 48, "frames": [1, 10],
  "models": [],
  "groups": {"mover": GROUP},
  "cameras": [{"start": 1, "lens": 50, "eye": [10, 0, 0], "target": [0, 0, 0]}],
  "lights": [{"type": "sun", "dir": [-1, 0.2, -0.3], "energy": 3}]
}"#;

#[test]
fn keyed_scale_grows_a_group_about_its_pivot() {
    let s = shot(&STILL.replace("GROUP", r#"{"scale": [[1, 0], [10, 1.5]]}"#));
    let scene = cube_scene();
    assert_eq!(px(&render_rgb(&s, &scene, 1), 64, 32, 24), [0, 0, 0], "scale 0 draws nothing");
    // At 1.5 the 2 m cube is 3 m wide: a pixel 1.2 m off-centre is covered, which the unscaled cube misses.
    let edge = |rgb: &[u8]| px(rgb, 64, 32, 24 - 13);
    let big = render_rgb(&s, &scene, 10);
    assert_ne!(px(&big, 64, 32, 24), [0, 0, 0]);
    assert_ne!(edge(&big), [0, 0, 0], "grown cube reaches the edge pixel");
    let unit = shot(&STILL.replace("GROUP", "{}"));
    assert_eq!(edge(&render_rgb(&unit, &scene, 10)), [0, 0, 0], "unscaled cube does not");
}

#[test]
fn visible_steps_hide_and_show_a_group() {
    let s = shot(&STILL.replace("GROUP", r#"{"visible": [[1, true], [4, false], [8, true]]}"#));
    let scene = cube_scene();
    assert!(s.groups["mover"].visible.as_ref().unwrap().at(3.9));
    assert_ne!(px(&render_rgb(&s, &scene, 3), 64, 32, 24), [0, 0, 0]);
    assert_eq!(px(&render_rgb(&s, &scene, 5), 64, 32, 24), [0, 0, 0], "hidden from frame 4");
    assert_ne!(px(&render_rgb(&s, &scene, 8), 64, 32, 24), [0, 0, 0], "shown again on frame 8");
}

#[test]
fn keyed_alpha_fades_a_group_and_children_inherit_it() {
    let s = shot(&STILL.replace("GROUP", r#"{"alpha": [[1, 1], [10, 0]]}, "child": {"parent": "mover", "alpha": 0.5}"#));
    assert!((s.group_alpha("child", 1.0) - 0.5).abs() < 1e-6);
    assert!((s.group_alpha("child", 5.5) - 0.25).abs() < 1e-6);
    let scene = cube_scene();
    let full = lit(px(&render_rgb(&s, &scene, 1), 64, 32, 24));
    let half = lit(px(&render_rgb(&s, &scene, 5), 64, 32, 24));
    let gone = lit(px(&render_rgb(&s, &scene, 10), 64, 32, 24));
    assert!(full > half && half > gone && gone == 0, "{full} > {half} > {gone} == 0");
}

#[test]
fn keyed_light_energy_and_exposure_change_brightness() {
    let s = shot(&STILL.replace("GROUP", "{}").replace(r#""energy": 3"#, r#""energy": [[1, 0.5], [10, 6]], "color": [[1, [1, 1, 1]], [10, [1, 0.6, 0.3]]]"#));
    let scene = cube_scene();
    let (dim, bright) = (px(&render_rgb(&s, &scene, 1), 64, 32, 24), px(&render_rgb(&s, &scene, 10), 64, 32, 24));
    assert!(lit(bright) > lit(dim), "{bright:?} vs {dim:?}");
    assert!(bright[0] > bright[2], "warm light at frame 10: {bright:?}");
    let e = shot(&STILL.replace("GROUP", "{}").replace(r#""lights""#, r#""post": {"exposure": [[1, -2], [10, 1]]}, "lights""#));
    assert!(lit(px(&render_rgb(&e, &scene, 10), 64, 32, 24)) > lit(px(&render_rgb(&e, &scene, 1), 64, 32, 24)));
}

#[test]
fn keyed_world_and_material_colours_change_over_frames() {
    let mut scene = cube_scene();
    scene.mats[0].name = "leaf".into();
    let s = shot(&STILL.replace("GROUP", "{}").replace(
        r#""lights""#,
        r#""world": {"color": [[1, [0.2, 0.4, 0.2]], [10, [0.4, 0.3, 0.1]]]},
           "materials": {"leaf": {"color": [[1, [0.2, 0.6, 0.2]], [10, [0.7, 0.4, 0.1]]]}}, "lights""#,
    ));
    scene.sky = sculta_cine::sky::Sky::build(s.world.as_ref().unwrap(), [0.0; 3], std::path::Path::new("."), 1.0).unwrap();
    let (a, b) = (render_rgb(&s, &scene, 1), render_rgb(&s, &scene, 10));
    let (bg0, bg1) = (px(&a, 64, 2, 2), px(&b, 64, 2, 2));
    assert!(bg0[1] > bg0[0] && bg1[0] > bg1[1], "sky green then brown: {bg0:?} {bg1:?}");
    let (c0, c1) = (px(&a, 64, 32, 24), px(&b, 64, 32, 24));
    assert!(c0[1] > c0[0] && c1[0] > c1[1], "leaf green then autumn: {c0:?} {c1:?}");
}

/// A floor with a box standing on it, seen from above and in front.
fn corner_scene() -> Scene {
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

fn mean(rgb: &[u8]) -> f32 {
    rgb.iter().map(|&v| f32::from(v)).sum::<f32>() / rgb.len() as f32
}

#[test]
fn occlusion_darkens_the_crease_and_leaves_open_floor() {
    let scene = corner_scene();
    let plain = render_rgb(&shot(CORNER), &scene, 1);
    let ao = render_rgb(&shot(&CORNER.replacen('{', r#"{"ao": {"radius": 1.0, "strength": 1.0, "samples": 16},"#, 1)), &scene, 1);
    let darker = plain.iter().zip(&ao).filter(|(p, a)| p.saturating_sub(**a) > 12).count();
    assert!(darker > 100, "the foot of the box is shaded: {darker}");
    assert!(plain.iter().zip(&ao).all(|(p, a)| *a <= p.saturating_add(1)), "occlusion never brightens");
    // Near the bottom edge the floor is far from the box.
    let open = 3 * (110 * 160 + 80);
    assert!(plain[open].abs_diff(ao[open]) <= 4, "{} {}", plain[open], ao[open]);
}

#[test]
fn fog_takes_over_with_distance_and_thins_with_height() {
    let scene = corner_scene();
    let fog = |extra: &str| {
        let body = format!(r#"{{"fog": {{"color": [1, 1, 1], "density": 0.3{extra}}},"#);
        render_rgb(&shot(&CORNER.replacen('{', &body, 1)), &scene, 1)
    };
    let clear = mean(&render_rgb(&shot(CORNER), &scene, 1));
    let thick = mean(&fog(""));
    let high_ground = mean(&fog(r#", "base": -2000, "falloff": 2"#));
    assert!(thick > clear + 40.0, "{thick} {clear}");
    assert!((high_ground - clear).abs() < 5.0, "far above the fog the air is clear: {high_ground} {clear}");
}

#[test]
fn point_lights_glow_in_fog() {
    let scene = Scene::new();
    let lamp = |glow: f32| {
        let body = format!(
            r#"{{"fog": {{"color": [0, 0, 0], "density": 0.0, "glow": {glow}}},
                "lights": [{{"type": "point", "pos": [0, 0, -0.5], "energy": 500}}],"#
        );
        render_rgb(&shot(&CORNER.replacen('{', &body, 1)), &scene, 1)
    };
    let (dark, lit) = (lamp(0.0), lamp(0.0005));
    let centre = 3 * (60 * 160 + 80);
    assert!(lit[centre] > dark[centre], "the air around the lamp lights up");
    assert!(lit[centre] > lit[0], "brightest toward the lamp");
}

#[test]
fn depth_of_field_softens_only_what_is_off_focus() {
    let scene = corner_scene();
    let at = |focus: f32, aperture: f32| {
        let cam = format!(r#""lens": 40, "focus": {focus}, "aperture": {aperture},"#);
        render_rgb(&shot(&CORNER.replace(r#""lens": 40,"#, &cam)), &scene, 1)
    };
    let sharp = render_rgb(&shot(CORNER), &scene, 1);
    assert_eq!(at(9.0, 0.0), sharp, "a closed lens changes nothing");
    let diff = |a: &[u8]| sharp.iter().zip(a).map(|(s, a)| u32::from(s.abs_diff(*a))).sum::<u32>();
    let (near_focus, far_focus) = (diff(&at(9.5, 0.3)), diff(&at(1.0, 0.3)));
    assert!(far_focus > 2 * near_focus, "{far_focus} {near_focus}");
}

/// The corner scene with sixteen sub-frames, a moving box, a sun with shadows and occlusion.
fn busy(shading: &str) -> Shot {
    shot(&CORNER.replacen(
        '{',
        &format!(
            r#"{{"samples": 16, "shutter": 0.5, "shading": "{shading}",
                "ao": {{"radius": 1.0, "samples": 8}},
                "lights": [{{"type": "sun", "dir": [-0.4, 0.5, -1], "energy": 4}}],"#
        ),
        1,
    )
    .replace(r#""mover": {}"#, r#""mover": {"loc": [[0, [0, -0.6, 0]], [2, [0, 0.6, 0]]], "rot": [[0, [0, 0, 0]], [2, [0, 0, 8]]]}"#))
}

fn psnr(a: &[u8], b: &[u8]) -> f64 {
    let mse = a.iter().zip(b).map(|(x, y)| f64::from(x.abs_diff(*y)).powi(2)).sum::<f64>() / a.len() as f64;
    10.0 * (255.0 * 255.0 / mse.max(1e-12)).log10()
}

#[test]
fn shared_shading_matches_full_shading() {
    let scene = corner_scene();
    let full = render_rgb(&busy("full"), &scene, 1);
    let shared = render_rgb(&busy("adaptive"), &scene, 1);
    let p = psnr(&full, &shared);
    assert!(p > 45.0, "sharing colours between sub-frames costs {p:.1} dB");
}

#[test]
fn a_frame_split_into_bands_matches_one_thread() {
    let scene = corner_scene();
    let s = busy("full");
    let one = render_rgb(&s, &scene, 1);
    for threads in [2, 5] {
        assert_eq!(sculta_cine::render_rgb_on(&s, &scene, 1, threads), one, "{threads} threads");
    }
}

#[test]
fn bands_skip_clusters_and_still_match_one_thread() {
    // Parts of thousands of triangles, so bands draw them cluster by cluster:
    // a moving sphere and a torus that cross band edges, plus a half-transparent
    // one whose clusters are never skipped.
    let mut scene = corner_scene();
    scene.add_mesh("ball", Some("mover".into()), &sculta_core::primitives::make_sphere(1.6, 64, 32, 0));
    scene.add_mesh("ring", None, &sculta_core::primitives::make_torus(4.0, 0.5, 96, 24, 0));
    scene.add_mesh("glass", None, &sculta_core::primitives::make_icosphere(0.8, 4, 0));
    scene.mats.last_mut().expect("glass material").alpha = 0.5;
    let s = busy("full");
    let one = render_rgb(&s, &scene, 1);
    for threads in [3, 7] {
        assert_eq!(sculta_cine::render_rgb_on(&s, &scene, 1, threads), one, "{threads} threads");
    }
}

#[test]
fn a_see_through_part_before_a_smaller_clustered_one_draws_in_bands() {
    // The glass is drawn whole and has more corners than the ball after it,
    // which bands draw cluster by cluster.
    let mut scene = Scene::new();
    scene.add_mesh("glass", Some("aside".into()), &sculta_core::primitives::make_icosphere(1.0, 4, 0));
    scene.mats.last_mut().expect("glass material").alpha = 0.3;
    scene.add_mesh("ball", None, &sculta_core::primitives::make_sphere(1.0, 48, 24, 0));
    let s = shot(&SHOT.replace(r#""mover": {"loc": [[1, [0, 0, 0]], [10, [0, 0, 100]]]}"#, r#""aside": {"loc": [0, 1.5, 0]}"#));
    let one = render_rgb(&s, &scene, 1);
    assert_eq!(sculta_cine::render_rgb_on(&s, &scene, 1, 4), one);
}

#[test]
fn post_split_into_bands_matches_one_thread() {
    let scene = corner_scene();
    // Big enough that bloom, focus blur and tone mapping (with lens effects and grain) are split between threads.
    let s = shot(
        &CORNER
            .replace(r#""width": 160, "height": 120"#, r#""width": 480, "height": 360, "samples": 2"#)
            .replace(r#""target": [0, 0, -0.5]"#, r#""target": [0, 0, -0.5], "focus": 6, "aperture": 0.4"#)
            .replacen('{', r#"{"post": {"view": "agx", "bloom": {"strength": 0.8, "threshold": 0.3},
                "vignette": 0.3, "chromatic": 1.5, "grain": 0.06, "flare": {"strength": 0.5, "threshold": 1.0}},"#, 1),
    );
    let one = render_rgb(&s, &scene, 1);
    for threads in [3, 8] {
        assert_eq!(sculta_cine::render_rgb_on(&s, &scene, 1, threads), one, "{threads} threads");
    }
}

#[test]
fn bands_match_one_thread_close_to_the_lens() {
    // Close up, screen positions are large and steep, so a band that rounds in
    // its own rows instead of the frame's lands pixels and samples elsewhere.
    let mut scene = corner_scene();
    scene.add_mesh("ball", Some("mover".into()), &sculta_core::primitives::make_sphere(1.6, 64, 32, 0));
    scene.add_mesh("ring", None, &sculta_core::primitives::make_torus(4.0, 0.5, 96, 24, 0));
    scene.add_mesh("glass", None, &sculta_core::primitives::make_icosphere(0.8, 4, 0));
    scene.mats.last_mut().expect("glass material").alpha = 0.5;
    let mut s = busy("full");
    s.cameras[0].eye = sculta_cine::shot::Track::Const([5.0, 0.0, 1.2]);
    let one = render_rgb(&s, &scene, 1);
    for threads in [3, 7] {
        assert_eq!(sculta_cine::render_rgb_on(&s, &scene, 1, threads), one, "{threads} threads");
    }
}

#[test]
fn bands_match_one_thread_for_stars_and_puffs() {
    let s = shot(
        &CORNER
            .replacen(
                '{',
                r#"{"fps": 24, "samples": 4, "shutter": 0.5,
                    "particles": [{"pos": [2, 0, 0], "frames": [-40, 1], "rate": 3, "life": 60, "wind": [0, 0.4, 0.6],
                        "spread": 0.8, "size": [0.2, 0.9], "alpha": [0.5, 0.1]}],"#,
                1,
            )
            .replace(r#""eye": [9, 0, 5], "target": [0, 0, -0.5]"#, r#""eye": [6, 0, 0.5], "target": [0, 0, 1.5]"#)
            .replace(r#""world": {"color": [0.5, 0.5, 0.5],"#, r#""world": {"color": [0.01, 0.01, 0.02], "stars": {"count": 4000, "brightness": 3},"#),
    );
    let scene = corner_scene();
    let one = render_rgb(&s, &scene, 1);
    for threads in [3, 7] {
        let b = sculta_cine::render_rgb_on(&s, &scene, 1, threads);
        let n = one.iter().zip(&b).filter(|(a, b)| a != b).count();
        assert_eq!(n, 0, "{threads} threads: {n} bytes differ");
    }
}

#[test]
fn frame_keys_follow_what_the_frame_shows() {
    let mut scene = corner_scene();
    scene.add_mesh("faraway", Some("far".into()), &sculta_core::primitives::make_box(1.0, 1.0, 1.0, 0));
    let with_far = |z: f32| {
        let mut s = busy("adaptive");
        let g: sculta_cine::shot::Group = serde_json::from_str(&format!(r#"{{"loc": [-4000, 0, {z}]}}"#)).expect("group parses");
        s.groups.insert("far".into(), g);
        s
    };
    let key = |s: &Shot, f: i32| sculta_cine::Renderer::bare(s, &scene).frame_key(f);
    let base = with_far(0.0);
    assert_eq!(key(&base, 1), key(&with_far(0.0), 1), "the same inputs give the same key");
    assert_ne!(key(&base, 1), key(&base, 2), "the box moves between frames");
    assert_eq!(key(&base, 1), key(&with_far(30.0), 1), "a part far out of view and out of shadow range does not count");
    let mut brighter = with_far(0.0);
    brighter.lights[0].energy = sculta_cine::shot::Scalar::Const(5.0);
    assert_ne!(key(&base, 1), key(&brighter, 1), "a light change does");
}

#[test]
fn clips_pose_skinned_parts_every_frame() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let json = r#"{
      "width": 96, "height": 72, "fps": 24, "frames": [1, 49],
      "models": [{"glb": "bend.glb", "clip": {"name": "bend"}}],
      "cameras": [{"start": 1, "lens": 35, "eye": [9, 0, 1.4], "target": [0, 0, 1.2]}],
      "world": {"color": [0.25, 0.27, 0.32], "ambient": [0.3, 0.3, 0.3]}
    }"#;
    let s = shot(json);
    let mut scene = sculta_cine::load_scene(&s, &data).expect("the rigged model loads");
    let at = |scene: &Scene, name: &str| scene.parts.iter().find(|p| p.name == name).expect("part").center;
    let near = |a: [f32; 3], b: [f32; 3]| (0..3).all(|k| (a[k] - b[k]).abs() < 0.02);
    // At rest, then a second in: the upper bone has turned 90 degrees about x at the elbow (z = 1).
    assert!(near(at(&scene, "tip"), [0.0, 0.0, 2.15]), "{:?}", at(&scene, "tip"));
    sculta_cine::skin::pose(&mut scene, 24.0, 25.0);
    assert!(near(at(&scene, "tip"), [0.0, -1.15, 1.0]), "{:?}", at(&scene, "tip"));
    assert!(near(at(&scene, "base"), [0.0, 0.0, -0.1]), "unskinned and unanimated, the base stays");
    // Two seconds in, the clip has come round to its start again.
    sculta_cine::skin::pose(&mut scene, 24.0, 49.0);
    assert!(near(at(&scene, "tip"), [0.0, 0.0, 2.15]), "{:?}", at(&scene, "tip"));
    // Each frame renders its own pose.
    let scene = sculta_cine::load_scene(&s, &data).expect("the rigged model loads");
    assert_ne!(render_rgb(&s, &scene, 1), render_rgb(&s, &scene, 25));
    assert_eq!(render_rgb(&s, &scene, 1), render_rgb(&s, &scene, 49));
    // Holding instead of looping keeps the last pose.
    let held = shot(&json.replace(r#"{"name": "bend"}"#, r#"{"name": "bend", "loop": false, "speed": 2}"#));
    let mut scene = sculta_cine::load_scene(&held, &data).expect("the rigged model loads");
    sculta_cine::skin::pose(&mut scene, 24.0, 200.0);
    assert!(near(at(&scene, "tip"), [0.0, 0.0, 2.15]), "the clip ends at rest");
    let missing = shot(&json.replace(r#""name": "bend""#, r#""name": "wave""#));
    let err = sculta_cine::load_scene(&missing, &data).err().expect("an unknown clip is an error");
    assert!(err.contains("wave") && err.contains("bend"), "{err}");
}

#[test]
fn clips_keep_vertex_colours_and_embedded_images() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let json = r#"{
      "width": 192, "height": 144, "fps": 24, "frames": [1, 25],
      "models": [{"glb": "bend_painted.glb", "clip": {"name": "bend"}}],
      "cameras": [{"start": 1, "lens": 35, "eye": [9, 0, 1.4], "target": [0, 0, 1.2]}],
      "world": {"color": [0.05, 0.05, 0.06], "ambient": [0.4, 0.4, 0.4]}
    }"#;
    let s = shot(json);
    let scene = sculta_cine::load_scene(&s, &data).expect("the painted rig loads");
    let part = |name: &str| scene.parts.iter().find(|p| p.name == name).expect("part");
    let arm = part("arm");
    assert_eq!(arm.col.len(), arm.uv.len(), "a colour per corner");
    assert!(arm.col.iter().any(|c| c[1] > 0.9 && c[2] < 0.1) && arm.col.iter().any(|c| c[2] > 0.9 && c[1] < 0.1));
    assert!(part("base").col.is_empty(), "an unpainted mesh stays unpainted");
    let lamp = scene.mats.iter().find(|m| m.name == "lamp").expect("lamp material");
    assert!(lamp.maps.is_some() && lamp.emissive_map.is_some(), "the .glb's image is its base colour and glow");
    // Rendered: green below the elbow, blue above it, a yellow tip; and still posed per frame.
    let count = |img: &[u8], f: &dyn Fn(i32, i32, i32) -> bool| {
        img.chunks_exact(3).filter(|p| f(p[0] as i32, p[1] as i32, p[2] as i32)).count()
    };
    let rest = render_rgb(&s, &scene, 1);
    let green = count(&rest, &|r, g, b| g > 60 && g > 2 * r && g > 2 * b);
    let blue = count(&rest, &|r, g, b| b > 60 && b > 2 * r && b > 2 * g);
    let yellow = count(&rest, &|r, g, b| r > 120 && g > 100 && b < r / 3);
    assert!(green > 12 && blue > 12 && yellow > 12, "green {green}, blue {blue}, yellow {yellow}");
    assert_ne!(rest, render_rgb(&s, &scene, 25));
}

#[test]
fn clips_bend_within_the_shutter() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let json = |shutter: f32| {
        format!(
            r#"{{
          "width": 192, "height": 144, "fps": 24, "frames": [1, 49], "samples": 8, "shutter": {shutter},
          "models": [{{"glb": "bend.glb", "clip": {{"name": "bend", "speed": 3}}}}],
          "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 1.4], "target": [0, 0, 1.2]}}],
          "world": {{"color": [0.25, 0.27, 0.32], "ambient": [0.3, 0.3, 0.3]}}
        }}"#
        )
    };
    let (still, blurred) = (shot(&json(0.0)), shot(&json(1.0)));
    let scene = sculta_cine::load_scene(&still, &data).expect("the rigged model loads");
    // Nothing but the clip moves, so only bending can make the shutter count.
    let (a, b) = (render_rgb(&still, &scene, 5), render_rgb(&blurred, &scene, 5));
    assert_ne!(a, b, "the swinging arm smears over the shutter");
    // The smear is the arm seen part of the time: it touches more pixels, fainter.
    let sky = |p: &[u8]| (p[0] as i32 - a[0] as i32).abs() + (p[1] as i32 - a[1] as i32).abs() + (p[2] as i32 - a[2] as i32).abs();
    let touched = |img: &[u8]| img.chunks_exact(3).filter(|p| sky(p) > 6).count();
    assert!(touched(&b) > touched(&a) * 9 / 8, "pixels touched: {} still, {} blurred", touched(&a), touched(&b));
    // The base does not bend: rows below the elbow are the same.
    let row = 3 * 192;
    assert_eq!(a[100 * row..], b[100 * row..], "the unanimated base stays sharp");
}

#[test]
fn particles_drift_downwind_and_fade_with_age() {
    let s = shot(&CORNER.replacen(
        '{',
        r#"{"fps": 24, "particles": [{"pos": [0, 0, 0], "frames": [10, 100], "rate": 2, "life": 48,
            "wind": [2, 0, 0], "drag": 1, "lift": 0.5, "size": [0.1, 0.5], "alpha": [0.6, 0]}],"#,
        1,
    ));
    assert!(sculta_cine::particles::at(&s, 9.0).is_empty(), "nothing before the first birth");
    let puffs = sculta_cine::particles::at(&s, 80.0);
    assert_eq!(puffs.len(), 96, "rate x life puffs are alive");
    // Births run oldest first: each later puff is less far downwind and more
    // opaque (bar the newest, still fading in).
    for w in puffs[..puffs.len() - 5].windows(2) {
        assert!(w[0].pos[0] > w[1].pos[0] && w[0].pos[2] > w[1].pos[2], "older puffs are further downwind and higher");
        assert!(w[0].alpha <= w[1].alpha);
    }
    assert!(puffs.iter().all(|p| p.pos[1].abs() < 1e-6), "no spread, no turbulence: they stay in the wind's plane");
    // Close to the wind speed after two seconds of drag.
    let old = &puffs[0];
    assert!(old.pos[0] > 2.0 && old.pos[0] < 4.0, "{:?}", old.pos);
}

#[test]
fn particles_hide_behind_surfaces_and_ride_their_group() {
    let scene = corner_scene();
    let clean = render_rgb(&shot(CORNER), &scene, 1);
    // A big, dense cloud just behind the box from the camera.
    let cloud = render_rgb(
        &shot(&CORNER.replacen(
            '{',
            r#"{"particles": [{"pos": [-2.5, 0, 0.5], "frames": [-5, -5], "rate": 1, "life": 10, "size": [1.4, 1.4],
                "alpha": [1, 1], "color": [[0.9, 0.1, 0.1], [0.9, 0.1, 0.1]]}],"#,
            1,
        )),
        &scene,
        1,
    );
    let changed = |x: usize, y: usize| px(&clean, 160, x, y) != px(&cloud, 160, x, y);
    assert_eq!(px(&clean, 160, 80, 65), px(&cloud, 160, 80, 65), "the box hides the cloud");
    let around = (0..160).flat_map(|x| (0..40).map(move |y| (x, y))).filter(|&(x, y)| changed(x, y)).count();
    assert!(around > 50, "the cloud shows above the box: {around}");
    // On a group moving 1 m a frame along x, each puff starts where the group was at its birth.
    let s = shot(&CORNER.replacen(
        '{',
        r#"{"fps": 24, "particles": [{"group": "mover", "pos": [0, 0, 0], "frames": [1, 10], "rate": 1, "life": 20, "drag": 0, "size": [0.1, 0.1]}],"#,
        1,
    ).replace(r#""mover": {}"#, r#""mover": {"loc": [[1, [0, 0, 0]], [11, [10, 0, 0]]]}"#));
    let xs: Vec<f32> = sculta_cine::particles::at(&s, 10.0).iter().map(|p| p.pos[0]).collect();
    assert_eq!(xs.len(), 10);
    for (k, x) in xs.iter().enumerate() {
        assert!((x - k as f32).abs() < 1e-3, "puff {k} at {x}");
    }
}

#[test]
fn decals_stain_the_surfaces_they_face_within_reach() {
    let scene = corner_scene();
    let render = |decals: &str| render_rgb(&shot(&CORNER.replacen('{', &format!(r#"{{"decals": [{decals}],"#), 1)), &scene, 1);
    let clean = render("");
    let darker = |rgb: &[u8]| rgb.chunks(3).zip(clean.chunks(3)).filter(|(a, b)| lit([a[0], a[1], a[2]]) + 30 < lit([b[0], b[1], b[2]])).count();
    // Centred on the box top: it reaches the floor 2 m below only when deep enough.
    let stain = |depth: f32, dir: &str| render(&format!(r#"{{"pos": [0, 0, 1], "radius": [3, 3], "depth": {depth}, "dir": {dir}, "color": [0, 0, 0]}}"#));
    let top = darker(&stain(0.5, "[0, 0, -1]"));
    let both = darker(&stain(3.0, "[0, 0, -1]"));
    assert!(top > 50, "the box top is stained: {top}");
    assert!(both > 3 * top, "a deeper decal reaches the floor too: {both} vs {top}");
    assert_eq!(darker(&stain(3.0, "[0, 0, 1]")), 0, "surfaces facing away are left alone");
    let bad: Shot = serde_json::from_str(&CORNER.replacen('{', r#"{"decals": [{"pos": [0, 0, 0], "radius": [0, 1], "color": [0, 0, 0]}],"#, 1))
        .expect("shot parses");
    assert!(bad.validate().is_err(), "a decal needs a size");
}

#[test]
fn wear_streaks_walls_and_grimes_the_ground() {
    let render = |wear: &str| {
        let mut scene = corner_scene();
        for m in &mut scene.mats {
            m.wear = serde_json::from_str(wear).expect("wear parses");
        }
        let lit = CORNER.replacen('{', r#"{"lights": [{"type": "sun", "dir": [-1, 0.3, -0.6], "energy": 3}],"#, 1);
        render_rgb(&shot(&lit), &scene, 1)
    };
    let red = |rgb: &[u8], (rows, cols): (std::ops::Range<usize>, std::ops::Range<usize>)| {
        let mut n = 0;
        for y in rows {
            for x in cols.clone() {
                let [r, _, b] = px(rgb, 160, x, y);
                n += usize::from(i32::from(r) - i32::from(b) > 30);
            }
        }
        n
    };
    let clean = render("null");
    let streaks = render(r#"{"color": [0.3, 0.08, 0.02], "streaks": 0.6, "streak_scale": 4}"#);
    let grime = render(r#"{"color": [0.3, 0.08, 0.02], "grime": [-1.2, -0.6]}"#);
    // The box's sunlit side, its flat top and the open floor near the bottom edge.
    let (side, top, floor) = (|| (50..75, 60..100), || (35..40, 68..92), || (100..120, 0..160));
    assert_eq!(red(&clean, side()) + red(&clean, floor()), 0);
    assert!(red(&streaks, side()) > 40, "streaks run down the side");
    assert_eq!(red(&streaks, top()), 0, "flat tops stay clean");
    assert_eq!(red(&streaks, floor()), 0, "and so does the floor");
    assert!(red(&grime, floor()) > 500, "grime covers the low floor");
    assert_eq!(red(&grime, top()), 0, "but not the box top, above it");
    let hanging = render(r#"{"color": [0.3, 0.08, 0.02], "grime": [0, -0.6]}"#);
    assert!(red(&hanging, top()) > 50, "turned round, grime comes from the top");
    assert_eq!(red(&hanging, floor()), 0, "and does not reach the floor");
    let bad: Shot = serde_json::from_str(&CORNER.replacen('{', r#"{"materials": {"default": {"wear": {"color": [0, 0, 0], "grime": [1, 1]}}},"#, 1))
        .expect("shot parses");
    assert!(bad.validate().is_err(), "grime heights must differ");
}

#[test]
fn cells_pattern_draws_dark_cracks_between_cells() {
    // Every material gets the pattern; the bottom rows see only floor.
    let floor = |pattern: &str| {
        let mut scene = corner_scene();
        let pr = format!(
            r#"{{"pattern": "{pattern}", "space": "world", "scale": 1, "bump": 0,
                "colors": [[0.5, 0.5, 0.5], [0.6, 0.6, 0.6]], "crack": [0, 0, 0], "crack_width": 0.08}}"#
        );
        for m in &mut scene.mats {
            m.procedural = Some(serde_json::from_str(&pr).expect("procedural parses"));
        }
        render_rgb(&shot(CORNER), &scene, 1)
    };
    // The open floor along the bottom rows, well clear of the box.
    let dark = |rgb: &[u8]| {
        let rows = &rgb[3 * 90 * 160..];
        rows.chunks(3).filter(|p| lit([p[0], p[1], p[2]]) < 150).count() as f32 / (rows.len() / 3) as f32
    };
    let cells = dark(&floor("cells"));
    assert!(cells > 0.03 && cells < 0.4, "cracks cover part of the floor: {cells}");
    assert_eq!(dark(&floor("noise")), 0.0, "plain noise has no cracks");
}

/// A 4 x 4 PNG of one colour.
fn solid_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, 4, 4);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().expect("png header").write_image_data(&rgb.repeat(16)).expect("png data");
    out
}

#[test]
fn embedded_images_colour_and_light_the_surface() {
    let tex = |rgb: [u8; 3]| sculta_core::mesh::Texture { name: "t".into(), mime: "image/png", data: solid_png(rgb).into(), sampler: [0; 4], alpha: Default::default() };
    let scene_with = |f: &dyn Fn(&mut sculta_core::mesh::Material)| {
        let mut mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
        mesh.materials = vec![sculta_core::mesh::Material { name: "m".into(), color: [1.0, 1.0, 1.0, 1.0], ..Default::default() }];
        for face in &mut mesh.faces {
            face.uvs = vec![[0.5, 0.5]; face.verts.len()];
        }
        f(&mut mesh.materials[0]);
        let mut scene = Scene::new();
        scene.add_mesh("cube", Some("mover".into()), &mesh);
        scene
    };
    let s = shot(SHOT);
    let at = |scene: &Scene| px(&render_rgb(&s, scene, 1), 64, 32, 24);
    let plain = at(&scene_with(&|_| {}));
    let green = at(&scene_with(&|m| m.base_color_tex = Some(tex([40, 220, 40]))));
    assert!(plain[0].abs_diff(plain[1]) < 8, "plain white cube: {plain:?}");
    assert!(green[1] > 2 * green[0] && green[1] > 2 * green[2], "base colour image: {green:?}");
    // Tinted by the colour factor: a red factor over a green image leaves little.
    let tinted = at(&scene_with(&|m| {
        m.base_color_tex = Some(tex([40, 220, 40]));
        m.color = [1.0, 0.2, 0.2, 1.0];
    }));
    assert!(tinted[1] < green[1] / 2, "tinted by the factor: {tinted:?} vs {green:?}");
    // An emissive image glows through the emissive factor, with no light at all.
    let dark = shot(&SHOT.replace(r#""energy": 3"#, r#""energy": 0"#));
    let glow = scene_with(&|m| {
        m.color = [0.0, 0.0, 0.0, 1.0];
        m.emissive = [1.0, 1.0, 1.0];
        m.emissive_tex = Some(tex([255, 60, 0]));
    });
    let g = px(&render_rgb(&dark, &glow, 1), 64, 32, 24);
    assert!(g[0] > 150 && g[2] < 40, "emissive image: {g:?}");
}

const FLOOR: &str = r#"{
  "width": 160, "height": 120, "frames": [1, 1],
  "models": [],
  "groups": {"floor": {"loc": [0, 0, -1.1]}, "mover": {"loc": [0, 0, -50]}},
  "cameras": [{"start": 1, "lens": 40, "eye": [0, 0, 10], "target": [0, 0, -1], "up": [0, 1, 0]}],
  "lights": [LIGHT]
}"#;

#[test]
fn spot_lights_light_only_their_cone() {
    let spot = r#"{"type": "spot", "pos": [0, 0, 5], "dir": [0, 0, -1], "angle": 40, "blend": 0.2, "energy": 3000}"#;
    let s = shot(&FLOOR.replace("LIGHT", spot));
    let rgb = render_rgb(&s, &corner_scene(), 1);
    // The pool is about 2.2 m across its radius; the image is about 10 m wide.
    assert!(lit(px(&rgb, 160, 80, 60)) > 150, "under the spot: {:?}", px(&rgb, 160, 80, 60));
    assert_eq!(lit(px(&rgb, 160, 140, 60)), 0, "outside the cone");
    // Turned away, it lights nothing on the floor.
    let away = shot(&FLOOR.replace("LIGHT", &spot.replace(r#""dir": [0, 0, -1]"#, r#""dir": [0, 0, 1]"#)));
    assert_eq!(lit(px(&render_rgb(&away, &corner_scene(), 1), 160, 80, 60)), 0);
    // A wider cone reaches further.
    let wide = shot(&FLOOR.replace("LIGHT", &spot.replace(r#""angle": 40"#, r#""angle": 120"#)));
    assert!(lit(px(&render_rgb(&wide, &corner_scene(), 1), 160, 140, 60)) > 0);
}

#[test]
fn range_cuts_a_lamp_off_smoothly() {
    let lamp = r#"{"type": "point", "pos": [0, 0, 0], "energy": 400}"#;
    let free = render_rgb(&shot(&FLOOR.replace("LIGHT", lamp)), &corner_scene(), 1);
    let ranged = render_rgb(&shot(&FLOOR.replace("LIGHT", &lamp.replace("}", r#", "range": 2.5}"#))), &corner_scene(), 1);
    // 1 m below the lamp it is almost untouched; 3.5 m out it is dark only with a range.
    let (near_free, near_ranged) = (lit(px(&free, 160, 80, 60)), lit(px(&ranged, 160, 80, 60)));
    assert!(near_ranged > 0 && near_ranged * 10 > near_free * 8, "{near_ranged} vs {near_free}");
    assert!(lit(px(&free, 160, 136, 60)) > 0);
    assert_eq!(lit(px(&ranged, 160, 136, 60)), 0);
}

#[test]
fn light_settings_are_checked() {
    let bad = |l: &str| serde_json::from_str::<Shot>(&FLOOR.replace("LIGHT", l)).unwrap().validate().unwrap_err();
    assert!(bad(r#"{"type": "spot", "pos": [0, 0, 5], "energy": 1}"#).contains("spot"));
    assert!(bad(r#"{"type": "point", "pos": [0, 0, 5], "angle": 30, "energy": 1}"#).contains("angle"));
    assert!(bad(r#"{"type": "sun", "dir": [0, 0, -1], "range": 3, "energy": 1}"#).contains("range"));
}

#[test]
fn spots_cast_shadows_and_lamps_do_when_asked() {
    // The cube stands on the floor; the light comes from -x, so its shadow falls at +x.
    let floor = FLOOR.replace(r#""mover": {"loc": [0, 0, -50]}"#, r#""mover": {}"#);
    let behind = |l: &str| lit(px(&render_rgb(&shot(&floor.replace("LIGHT", l)), &corner_scene(), 1), 160, 112, 60));
    let spot = r#"{"type": "spot", "pos": [-4, 0, 3], "dir": [1, 0, -0.6], "angle": 90, "energy": 3000}"#;
    let open = behind(&spot.replace("}", r#", "shadow": false}"#));
    assert!(open > 60, "unshadowed spot lights the floor behind the cube: {open}");
    assert!(behind(spot) * 4 < open, "the spot's shadow darkens it: {} vs {open}", behind(spot));
    let lamp = r#"{"type": "point", "pos": [-4, 0, 3], "energy": 3000}"#;
    let free = behind(lamp);
    assert!(free > 60, "point lights stay unshadowed by default: {free}");
    assert!(behind(&lamp.replace("}", r#", "shadow": true}"#)) * 4 < free);
}

#[test]
fn spot_beams_glow_in_fog_and_shadows_cut_them() {
    // Seen from the side: a spot shines down past the camera's line of sight, onto nothing.
    let side = r#"{
      "width": 96, "height": 64, "frames": [1, 1], "samples": 4,
      "models": [],
      "groups": {"floor": {"loc": [0, 0, -200]}, "mover": {"loc": [0, 0, MOVER]}},
      "cameras": [{"start": 1, "lens": 30, "eye": [0, -15, -2], "target": [0, 0, -2]}],
      "fog": {"color": [0, 0, 0], "density": 0.0001, "glow": GLOW},
      "lights": [{"type": "spot", "pos": [0, 0, 6], "dir": [0, 0, -1], "angle": 30, "energy": 20000}]
    }"#;
    let render = |glow: &str, mover: &str| render_rgb(&shot(&side.replace("GLOW", glow).replace("MOVER", mover)), &corner_scene(), 1);
    // The beam's axis crosses the middle of the image, well below the cube when it is far away.
    let lit_air = lit(px(&render("0.01", "-100"), 96, 48, 40));
    assert_eq!(lit(px(&render("0", "-100"), 96, 48, 40)), 0, "no glow, no beam");
    assert!(lit_air > 30, "the beam glows in the air: {lit_air}");
    // With the cube in the beam above that spot, the air below it is in shadow.
    let shaded = lit(px(&render("0.01", "2"), 96, 48, 40));
    assert!(shaded * 2 < lit_air, "the cube's shadow cuts the beam: {shaded} vs {lit_air}");
}

#[test]
fn vertex_colours_tint_the_base_colour() {
    let s = shot(SHOT);
    let plain = cube_scene();
    let mut mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
    for f in &mut mesh.faces {
        f.colors = vec![[1.0, 0.1, 0.1, 1.0]; f.verts.len()];
    }
    let mut painted = Scene::new();
    painted.add_mesh("cube", Some("mover".into()), &mesh);
    let at = |rgb: &[u8]| px(rgb, 64, 32, 24);
    let (a, b) = (at(&render_rgb(&s, &plain, 1)), at(&render_rgb(&s, &painted, 1)));
    assert!(a[0].abs_diff(a[1]) < 8, "unpainted cube is grey: {a:?}");
    assert!(b[0] > 40 && 2 * b[0] as u32 > 3 * b[1] as u32 && b[1] < a[1], "painted cube is red: {b:?} vs {a:?}");
    let key = |sc: &Scene| sculta_cine::Renderer::bare(&s, sc).frame_key(1);
    assert_ne!(key(&plain), key(&painted), "paint changes the frame key");
}

#[test]
fn frames_before_first_cut_use_earliest_cut() {
    let s = shot(&SHOT.replace(
        r#"[{"start": 1,"#,
        r#"[{"start": 5, "lens": 50, "eye": [-10, 0, 0], "target": [-20, 0, 0]}, {"start": 3,"#,
    ));
    assert_eq!(s.camera_at(1).start, 3);
    assert_eq!(s.camera_at(4).start, 3);
    assert_eq!(s.camera_at(5).start, 5);
}

#[test]
fn clips_read_embedded_images_the_right_way_up() {
    // card.glb: a skinned card facing -Y whose image is red over blue (glTF UVs, V down).
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let colours = |clip: &str| {
        let s = shot(&format!(
            r#"{{"width": 64, "height": 64, "frames": [1, 1],
              "models": [{{"glb": "card.glb"{clip}}}],
              "cameras": [{{"start": 1, "lens": 50, "eye": [0, -4, 0], "target": [0, 0, 0]}}],
              "world": {{"ambient": [1, 1, 1]}}}}"#
        ));
        let scene = sculta_cine::load_scene(&s, &data).expect("the card loads");
        let rgb = render_rgb(&s, &scene, 1);
        [px(&rgb, 64, 32, 20), px(&rgb, 64, 32, 44)]
    };
    let still = colours("");
    let [top, bottom] = still;
    assert!(top[0] > 2 * top[2] && bottom[2] > 2 * bottom[0], "red over blue: {still:?}");
    assert_eq!(colours(r#", "clip": {"name": "idle"}"#), still, "a posed model samples the same texels");
}

#[test]
fn clips_apply_morph_targets_and_their_weights() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let json = r#"{
      "width": 96, "height": 96, "fps": 30, "frames": [1, 46],
      "models": [{"glb": "morph.glb", "clip": {"name": "grow", "loop": false}}],
      "cameras": [{"start": 1, "lens": 50, "eye": [0, -8, 0], "target": [0, 0, 0]}],
      "lights": [{"type": "sun", "rot": [45, 0, 0], "energy": 3}]
    }"#;
    // The height comes from `tall`, the reach along x from `spike`, one sparse corner.
    let near = |scene: &Scene, x: f32, z: f32| {
        let p = &scene.parts[0];
        assert!((p.hi[0] - x).abs() < 1e-3 && (p.hi[2] - z).abs() < 1e-3, "{:?}, wanted x {x} and z {z}", p.hi);
    };
    let s = shot(json);
    let mut scene = sculta_cine::load_scene(&s, &data).expect("the morphing model loads");
    near(&scene, 0.5, 0.5);
    sculta_cine::skin::pose(&mut scene, 30.0, 16.0);
    near(&scene, 1.0, 1.0);
    sculta_cine::skin::pose(&mut scene, 30.0, 46.0);
    near(&scene, 1.5, 1.5);
    let scene = sculta_cine::load_scene(&s, &data).expect("the morphing model loads");
    assert_ne!(render_rgb(&s, &scene, 1), render_rgb(&s, &scene, 31));
    // A looping clip comes round again.
    let looped = shot(&json.replace(r#""loop": false"#, r#""loop": true"#));
    let mut scene = sculta_cine::load_scene(&looped, &data).expect("the morphing model loads");
    sculta_cine::skin::pose(&mut scene, 30.0, 46.0);
    near(&scene, 1.0, 1.0);
    // The weights move within the shutter too.
    let blur = |shutter: f32| shot(&json.replacen('{', &format!(r#"{{"samples": 8, "shutter": {shutter},"#), 1));
    let scene = sculta_cine::load_scene(&blur(0.0), &data).expect("the morphing model loads");
    assert_ne!(render_rgb(&blur(0.0), &scene, 16), render_rgb(&blur(1.0), &scene, 16));
}

#[test]
fn default_morph_weights_shape_a_model_without_a_clip() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let glb = std::fs::read(data.join("morph.glb")).expect("test data");
    let len = u32::from_le_bytes([glb[12], glb[13], glb[14], glb[15]]) as usize;
    let text = String::from_utf8(glb[20..20 + len].to_vec()).expect("JSON chunk");
    // The mesh's default weights, raised from zero: half of `tall`.
    let mut text = text.replace(r#""weights":[0.0,0.0]"#, r#""weights":[0.5,0.0]"#).into_bytes();
    assert_eq!(text.len(), len, "the chunk keeps its length");
    let mut out = glb;
    out[20..20 + len].swap_with_slice(&mut text);
    let dir = std::env::temp_dir().join(format!("sculta-cine-morph-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("shaped.glb"), out).expect("write");
    let s = shot(
        r#"{"width": 64, "height": 48, "frames": [1, 1], "models": [{"glb": "shaped.glb"}],
           "cameras": [{"start": 1, "lens": 50, "eye": [0, -8, 0], "target": [0, 0, 0]}]}"#,
    );
    let scene = sculta_cine::load_scene(&s, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    let hi = scene.expect("the shaped model loads").parts[0].hi;
    assert!((hi[2] - 1.0).abs() < 1e-3, "half of `tall` by default: {hi:?}");
}

#[test]
fn textures_folder_emissive_map_is_opt_in_glows_and_changes_frame_keys() {
    let dir = std::env::temp_dir().join(format!("sculta_emissive_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tex")).expect("temp dir");
    let mut mesh = sculta_core::primitives::make_box(2.0, 2.0, 2.0, 0);
    mesh.materials = vec![sculta_core::mesh::Material { name: "m".into(), color: [0.0, 0.0, 0.0, 1.0], ..Default::default() }];
    for face in &mut mesh.faces {
        face.uvs = vec![[0.5, 0.5]; face.verts.len()];
    }
    let glb = sculta_core::export::write_glb_bytes(&mesh, false).expect("glb");
    std::fs::write(dir.join("box.glb"), glb).expect("write glb");
    let image = dir.join("tex/mesh_m_emissive.png");
    std::fs::write(&image, solid_png([0, 255, 0])).expect("write png");

    let lit = |textures: &str, material: &str| {
        shot(&format!(
            r#"{{"width": 64, "height": 48, "frames": [1, 1],
              "models": [{{"glb": "box.glb", "textures": {{"dir": "tex"{textures}}}}}],
              "materials": {{"m": {{{material}}}}},
              "cameras": [{{"start": 1, "lens": 50, "eye": [10, 0, 0], "target": [0, 0, 0]}}]}}"#
        ))
    };
    let frame = |s: &Shot| {
        let scene = sculta_cine::load_scene(s, &dir).expect("the shot loads");
        let key = sculta_cine::Renderer::bare(s, &scene).frame_key(1);
        (px(&render_rgb(s, &scene, 1), 64, 32, 24), key)
    };
    let on = lit(r#", "emissive": true"#, "");
    // A file already in the folder changes nothing until the shot asks for it.
    assert_eq!(frame(&lit("", "")).0, [0, 0, 0], "off by default");
    let (green, key) = frame(&on);
    assert!(green[1] > 200 && green[0] < 20, "glows with no baseColor map: {green:?}");
    let (dim, _) = frame(&lit(r#", "emissive": true"#, r#""emissive_strength": 0.25"#));
    assert!(dim[1] > 60 && dim[1] < 180, "the shot's strength scales the map: {dim:?}");
    let keyed = lit(r#", "emissive": true"#, r#""emissive_strength": [[1, 0.25], [2, 1]]"#);
    assert_eq!(frame(&keyed).0, dim, "a keyed strength is the one of its frame");
    let scene = sculta_cine::load_scene(&keyed, &dir).expect("the shot loads");
    let keys = [1, 2].map(|f| sculta_cine::Renderer::bare(&keyed, &scene).frame_key(f));
    assert_ne!(keys[0], keys[1], "--changed sees a glow that changes");
    let (red, _) = frame(&lit(r#", "emissive": true"#, r#""emissive": [1, 0, 0]"#));
    assert!(red[0] > 200 && red[1] < 20, "a shot emissive replaces the map: {red:?}");
    std::fs::write(&image, solid_png([0, 0, 255])).expect("repaint");
    let (blue, repainted) = frame(&on);
    assert!(blue[2] > 200 && blue[1] < 20, "the new image shows: {blue:?}");
    assert_ne!(key, repainted, "--changed sees the new image");
    std::fs::remove_dir_all(&dir).ok();
}

/// The same picture at 1, 2, 5 and 12 threads, byte for byte.
fn same_on_any_threads(s: &Shot, scene: &Scene, what: &str) {
    let one = render_rgb(s, scene, 1);
    for threads in [2, 5, 12] {
        let many = sculta_cine::render_rgb_on(s, scene, 1, threads);
        let n = one.iter().zip(&many).filter(|(a, b)| a != b).count();
        assert_eq!(n, 0, "{what}, {threads} threads: {n} bytes differ");
    }
}

/// A camera that pans and climbs past turning parts, so spots slide between rows and bands.
fn sweeping(shading: &str) -> (Shot, Scene) {
    let mut scene = corner_scene();
    scene.add_mesh("ball", Some("mover".into()), &sculta_core::primitives::make_sphere(1.6, 64, 32, 0));
    scene.add_mesh("ring", None, &sculta_core::primitives::make_torus(4.0, 0.5, 96, 24, 0));
    let mut s = busy(shading);
    (s.width, s.height) = (240, 300);
    s.cameras[0].eye = serde_json::from_str("[[0, [7, -1, 2]], [2, [7, 1, 3.5]]]").expect("track parses");
    (s, scene)
}

#[test]
fn shared_shading_does_not_depend_on_threads() {
    for shading in ["adaptive", "quick"] {
        let (s, scene) = sweeping(shading);
        same_on_any_threads(&s, &scene, shading);
    }
}

#[test]
fn smooth_motion_blur_does_not_depend_on_threads() {
    for (samples, shutter) in [(1, 1.0), (3, 1.0), (8, 0.6)] {
        let (mut s, scene) = sweeping("quick");
        s.motion_blur = "smooth".into();
        (s.samples, s.shutter) = (samples, shutter);
        s.groups.insert("mover".into(), serde_json::from_str(r#"{"loc": [[0, [0, -1, -4]], [2, [0, 1, 4]]]}"#).expect("group parses"));
        same_on_any_threads(&s, &scene, &format!("{samples} samples"));
    }
}
