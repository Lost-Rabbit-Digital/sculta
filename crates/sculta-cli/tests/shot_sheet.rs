#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn setup(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sculta-shot-sheet-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../sculta-cine/tests/data/bend.glb"), dir.join("bend.glb")).unwrap();
    std::fs::write(
        dir.join("shot.json"),
        r#"{"width": 120, "height": 80, "frames": [1, 20], "models": [{"glb": "bend.glb"}],
            "cameras": [{"start": 1, "lens": 35, "eye": [6, -6, 3], "target": [0, 0, 1]},
                        {"start": 11, "lens": 35, "eye": [-6, -5, 2], "target": [0, 0, 1]}],
            "lights": [{"type": "sun", "dir": [-1, 0.4, -0.6], "energy": 3}]}"#,
    )
    .unwrap();
    dir
}

fn sculta(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sculta")).args(["shot", "shot.json", "--threads", "2"]).args(args).current_dir(dir).output().unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let run = sculta(dir, args);
    assert!(run.status.success(), "{args:?}: {}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8(run.stdout).unwrap()
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

#[test]
fn a_sheet_needs_no_output_pattern_and_writes_the_same_frames_with_one() {
    let dir = setup("write");
    let said = ok(&dir, &["--sheet", "out/sheet.png", "--draft", "--nearest"]);
    assert!(said.contains("OK frames=4") && said.contains("4 pictures of 120x80"), "{said}");
    assert_eq!(names(&dir), ["bend.glb", "out", "shot.json"]);
    assert_eq!(names(&dir.join("out")), ["sheet.png"]);

    ok(&dir, &["--sheet", "both.png", "-o", "both/f_%04d.png", "--draft", "--nearest"]);
    let picked = ["f_0004.png", "f_0009.png", "f_0014.png", "f_0019.png"];
    assert_eq!(names(&dir.join("both")), picked, "35 % and 85 % of each camera");
    ok(&dir, &["-o", "plain/f_%04d.png", "--frames", "4,9,14,19", "--draft", "--nearest"]);
    for name in picked {
        assert_eq!(std::fs::read(dir.join("both").join(name)).unwrap(), std::fs::read(dir.join("plain").join(name)).unwrap(), "{name}");
    }
    assert_eq!(std::fs::read(dir.join("both.png")).unwrap(), std::fs::read(dir.join("out/sheet.png")).unwrap());

    let said = ok(&dir, &["--sheet", "ps1.png", "--ps1", "--frames", "3,12,3", "--cols", "3"]);
    assert!(said.contains("OK frames=2") && said.contains("3 pictures of") && said.contains("3 per row"), "{said}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bad_sheet_requests_say_why_and_write_nothing() {
    let dir = setup("refuse");
    let cases: [(&[&str], &str); 11] = [
        (&["--sheet", "s.png", "--frames", "21"], "frame 21 is outside the shot's frames 1..20"),
        (&["--sheet", "s.png", "--frames", "1..2000000000"], "over 10000 frames"),
        (&["--sheet", "s.png", "--frames", "1..9999", "--cell-width", "8192"], "outside the shot's frames"),
        (&["--sheet", "s.png", "--per-camera", "0"], "--per-camera takes a number from 1 to 100"),
        (&["--sheet", "s.png", "--per-camera", "3", "--frames", "1"], "leave out --frames"),
        (&["--sheet", "s.png", "--changed"], "--changed"),
        (&["--sheet", "s.png", "--compare", "f_%04d.png"], "add -o"),
        (&["-o", "f_%04d.png", "--cols", "3"], "go with --sheet"),
        (&["-o", "f_%04d.png", "--safe", "shorts"], "go with --sheet"),
        (&["--sheet", "s.png", "--safe", "0,0,2,1"], "--safe takes `shorts` or left,top,right,bottom"),
        (&[], "--out PATTERN is required"),
    ];
    for (args, why) in cases {
        let run = sculta(&dir, args);
        let said = String::from_utf8_lossy(&run.stderr);
        assert!(!run.status.success() && said.contains(why), "{args:?}: {said}");
    }
    assert_eq!(names(&dir), ["bend.glb", "shot.json"]);
    std::fs::remove_dir_all(&dir).unwrap();
}
