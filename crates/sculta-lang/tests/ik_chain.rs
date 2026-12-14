//! IK over more than two bones.

use sculta_core::math::Vec3;
use sculta_core::Scene;
use sculta_lang::{eval_script_typed, Dialect};

fn run(script: &str) -> Scene {
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, script).expect("script evaluates");
    scene
}

#[test]
fn a_five_bone_tail_lands_its_tip_on_the_target() {
    let mut script = String::from("bone(\"T0\", \"\", (0,0,0), (0.2,0,0))\n");
    for i in 1..5 {
        script += &format!("bone(\"T{i}\", \"T{}\", ({:.1},0,0), ({:.1},0,0))\n", i - 1, 0.2 * i as f64, 0.2 * (i + 1) as f64);
    }
    script += "reach(\"curl\", \"T4\", (0.3, 0.1, 0.4), bend=(0,0,1), chain=5)\n";
    let scene = run(&script);
    let pose = &scene.rig.poses["curl"];
    // Forward kinematics by hand: each turn is about the model axes, after the parents'.
    let apply = |m: &[[f64; 3]; 3], v: Vec3| v.mul_mat3(m);
    let mut tip = Vec3::new(0.0, 0.0, 0.0);
    let mut turns: Vec<[[f64; 3]; 3]> = Vec::new();
    for i in 0..5 {
        let r = &pose[&format!("T{i}")];
        turns.push(Vec3::euler_xyz_deg_matrix(r[0], r[1], r[2]));
        let mut bone = Vec3::new(0.2, 0.0, 0.0);
        for m in turns.iter().rev() {
            bone = apply(m, bone);
        }
        tip = tip + bone;
    }
    assert!((tip - Vec3::new(0.3, 0.1, 0.4)).len() < 1e-4, "{tip:?}");
}
