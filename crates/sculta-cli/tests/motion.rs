//! `sculta motion list|show|mannequin`.
#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use std::process::{Command, Output};

fn sculta(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sculta")).args(args).output().unwrap()
}

fn text(out: &Output) -> String {
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn list_filters_by_every_word() {
    let walks = text(&sculta(&["motion", "list", "kaykit/", "walking"]));
    assert!(walks.contains("kaykit/Walking_A") && !walks.contains("ual1/"), "{walks}");
    let json: serde_json::Value = serde_json::from_str(&text(&sculta(&["motion", "list", "jog", "--json"]))).unwrap();
    assert_eq!(json[0]["name"], "ual1/Jog_Fwd");
    assert_eq!(json[0]["loops"], true);
    assert!(!sculta(&["motion", "list", "zzz"]).status.success());
}

#[test]
fn a_mannequin_with_a_clip_renders_exports_and_lists() {
    let dir = std::env::temp_dir().join(format!("sculta-motion-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_string();
    let (sheet, script, glb) = (file("sheet.png"), file("hero.sculta"), file("hero.glb"));
    let shown = text(&sculta(&["motion", "show", "ual1/Walk,kaykit/Throw", "--frames", "3", "-o", &sheet]));
    assert!(shown.contains("6 cells, 3 per row"), "{shown}");
    assert!(std::fs::metadata(&sheet).unwrap().len() > 5000);

    let mannequin = text(&sculta(&["motion", "mannequin"]));
    std::fs::write(&script, format!("{mannequin}\nmotion(\"walk\", \"ual1/Walk\")\n")).unwrap();
    text(&sculta(&["eval", "--rigged", "--out", &glb, &script]));
    assert!(text(&sculta(&["motion", "list", &glb])).starts_with("walk"));
    text(&sculta(&["motion", "show", &glb, "--on", &script, "--frames", "2", "-o", &sheet]));
    let bad = sculta(&["motion", "show", &glb, "--from", "run", "-o", &sheet]);
    assert!(String::from_utf8_lossy(&bad.stderr).contains("have: walk"));
}

#[test]
fn the_topic_lists_the_clips() {
    let spec = text(&sculta(&["spec", "--topic", "motion"]));
    assert!(spec.contains("motion(\"walk\"") && spec.contains("Walking_A*") && spec.contains("CC0"));
}

#[test]
fn animal_clips_are_listed_shown_and_have_mannequins() {
    let list = text(&sculta(&["motion", "list", "land/"]));
    assert!(list.contains("land/Walk") && list.contains("hip heights/s") && !list.contains("ual1/"), "{list}");
    let json: serde_json::Value = serde_json::from_str(&text(&sculta(&["motion", "list", "land/trot", "--json"]))).unwrap();
    assert!(json[0]["hip_heights_per_second"].as_f64().unwrap() > 1.0);

    let dir = std::env::temp_dir().join(format!("sculta-animal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |n: &str| dir.join(n).to_str().unwrap().to_string();
    let sheet = file("sheet.png");
    for clips in ["land/Walk,land/Sit", "air/Fly", "sea/Swim"] {
        text(&sculta(&["motion", "show", clips, "--frames", "2", "-o", &sheet]));
        assert!(std::fs::metadata(&sheet).unwrap().len() > 3000);
    }
    let mixed = sculta(&["motion", "show", "land/Walk,sea/Swim", "-o", &sheet]);
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("different mannequins"));

    let (script, glb) = (file("dog.sculta"), file("dog.glb"));
    std::fs::write(&script, text(&sculta(&["motion", "mannequin", "land"]))).unwrap();
    text(&sculta(&["eval", "--scene", "--rigged", "--out", &glb, &script]));
    assert!(std::fs::metadata(&glb).unwrap().len() > 50_000);
    let heat = text(&sculta(&["render", "--scene", "--pose", "weights:Head", "-o", &sheet, &script]));
    assert!(heat.contains("weights of Head") && heat.contains("weight check: nothing to paint"), "{heat}");
    assert!(!sculta(&["motion", "mannequin", "moon"]).status.success());
}
