use super::*;

fn pts(list: &[[f64; 3]]) -> Vec<Vec3> {
    list.iter().map(|&p| Vec3::from_array(p)).collect()
}

/// The dog of the examples: facing -Y, hips at 0.56.
fn dog() -> Landmarks {
    Landmarks {
        spine: pts(&[[0.0, 0.235, 0.56], [0.0, 0.1, 0.565], [0.0, -0.06, 0.56], [0.0, -0.215, 0.585]]),
        head: pts(&[[0.0, -0.395, 0.75], [0.0, -0.66, 0.748]]),
        jaw: pts(&[[0.0, -0.44, 0.738], [0.0, -0.628, 0.706]]),
        tail: pts(&[[0.0, 0.325, 0.58], [0.0, 0.4, 0.525], [0.0, 0.45, 0.43], [0.0, 0.49, 0.325], [0.0, 0.565, 0.205]]),
        front: pts(&[[0.055, -0.135, 0.6], [0.085, -0.25, 0.455], [0.095, -0.165, 0.33], [0.09, -0.195, 0.125], [0.09, -0.235, 0.022], [0.09, -0.296, 0.018]]),
        back: pts(&[[0.075, 0.225, 0.53], [0.097, 0.13, 0.345], [0.09, 0.298, 0.165], [0.09, 0.246, 0.022], [0.09, 0.182, 0.017]]),
        ..Landmarks::default()
    }
}

/// A dog with wings and fins, so that it can do every clip.
fn dragon() -> Landmarks {
    Landmarks {
        wing: pts(&[[0.07, -0.1, 0.62], [0.35, -0.1, 0.66], [0.6, -0.12, 0.67], [1.0, -0.05, 0.66]]),
        fin: pts(&[[0.1, 0.0, 0.5], [0.3, 0.1, 0.45]]),
        dorsal: pts(&[[0.0, 0.0, 0.62], [0.0, 0.05, 0.75]]),
        ..dog()
    }
}

fn each(l: &Landmarks, f: impl Fn(Vec3) -> Vec3) -> Landmarks {
    let go = |v: &[Vec3]| v.iter().map(|&p| f(p)).collect::<Vec<_>>();
    Landmarks {
        spine: go(&l.spine),
        neck: go(&l.neck),
        head: go(&l.head),
        jaw: go(&l.jaw),
        ear: go(&l.ear),
        tail: go(&l.tail),
        front: go(&l.front),
        back: go(&l.back),
        wing: go(&l.wing),
        fin: go(&l.fin),
        dorsal: go(&l.dorsal),
    }
}

fn rig(l: &Landmarks) -> Rig {
    let mut rig = Rig::default();
    rig.add_animal(l).expect("rig");
    rig.validate().expect("valid");
    rig
}

/// Tails of the bones at time `t` of clip `c`.
fn tips(rig: &Rig, c: &str, t: f64) -> std::collections::BTreeMap<String, Vec3> {
    rig.posed_bones(&Rig::sample(&rig.anims[c], t)).expect("pose").into_iter().map(|(name, _, tail)| (name, tail)).collect()
}

const FEET: [&str; 4] = ["LeftHand", "RightHand", "LeftFoot", "RightFoot"];

#[test]
fn the_right_side_mirrors_the_left_and_names_are_humanoid() {
    let r = rig(&dragon());
    for bone in ["Hips", "Spine", "Chest", "Neck", "Head", "Jaw", "Tail4", "LeftUpperArm", "RightHand", "LeftLowerLeg", "RightToes", "LeftWing3", "RightFin1", "Dorsal1"] {
        assert!(r.bone(bone).is_some(), "{bone} missing");
    }
    for b in r.bones.iter().filter(|b| b.name.starts_with("Left")) {
        let twin = r.bone(&b.name.replace("Left", "Right")).expect("twin");
        assert!((b.head[0] + twin.head[0]).abs() < 1e-12 && b.head[1..] == twin.head[1..], "{}", b.name);
    }
}

#[test]
fn every_clip_runs_and_loops_close() {
    let mut r = rig(&dragon());
    for c in CLIPS {
        let name = c.full_name();
        let seconds = r.add_animal_motion(&name, c, &MotionOptions::default()).expect("clip");
        assert!((seconds - c.length).abs() < 1e-9);
        let (first, last) = (tips(&r, &name, 0.0), tips(&r, &name, seconds));
        let gap = first.iter().map(|(b, p)| (*p - last[b]).len()).fold(0.0, f64::max);
        assert!(first.values().chain(last.values()).all(|p| p.is_finite()));
        assert_eq!(gap < 1e-6, c.looped, "{name}: ends {gap} from where it starts");
    }
}

