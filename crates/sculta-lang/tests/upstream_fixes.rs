//! Tests for fixes ported from wrong-nebula/sculta v0.6.0 (MIT). The numbers in the names are
//! upstream issue numbers.

use sculta_core::{
    export::{write_obj_bytes, write_scene_obj_bytes, write_step_bytes},
    import::read_obj_bytes,
    invariants::MeshInvariants,
    primitives::{make_box, make_cylinder},
    Scene,
};
use sculta_lang::{eval_script, Dialect};

fn strict_scene() -> Scene {
    let mut scene = Scene::new();
    scene.strict_manifold = true;
    scene
}

#[test]
fn issue_802_equal_radius_sphere_cut_on_cylinder_axis_passes_strict() {
    // Cylinder and ball have the same radius 0.75; the ball sits 0.5 inside one end of the axis.
    let cases = [
        "plug = cyl(0.75, 2.5) | cut(sphere(0.75), at=(0, 0, 0.75))",
        "plug = cyl(0.75, 2.5) | cut(sphere(0.75) | rot(90, 0, 0), at=(0, 0, 0.75))",
        "plug = cyl(0.75, 2.5) | cut(sphere(0.75) | rot(0, 90, 0), at=(0, 0, 0.75))",
        "plug = cyl(0.75, 2.5) | rot(90, 0, 0) | move(1.5, 0.4, -0.7) | cut(sphere(0.75) | rot(90, 0, 0) | move(1.5, -0.35, -0.7))",
    ];
    // pi R^2 H, less the ball without its cap of height c = 0.75 - 0.5 that lies outside.
    let (r, c) = (0.75_f64, 0.25_f64);
    let ball_inside = std::f64::consts::PI * (4.0 * r.powi(3) - c * c * (3.0 * r - c)) / 3.0;
    let expected = std::f64::consts::PI * r * r * 2.5 - ball_inside;
    for code in cases {
        let mut s = strict_scene();
        let res = eval_script(&mut s, Dialect::Pipe, code)
            .unwrap_or_else(|e| panic!("{code} failed: {e}"));
        assert!(
            !res.boolean_approximate,
            "{code} should pass without boolean approximation"
        );
        let mesh = s.get_part("plug").unwrap();
        let inv = sculta_core::invariants::MeshInvariants::compute(mesh);
        assert!(
            inv.watertight && inv.non_manifold_edges == 0 && inv.boundary_edges == 0,
            "{code}: {inv:?}"
        );
        assert!(
            (inv.volume - expected).abs() < 0.029 * expected,
            "{code}: unexpected vol={}, expected {expected}",
            inv.volume
        );
    }
}

#[test]
fn issue_838_839_pipe_bevel_all_and_top_rim_hole_warning() {
    let mut s = strict_scene();
    let obs = eval_script(
        &mut s,
        Dialect::Pipe,
        r#"
_plate = extrude2d([(0, 0), (3, 0), (3, 1.25), (0, 1.25)], 0, 0.2, holes=[[(0.5, 0.375), (0.5, 0.875), (1.25, 0.875), (1.25, 0.375)]])
every = _plate | bevel(all, 0.02)
crisp = _plate | bevel(sharp, 0.02)
rim = _plate | bevel(top_rim, 0.02)
both = _plate | bevel(between(top, sides), 0.02)
"#,
    )
    .expect("eval holed plate bevels");
    let va = obs.parts["every"].volume;
    let vb = obs.parts["crisp"].volume;
    assert!((va - vb).abs() < 1e-6, "bevel(all) vol={va} must match bevel(sharp) vol={vb}");
    assert!(
        obs.warnings
            .iter()
            .any(|w| w.contains("top_rim skipped 1 hole rim") && w.contains("between(top, sides)")),
        "expected skipped-hole warning, got: {:?}",
        obs.warnings
    );
    let vc = obs.parts["rim"].volume;
    let vd = obs.parts["both"].volume;
    assert!(vd < vc, "between(top, sides) bevels both outer and hole rims");
}

#[test]
fn issue_877_rotated_cylinder_shallow_flat_survives_in_mesh_and_step() {
    // Radius 8 with 40 sides: facets of 9 degrees with a sagitta of 8 (1 - cos 4.5 deg) = 0.0247. The
    // flat is only 0.015 deep. The angles are 0, 1/4, 1/2 and 3/4 of a facet.
    for angle in [0.0_f64, 2.25, 4.5, 6.75] {
        let mut scene = Scene::new();
        eval_script(
            &mut scene,
            Dialect::Pipe,
            &format!(
                r#"
units("mm")
part = cyl(8, 6, segs=40) | rot(0, 0, {angle}) | cut(box(4, 20, 8, at=(9.985, 0, 0)))
"#
            ),
        )
        .expect("eval rotated flat");
        let part = scene.get_part("part").expect("part");
        assert!(MeshInvariants::compute(part).is_valid_solid());
        let max_x = part.aabb().max.x;
        assert!(
            (max_x - 7.985).abs() < 1e-4,
            "angle={angle}: expected max_x=7.985, got {max_x}"
        );
        let step = String::from_utf8(write_step_bytes(part).expect("STEP")).expect("utf8");
        let cyl_count = step.matches("=CYLINDRICAL_SURFACE(").count();
        let plane_count = step.matches("=PLANE(").count();
        assert_eq!(cyl_count, 1, "angle={angle}: expected 1 cylinder");
        assert_eq!(
            plane_count, 3,
            "angle={angle}: expected 3 planes (top, bottom, flat), got {plane_count}"
        );
    }
}

