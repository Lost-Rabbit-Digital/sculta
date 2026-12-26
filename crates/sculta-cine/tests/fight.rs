//! `fight` in a shot file: several characters who meet, strike and answer on the same frame.

use sculta_cine::shot::Shot;
use sculta_cine::{load_scene, read_shot, skin};
use std::path::{Path, PathBuf};

const FIGHTERS: &str = r#"
  "a": {"at": [0, 4], "idle": "idle", "walk": ["back", "forward"]},
  "b": {"at": [0, 0], "idle": "idle", "walk": ["back", "forward"]},
  "c": {"at": [5, 0], "idle": "idle", "walk": ["back", "forward"]}"#;

fn read(name: &str, beats: &str, more: &str) -> Result<(Shot, PathBuf), String> {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let models: Vec<String> = ["a", "b", "c"].iter().map(|g| format!(r#"{{"glb": "fighter.glb", "group": "{g}"}}"#)).collect();
    let json = format!(
        r#"{{"width": 64, "height": 48, "fps": 30, "frames": [1, 400], "root": {:?}, "models": [{}], {more}
           "fight": {{"fighters": {{{FIGHTERS}}}, "beats": [{beats}]}},
           "cameras": [{{"start": 1, "lens": 35, "eye": [9, 0, 2], "target": [0, 0, 1]}}]}}"#,
        data.display().to_string(),
        models.join(","),
    );
    let dir = std::env::temp_dir().join(format!("sculta-fight-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a temporary folder");
    let file = dir.join(format!("{name}.json"));
    std::fs::write(&file, json).expect("write the shot");
    let out = read_shot(&file);
    std::fs::remove_file(&file).ok();
    std::fs::remove_dir(&dir).ok();
    out
}

/// Where a fighter stands and the way they look, at frame `f`.
fn stands(s: &Shot, who: &str, f: f32) -> ([f32; 2], [f32; 2]) {
    let x = s.group_xform(who, f);
    let (p, q) = (x.point([0.0; 3]), x.point([0.0, -1.0, 0.0]));
    ([p[0], p[1]], [q[0] - p[0], q[1] - p[1]])
}

fn near(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) < 0.01
}

