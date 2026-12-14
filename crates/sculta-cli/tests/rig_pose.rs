#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use std::path::PathBuf;
use std::process::Command;

const SCRIPT: &str = r#"
base = box(1, 1, 0.2, at=(0, 0, 0.1))
arm = box(0.2, 0.2, 1.0, at=(0, 0, 0.7)) | mat("red", color=(0.9, 0.2, 0.2))
bone("Base", "", (0, 0, 0), (0, 0, 0.2))
bone("Arm", "Base", (0, 0, 0.2), (0, 0, 1.2))
bind("base", "Base")
bind("arm", "Arm")
pose("lean", "Arm", (0, 90, 0))
key("swing", 0.0, "Arm", (0, 0, 0))
key("swing", 1.0, "Arm", (0, 90, 0))
"#;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sculta-rig-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

fn sculta(args: &[&str], script: &str) -> std::process::Output {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let file = tmp(&format!("model{}.sculta", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::write(&file, script).unwrap();
    Command::new(env!("CARGO_BIN_EXE_sculta")).args(args).arg(&file).output().unwrap()
}

fn render(args: &[&str], png: &str) -> Vec<u8> {
    let out = tmp(png);
    let _ = std::fs::remove_file(&out);
    let mut a = vec!["render", "--size", "256", "--view", "front", "-o", out.to_str().unwrap()];
    a.extend_from_slice(args);
    let run = sculta(&a, SCRIPT);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    std::fs::read(out).unwrap()
}

#[test]
fn pose_changes_the_picture_and_rest_matches_the_static_scene() {
    let rest = render(&["--pose", "rest"], "rest.png");
    let lean = render(&["--pose", "lean"], "lean.png");
    let none = render(&["--scene"], "static.png");
    assert_ne!(rest, lean);
    assert_eq!(rest, none, "rest pose must equal the unposed scene render");
}

#[test]
fn clip_time_interpolates_and_sheet_is_one_wider_png() {
    let end = render(&["--pose", "swing", "--time", "1"], "end.png");
    let lean = render(&["--pose", "lean"], "lean2.png");
    assert_eq!(end, lean);
    let sheet = render(&["--pose", "swing", "--frames", "3"], "sheet.png");
    let single = render(&["--pose", "lean"], "single.png");
    let width = |b: &[u8]| u32::from_be_bytes([b[16], b[17], b[18], b[19]]);
    assert_eq!(width(&single), 256);
    assert_eq!(width(&sheet), 3 * (256 / 3), "three equal cells across");
    assert_ne!(sheet, single);
}

#[test]
fn rig_json_and_pose_file_work() {
    let rig = tmp("rig.json");
    std::fs::write(
        &rig,
        r#"{"bones":[{"name":"Base","parent":"","head":[0,0,0],"tail":[0,0,0.2]},
                     {"name":"Arm","parent":"Base","head":[0,0,0.2],"tail":[0,0,1.2]}],
            "bind":{"base":"Base","arm":"Arm"}}"#,
    )
    .unwrap();
    let pose = tmp("pose.json");
    std::fs::write(&pose, r#"{"Arm":[0,90,0]}"#).unwrap();
    let bare = "base = box(1, 1, 0.2, at=(0, 0, 0.1))\narm = box(0.2, 0.2, 1.0, at=(0, 0, 0.7))\n";
    let out = tmp("json.png");
    let run = sculta(
        &["render", "--view", "front", "--rig", rig.to_str().unwrap(), "--pose", pose.to_str().unwrap(), "-o", out.to_str().unwrap()],
        bare,
    );
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert!(out.exists());
}

#[test]
fn errors_are_usage_or_script_errors() {
    let bad = |args: &[&str]| {
        let out = tmp("bad.png");
        let mut a = vec!["render", "-o", out.to_str().unwrap()];
        a.extend_from_slice(args);
        sculta(&a, SCRIPT)
    };
    let unknown = bad(&["--pose", "nope"]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown pose or clip 'nope'"));
    assert_eq!(bad(&["--pose", "lean", "--frames", "3"]).status.code(), Some(1)); // not a clip
    assert_eq!(bad(&["--time", "1"]).status.code(), Some(2)); // needs --pose
    let no_rig = sculta(&["render", "--pose", "x", "-o", tmp("n.png").to_str().unwrap()], "a = box(1,1,1)\n");
    assert!(String::from_utf8_lossy(&no_rig.stderr).contains("no rig"));
}

#[test]
fn rest_pose_glb_export_is_unchanged_by_a_rig() {
    let with = tmp("with.glb");
    let without = tmp("without.glb");
    let plain: String = SCRIPT.lines().filter(|l| l.starts_with("base") || l.starts_with("arm")).collect::<Vec<_>>().join("\n");
    assert!(sculta(&["eval", "--scene", "-o", with.to_str().unwrap()], SCRIPT).status.success());
    assert!(sculta(&["eval", "--scene", "-o", without.to_str().unwrap()], &plain).status.success());
    assert_eq!(std::fs::read(with).unwrap(), std::fs::read(without).unwrap());
}