#[test]
fn issue_897_obj_export_writes_normals_and_uvs() {
    let mut cyl = make_cylinder(0.3, 0.1, 32, 1);
    cyl.smooth_angle_deg = Some(35.0);
    let obj_bytes = write_obj_bytes(&cyl).expect("write_obj_bytes");
    let text = std::str::from_utf8(&obj_bytes).expect("utf8");
    assert!(text.contains("\nvn "), "OBJ must emit vn records");
    assert!(text.contains("//"), "OBJ must emit f v//vn indices");
    let rt = read_obj_bytes(&obj_bytes).expect("read_obj_bytes roundtrip");
    assert_eq!(rt.faces.len(), cyl.faces.len());

    // Part with UVs emits vt and f v/vt/vn.
    let mut b = make_box(1.0, 1.0, 1.0, 1);
    for f in &mut b.faces {
        f.uvs = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    }
    let uv_bytes = write_obj_bytes(&b).expect("write_obj_bytes uv");
    let uv_text = std::str::from_utf8(&uv_bytes).expect("utf8");
    assert!(uv_text.contains("\nvt "), "OBJ with UVs must emit vt");
    assert!(uv_text.contains("\nvn "), "OBJ with UVs must emit vn");
    assert!(uv_text.contains(" 1/"), "OBJ with UVs must emit v/vt/vn");

    // Multi-object scene OBJ offsets v/vt/vn cleanly.
    let scene_bytes =
        write_scene_obj_bytes(&[("cyl", &cyl), ("box", &b)]).expect("write_scene_obj_bytes");
    let scene_text = std::str::from_utf8(&scene_bytes).expect("utf8");
    assert!(scene_text.contains("o cyl"));
    assert!(scene_text.contains("o box"));
    assert!(read_obj_bytes(&scene_bytes).is_ok());
}

#[test]
fn issue_897_obj_export_honors_scene_smooth_and_flat_defaults() {
    let mut s_smooth = Scene::new();
    eval_script(
        &mut s_smooth,
        Dialect::Pipe,
        r#"
smooth(60)
a = cyl(0.5, 1.0, segs=12)
"#,
    )
    .expect("eval smooth");
    let mut s_flat = Scene::new();
    eval_script(
        &mut s_flat,
        Dialect::Pipe,
        r#"
flat()
a = cyl(0.5, 1.0, segs=12)
"#,
    )
    .expect("eval flat");

    let obj_smooth = String::from_utf8(s_smooth.export_scene_bytes("obj").expect("smooth obj"))
        .expect("utf8");
    let obj_flat =
        String::from_utf8(s_flat.export_scene_bytes("obj").expect("flat obj")).expect("utf8");
    assert_ne!(
        obj_smooth, obj_flat,
        "scene-level smooth(60) vs flat() must change exported OBJ vn records"
    );

    // Single-part export_mesh_bytes_opts also honors scene ExportSettings.
    let p_smooth = s_smooth.get_part("a").expect("part");
    let opts_smooth = s_smooth.glb_options(true);
    let opts_flat = s_flat.glb_options(true);
    let single_smooth =
        sculta_core::export_opts::export_mesh_bytes_opts(p_smooth, "obj", &opts_smooth)
            .expect("single smooth obj");
    let single_flat =
        sculta_core::export_opts::export_mesh_bytes_opts(p_smooth, "obj", &opts_flat)
            .expect("single flat obj");
    assert_ne!(
        single_smooth, single_flat,
        "export_mesh_bytes_opts(obj) must honor ExportSettings smoothing"
    );
}

/// A cut by one side of a box takes the direct half-space path. It used to drop the analytic
/// surfaces and the smoothing settings, so STEP got hundreds of planes instead of the cylinder.
#[test]
fn one_sided_box_cut_keeps_the_cylinder_and_the_smoothing() {
    let mut scene = strict_scene();
    eval_script(
        &mut scene,
        Dialect::Pipe,
        r#"
units("mm")
round = cyl(8, 6, segs=40) | smooth(50)
flat = round | cut(box(4, 20, 8, at=(9, 0, 0)))
"#,
    )
    .expect("eval flat");
    let round = scene.get_part("round").expect("round");
    let flat = scene.get_part("flat").expect("flat");
    assert!(MeshInvariants::compute(flat).is_valid_solid());
    assert!((flat.aabb().max.x - 7.0).abs() < 1e-9);
    assert_eq!(flat.smooth_angle_deg, Some(50.0));
    assert_eq!(flat.smooth_angle_deg, round.smooth_angle_deg);
    assert_eq!(flat.weighted_normals, round.weighted_normals);
    let step = String::from_utf8(write_step_bytes(flat).expect("STEP")).expect("utf8");
    assert_eq!(step.matches("=CYLINDRICAL_SURFACE(").count(), 1);
    assert_eq!(step.matches("=PLANE(").count(), 3);
}
