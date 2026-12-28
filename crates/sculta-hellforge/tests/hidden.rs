//! Dropping faces that no one can see, and materials of the caller's own names.

#![allow(clippy::unwrap_used, reason = "test helpers outside #[test] functions unwrap too")]

use sculta_core::Scene;
use sculta_hellforge::{export, Axes, Options, Panels, Skeleton, ZoneMap, ZoneUse};
use sculta_lang::{eval_script_typed, Dialect};

const JOINTS: &str = r#"{"asset":{"version":"2.0"},"nodes":[{"name":"root","children":[1,2]},{"name":"boss"},{"name":"lid"}]}"#;

fn run(script: &str, options: &Options) -> sculta_hellforge::Export {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, script).unwrap();
    let skeleton = Skeleton::read(JOINTS.as_bytes(), Some("root"), Some(Axes::ZUp)).unwrap();
    export(&scene, &skeleton, options).unwrap()
}

/// A box with a smaller box shut inside it, and one face of a panel wound the wrong way above it.
fn shut_in(inner_joint: &str) -> String {
    format!(
        r#"units("m")
shell = box(1.0, 1.0, 1.0, at=(0, 0, 0))
inner = box(0.2, 0.2, 0.2, at=(0, 0, 0))
back = mesh(points=[(-0.2,-0.2,0.502),(0.2,-0.2,0.502),(0.2,0.2,0.502),(-0.2,0.2,0.502)], faces=[[0,3,2,1]])
bone("boss", "", (0,0,0), (0,0,0.1))
bone("lid", "", (0,0,0), (0,0,0.1))
bind("shell", "boss")
bind("back", "boss")
bind("inner", "{inner_joint}")
"#
    )
}

#[test]
fn a_buried_box_goes_and_a_wrong_face_is_turned() {
    let options = Options { drop_hidden: true, ..Options::default() };
    let done = run(&shut_in("boss"), &options);
    let hidden = done.report.hidden.unwrap();
    assert_eq!(hidden.dropped, 6, "{hidden:?}");
    // The panel faces down, onto the shell: only its back is open.
    assert_eq!(hidden.turned, 1, "{hidden:?}");
}

#[test]
fn what_another_joint_covers_stays() {
    let options = Options { drop_hidden: true, ..Options::default() };
    assert_eq!(run(&shut_in("lid"), &options).report.hidden.unwrap().dropped, 0);
}

#[test]
fn a_material_of_your_own_takes_the_zone_and_row_given() {
    let script = r#"units("m")
hull = box(0.5, 0.5, 0.5) | mat("PAINT")
bone("boss", "", (0,0,0), (0,0,0.1))
bind("hull", "boss")
"#;
    let mut zones = ZoneMap::new();
    zones.insert("PAINT".into(), ZoneUse { like: "body".into(), row: 3, panels: None });
    let options = Options { textures: true, atlas_size: 64, zones, ..Options::default() };
    let textures = run(script, &options).textures.unwrap();
    let low = image::load_from_memory(&textures.zones[0]).unwrap().to_rgba8();
    assert!(low.pixels().all(|p| p.0 == [0, 0, 0, 255]), "everything is row 3");
}

#[test]
fn panels_cut_seams_into_the_relief() {
    let script = r#"units("m")
hull = box(2.0, 2.0, 0.1) | mat("PAINT")
bone("boss", "", (0,0,0), (0,0,0.1))
bind("hull", "boss")
"#;
    let bake = |panels| {
        let mut zones = ZoneMap::new();
        zones.insert("PAINT".into(), ZoneUse { like: "gold".into(), row: 3, panels });
        let options = Options { textures: true, atlas_size: 512, zones, ..Options::default() };
        image::load_from_memory(&run(script, &options).textures.unwrap().base_data).unwrap().to_rgba8()
    };
    let (plain, seamed) = (bake(None), bake(Some(Panels { groove: 0.03, ..Panels::default() })));
    let tilted = plain.pixels().zip(seamed.pixels()).filter(|(a, b)| a.0[0].abs_diff(b.0[0]) > 20 || a.0[1].abs_diff(b.0[1]) > 20).count();
    assert!(tilted > 500, "{tilted}");
}
