//! `fits()` over the parts of a kit, and the overlap in a `clearance` report.
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn run(code: &str, strict: bool) -> Result<String, String> {
    let mut s = Scene::new();
    s.strict_manifold = strict;
    eval_script(&mut s, Dialect::Pipe, code).map(|r| r.text)
}

/// Bodies 10 wide at x = 0, heads beside them with a gap of 1, 0 and -0.5.
const KIT: &str = "body_1 = box(10,10,10)\nbody_2 = box(10,8,10)\nhead_far = box(4,4,4) | move(8,0,0)\nhead_flush = box(4,4,4) | move(7,0,0)\nhead_deep = box(4,4,4) | move(6.5,0,0)\n";

#[test]
fn parts_that_fit_are_counted() {
    let t = run(&format!("{KIT}fits([\"head_far\", \"head_flush\"], [\"body_*\"])"), true).expect("fits");
    assert!(t.contains("fits: OK, 4 pairs of 4 parts"), "{t}");
}

#[test]
fn an_overlap_fails_a_strict_build_with_its_size() {
    let code = format!("{KIT}fits([\"head_*\"], [\"body_*\"])");
    let e = run(&code, true).expect_err("overlap");
    assert!(e.contains("2 of 6 pairs do not fit"), "{e}");
    assert!(e.contains("head_deep") && e.contains("depth=0.5000") && e.contains("volume=8.0000"), "{e}");
    let t = run(&code, false).expect("only a warning");
    assert!(t.contains("2 of 6 pairs do not fit"), "{t}");
}

#[test]
fn a_least_gap_can_be_asked_for() {
    let e = run(&format!("{KIT}fits([\"head_far\", \"head_flush\"], [\"body_1\"], min=0.3)"), true).expect_err("too close");
    assert!(e.contains("1 of 2 pairs") && e.contains("gap 0.0000 is below min=0.3"), "{e}");
}

#[test]
fn worst_pairs_come_first() {
    let e = run(&format!("{KIT}head_in = box(4,4,4) | move(5,0,0)\nfits([\"head_*\"], [\"body_1\"], min=2)"), true).expect_err("overlaps");
    let at = |s: &str| e.find(s).unwrap_or_else(|| panic!("{s} missing in {e}"));
    assert!(at("head_in /") < at("head_deep /") || at("body_1 / head_in") < at("body_1 / head_deep"), "{e}");
}

#[test]
fn mistakes_are_explained() {
    assert!(run(&format!("{KIT}fits([\"head_1\"], [\"body_1\"])"), true).is_err());
    assert!(run(&format!("{KIT}fits([\"nose_*\"], [\"body_1\"])"), true).expect_err("none").contains("no part matches"));
    assert!(run(&format!("{KIT}fits([\"body_*\"], [\"body_1\"])"), true).expect_err("same").contains("in two groups"));
    assert!(run(&format!("{KIT}fits([\"body_*\"])"), true).expect_err("one group").contains("two or more groups"));
}

#[test]
fn clearance_says_how_deep_an_overlap_is() {
    let t = run(&format!("{KIT}clearance(body_1, head_deep)"), true).expect("report");
    assert!(t.contains("INTERSECTING") && t.contains("depth=0.5000") && t.contains("volume=8.0000"), "{t}");
}

#[test]
fn a_part_inside_another_is_as_deep_as_its_middle() {
    // The middle of the small box is 5 from the big box's faces; its corners are only 4 away.
    let e = run("big = box(10,10,10)\nsmall = box(2,2,2)\nfits([\"big\"], [\"small\"])", true).expect_err("inside");
    let depth: f64 = e.split("depth=").nth(1).and_then(|s| s.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()).and_then(|s| s.parse().ok()).expect(&e);
    assert!(depth > 4.8, "{e}");
}