#[test]
fn standing_feet_move_with_the_ground_at_the_speed_given() {
    let turned = each(&dog(), |p| Vec3::new(-p.y, p.x, p.z));
    let giant = each(&dog(), |p| p * 40.0);
    // Short legs and a long body, on the same bones.
    let sausage = each(&dog(), |p| Vec3::new(p.x, p.y * 1.3, if p.z > 0.3 { p.z - 0.2 } else { p.z * 0.45 }));
    for (what, marks, f) in [("dog", dog(), -Vec3::Y), ("facing +X", turned, Vec3::X), ("giant", giant, -Vec3::Y), ("sausage", sausage, -Vec3::Y)] {
        let mut r = rig(&marks);
        let hips = r.bone("Hips").expect("hips").head[2];
        let rest: Vec<Vec3> = FEET.iter().map(|n| Vec3::from_array(r.bone(n).expect("foot").tail)).collect();
        let unit = hips - rest.iter().map(|p| p.z).fold(f64::INFINITY, f64::min);
        for c in CLIPS.iter().filter(|c| c.ground_speed().is_some()) {
            r.add_animal_motion("c", c, &MotionOptions::default()).expect("clip");
            let speed = c.ground_speed().expect("gait") * unit;
            let steps = (c.length * FPS).ceil() as usize;
            let dt = c.length / steps as f64;
            let frames: Vec<_> = (0..=steps).map(|i| tips(&r, "c", i as f64 * dt)).collect();
            for (foot, home) in FEET.iter().zip(&rest) {
                let mut stood = 0;
                for w in frames.windows(2) {
                    let (a, b) = (w[0][*foot], w[1][*foot]);
                    assert!(a.z > home.z - 0.004 * unit, "{what} {}: {foot} sinks to {}", c.name, a.z);
                    if a.z.max(b.z) < home.z + 1e-4 * unit {
                        stood += 1;
                        let slip = (b - a) + f * (speed * dt);
                        assert!(slip.len() < 0.004 * unit, "{what} {}: {foot} slips {slip:?}", c.name);
                    }
                }
                assert!(stood > 0, "{what} {}: {foot} never stands", c.name);
            }
        }
    }
}

#[test]
fn nothing_goes_through_the_floor_on_land() {
    let mut r = rig(&dog());
    for c in CLIPS.iter().filter(|c| c.pack == "land") {
        r.add_animal_motion("c", c, &MotionOptions::default()).expect("clip");
        for i in 0..=20 {
            let (bone, low) = tips(&r, "c", c.length * f64::from(i) / 20.0).into_iter().min_by(|a, b| a.1.z.total_cmp(&b.1.z)).expect("bones");
            assert!(low.z > -0.02, "{} at {i}/20: {bone} is at z = {:.3}", c.name, low.z);
        }
    }
}

#[test]
fn feet_stay_down_when_the_animal_stands_in_place() {
    let mut r = rig(&dog());
    for name in ["Idle", "Howl", "Bark", "Sniff", "Sit", "Sit_Idle", "Shake"] {
        let c = find(&format!("land/{name}")).expect("clip");
        r.add_animal_motion("c", c, &MotionOptions::default()).expect("clip");
        for i in 0..=20 {
            let now = tips(&r, "c", c.length * f64::from(i) / 20.0);
            for foot in FEET {
                let up = now[foot].z - r.bone(foot).expect("foot").tail[2];
                assert!(up.abs() < 0.012, "{name} at {i}/20: {foot} is {up:.3} off the ground");
            }
        }
    }
}

#[test]
fn options_mirror_cut_speed_and_layer() {
    let mut r = rig(&dog());
    let walk = find("land/walk").expect("case does not matter");
    let half = MotionOptions { speed: 2.0, ..MotionOptions::default() };
    assert_eq!(r.add_animal_motion("fast", walk, &half), Ok(0.5));
    r.add_animal_motion("walk", walk, &MotionOptions::default()).expect("walk");
    r.add_animal_motion("mirror", walk, &MotionOptions { mirror: true, ..MotionOptions::default() }).expect("mirror");
    let (a, b) = (tips(&r, "walk", 0.3), tips(&r, "mirror", 0.3));
    assert!((a["LeftHand"].y - b["RightHand"].y).abs() < 1e-6 && (a["LeftHand"].y - a["RightHand"].y).abs() > 0.02);
    // Layer a bark on the walk: the legs keep walking.
    let legs = r.anims["walk"].tracks["LeftLowerLeg"].clone();
    let head = r.anims["walk"].tracks["Head"].clone();
    r.add_animal_motion("walk", find("land/Bark").expect("bark"), &MotionOptions { bones: vec!["head".into()], ..MotionOptions::default() }).expect("layer");
    assert_eq!(r.anims["walk"].tracks["LeftLowerLeg"], legs);
    assert_ne!(r.anims["walk"].tracks["Head"], head);
    r.add_animal_motion_pose("sitting", find("land/Sit").expect("sit"), 0.9, &MotionOptions::default()).expect("pose");
    assert!(r.poses["sitting"].contains_key("LeftUpperLeg"));
    assert!(r.add_animal_motion_pose("late", walk, 3.0, &MotionOptions::default()).is_err());
}

