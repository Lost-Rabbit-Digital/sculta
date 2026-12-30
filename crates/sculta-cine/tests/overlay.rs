//! Lines, contours and labels: how wide they are, what hides them, and what a frame's key notices.

use sculta_cine::{render_rgb, render_rgb_on, shot::Shot, Renderer, Scene};
use sculta_core::primitives::make_box;

const W: usize = 200;

fn empty() -> Scene {
    let mut s = Scene::new();
    s.sky = sculta_cine::sky::Sky::flat([1.0; 3]);
    s
}

fn scene() -> Scene {
    let mut s = empty();
    s.add_mesh("wall", Some("wall".into()), &make_box(0.2, 2.0, 2.0, 0));
    s
}

/// White, the camera on +X looking at the origin (+Y is its right), 25 pixels per metre there.
fn shot_with(rest: &str, eye: f32) -> Result<Shot, String> {
    let text = format!(
        r#"{{"width": {W}, "height": {W}, "frames": [0, 10], "background": [1, 1, 1], "models": [],
        "groups": {{"wall": {{}}}},
        "cameras": [{{"start": 0, "fov_y": 43.6028, "eye": [{eye}, 0, 0], "target": [0, 0, 0]}}], {rest}}}"#
    );
    let s: Shot = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    s.validate()?;
    Ok(s)
}

fn shot(rest: &str) -> Shot {
    shot_with(rest, 10.0).expect("shot")
}

/// How dark each pixel of column `x` is, 0..=1, summed.
fn ink(rgb: &[u8], x: usize) -> f32 {
    (0..W).map(|y| 1.0 - f32::from(rgb[3 * (y * W + x)]) / 255.0).sum()
}

