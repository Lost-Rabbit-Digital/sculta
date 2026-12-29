//! The ornament calls, alone and laid around a column.
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

fn run(code: &str) -> Result<Scene, String> {
    let mut s = Scene::new();
    s.strict_manifold = true;
    eval_script(&mut s, Dialect::Pipe, code)?;
    Ok(s)
}

#[test]
fn every_motif_passes_the_strict_checks_with_its_usual_sizes() {
    for call in ["acanthus(100)", "acanthus(1)", "volute(20)", "rosette()", "egg_dart(4, 10)", "beading(8, 2)"] {
        run(&format!("a = {call}")).unwrap_or_else(|e| panic!("{call}: {e}"));
    }
}

#[test]
fn a_ring_of_leaves_goes_around_a_column() {
    let s = run("units(\"mm\")\nbell = cyl(20, 60, z0=0) | add(acanthus(50, 40, lobes=3) | wrap(r=20) | pattern_radial(5))").expect("capital");
    let bb = s.get_part("bell").expect("bell").aabb();
    assert!(bb.max.x > 30.0 && bb.max.z > 59.0, "tips stand out: {bb:?}");
}

#[test]
fn a_band_closes_into_a_ring() {
    let s = run("a = egg_dart(12, 10) | wrap(r=19.0986)").expect("ring");
    let far = s.get_part("a").expect("a").verts.iter().map(|v| v.x.hypot(v.y)).fold(0.0, f64::max);
    assert!((far - 23.0986).abs() < 0.05, "{far}");
}

#[test]
fn sizes_that_cannot_work_are_explained() {
    for (call, want) in [("acanthus(100, thick=30)", "thick=30 is too much"), ("volute(10, width=9)", "run into each other"), ("rosette(2)", "petals can be"), ("beading(3)", "'r'")] {
        let e = run(&format!("a = {call}")).err().unwrap_or_default();
        assert!(e.contains(want), "{call}: {e}");
    }
}
