//! The atlas may turn a chart to fit it in, but must not mirror it: lettering would read backwards.
use sculta_core::Scene;
use sculta_gamedev::unwrap_hullyeah_atlas;
use sculta_lang::{eval_script, Dialect};

#[test]
fn turned_charts_are_not_mirrored() {
    let mut s = Scene::new();
    // Flat and tall charts, so that some of them are turned.
    let script = "sign = add([box(1.0, 0.2, 0.05), box(0.2, 1.0, 0.05) | move(2, 0, 0), box(0.3, 0.3, 1.2) | move(4, 0, 0)])";
    eval_script(&mut s, Dialect::Pipe, script).expect("script");
    let mesh = s.get_part("sign").expect("part");
    let (uvs, _) = unwrap_hullyeah_atlas(mesh, 45.0, 1024, 4.0);
    assert_eq!(uvs.len(), 18);
    for (f, uv) in uvs.iter().enumerate() {
        let area = signed(uv);
        assert!(area.abs() > 1e-6, "face {f} is flat in the atlas");
        assert_eq!(area > 0.0, signed(&uvs[0]) > 0.0, "face {f} is mirrored");
    }
}

/// Twice the area, negative for a face that runs the other way round.
fn signed(uv: &[[f32; 2]]) -> f32 {
    (0..uv.len()).map(|i| uv[i][0] * uv[(i + 1) % uv.len()][1] - uv[(i + 1) % uv.len()][0] * uv[i][1]).sum()
}