#[test]
fn fish_snakes_and_birds_need_no_other_parts() {
    let fish = Landmarks { spine: pts(&[[0.0, 0.1, 0.0], [0.0, -0.4, 0.0]]), head: pts(&[[0.0, -0.5, 0.0], [0.0, -0.9, 0.0]]), tail: pts(&[[0.0, 0.1, 0.0], [0.0, 0.5, 0.0], [0.0, 1.0, 0.0]]), ..Landmarks::default() };
    let mut r = rig(&fish);
    for c in ["sea/Swim", "sea/Swim_Dolphin", "land/Slither"] {
        r.add_animal_motion(c, find(c).expect("clip"), &MotionOptions::default()).expect("runs");
    }
    // A fish swings its tail sideways, a dolphin up and down.
    let swing = |c: &str, axis: fn(Vec3) -> f64| {
        let end = r.anims[c].duration();
        let at: Vec<f64> = (0..20).map(|i| axis(tips(&r, c, end * f64::from(i) / 20.0)["Tail2"])).collect();
        at.iter().fold(f64::MIN, |a, &b| a.max(b)) - at.iter().fold(f64::MAX, |a, &b| a.min(b))
    };
    assert!(swing("sea/Swim", |p| p.x) > 0.1 && swing("sea/Swim", |p| p.z) < 0.02);
    assert!(swing("sea/Swim_Dolphin", |p| p.z) > 0.1 && swing("sea/Swim_Dolphin", |p| p.x) < 0.02);
    let bird = Landmarks { front: Vec::new(), jaw: Vec::new(), wing: dragon().wing, ..dog() };
    let mut r = rig(&bird);
    r.add_animal_motion("fly", find("air/Fly").expect("fly"), &MotionOptions::default()).expect("fly");
    r.add_animal_motion("walk", find("land/Walk").expect("walk"), &MotionOptions::default()).expect("walk");
    assert!(tips(&r, "walk", 0.0)["LeftWing3"].x < 0.4, "wings fold on land");
}

#[test]
fn fore_legs_serve_as_flippers_in_the_water() {
    let mut r = rig(&dog());
    r.add_animal_motion("paddle", find("sea/Paddle").expect("clip"), &MotionOptions::default()).expect("needs no fins");
    let end = r.anims["paddle"].duration();
    let rest = r.bone("LeftHand").expect("hand").head[2];
    let hands: Vec<Vec3> = (0..12).map(|i| tips(&r, "paddle", end * f64::from(i) / 12.0)["LeftHand"]).collect();
    let (low, high) = hands.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.z), b.max(p.z)));
    assert!(low > rest && high - low > 0.02, "off the ground and beating: {low} to {high}");
}

#[test]
fn a_flat_foot_keeps_its_heel_above_the_ground() {
    // An ape: the hock is low, over a long foot.
    let ape = Landmarks { tail: Vec::new(), back: pts(&[[0.12, 0.23, 0.48], [0.235, 0.07, 0.315], [0.2, 0.235, 0.075], [0.2, 0.07, 0.022], [0.2, -0.02, 0.018]]), ..dog() };
    let mut r = rig(&ape);
    for c in ["land/Sit", "land/Lie_Down", "land/Walk"] {
        r.add_animal_motion(c, find(c).expect("clip"), &MotionOptions::default()).expect("runs");
        let end = r.anims[c].duration();
        for i in 0..=20 {
            let now = tips(&r, c, end * f64::from(i) / 20.0);
            for bone in ["LeftLowerLeg", "LeftToes"] {
                assert!(now[bone].z > -0.002, "{c} {i}: {bone} at {}", now[bone].z);
            }
        }
    }
}

#[test]
fn mistakes_are_explained() {
    let says = |l: Landmarks, text: &str| {
        let e = Rig::default().add_animal(&l).expect_err(text);
        assert!(e.contains(text), "{e}");
    };
    says(Landmarks::default(), "spine= takes 2 to 5 points");
    says(Landmarks { front: dog().front[..2].to_vec(), ..dog() }, "front= needs shoulder blade");
    says(each(&dog(), |p| Vec3::new(-p.x, p.y, p.z)), "left side");
    says(Landmarks { head: Vec::new(), ..dog() }, "need head=");
    let mut r = rig(&dog());
    let mut snake = rig(&Landmarks { front: Vec::new(), back: Vec::new(), ..dog() });
    for (clip, text) in [("air/Fly", "wings"), ("sea/Paddle", "fins"), ("land/Walk", "legs")] {
        let r = if text == "wings" { &mut r } else { &mut snake };
        let e = r.add_animal_motion("c", find(clip).expect("clip"), &MotionOptions::default()).expect_err(text);
        assert!(e.contains(text), "{e}");
    }
    let e = r.add_animal_motion("c", find("land/Walk").expect("walk"), &MotionOptions { bones: vec!["paw".into()], ..MotionOptions::default() }).expect_err("bones");
    assert!(e.contains("'paw'"), "{e}");
    assert!(find("land/Moonwalk").expect_err("unknown").contains("land/Trot"));
    assert!(r.add_animal(&dog()).is_err() || r.validate().is_err(), "a second skeleton would repeat the names");
}
