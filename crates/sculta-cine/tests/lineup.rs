//! `sculta lineup` in both of its looks.
use sculta_cine::lineup::lineup;

#[test]
fn a_set_can_be_judged_in_the_ps1_look() {
    let mut scene = sculta_core::Scene::new();
    scene.set_part("a", sculta_core::primitives::make_box(1.0, 1.0, 1.0, 1)).expect("part");
    let path = std::env::temp_dir().join(format!("sculta-lineup-{}.glb", std::process::id()));
    std::fs::write(&path, scene.export_scene_glb_bytes(true).expect("glb")).expect("write");
    let glbs = [path.to_string_lossy().into_owned()];
    let (plain, ..) = lineup(&glbs, 640, 480, "clay", false).expect("low-poly look");
    assert!(plain.stylized && plain.retro.is_none());
    let (shot, scene, _) = lineup(&glbs, 640, 480, "dusk", true).expect("PS1 look");
    assert!(shot.retro.is_some() && !shot.lights.is_empty());
    let picture = sculta_cine::render_rgb(&shot, &scene, 1);
    assert_eq!(picture.len(), 640 * 480 * 3);
    assert!(picture.chunks(6).all(|two| two[..3] == two[3..]), "2 x 2 blocks");
    assert!(lineup(&glbs, 640, 480, "noir", true).is_err());
    std::fs::remove_file(&path).expect("clean up");
}