#[test]
fn a_line_is_as_wide_from_near_as_from_far() {
    for eye in [5.0, 10.0, 80.0] {
        let s = shot_with(r#""lines": [{"points": [[0, -90, 0.1], [0, 90, 0.1]], "width": 5}]"#, eye).expect("shot");
        let rgb = render_rgb(&s, &empty(), 0);
        for x in [0, 77, W - 1] {
            assert!((ink(&rgb, x) - 5.0).abs() < 0.05, "from {eye} at {x}: {}", ink(&rgb, x));
        }
    }
}

#[test]
fn a_surface_hides_or_fades_the_line_behind_it() {
    let behind = |hidden: f32| render_rgb(&shot(&format!(r#""lines": [{{"points": [[-1, -9, 1.2], [-1, 9, 1.2]], "width": 2, "color": [1, 0, 0]}}, {{"points": [[-1, -9, 0], [-1, 9, 0]], "width": 4, "hidden": {hidden}}}]"#)), &scene(), 0);
    let (without, none, some) = (render_rgb(&shot(r#""lines": []"#), &scene(), 0), behind(0.0), behind(0.5));
    let mid = 3 * (W / 2 * W + W / 2);
    assert_eq!(none[mid], without[mid], "hidden by the wall");
    let half = f32::from(without[mid]) * 0.5;
    assert!((f32::from(some[mid]) - half).abs() < 2.0, "half of it shows through: {}", some[mid]);
    assert!((ink(&none, 5) - 4.0).abs() < 0.05, "clear of the wall");
}

#[test]
fn dashes_and_drawing_on_leave_out_what_they_should() {
    let along = |rest: &str| {
        let rgb = render_rgb(&shot(&format!(r#""lines": [{{"points": [[0, -4, 0.02], [0, 0, 0.02], [0, 4, 0.02]], "width": 3{rest}}}]"#)), &empty(), 5);
        (0..W).map(|x| ink(&rgb, x)).sum::<f32>()
    };
    let whole = along("");
    assert!((along(r#", "dash": [6, 4]"#) / whole - 0.6).abs() < 0.03);
    // Half way through its keys at frame 5, across the corner between its two pieces.
    assert!((along(r#", "draw": [[0, 0.5], [10, 1]]"#) / whole - 0.75).abs() < 0.02);
    assert_eq!(along(r#", "alpha": 0"#), 0.0);
}

#[test]
fn a_box_shows_its_edges_and_a_cut_its_outline() {
    // From the front a cube face: four edges, and no diagonal.
    let s = shot(r#""lines": [{"edges": "wa", "color": [0, 1, 0], "width": 3}]"#);
    let rgb = render_rgb(&s, &scene(), 0);
    let green = |x: usize, y: usize| rgb[3 * (y * W + x)] < 60 && rgb[3 * (y * W + x) + 1] > 200;
    let row = |y: usize| (0..W).filter(|&x| green(x, y)).count();
    assert!((4..=14).contains(&row(W / 2 - 10)), "two upright edges: {}", row(W / 2 - 10));

    let s = shot(r#""lines": [{"section": {"of": "wall", "axis": "z", "at": [-0.5, 0, 0.5]}, "color": [0, 1, 0]}]"#);
    let rgb = render_rgb(&s, &scene(), 0);
    let column: Vec<bool> = (0..W).map(|y| rgb[3 * (y * W + W / 2)] < 60 && rgb[3 * (y * W + W / 2) + 1] > 200).collect();
    assert_eq!(column.windows(2).filter(|w| w[1] && !w[0]).count(), 3, "planes at -0.5, 0 and 0.5 cross the front");
}

#[test]
fn contours_keep_their_width_and_every_fifth_is_bolder() {
    let lines = |eye: f32| {
        let s = shot_with(r#""lines": []"#, eye).expect("shot");
        let mut scene = scene();
        let c = r#"{"every": 0.2, "from": 0.1, "width": 2}"#;
        scene.mats[0].contours = Some(serde_json::from_str(c).expect("contours"));
        scene.mats[0].base = [1.0; 3];
        let (with, x) = (render_rgb(&s, &scene, 0), W / 2);
        scene.mats[0].contours = None;
        let without = render_rgb(&s, &scene, 0);
        let mut widths = Vec::new();
        let mut run = 0.0;
        for y in 0..W {
            let i = 3 * (y * W + x);
            let c = 1.0 - (f32::from(with[i]) / f32::from(without[i]).max(1.0)).powf(2.2);
            if c > 0.02 {
                run += c;
            } else if run > 0.0 {
                widths.push(run);
                run = 0.0;
            }
        }
        widths
    };
    for eye in [4.0, 8.0] {
        let w = lines(eye);
        assert_eq!(w.len(), 10, "from {eye}: {w:?}");
        assert_eq!(w.iter().filter(|w| **w > 3.0).count(), 2, "0.1 and -0.9 are bold: {w:?}");
        assert!(w.iter().all(|w| (w - 2.0).abs() < 0.6 || (w - 4.0).abs() < 0.9), "from {eye}: {w:?}");
    }
}

#[test]
fn threads_draw_the_same_and_the_key_follows_what_changes() {
    let s = shot(r#""lines": [{"edges": ""}, {"points": [[0, 0, 0], [0, 1, 0]], "alpha": [[0, 0], [10, 1]]}]"#);
    assert_eq!(render_rgb_on(&s, &scene(), 3, 1), render_rgb_on(&s, &scene(), 3, 4));
    let key = |rest: &str| {
        let s = shot(rest);
        Renderer::bare(&s, &scene()).frame_key(0)
    };
    let one = key(r#""lines": [{"edges": ""}]"#);
    assert_eq!(one, key(r#""lines": [{"edges": ""}]"#));
    assert_ne!(one, key(r#""lines": [{"edges": "", "width": 3}]"#));
    assert_ne!(one, key(r#""lines": []"#));
}

#[test]
fn mistakes_are_explained() {
    for (rest, want) in [
        (r#""lines": [{"width": 2}]"#, "exactly one"),
        (r#""lines": [{"edges": "a", "points": [[0, 0, 0], [1, 0, 0]]}]"#, "exactly one"),
        (r#""lines": [{"edges": "", "dash": [0, 4]}]"#, "dash"),
        (r#""lines": [{"section": {"of": "", "axis": "z"}}]"#, "`at`"),
        (r#""lines": [{"points": [[0, 0, 0], [1, 0, 0]], "group": "none"}]"#, "unknown group `none`"),
        (r#""materials": {"m": {"contours": {"every": 0}}}"#, "`every` above 0"),
        (r#""labels": [{"text": "a"}]"#, "`at` or `screen`"),
    ] {
        let e = shot_with(rest, 10.0).err().unwrap_or_default();
        assert!(e.contains(want), "{rest}: {e}");
    }
}

#[cfg(feature = "labels")]
#[test]
fn a_label_stands_where_it_is_put() {
    let ink_in = |rest: &str, x: std::ops::Range<usize>, y: std::ops::Range<usize>| {
        let rgb = render_rgb(&shot(rest), &scene(), 0);
        y.flat_map(|y| x.clone().map(move |x| (x, y))).filter(|&(x, y)| rgb[3 * (y * W + x)] < 40).count()
    };
    let title = r#""labels": [{"text": "TITLE", "screen": [0.02, 0.02], "size": 20}]"#;
    assert!(ink_in(title, 0..70, 0..24) > 80);
    assert_eq!(ink_in(title, 80..W, 0..24), 0);
    // To the right of a point behind the wall, and gone if surfaces hide it.
    let behind = |hidden: u8| format!(r#""labels": [{{"text": "HULL", "at": [-1, 0, 0], "offset": [40, -70], "leader": 1, "size": 20, "hidden": {hidden}}}]"#);
    assert!(ink_in(&behind(1), 135..W, 15..45) > 60);
    assert_eq!(ink_in(&behind(0), 135..W, 15..45), 0);
}

#[test]
#[should_panic(expected = "more than 1000 times")]
fn a_section_with_too_many_planes_says_so() {
    // A 2 m wall cut every millimetre is 2000 planes; they used to be dropped without a word.
    let s = shot(r#""lines": [{"section": {"of": "wall", "axis": "z", "every": 0.001}, "color": [0, 1, 0]}]"#);
    render_rgb(&s, &scene(), 0);
}
