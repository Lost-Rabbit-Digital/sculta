//! `sculta draw -o x.dxf`, its views and its cuts.
use std::path::PathBuf;
use std::process::{Command, Output};

fn draw(name: &str, args: &[&str]) -> (Output, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sculta-dxf-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let script = dir.join("part.sculta");
    std::fs::write(&script, "units(\"mm\")\npart = box(40,30,10) | cut(cyl(5,20))\n").expect("script");
    let out = dir.join("part.dxf");
    let o = Command::new(env!("CARGO_BIN_EXE_sculta")).arg("draw").arg(&script).arg("-o").arg(&out).args(args).output().expect("runs");
    (o, out)
}

/// Groups of code and value.
fn read(path: &PathBuf) -> Vec<(i32, String)> {
    let text = std::fs::read_to_string(path).expect("file");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len() % 2, 0);
    lines.chunks(2).map(|c| (c[0].trim().parse().expect("a group code"), c[1].to_string())).collect()
}

fn count(g: &[(i32, String)], code: i32, value: &str) -> usize {
    g.iter().filter(|x| x.0 == code && x.1 == value).count()
}

#[test]
fn a_view_is_drawn_full_size() {
    let (o, path) = draw("view", &["--view", "top"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let g = read(&path);
    let unit = g.iter().position(|x| x.1 == "$INSUNITS").expect("unit");
    assert_eq!(g[unit + 1], (70, "4".into()));
    assert_eq!(count(&g, 0, "LWPOLYLINE") - count(&g, 8, "DIMENSIONS") + count(&g, 0, "TEXT"), 2, "the plate and its hole");
    assert_eq!(count(&g, 1, "40 mm") + count(&g, 1, "30 mm"), 2);
}

#[test]
fn a_cut_has_only_its_loops() {
    for (at, loops) in [("0", 2), ("x=0", 2), ("x=15", 1)] {
        let (o, path) = draw("cut", &["--section", at]);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let g = read(&path);
        assert_eq!((count(&g, 8, "CUT"), count(&g, 0, "LWPOLYLINE")), (loops, loops), "{at}");
    }
    let (o, _) = draw("miss", &["--section", "50"]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("misses the model"));
}

#[test]
fn mistakes_are_explained() {
    for (args, want) in [(vec!["--view", "sideways"], "unknown view"), (vec!["--section", "w=1"], "--section expects"), (vec!["-o", "x.svg", "--section", "1"], ".dxf")] {
        let (o, _) = draw("bad", &args);
        assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains(want), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
    }
}