#[test]
fn a_pair_meets_at_its_distance_and_on_one_frame() {
    let (s, _) = read("pair", r#"{"start": 120, "who": "a", "on": "b", "clip": "strike", "answer": "strike"}"#, "").expect("the shot reads");
    let ((a, looks_a), (b, looks_b)) = (stands(&s, "a", 120.0), stands(&s, "b", 120.0));
    assert!(near(a, [0.0, 1.8]) && near(b, [0.0, 0.0]), "{a:?} {b:?}");
    assert!(near(looks_a, [0.0, -1.0]) && near(looks_b, [0.0, 1.0]), "{looks_a:?} {looks_b:?}");
    let starts = |i: usize| s.models[i].clips.iter().find(|c| c.name.as_deref() == Some("strike")).and_then(|c| c.start);
    assert_eq!((starts(0), starts(1)), (Some(120.0), Some(120.0)));
    assert!(s.notes.is_empty(), "{:?}", s.notes);
    // `from` and `distance` place the one who strikes.
    let (s, _) = read("from", r#"{"start": 200, "who": "a", "on": "b", "clip": "strike", "from": 90, "distance": 1.2}"#, "").expect("the shot reads");
    assert!(near(stands(&s, "a", 200.0).0, [1.2, 0.0]), "{:?}", stands(&s, "a", 200.0));
}

#[test]
fn feet_hold_the_ground_on_the_way() {
    // Towards b, then 2 m away from b while still looking at b.
    let beats = r#"{"start": 150, "who": "a", "on": "b", "clip": "strike"}, {"start": 200, "who": "a", "on": "b", "to": [0, 3.8]}"#;
    let (s, root) = read("feet", beats, "").expect("the shot reads");
    let mut scene = load_scene(&s, &root).expect("loads");
    for (from, to) in [(110, 140), (212, 240)] {
        let mut was: Option<([f32; 2], usize)> = None;
        let start = stands(&s, "a", from as f32).0;
        for f in from..=to {
            skin::pose(&mut scene, s.fps, f as f32);
            let x = s.group_xform("a", f as f32);
            let foot = |n: &str| x.point(scene.parts.iter().find(|p| p.name == n && p.group.as_deref() == Some("a")).expect("foot").center);
            let feet = [foot("foot_l"), foot("foot_r")];
            let low = usize::from(feet[1][2] < feet[0][2]);
            let at = [feet[low][0], feet[low][1]];
            if let Some((p, k)) = was.filter(|w| w.1 == low) {
                let slip = (at[0] - p[0]).hypot(at[1] - p[1]);
                assert!(slip < 0.004, "frame {f}: foot {k} slides {slip:.3} m");
            }
            was = Some((at, low));
        }
        let end = stands(&s, "a", to as f32).0;
        assert!((end[1] - start[1]).abs() > 0.5, "they walk: {start:?} {end:?}");
    }
    assert!(near(stands(&s, "a", 400.0).0, [0.0, 3.8]));
    assert!(near(stands(&s, "a", 400.0).1, [0.0, -1.0]), "still looking at b");
}

#[test]
fn walks_set_off_and_stop_gently() {
    // The second walk begins while the blow before it is still ending.
    let beats = r#"{"start": 100, "who": "a", "on": "b", "clip": "strike"}, {"start": 170, "who": "a", "on": "c", "clip": "strike"}"#;
    let (s, _) = read("gentle", beats, "").expect("the shot reads");
    let step = |f: f32| {
        let (p, q) = (stands(&s, "a", f).0, stands(&s, "a", f + 1.0).0);
        (q[0] - p[0]).hypot(q[1] - p[1])
    };
    let steps: Vec<f32> = (1..170).map(|f| step(f as f32)).collect();
    let most = steps.iter().copied().fold(0.0, f32::max);
    assert!(most > 0.05, "they walk");
    for (i, w) in steps.windows(2).enumerate() {
        assert!((w[1] - w[0]).abs() < most * 0.35, "a jerk at frame {}: {w:?}", i + 1);
    }
    let sculta_cine::shot::Track::Keys(loc) = s.groups["a"].loc.as_ref().expect("moves") else { panic!("keys") };
    assert!(loc.keys.windows(2).all(|w| w[0].0 <= w[1].0), "{:?}", loc.keys);
    assert!(loc.keys[3].0 > 115.0 && loc.keys[3].0 < 130.0, "sets off as the blow ends: {:?}", loc.keys);
}

#[test]
fn clips_fade_into_each_other() {
    let beats = r#"{"start": 100, "who": "c", "clip": "fall", "down": ["c"]}, {"start": 110, "who": "a", "on": "b", "clip": "strike", "answer": "fall", "after": 15, "down": ["b"]}"#;
    let (s, root) = read("fade", beats, "").expect("the shot reads");
    let mut scene = load_scene(&s, &root).expect("loads");
    let mut top = |f: f32, who: &str| {
        skin::pose(&mut scene, s.fps, f);
        scene.parts.iter().find(|p| p.name == "body" && p.group.as_deref() == Some(who)).expect("body").center
    };
    for who in ["a", "b", "c"] {
        let mut was = top(90.0, who);
        for f in 91..=220 {
            let now = top(f as f32, who);
            let step = (0..3).map(|k| (now[k] - was[k]).powi(2)).sum::<f32>().sqrt();
            assert!(step < 0.08, "{who} jumps {step:.2} m at frame {f}");
            was = now;
        }
    }
    // b was hit half a second into the blow, and both stay down.
    assert!((top(124.0, "b")[2] - 1.25).abs() < 0.01 && top(200.0, "b")[2] < 0.6 && top(390.0, "c")[2] < 0.6);
}

#[test]
fn a_blow_can_cut_another_short() {
    let beats = |cut: &str| format!(r#"{{"start": 60, "who": "b", "clip": "strike"}}, {{"start": 75, "who": "c", "on": "b", "clip": "strike", "answer": "fall", "distance": 4{cut}}}"#);
    let err = read("busy", &beats(""), "").expect_err("b is busy");
    assert!(err.contains("beat at frame 75") && err.contains("b is busy with `strike` until frame 90"), "{err}");
    let (s, _) = read("cut", &beats(r#", "interrupt": true"#), "").expect("cut short");
    let names: Vec<_> = s.models[1].clips.iter().filter_map(|c| c.name.as_deref()).collect();
    assert_eq!(names, ["idle", "strike", "fall", "idle"]);
}

#[test]
fn mistakes_are_explained() {
    let fails = |beats: &str, more: &str, want: &str| {
        let err = read("bad", beats, more).expect_err("it fails");
        assert!(err.contains(want), "wanted `{want}`, got: {err}");
    };
    fails(r#"{"start": 50, "who": "z", "clip": "strike"}"#, "", "no fighter `z`");
    fails(r#"{"start": 50, "who": "a", "clip": "lunge"}"#, "", "no animation `lunge`");
    fails(r#"{"start": 50, "who": "a", "clip": "strike", "on": "a"}"#, "", "cannot fight themself");
    fails(r#"{"start": 50, "who": "a"}"#, "", "give either a `clip` or a place to walk `to`");
    fails(r#"{"start": 5, "who": "a", "on": "b", "clip": "strike"}"#, "", "start this beat later");
    fails(r#"{"start": 50, "who": "a", "clip": "fall", "down": ["a"]}, {"start": 200, "who": "a", "clip": "strike"}"#, "", "out of the fight");
    fails(r#"{"start": 50, "who": "a", "clip": "strike", "down": ["b"]}"#, "", "`down` names b");
    fails(r#"{"start": 50, "who": "a", "clip": "strike"}"#, r#""groups": {"a": {"loc": [0, 0, 0]}},"#, "leave out its `loc`");
    let (s, _) = read("near", r#"{"start": 200, "who": "a", "on": "b", "clip": "strike"}, {"start": 390, "who": "c", "to": [0, 1.7]}"#, "").expect("reads");
    assert!(s.notes.is_empty(), "c does not arrive within the shot");
    let (s, _) = read("near", r#"{"start": 200, "who": "a", "on": "b", "clip": "strike"}, {"start": 100, "who": "c", "to": [0, 1.7]}"#, "").expect("reads");
    assert!(s.notes.iter().any(|n| n.contains("a and c stand in each other")), "{:?}", s.notes);
}
