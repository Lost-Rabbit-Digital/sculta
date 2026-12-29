//! #230: `bevel("vertical", r)` on a square hole bevelled the outer corners only and kept the
//! four corners inside the hole sharp, without a warning. The hole corners are bevelled too.

use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};

#[test]
fn vertical_bevel_rounds_the_corners_inside_a_hole() {
    // 2x2x1 block minus a 0.8x0.8 through-hole: 4 - 0.64 = 3.36. Rounding the four outer corners
    // removes material (3.340); rounding the four hole corners adds it back (3.360).
    let src = "a = box(2,2,1) | cut(box(0.8,0.8,3)) | bevel(\"vertical\", 0.1)";
    let mut s = Scene::new();
    let obs = eval_script(&mut s, Dialect::Pipe, src).unwrap();
    let inv = &obs.parts["a"];
    assert!(inv.watertight && inv.boundary_edges == 0 && inv.non_manifold_edges == 0, "{}", obs.text);
    assert!(
        (inv.volume - 3.360).abs() < 0.002,
        "expected the eight corners bevelled (vol 3.360), got {:.4}\n{}",
        inv.volume,
        obs.text
    );
}
