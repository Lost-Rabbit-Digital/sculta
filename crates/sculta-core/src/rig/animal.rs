//! Animals: a skeleton from a few landmarks, and ready-made clips for land, air and sea.
//!
//! Humanoid clips are recorded and retargeted ([`crate::motion`]). Animals differ too much in
//! build for that, so theirs are worked out on the rig itself: a clip says how the body moves and
//! where each foot is, in hip heights, and the legs are solved to reach. Feet that stand do not
//! slip, whatever the animal's proportions.
//!
//! Bones carry the humanoid names where the bone is the same one (a dog's front leg is
//! `LeftUpperArm`, `LeftLowerArm`, `LeftHand`), so `--bone-names` works on them.

use super::{axis_angle, basis, euler_xyz_deg, mat_mul, nearest_euler, transpose, Bone, Pose, Rig, IDENT};
use crate::math::Vec3;
use crate::motion::MotionOptions;
use std::collections::BTreeSet;
use std::f64::consts::TAU;

type M3 = [[f64; 3]; 3];

/// Joints of an animal, in model coordinates. Paired limbs are given for its left side only.
#[derive(Debug, Clone, Default)]
pub struct Landmarks {
    /// Hips to the base of the neck: 2 to 5 points.
    pub spine: Vec<Vec3>,
    /// Points between the end of the spine and the head joint, for a long neck.
    pub neck: Vec<Vec3>,
    /// Head joint and nose.
    pub head: Vec<Vec3>,
    /// Hinge and tip of the lower jaw or beak.
    pub jaw: Vec<Vec3>,
    pub ear: Vec<Vec3>,
    /// Root to tip.
    pub tail: Vec<Vec3>,
    /// Top of the shoulder blade, shoulder, elbow, wrist, ball of the foot, toe tip.
    pub front: Vec<Vec3>,
    /// Hip, knee, hock (ankle), ball of the foot, toe tip.
    pub back: Vec<Vec3>,
    /// Shoulder, elbow, wrist, tip.
    pub wing: Vec<Vec3>,
    pub fin: Vec<Vec3>,
    pub dorsal: Vec<Vec3>,
}

const FRONT: [&str; 5] = ["Shoulder", "UpperArm", "LowerArm", "Hand", "Fingers"];
const BACK: [&str; 4] = ["UpperLeg", "LowerLeg", "Foot", "Toes"];

fn level(v: Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, 0.0)
}

impl Rig {
    /// Add the bones of an animal. Returns their names, parents first.
    pub fn add_animal(&mut self, l: &Landmarks) -> Result<Vec<String>, String> {
        for (name, points, few, many) in [
            ("spine", &l.spine, 2, 5),
            ("head", &l.head, 0, 2),
            ("jaw", &l.jaw, 0, 2),
            ("ear", &l.ear, 0, 4),
            ("neck", &l.neck, 0, 8),
            ("tail", &l.tail, 0, 24),
            ("front", &l.front, 0, 6),
            ("back", &l.back, 0, 5),
            ("wing", &l.wing, 0, 6),
            ("fin", &l.fin, 0, 5),
            ("dorsal", &l.dorsal, 0, 4),
        ] {
            if points.len() < few || points.len() > many {
                return Err(format!("{name}= takes {} to {many} points, not {}", few.max(2), points.len()));
            }
            if points.iter().any(|p| !p.is_finite()) {
                return Err(format!("{name}= has a number that is not finite"));
            }
            if points.windows(2).any(|w| (w[1] - w[0]).len() < 1e-9) {
                return Err(format!("{name}= has two points in the same place"));
            }
            if name != "neck" && points.len() == 1 {
                return Err(format!("{name}= needs at least 2 points: a bone runs between two"));
            }
        }
        if !l.front.is_empty() && l.front.len() < 4 {
            return Err("front= needs shoulder blade, shoulder, elbow and wrist, then the ball of the foot and the toe tip".into());
        }
        if !l.back.is_empty() && l.back.len() < 3 {
            return Err("back= needs hip, knee and hock, then the ball of the foot and the toe tip".into());
        }
        if l.head.is_empty() && !(l.neck.is_empty() && l.jaw.is_empty() && l.ear.is_empty()) {
            return Err("neck=, jaw= and ear= need head=[joint, nose]".into());
        }
        let root = l.spine[0];
        let spine_end = l.spine[l.spine.len() - 1];
        let front_end = l.head.last().copied().unwrap_or(spine_end);
        let ahead = level(front_end - root);
        if ahead.len() < 1e-9 {
            return Err("the head must lie ahead of the hips, not above them: spine= runs from the hips forward".into());
        }
        let left = Vec3::Z.cross(snapped(ahead));
        for (name, points) in [("ear", &l.ear), ("front", &l.front), ("back", &l.back), ("wing", &l.wing), ("fin", &l.fin)] {
            if points.iter().any(|&p| (p - root).dot(left) < 0.0) {
                let side = if left.x.abs() > 0.5 { ("x", left.x) } else { ("y", left.y) };
                let sign = if side.1 > 0.0 { "above" } else { "below" };
                return Err(format!("{name}= is the animal's left side, which here has {} {sign} 0; the right side is mirrored from it", side.0));
            }
        }
        let mirrored = |p: Vec3| p - left * (2.0 * (p - root).dot(left));

        let mut bones: Vec<Bone> = Vec::new();
        let mut add = |name: String, parent: &str, head: Vec3, tail: Vec3| {
            bones.push(Bone { name: name.clone(), parent: parent.to_string(), head: head.to_array(), tail: tail.to_array(), rest: None, orient: false });
            name
        };
        let torso: &[&str] = match l.spine.len() {
            2 => &["Hips"],
            3 => &["Hips", "Chest"],
            4 => &["Hips", "Spine", "Chest"],
            _ => &["Hips", "Spine", "Chest", "UpperChest"],
        };
        let mut top = String::new();
        for (name, w) in torso.iter().zip(l.spine.windows(2)) {
            top = add((*name).to_string(), &top, w[0], w[1]);
        }
        if let [joint, nose] = l.head[..] {
            let mut path = vec![spine_end];
            path.extend(&l.neck);
            path.push(joint);
            let mut at = top.clone();
            for (i, w) in path.windows(2).enumerate() {
                if (w[1] - w[0]).len() > 1e-9 {
                    at = add(if i == 0 { "Neck".into() } else { format!("Neck{}", i + 1) }, &at, w[0], w[1]);
                }
            }
            add("Head".into(), &at, joint, nose);
            if let [hinge, tip] = l.jaw[..] {
                add("Jaw".into(), "Head", hinge, tip);
            }
        }
        let mut at = "Hips".to_string();
        for (i, w) in l.tail.windows(2).enumerate() {
            at = add(format!("Tail{}", i + 1), &at, w[0], w[1]);
        }
        let mut at = top.clone();
        for (i, w) in l.dorsal.windows(2).enumerate() {
            at = add(format!("Dorsal{}", i + 1), &at, w[0], w[1]);
        }
        for side in ["Left", "Right"] {
            let place = |p: Vec3| if side == "Left" { p } else { mirrored(p) };
            for (points, parent, names) in [(&l.front, top.as_str(), &FRONT[..]), (&l.back, "Hips", &BACK[..])] {
                let mut at = parent.to_string();
                for (name, w) in names.iter().zip(points.windows(2)) {
                    at = add(format!("{side}{name}"), &at, place(w[0]), place(w[1]));
                }
            }
            for (points, parent, name) in [(&l.wing, top.as_str(), "Wing"), (&l.fin, top.as_str(), "Fin"), (&l.ear, "Head", "Ear")] {
                let mut at = parent.to_string();
                for (i, w) in points.windows(2).enumerate() {
                    at = add(format!("{side}{name}{}", i + 1), &at, place(w[0]), place(w[1]));
                }
            }
        }
        if let Some(b) = bones.iter().find(|b| self.bone(&b.name).is_some()) {
            return Err(format!("bone '{}' is already defined", b.name));
        }
        let names = bones.iter().map(|b| b.name.clone()).collect();
        self.bones.extend(bones);
        Ok(names)
    }
}

/// `v` turned to the nearest of the four level axes.
fn snapped(v: Vec3) -> Vec3 {
    if v.x.abs() > v.y.abs() {
        Vec3::new(v.x.signum(), 0.0, 0.0)
    } else {
        Vec3::new(0.0, if v.y > 0.0 { 1.0 } else { -1.0 }, 0.0)
    }
}

// --- what a clip says about one moment ---

/// Where a foot is, measured from where it stands at rest. Lengths are in hip heights.
#[derive(Debug, Clone, Copy, Default)]
struct Step {
    ahead: f64,
    up: f64,
    out: f64,
    /// Degrees the heel (hock or wrist) is tipped forward over the ball of the foot.
    heel: f64,
    /// Degrees the toes curl under.
    toe: f64,
}

impl Step {
    fn mix(a: Self, b: Self, u: f64) -> Self {
        let m = |x: f64, y: f64| x + (y - x) * u;
        Self { ahead: m(a.ahead, b.ahead), up: m(a.up, b.up), out: m(a.out, b.out), heel: m(a.heel, b.heel), toe: m(a.toe, b.toe) }
    }
}

macro_rules! posture {
    ($($(#[$doc:meta])* $field:ident),* $(,)?) => {
        /// One moment of a clip. Angles are degrees, lengths hip heights; all zero is the rest pose.
        #[derive(Debug, Clone, Copy, Default)]
        struct Posture {
            $($(#[$doc])* $field: f64,)*
            /// Front left, front right, back left, back right.
            feet: [Step; 4],
        }
        impl Posture {
            fn mix(a: &Self, b: &Self, u: f64) -> Self {
                Self {
                    $($field: a.$field + (b.$field - a.$field) * u,)*
                    feet: std::array::from_fn(|i| Step::mix(a.feet[i], b.feet[i], u)),
                }
            }
        }
    };
}

posture! {
    rise, ahead, side,
    /// Nose up.
    pitch,
    /// To the animal's left.
    yaw,
    /// Leaning to its right.
    roll,
    /// Bend of the back, chest up.
    arch,
    /// Bend of the back to the left.
    bend,
    neck, neck_yaw,
    head, head_yaw, head_roll,
    jaw,
    /// Laid back.
    ears,
    /// Raised, over its whole length.
    tail,
    tail_yaw,
    /// A wave running down the tail: size at the tip in degrees, where it is, and the lag per bone.
    wave, wave_at, wave_lag,
    /// 0 sweeps the wave from side to side, 1 up and down.
    wave_up,
    /// Degrees the wing is raised at the shoulder, and what the outer bones add.
    wing, wing_mid, wing_tip,
    /// Swept back, over the whole wing.
    sweep,
    /// 0 spread, 1 folded against the flank.
    fold,
    fin, fin_sweep,
    /// 0: feet are placed on the ground. 1: they go wherever the body goes.
    carry,
}

fn ease(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}

/// A bump: 0 outside `from..to`, 1 in the middle.
fn bump(u: f64, from: f64, to: f64) -> f64 {
    if u <= from || u >= to {
        return 0.0;
    }
    (std::f64::consts::PI * (u - from) / (to - from)).sin()
}

fn keyed(keys: &[(f64, Posture)], t: f64) -> Posture {
    match keys.iter().position(|k| k.0 > t) {
        None => keys[keys.len() - 1].1,
        Some(0) => keys[0].1,
        Some(i) => {
            let (a, b) = (&keys[i - 1], &keys[i]);
            Posture::mix(&a.1, &b.1, ease((t - a.0) / (b.0 - a.0)))
        }
    }
}

#[derive(Debug)]
/// How the feet fall. `phase` is when each lands, as a share of the cycle.
struct Gait {
    phase: [f64; 4],
    /// Share of the cycle a foot stands.
    duty: f64,
    /// How far a foot travels back under the body while it stands.
    step: f64,
    lift: f64,
}

impl Gait {
    fn feet(&self, u: f64) -> [Step; 4] {
        std::array::from_fn(|i| {
            let p = (u - self.phase[i]).rem_euclid(1.0);
            let half = self.step / 2.0;
            if p < self.duty {
                let s = p / self.duty;
                return Step { ahead: half - self.step * s, heel: 24.0 * ease((s - 0.6) / 0.4), ..Step::default() };
            }
            let s = (p - self.duty) / (1.0 - self.duty);
            // Leaves and meets the ground at the speed the ground has.
            let slope = -self.step * (1.0 - self.duty) / self.duty;
            let (s2, s3) = (s * s, s * s * s);
            let ahead = -half * (2.0 * s3 - 3.0 * s2 + 1.0) + slope * (s3 - 2.0 * s2 + s) + half * (3.0 * s2 - 2.0 * s3) + slope * (s3 - s2);
            let up = self.lift * (std::f64::consts::PI * s).sin().powi(2);
            let back = if i < 2 { 1.0 } else { 0.7 };
            Step { ahead, up, out: 0.0, heel: 24.0 * (1.0 - ease(s / 0.8)) + 58.0 * back * bump(s, 0.0, 0.85), toe: 45.0 * bump(s, 0.0, 0.8) }
        })
    }

    /// Hip heights travelled per cycle.
    fn stride(&self) -> f64 {
        self.step / self.duty
    }
}

const WALK: Gait = Gait { phase: [0.25, 0.75, 0.0, 0.5], duty: 0.64, step: 0.62, lift: 0.13 };
const TROT: Gait = Gait { phase: [0.5, 0.0, 0.0, 0.5], duty: 0.46, step: 0.62, lift: 0.18 };
const RUN: Gait = Gait { phase: [0.44, 0.56, 0.0, 0.10], duty: 0.26, step: 0.86, lift: 0.26 };
const SNEAK: Gait = Gait { phase: [0.25, 0.75, 0.0, 0.5], duty: 0.74, step: 0.56, lift: 0.10 };

const SHUFFLE: Gait = Gait { phase: [0.0, 0.0, 0.5, 0.5], duty: 0.62, step: 0.60, lift: 0.16 };

/// What a clip needs of the rig.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Needs {
    Legs,
    FourLegs,
    Wings,
    Tail,
    Fins,
}

/// A built-in animal clip.
#[derive(Debug, Clone, Copy)]
pub struct AnimalClip {
    /// `land`, `air` or `sea`.
    pub pack: &'static str,
    pub name: &'static str,
    /// Seconds.
    pub length: f64,
    pub looped: bool,
    needs: Needs,
    at: fn(f64) -> Posture,
    gait: Option<&'static Gait>,
}

impl AnimalClip {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.pack, self.name)
    }

    /// Hip heights per second the ground passes under a gait, to move the model by in a game.
    pub fn ground_speed(&self) -> Option<f64> {
        self.gait.map(|g| g.stride() / self.length)
    }
}

const fn clip(pack: &'static str, name: &'static str, length: f64, looped: bool, needs: Needs, at: fn(f64) -> Posture) -> AnimalClip {
    AnimalClip { pack, name, length, looped, needs, at, gait: None }
}

const fn gait(name: &'static str, length: f64, gait: &'static Gait, at: fn(f64) -> Posture) -> AnimalClip {
    AnimalClip { pack: "land", name, length, looped: true, needs: Needs::Legs, at, gait: Some(gait) }
}

/// Every built-in animal clip. All are made in place.
pub const CLIPS: &[AnimalClip] = &[
    clip("land", "Idle", 4.0, true, Needs::Legs, idle),
    gait("Walk", 1.0, &WALK, walk),
    gait("Trot", 0.62, &TROT, trot),
    gait("Run", 0.46, &RUN, run),
    gait("Sneak", 1.5, &SNEAK, sneak),
    gait("Shuffle", 1.3, &SHUFFLE, shuffle),
    clip("land", "Jump", 1.1, true, Needs::Legs, jump),
    clip("land", "Sit", 0.9, false, Needs::FourLegs, sit),
    clip("land", "Sit_Idle", 3.0, true, Needs::FourLegs, sit_idle),
    clip("land", "Lie_Down", 1.4, false, Needs::FourLegs, lie_down),
    clip("land", "Lie_Idle", 4.0, true, Needs::FourLegs, lie_idle),
    clip("land", "Sniff", 2.4, true, Needs::Legs, sniff),
    clip("land", "Howl", 3.2, true, Needs::Legs, howl),
    clip("land", "Bark", 0.8, true, Needs::Legs, bark),
    clip("land", "Bite", 0.7, true, Needs::Legs, bite),
    clip("land", "Shake", 1.2, true, Needs::Legs, shake),
    clip("land", "Hit", 0.6, true, Needs::Legs, hit),
    clip("land", "Death", 1.3, false, Needs::Legs, death),
    clip("land", "Slither", 1.6, true, Needs::Tail, slither),
    clip("air", "Fly", 0.7, true, Needs::Wings, fly),
    clip("air", "Glide", 4.0, true, Needs::Wings, glide),
    clip("air", "Hover", 0.5, true, Needs::Wings, hover),
    clip("air", "Dive", 1.0, true, Needs::Wings, dive),
    clip("air", "Take_Off", 1.2, false, Needs::Wings, take_off),
    clip("air", "Land", 1.2, false, Needs::Wings, touch_down),
    clip("sea", "Idle", 4.0, true, Needs::Tail, drift),
    clip("sea", "Swim", 1.2, true, Needs::Tail, swim),
    clip("sea", "Swim_Fast", 0.5, true, Needs::Tail, swim_fast),
    clip("sea", "Swim_Dolphin", 1.3, true, Needs::Tail, swim_dolphin),
    clip("sea", "Paddle", 1.8, true, Needs::Fins, paddle),
    clip("sea", "Dart", 0.8, true, Needs::Tail, dart),
];

/// Is `source` the name of an animal clip (`land/...`, `air/...`, `sea/...`)?
pub fn is_animal(source: &str) -> bool {
    source.split_once('/').is_some_and(|(p, _)| ["land", "air", "sea"].contains(&p.to_ascii_lowercase().as_str()))
}

/// The clip called `pack/Name`; case and underscores do not matter.
pub fn find(source: &str) -> Result<&'static AnimalClip, String> {
    let plain = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '/').collect::<String>().to_ascii_lowercase();
    let want = plain(source);
    CLIPS.iter().find(|c| plain(&c.full_name()) == want).ok_or_else(|| {
        let pack = want.split('/').next().unwrap_or_default().to_string();
        let have: Vec<String> = CLIPS.iter().filter(|c| c.pack == pack).map(AnimalClip::full_name).collect();
        format!("no animal clip '{source}' (have: {})", have.join(", "))
    })
}

/// One line per pack, for the spec. `*` marks loops.
pub fn index() -> String {
    ["land", "air", "sea"]
        .map(|pack| {
            let names: Vec<String> =
                CLIPS.iter().filter(|c| c.pack == pack).map(|c| format!("{}{}", c.name, if c.looped { "*" } else { "" })).collect();
            format!("- `{pack}/`: {}", names.join(" "))
        })
        .join("\n")
}

// --- land ---

fn breathe(p: &mut Posture, u: f64, times: f64, size: f64) {
    let s = (TAU * times * u).sin();
    p.arch += size * s;
    p.rise += 0.003 * size * s;
}

fn wag(p: &mut Posture, u: f64, times: f64, size: f64) {
    p.wave = size;
    p.wave_at = TAU * times * u;
    p.wave_lag = 0.7;
}

fn idle(u: f64) -> Posture {
    let mut p = Posture { fold: 1.0, ..Posture::default() };
    breathe(&mut p, u, 2.0, 0.9);
    wag(&mut p, u, 4.0, 9.0);
    // Looks one way, then the other.
    let look = bump(u, 0.15, 0.45) - 0.7 * bump(u, 0.6, 0.9);
    p.neck_yaw = 13.0 * look;
    p.head_yaw = 12.0 * look;
    p.head_roll = 4.0 * look;
    p.ears = 10.0 * bump(u, 0.48, 0.54);
    p.side = 0.012 * (TAU * u).sin();
    p
}

fn walk(u: f64) -> Posture {
    let (s, c, s2) = ((TAU * u).sin(), (TAU * u).cos(), (2.0 * TAU * u).sin());
    let mut p = Posture { feet: WALK.feet(u), fold: 1.0, rise: -0.035 + 0.012 * s2, side: 0.012 * c, roll: 2.0 * s, yaw: 2.5 * c, bend: -5.0 * c, ..Posture::default() };
    p.neck = 2.5 * s2 - 3.0;
    p.head = 3.0 - 2.0 * s2;
    p.head_yaw = 2.0 * c;
    wag(&mut p, u, 1.0, 7.0);
    p
}

fn trot(u: f64) -> Posture {
    let (s, c2) = ((TAU * u).sin(), (2.0 * TAU * u).cos());
    let mut p = Posture { feet: TROT.feet(u), fold: 1.0, rise: -0.045 - 0.028 * c2, roll: 1.2 * s, bend: 2.0 * s, tail: 12.0, ..Posture::default() };
    p.neck = 4.0 + 2.0 * c2;
    p.head = -4.0 - 2.0 * c2;
    p.ears = 6.0;
    wag(&mut p, u, 1.0, 6.0);
    p
}

fn run(u: f64) -> Posture {
    // Hind feet land near 0, fore feet near 0.5: gathered between fore and hind, stretched after.
    let (s, c) = ((TAU * (u - 0.05)).sin(), (TAU * (u - 0.05)).cos());
    let mut p = Posture { feet: RUN.feet(u), fold: 1.0, rise: -0.06 + 0.045 * (2.0 * TAU * u - 2.4).cos(), ..Posture::default() };
    p.pitch = 6.0 * s;
    p.arch = 11.0 * s - 3.0;
    p.neck = -10.0 - 9.0 * s;
    p.head = 12.0 - 6.0 * s;
    p.tail = 22.0 - 10.0 * c;
    p.ears = 24.0;
    p.jaw = 9.0;
    p
}

fn sneak(u: f64) -> Posture {
    let (c, s2) = ((TAU * u).cos(), (2.0 * TAU * u).sin());
    let mut p = Posture { feet: SNEAK.feet(u), fold: 1.0, rise: -0.24 + 0.008 * s2, yaw: 3.0 * c, bend: -7.0 * c, ..Posture::default() };
    p.neck = -34.0;
    p.head = 28.0;
    p.tail = -8.0;
    p.ears = 20.0;
    p
}

/// Heaves itself along as seals and walruses do: both fore flippers reach out together, then the
/// chest is thrown over them and the hind part is dragged up behind.
fn shuffle(u: f64) -> Posture {
    // The flippers stand from 0 to 0.62 and are thrown forward after.
    let a = TAU * (u - 0.31);
    let mut p = Posture { feet: SHUFFLE.feet(u), fold: 1.0, rise: 0.07 * a.cos(), ahead: 0.10 * a.sin(), ..Posture::default() };
    p.pitch = 4.0 * a.cos();
    p.arch = 9.0 * a.sin();
    p.neck = -8.0 * a.sin();
    p.head = 5.0 * (a - 0.6).sin();
    p.tail = 5.0 - 5.0 * a.cos();
    p
}

fn all_feet(step: Step) -> [Step; 4] {
    [step; 4]
}

fn jump(u: f64) -> Posture {
    let feet = |front: Step, back: Step| [front, front, back, back];
    let still = Posture { fold: 1.0, ..Posture::default() };
    let crouch = Posture { rise: -0.24, pitch: -3.0, neck: -8.0, head: 8.0, ears: 15.0, ..still };
    let push = Posture {
        rise: 0.16, pitch: 20.0, arch: 7.0, neck: 6.0, head: -8.0, tail: -12.0, ears: 20.0,
        feet: feet(Step { ahead: 0.24, up: 0.46, heel: 55.0, toe: 30.0, out: 0.0 }, Step { ahead: -0.12, heel: 34.0, ..Step::default() }),
        ..still
    };
    let top = Posture {
        rise: 0.50, pitch: 3.0, arch: -7.0, neck: 0.0, head: -2.0, tail: 18.0, ears: 10.0,
        feet: feet(Step { ahead: 0.26, up: 0.66, heel: 40.0, toe: 20.0, out: 0.0 }, Step { ahead: -0.16, up: 0.64, heel: 55.0, toe: 30.0, out: 0.0 }),
        ..still
    };
    let reach = Posture {
        rise: 0.18, pitch: -15.0, neck: 14.0, head: 4.0, tail: 24.0,
        feet: feet(Step { ahead: 0.20, up: 0.02, ..Step::default() }, Step { ahead: 0.02, up: 0.38, heel: 30.0, toe: 20.0, out: 0.0 }),
        ..still
    };
    let land = Posture { rise: -0.20, pitch: -5.0, neck: 6.0, ears: 10.0, ..still };
    keyed(&[(0.0, still), (0.22, crouch), (0.36, push), (0.54, top), (0.70, reach), (0.82, land), (1.0, still)], u)
}

/// On its haunches: rump down between the heels, forelegs straight.
fn seated() -> Posture {
    let front = Step { ahead: -0.10, ..Step::default() };
    let back = Step { ahead: 0.30, out: 0.05, heel: -34.0, ..Step::default() };
    Posture { rise: -0.68, ahead: 0.08, pitch: 42.0, arch: 6.0, neck: -16.0, head: -30.0, tail: 20.0, fold: 1.0, feet: [front, front, back, back], ..Posture::default() }
}

fn sit(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    keyed(&[(0.0, still), (1.0, seated())], u)
}

fn sit_idle(u: f64) -> Posture {
    let mut p = seated();
    breathe(&mut p, u, 2.0, 0.9);
    wag(&mut p, u, 3.0, 12.0);
    p.jaw = 5.0 + 3.0 * (TAU * 6.0 * u).sin();
    p.head_yaw = 14.0 * (bump(u, 0.1, 0.45) - bump(u, 0.55, 0.9));
    p.head_roll = 8.0 * bump(u, 0.1, 0.45);
    p
}

/// On its belly like a sphinx, forelegs stretched out in front.
fn lying() -> Posture {
    let front = Step { ahead: 0.46, up: 0.0, out: 0.03, heel: -52.0, toe: 0.0 };
    let back = Step { ahead: 0.24, out: 0.10, heel: -40.0, ..Step::default() };
    Posture { rise: -0.70, pitch: -1.0, neck: 8.0, head: -6.0, tail: 10.0, fold: 1.0, feet: [front, front, back, back], ..Posture::default() }
}

fn lie_down(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    keyed(&[(0.0, still), (0.5, seated()), (1.0, lying())], u)
}

fn lie_idle(u: f64) -> Posture {
    let mut p = lying();
    breathe(&mut p, u, 2.0, 0.8);
    wag(&mut p, u, 2.0, 6.0);
    p.neck -= 16.0 * bump(u, 0.35, 0.95);
    p.head_yaw = 12.0 * bump(u, 0.05, 0.35);
    p.ears = 8.0 * bump(u, 0.1, 0.2);
    p
}

fn sniff(u: f64) -> Posture {
    let quick = (TAU * 8.0 * u).sin();
    let mut p = Posture { rise: -0.05, pitch: -5.0, arch: -4.0, neck: -58.0 + 1.5 * quick, head: 6.0 + 2.0 * quick, tail: 8.0, fold: 1.0, ..Posture::default() };
    p.neck_yaw = 12.0 * (TAU * u).sin();
    p.head_yaw = 8.0 * (TAU * u + 0.6).sin();
    wag(&mut p, u, 4.0, 11.0);
    p
}

fn howl(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let up = Posture { rise: -0.07, pitch: 2.0, arch: 7.0, neck: 25.0, head: 30.0, jaw: 24.0, ears: 32.0, tail: -10.0, ..still };
    let mut p = keyed(&[(0.0, still), (0.22, up), (0.78, up), (1.0, still)], u);
    p.head_yaw = 3.0 * (TAU * 5.0 * u).sin() * bump(u, 0.2, 0.8);
    p
}

fn bark(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let ready = Posture { rise: -0.03, ahead: -0.03, neck: -6.0, head: 4.0, ..still };
    let out = Posture { rise: 0.01, ahead: 0.05, pitch: 3.0, neck: 11.0, head: 8.0, jaw: 28.0, ears: 14.0, tail: 16.0, ..still };
    keyed(&[(0.0, still), (0.18, ready), (0.34, out), (0.52, ready), (0.68, out), (1.0, still)], u)
}

fn bite(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let back = Posture { rise: -0.12, ahead: -0.12, pitch: 3.0, neck: -8.0, head: 14.0, jaw: 14.0, ears: 32.0, ..still };
    let open = Posture { rise: -0.05, ahead: 0.14, neck: -12.0, head: 12.0, jaw: 34.0, ears: 36.0, tail: 14.0, ..still };
    let shut = Posture { rise: -0.07, ahead: 0.18, neck: -20.0, head: 2.0, jaw: 0.0, ears: 36.0, tail: 14.0, ..still };
    keyed(&[(0.0, still), (0.32, back), (0.52, open), (0.62, shut), (1.0, still)], u)
}

fn shake(u: f64) -> Posture {
    let size = bump(u, 0.0, 1.0);
    let turn = |lag: f64| (TAU * 6.0 * u - lag).sin() * size;
    let mut p = Posture { rise: -0.06 * size, roll: 7.0 * turn(1.4), fold: 1.0, ..Posture::default() };
    p.neck = -10.0 * size;
    p.head_roll = 26.0 * turn(0.0);
    p.bend = 5.0 * turn(0.8);
    p.ears = 24.0 * size;
    p.wave = 20.0 * size;
    p.wave_at = TAU * 6.0 * u - 2.0;
    p.wave_lag = 0.8;
    p.feet = all_feet(Step { out: 0.05 * size, ..Step::default() });
    p
}

fn hit(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let hurt = Posture { rise: -0.12, ahead: -0.10, side: -0.04, pitch: 4.0, roll: 6.0, bend: -9.0, neck: -10.0, head: 16.0, head_yaw: -18.0, jaw: 14.0, ears: 36.0, tail: -20.0, ..still };
    keyed(&[(0.0, still), (0.28, hurt), (1.0, still)], u)
}

fn death(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let buckle = Posture { rise: -0.34, roll: 12.0, pitch: -4.0, neck: -14.0, head: 6.0, jaw: 10.0, ears: 20.0, ..still };
    let legs = Step { ahead: 0.10, up: 0.10, heel: 14.0, ..Step::default() };
    let fall = Posture { rise: -0.50, side: -0.10, roll: 44.0, neck: -12.0, head: 3.0, jaw: 11.0, ears: 16.0, tail: -5.0, carry: 0.6, feet: all_feet(Step { up: 0.26, ..legs }), ..still };
    let down = Posture { rise: -0.74, side: -0.24, roll: 86.0, neck: -10.0, head: 0.0, jaw: 12.0, ears: 12.0, tail: -10.0, carry: 1.0, feet: all_feet(legs), ..still };
    keyed(&[(0.0, still), (0.40, buckle), (0.68, fall), (1.0, down)], u)
}

fn slither(u: f64) -> Posture {
    let mut p = Posture { wave: 34.0, wave_at: TAU * u, wave_lag: 0.9, fold: 1.0, ..Posture::default() };
    p.bend = 16.0 * (TAU * u + 0.9).sin();
    p.neck_yaw = -14.0 * (TAU * u + 1.4).sin();
    p.head_yaw = -8.0 * (TAU * u + 1.4).sin();
    p.yaw = -6.0 * (TAU * u + 0.4).sin();
    p
}

// --- air ---

/// Legs drawn up under the tail.
fn tucked() -> Posture {
    Posture { carry: 1.0, feet: all_feet(Step { ahead: -0.42, up: 0.42, heel: 70.0, toe: 50.0, out: 0.0 }), ..Posture::default() }
}

/// One beat of the wings: the outer wing trails the arm and closes on the way up.
fn beat(p: &mut Posture, u: f64, size: f64) {
    let a = TAU * u;
    p.wing += size * a.cos();
    p.wing_mid += 0.55 * size * (a - 0.9).cos() - 0.22 * size;
    p.wing_tip += 0.60 * size * (a - 1.6).cos();
    p.sweep += 0.45 * size * 0.5 * (1.0 - (a + 0.9).cos());
}

fn fly(u: f64) -> Posture {
    let mut p = tucked();
    beat(&mut p, u, 38.0);
    let down = (TAU * u).sin();
    p.rise = 0.10 * -(TAU * u + 0.5).cos();
    p.pitch = 2.0 * down;
    p.neck = -4.0 * down;
    p.head = 2.0 * down;
    p.tail = 4.0 * down;
    p
}

fn glide(u: f64) -> Posture {
    let (s, s3) = ((TAU * u).sin(), (3.0 * TAU * u).sin());
    let mut p = tucked();
    p.wing = 8.0 + 1.5 * s3;
    p.wing_mid = -3.0;
    p.wing_tip = 6.0 + 2.0 * s3;
    p.sweep = 6.0;
    p.roll = 7.0 * s;
    p.head_roll = -5.0 * s;
    p.tail_yaw = 5.0 * s;
    p.rise = 0.04 * (TAU * u).cos();
    p
}

fn hover(u: f64) -> Posture {
    let mut p = tucked();
    beat(&mut p, u, 46.0);
    p.pitch = 38.0;
    p.neck = -16.0;
    p.head = -24.0;
    p.tail = -26.0;
    p.rise = 0.07 * -(TAU * u + 0.5).cos();
    p.feet = all_feet(Step { ahead: -0.10, up: 0.20, heel: 35.0, toe: 40.0, out: 0.0 });
    p
}

fn dive(u: f64) -> Posture {
    let quiver = (3.0 * TAU * u).sin();
    let mut p = tucked();
    p.pitch = -52.0;
    p.neck = 6.0;
    p.head = 6.0;
    p.wing = 14.0;
    p.wing_mid = -14.0 + quiver;
    p.wing_tip = -4.0 + 2.0 * quiver;
    p.sweep = 100.0;
    p.tail = 2.0;
    p
}

fn take_off(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let crouch = Posture { rise: -0.30, pitch: -6.0, neck: -6.0, head: 8.0, wing: 30.0, fold: 0.35, ..Posture::default() };
    let leap = Posture { rise: 0.18, pitch: 24.0, wing: 56.0, wing_tip: 14.0, tail: -14.0, feet: all_feet(Step { ahead: -0.06, heel: 34.0, ..Step::default() }), ..Posture::default() };
    let up = Posture { rise: 0.9, pitch: 20.0, wing: -34.0, wing_tip: -10.0, tail: -8.0, ..tucked() };
    let away = Posture { rise: 1.5, ..fly(0.0) };
    keyed(&[(0.0, still), (0.30, crouch), (0.48, leap), (0.72, up), (1.0, away)], u)
}

fn touch_down(u: f64) -> Posture {
    let still = Posture { fold: 1.0, ..Posture::default() };
    let high = Posture { rise: 1.5, ..fly(0.0) };
    let brake = Posture { rise: 0.62, pitch: 34.0, neck: -14.0, head: -18.0, wing: -24.0, wing_tip: -8.0, tail: -26.0, carry: 1.0, feet: all_feet(Step { ahead: 0.18, up: 0.10, ..Step::default() }), ..Posture::default() };
    let flare = Posture { rise: 0.14, pitch: 24.0, neck: -10.0, head: -12.0, wing: 46.0, wing_tip: 12.0, tail: -22.0, ..Posture::default() };
    let sink = Posture { rise: -0.24, pitch: 2.0, wing: 34.0, fold: 0.3, ..Posture::default() };
    keyed(&[(0.0, high), (0.32, brake), (0.54, flare), (0.72, sink), (1.0, still)], u)
}

// --- sea ---

fn stroke(u: f64, size: f64, up: f64) -> Posture {
    let a = TAU * u;
    let mut p = Posture { wave: size, wave_at: a, wave_lag: 0.75, wave_up: up, ..Posture::default() };
    let (body, head) = (0.20 * size * (a + 0.8).sin(), -0.26 * size * (a + 1.2).sin());
    if up > 0.5 {
        p.pitch = -0.5 * body;
        p.arch = 0.6 * head;
        p.neck = 0.4 * head;
        p.rise = 0.05 * (a + 0.4).cos();
    } else {
        p.yaw = -0.5 * body;
        p.bend = 0.6 * head;
        p.neck_yaw = 0.2 * head;
        p.head_yaw = 0.2 * head;
    }
    p
}

fn swim(u: f64) -> Posture {
    let mut p = stroke(u, 24.0, 0.0);
    p.fin = 7.0 * (TAU * u).sin();
    p.fin_sweep = 10.0;
    p
}

fn swim_fast(u: f64) -> Posture {
    let mut p = stroke(u, 32.0, 0.0);
    p.fin = -8.0;
    p.fin_sweep = 18.0;
    p.jaw = 3.0;
    p
}

fn swim_dolphin(u: f64) -> Posture {
    let mut p = stroke(u, 24.0, 1.0);
    p.fin = 9.0 * (TAU * u + 1.0).sin();
    p.fin_sweep = 8.0;
    p
}

fn drift(u: f64) -> Posture {
    let mut p = stroke(u, 8.0, 0.0);
    p.wave_at = TAU * 2.0 * u;
    p.rise = 0.05 * (TAU * u).sin();
    p.pitch = 2.0 * (TAU * u).cos();
    p.roll = 2.5 * (TAU * u + 1.0).sin();
    p.fin = 18.0 * (TAU * 3.0 * u).sin();
    p.fin_sweep = 12.0 * (TAU * 3.0 * u).cos();
    p.jaw = 4.0 + 4.0 * (TAU * 3.0 * u).sin();
    p
}

/// Legs in the water: they go with the body, the fore ones laid back and beating as fins would,
/// the hind ones trailing.
fn afloat(p: &Posture) -> [Step; 4] {
    let fore = Step { ahead: -0.55 - 0.012 * p.fin_sweep, up: 0.55 + 0.008 * p.fin, heel: 120.0 + 0.6 * p.fin, toe: 130.0 + p.fin, out: 0.15 + 0.004 * p.fin };
    let hind = Step { ahead: -0.45, up: 0.35, heel: 70.0, toe: 50.0, out: 0.0 };
    [fore, fore, hind, hind]
}

/// Rays, turtles and penguins, which fly through the water on their fins.
fn paddle(u: f64) -> Posture {
    let a = TAU * u;
    let mut p = Posture { fin: 34.0 * a.cos(), fin_sweep: 14.0 * a.sin(), rise: -0.06 * (a + 0.5).cos(), pitch: 3.0 * a.sin(), ..Posture::default() };
    p.wave = 6.0;
    p.wave_at = a;
    p.wave_lag = 0.6;
    p.wave_up = 1.0;
    p
}

/// Curls up, then shoots away.
fn dart(u: f64) -> Posture {
    let curl = Posture { yaw: 14.0, bend: 26.0, head_yaw: 14.0, tail_yaw: 90.0, fin: 20.0, ..Posture::default() };
    let whip = Posture { yaw: -5.0, bend: -12.0, tail_yaw: -80.0, fin_sweep: 36.0, ahead: 0.3, ..Posture::default() };
    let back = Posture { bend: 5.0, tail_yaw: 36.0, fin_sweep: 30.0, ahead: 0.4, ..Posture::default() };
    let still = Posture::default();
    keyed(&[(0.0, still), (0.24, curl), (0.44, whip), (0.64, back), (1.0, still)], u)
}

// --- the rig as an animal ---

struct Leg {
    shoulder: Option<usize>,
    upper: usize,
    lower: usize,
    foot: Option<usize>,
    toes: Option<usize>,
    /// Index into `Posture::feet`.
    slot: usize,
    /// 1 on the left, -1 on the right.
    side: f64,
}

struct Body<'a> {
    rig: &'a Rig,
    f: Vec3,
    l: Vec3,
    hips: usize,
    torso: Vec<usize>,
    neck: Vec<usize>,
    head: Option<usize>,
    jaw: Option<usize>,
    ears: Vec<usize>,
    tail: Vec<usize>,
    dorsal: Vec<usize>,
    wings: [Vec<usize>; 2],
    fins: [Vec<usize>; 2],
    legs: Vec<Leg>,
    /// Hip height, the unit of length of a [`Posture`].
    unit: f64,
    /// Height of the balls of the feet at rest.
    ground: f64,
}

/// Bones `Name`, `Name1`, `Name2`, ... in order.
fn chain(rig: &Rig, name: &str) -> Vec<usize> {
    let find = |n: &str| rig.bones.iter().position(|b| b.name == n);
    let from = if find(&format!("{name}1")).is_some() { 1 } else { 2 };
    find(name).into_iter().chain((from..).map_while(|i| find(&format!("{name}{i}")))).collect()
}

impl<'a> Body<'a> {
    fn new(rig: &'a Rig, clip: &AnimalClip) -> Result<Self, String> {
        let find = |n: &str| rig.bones.iter().position(|b| b.name == n);
        let at = |i: usize| (Vec3::from_array(rig.bones[i].head), Vec3::from_array(rig.bones[i].tail));
        let Some(hips) = find("Hips") else {
            return Err("an animal clip needs a 'Hips' bone; animal_rig(...) makes the whole skeleton (`sculta spec --topic animal`)".into());
        };
        let tail = chain(rig, "Tail");
        let torso: Vec<usize> = ["Spine", "Chest", "UpperChest"].into_iter().filter_map(find).collect();
        let head = find("Head");
        let mut legs = Vec::new();
        for (slot, side, names) in [(0, "Left", &FRONT[..]), (1, "Right", &FRONT[..]), (2, "Left", &BACK[..]), (3, "Right", &BACK[..])] {
            let bone = |n: &str| find(&format!("{side}{n}"));
            let (shoulder, names) = if slot < 2 { (bone(names[0]), &names[1..]) } else { (None, names) };
            let (Some(upper), Some(lower)) = (bone(names[0]), bone(names[1])) else { continue };
            let foot = bone(names[2]);
            legs.push(Leg { shoulder, upper, lower, foot, toes: foot.and_then(|_| bone(names[3])), slot, side: if side == "Left" { 1.0 } else { -1.0 } });
        }
        let wings = ["LeftWing", "RightWing"].map(|n| chain(rig, n));
        let fins = ["LeftFin", "RightFin"].map(|n| chain(rig, n));
        let missing = match clip.needs {
            Needs::Legs if legs.is_empty() => Some("legs (LeftUpperLeg, LeftLowerLeg, ... from back=)"),
            Needs::FourLegs if legs.len() < 4 => Some("four legs (front= and back=)"),
            Needs::Wings if wings.iter().any(Vec::is_empty) => Some("wings (LeftWing1, ... from wing=)"),
            Needs::Fins if fins.iter().any(Vec::is_empty) && !legs.iter().any(|g| g.slot < 2) => Some("fins (LeftFin1, ... from fin=)"),
            Needs::Tail if tail.len() < 2 => Some("a tail of 2 or more bones (Tail1, Tail2, ... from tail=)"),
            _ => None,
        };
        if let Some(what) = missing {
            return Err(format!("'{}' needs {what}, which this rig does not have", clip.full_name()));
        }
        // Facing: along the body, or by where the left side is.
        let reach = head.or_else(|| torso.last().copied()).map_or(at(hips).1, |i| at(i).1);
        let mut ahead = level(reach - at(hips).0);
        if let (Some(a), Some(b)) = (find("LeftUpperLeg"), find("RightUpperLeg")) {
            let across = level(at(a).0 - at(b).0);
            if across.len() > 1e-9 {
                ahead = across.cross(Vec3::Z);
            }
        }
        if ahead.len() < 1e-9 {
            return Err("cannot tell which way the animal faces: its head is straight above its hips".into());
        }
        let f = snapped(ahead);
        let ground = legs.iter().map(|g| contact(rig, g).z).fold(f64::INFINITY, f64::min);
        let length = tail.last().map_or(at(hips).0, |&i| at(i).1);
        let unit = if legs.is_empty() { (reach - length).len() * 0.3 } else { at(hips).0.z - ground };
        if unit <= 1e-9 {
            return Err("the rig's feet must be below its hips (Z up, standing)".into());
        }
        Ok(Self {
            rig,
            f,
            l: Vec3::Z.cross(f),
            hips,
            torso,
            neck: chain(rig, "Neck"),
            head,
            jaw: find("Jaw"),
            ears: ["LeftEar", "RightEar"].into_iter().flat_map(|n| chain(rig, n).into_iter().take(1)).collect(),
            tail,
            dorsal: chain(rig, "Dorsal"),
            wings,
            fins,
            legs,
            unit,
            ground,
        })
    }

    /// Nose up, turned left, leaning right.
    fn turn(&self, up: f64, left: f64, lean: f64) -> M3 {
        let pitch = mat_mul(&axis_angle(self.l, -up), &axis_angle(self.f, lean));
        mat_mul(&axis_angle(Vec3::Z, left), &pitch)
    }

    fn pose(&self, p: &Posture) -> Result<Pose, String> {
        let mut pose = Pose::new();
        let mut set = |i: usize, m: &M3, o: Vec3| {
            let e = euler_xyz_deg(m);
            pose.insert(self.rig.bones[i].name.clone(), [e[0], e[1], e[2], o.x, o.y, o.z]);
        };
        let travel = (self.f * p.ahead + Vec3::Z * p.rise + self.l * p.side) * self.unit;
        set(self.hips, &self.turn(p.pitch, p.yaw, p.roll), travel);
        let share = |list: &[usize]| 1.0 / list.len().max(1) as f64;
        let k = share(&self.torso);
        for &i in &self.torso {
            set(i, &self.turn(p.arch * k, p.bend * k, 0.0), Vec3::ZERO);
        }
        let k = share(&self.neck);
        for &i in &self.neck {
            set(i, &self.turn(p.neck * k, p.neck_yaw * k, 0.0), Vec3::ZERO);
        }
        if let Some(i) = self.head {
            set(i, &self.turn(p.head, p.head_yaw, p.head_roll), Vec3::ZERO);
        }
        if let Some(i) = self.jaw {
            set(i, &self.turn(-p.jaw, 0.0, 0.0), Vec3::ZERO);
        }
        for &i in &self.ears {
            set(i, &self.turn(p.ears, 0.0, 0.0), Vec3::ZERO);
        }
        let n = self.tail.len();
        let k = share(&self.tail);
        for (j, &i) in self.tail.iter().enumerate() {
            let along = if n > 1 { j as f64 / (n - 1) as f64 } else { 1.0 };
            let wave = p.wave * (0.35 + 0.65 * along) * (p.wave_at - p.wave_lag * j as f64).sin();
            // The tail points back, so nose down for it is tip up.
            let up = -p.tail * k + wave * p.wave_up;
            set(i, &self.turn(up, p.tail_yaw * k + wave * (1.0 - p.wave_up), 0.0), Vec3::ZERO);
        }
        for (j, &i) in self.dorsal.iter().enumerate() {
            let sway = 0.25 * p.wave * (1.0 - p.wave_up) * (p.wave_at - 0.6 * j as f64).sin();
            set(i, &self.turn(0.0, 0.0, sway), Vec3::ZERO);
        }
        for (side, wing) in [1.0, -1.0].into_iter().zip(&self.wings) {
            for (&i, m) in wing.iter().zip(self.wing(p, side, wing)?) {
                set(i, &m, Vec3::ZERO);
            }
        }
        for (side, fin) in [1.0, -1.0].into_iter().zip(&self.fins) {
            let k = share(fin);
            for (j, &i) in fin.iter().enumerate() {
                let raise = axis_angle(self.f, side * p.fin * if j == 0 { 1.0 } else { 0.5 });
                set(i, &mat_mul(&axis_angle(Vec3::Z, side * p.fin_sweep * k), &raise), Vec3::ZERO);
            }
        }
        if !self.legs.is_empty() && p.carry < 0.5 {
            self.lift_tail(&mut pose)?;
        }
        for leg in &self.legs {
            self.plant(&mut pose, leg, p)?;
        }
        Ok(pose)
    }

    /// Raise the tail just enough that no joint of it is under the ground.
    fn lift_tail(&self, pose: &mut Pose) -> Result<(), String> {
        let rig = self.rig;
        let was: Vec<[f64; 6]> = self.tail.iter().map(|&i| pose.get(&rig.bones[i].name).copied().unwrap_or_default()).collect();
        let raise = |pose: &mut Pose, up: f64| -> Result<f64, String> {
            for (&i, v) in self.tail.iter().zip(&was) {
                let m = mat_mul(&axis_angle(self.l, up / was.len() as f64), &Vec3::euler_xyz_deg_matrix(v[0], v[1], v[2]));
                let e = euler_xyz_deg(&m);
                pose.insert(rig.bones[i].name.clone(), [e[0], e[1], e[2], 0.0, 0.0, 0.0]);
            }
            let world = rig.world_transforms(pose)?;
            Ok(self.tail.iter().map(|&i| world[i].apply(Vec3::from_array(rig.bones[i].tail)).z).fold(f64::INFINITY, f64::min))
        };
        let floor = self.ground + 0.05 * self.unit;
        if was.is_empty() || raise(pose, 0.0)? >= floor {
            return Ok(());
        }
        let Some(up) = (1..=18).map(|k| f64::from(k) * 10.0).find(|&up| raise(pose, up).is_ok_and(|z| z >= floor)) else {
            // A tail that already lies on the ground at rest stays as it is.
            raise(pose, 0.0)?;
            return Ok(());
        };
        let (mut low, mut high) = (up - 10.0, up);
        for _ in 0..12 {
            let mid = 0.5 * (low + high);
            if raise(pose, mid)? < floor {
                low = mid;
            } else {
                high = mid;
            }
        }
        raise(pose, high)?;
        Ok(())
    }

    /// Local turns of one wing's bones, shoulder first.
    fn wing(&self, p: &Posture, side: f64, wing: &[usize]) -> Result<Vec<M3>, String> {
        let n = wing.len();
        let out = self.l * side;
        let raise = |deg: f64| axis_angle(self.f, side * deg);
        let mut spread: Vec<M3> = Vec::with_capacity(n);
        for j in 0..n {
            let lift = match j {
                0 => p.wing,
                1 => p.wing_mid,
                _ => p.wing_tip / (n - 2) as f64,
            };
            // The elbow goes back, the wrist forward again, as a bird draws its wings in.
            let share = if n == 1 { 1.0 } else { [0.25, 0.0, 0.75][j.min(2)] / if j >= 2 { (n - 2) as f64 } else { 1.0 } };
            spread.push(mat_mul(&axis_angle(Vec3::Z, side * p.sweep * share), &raise(lift)));
        }
        if p.fold <= 1e-9 {
            return Ok(spread);
        }
        // Folded: the arm goes down and forward along the breast, the rest runs back along the
        // flank with the upper side out and the trailing edge up against the back.
        let mut above = IDENT.r;
        let mut result = Vec::with_capacity(n);
        for (j, &i) in wing.iter().enumerate() {
            let bone = &self.rig.bones[i];
            let along = (Vec3::from_array(bone.tail) - Vec3::from_array(bone.head)).normalized();
            let slope: f64 = if n == 1 { 80.0 } else { [-35.0, 78.0, 86.0][j.min(2)] };
            let (s, c) = slope.to_radians().sin_cos();
            let want = self.f * -s - Vec3::Z * c + out * if j == 0 { 0.12 } else { -0.05 };
            let rest = basis(along, Vec3::Z).ok_or_else(|| format!("wing bone '{}' stands straight up; model wings spread out to the side", bone.name))?;
            let goal = basis(want, out).ok_or("cannot fold the wing")?;
            let world = mat_mul(&goal, &transpose(&rest));
            let folded = mat_mul(&transpose(&above), &world);
            above = world;
            result.push(between(&spread[j], &folded, p.fold));
        }
        Ok(result)
    }

    /// Turn one leg so that its foot is where `p` has it.
    fn plant(&self, pose: &mut Pose, leg: &Leg, p: &Posture) -> Result<(), String> {
        let rig = self.rig;
        let step = p.feet[leg.slot];
        let joint = |i: usize| Vec3::from_array(rig.bones[i].head);
        let put = |pose: &mut Pose, i: usize, e: [f64; 3]| {
            pose.insert(rig.bones[i].name.clone(), [e[0], e[1], e[2], 0.0, 0.0, 0.0]);
        };
        if let Some(i) = leg.shoulder {
            let swing = ((step.ahead - p.ahead) * 38.0).clamp(-22.0, 22.0);
            put(pose, i, euler_xyz_deg(&self.turn(swing, 0.0, 0.0)));
        }
        let world = rig.world_transforms(pose)?;
        let parent = rig.bones.iter().position(|b| b.name == rig.bones[leg.upper].parent);
        let frame = parent.map_or(IDENT, |i| world[i]);
        let body = world[self.hips];

        let ball0 = contact(rig, leg);
        let moved = ball0 + (self.f * step.ahead + Vec3::Z * step.up + self.l * (leg.side * step.out)) * self.unit;
        let ball = moved.lerp(body.apply(moved), p.carry);
        let lean = self.turn(p.pitch * p.carry, p.yaw * p.carry, p.roll * p.carry);
        let hock0 = Vec3::from_array(rig.bones[leg.lower].tail);
        let shank = hock0 - ball0;
        let root = frame.apply(joint(leg.upper));
        let (la, lb) = ((joint(leg.lower) - joint(leg.upper)).len(), (hock0 - joint(leg.lower)).len());
        // From a knee closed to 28 degrees to one nearly straight.
        let near = (la * la + lb * lb - 2.0 * la * lb * 28f64.to_radians().cos()).sqrt();
        let far = 0.995 * (la + lb);
        let foot = |extra: f64| mat_mul(&lean, &self.turn(-(step.heel + extra), 0.0, 0.0));
        let hock = |extra: f64| ball + shank.mul_mat3(&foot(extra));
        // The heel stays off the ground: an ape or a bear stands on it, a dog can lower it.
        let heel_floor = ball0.z + shank.z.min(0.09 * self.unit);
        // How far out of reach, 0 when the knee can manage it.
        let miss = |extra: f64| {
            let at = hock(extra);
            let d = (at - root).len();
            let sunk = if p.carry < 0.5 { heel_floor - at.z - 1e-9 } else { 0.0 };
            (d - far).max(near - d).max(0.0) + sunk.max(0.0)
        };
        let mut extra = 0.0;
        if leg.foot.is_some() && miss(0.0) > 0.0 {
            // Tip the foot as little as will do.
            let mut best = (miss(0.0), 0.0);
            let mut last = [0.0; 2];
            'search: for k in 1..=45 {
                for (s, sign) in [1.0, -1.0].into_iter().enumerate() {
                    let e = sign * 2.0 * f64::from(k);
                    let m = miss(e);
                    if m <= 0.0 {
                        let (mut bad, mut good) = (last[s], e);
                        for _ in 0..20 {
                            let mid = 0.5 * (bad + good);
                            if miss(mid) > 0.0 {
                                bad = mid;
                            } else {
                                good = mid;
                            }
                        }
                        best = (0.0, good);
                        break 'search;
                    }
                    if m < best.0 {
                        best = (m, e);
                    }
                    last[s] = e;
                }
            }
            extra = best.1;
        }
        let to = hock(extra) - root;
        let dist = to.len();
        let goal = if dist < 1e-9 { root - Vec3::Z * near } else { root + to * (dist.clamp(near, far) / dist) };

        let (hip, knee) = (joint(leg.upper), joint(leg.lower));
        let line = (hock0 - hip).normalized();
        let side = (knee - hip) - line * (knee - hip).dot(line);
        // Knees point ahead, elbows back, unless the rest pose says otherwise.
        let bend = if side.len() > la * 0.02 { side } else { self.f * if leg.slot < 2 { -1.0 } else { 1.0 } };
        let bend = bend.mul_mat3(&frame.r).to_array();
        for (bone, e) in rig.solve_limb(pose, &rig.bones[leg.lower].name, goal.to_array(), Some(bend), 2)? {
            pose.insert(bone, [e[0], e[1], e[2], 0.0, 0.0, 0.0]);
        }
        if let Some(i) = leg.foot {
            let shin = rig.world_transforms(pose)?[leg.lower].r;
            let want = foot(extra);
            put(pose, i, euler_xyz_deg(&mat_mul(&transpose(&shin), &want)));
            if let Some(t) = leg.toes {
                // Long toes and flippers bend up rather than go through the ground.
                let tip = Vec3::from_array(rig.bones[t].tail) - Vec3::from_array(rig.bones[t].head);
                let mut bend = step.toe;
                if p.carry < 0.5 && tip.len() > 1e-9 {
                    let room = ((ball.z - ball0.z).max(0.0) / tip.len()).min(1.0).asin().to_degrees();
                    bend = bend.min(room);
                }
                let toes = mat_mul(&lean, &self.turn(-bend, 0.0, 0.0));
                put(pose, t, euler_xyz_deg(&mat_mul(&transpose(&want), &toes)));
            }
        }
        Ok(())
    }

    /// The bones `bones=` names.
    fn wanted(&self, names: &[String]) -> Result<BTreeSet<usize>, String> {
        let mut set = BTreeSet::new();
        let sides = |s: &[Vec<usize>; 2]| s.concat();
        for name in names {
            match name.as_str() {
                "all" => set.extend(0..self.rig.bones.len()),
                "body" => set.extend(std::iter::once(self.hips).chain(self.torso.iter().copied())),
                "head" => set.extend(self.neck.iter().copied().chain(self.head).chain(self.jaw).chain(self.ears.iter().copied())),
                "tail" => set.extend(&self.tail),
                "wings" => set.extend(sides(&self.wings)),
                "fins" => set.extend(sides(&self.fins).into_iter().chain(self.dorsal.iter().copied())),
                "legs" => {
                    for g in &self.legs {
                        set.extend([Some(g.upper), Some(g.lower), g.shoulder, g.foot, g.toes].into_iter().flatten());
                    }
                }
                other => {
                    let found = self.rig.bones.iter().position(|b| b.name == other);
                    set.insert(found.ok_or_else(|| format!("bones= takes all, body, head, tail, legs, wings, fins or bones of the rig, not '{other}'"))?);
                }
            }
        }
        if names.is_empty() {
            set.extend(0..self.rig.bones.len());
        }
        Ok(set)
    }
}

/// Where a leg meets the ground: the ball of its foot, or its last joint.
fn contact(rig: &Rig, leg: &Leg) -> Vec3 {
    Vec3::from_array(rig.bones[leg.foot.unwrap_or(leg.lower)].tail)
}

/// The turn `u` of the way from `a` to `b`.
fn between(a: &M3, b: &M3, u: f64) -> M3 {
    let d = mat_mul(&transpose(a), b);
    let cos = ((d[0][0] + d[1][1] + d[2][2] - 1.0) * 0.5).clamp(-1.0, 1.0);
    let axis = Vec3::new(d[2][1] - d[1][2], d[0][2] - d[2][0], d[1][0] - d[0][1]);
    if u >= 1.0 {
        return *b;
    }
    if axis.len() < 1e-9 {
        return *a;
    }
    mat_mul(a, &axis_angle(axis.normalized(), cos.acos().to_degrees() * u))
}

impl Posture {
    fn mirrored(mut self) -> Self {
        for v in [&mut self.side, &mut self.yaw, &mut self.roll, &mut self.bend, &mut self.neck_yaw, &mut self.head_yaw, &mut self.head_roll, &mut self.tail_yaw] {
            *v = -*v;
        }
        if self.wave_up < 0.5 {
            self.wave = -self.wave;
        }
        self.feet.swap(0, 1);
        self.feet.swap(2, 3);
        self
    }
}

const FPS: f64 = 30.0;

impl Rig {
    fn animal_pose(&self, clip: &AnimalClip, t: f64, opts: &MotionOptions) -> Result<Vec<(String, [f64; 6])>, String> {
        let body = Body::new(self, clip)?;
        let wanted = body.wanted(&opts.bones)?;
        let mut p = (clip.at)((t / clip.length).clamp(0.0, 1.0));
        if clip.pack == "sea" {
            p.feet = afloat(&p);
            p.carry = 1.0;
        }
        if opts.mirror {
            p = p.mirrored();
        }
        let pose = body.pose(&p)?;
        Ok(pose.into_iter().filter(|(name, _)| self.bones.iter().position(|b| b.name == *name).is_some_and(|i| wanted.contains(&i))).collect())
    }

    /// Lay a built-in animal clip onto this rig as (part of) clip `clip`. Keys already there for
    /// the same bones in the same stretch of time are replaced. Returns the seconds `clip` lasts.
    pub fn add_animal_motion(&mut self, clip: &str, source: &AnimalClip, opts: &MotionOptions) -> Result<f64, String> {
        let end = opts.end.unwrap_or(source.length).min(source.length);
        if [opts.at, opts.speed, opts.start, end].iter().any(|v| !v.is_finite()) || opts.at < 0.0 || opts.speed <= 0.0 || opts.start < 0.0 {
            return Err("at= and start= must be 0 or more and speed= above 0".into());
        }
        if opts.start > end {
            return Err(format!("start= {} is past the end of '{}' ({end:.3} s)", opts.start, source.full_name()));
        }
        let seconds = (end - opts.start) / opts.speed;
        if seconds > 600.0 {
            return Err("that is too many keys; raise speed=".into());
        }
        // A slowed clip needs no more keys than the motion has shape for.
        let steps = ((end - opts.start) * FPS / opts.speed.max(1.0)).ceil().max(12.0) as usize;
        let (first, last) = (opts.at, opts.at + seconds);
        let mut tracks: std::collections::BTreeMap<String, Vec<Vec<f64>>> = std::collections::BTreeMap::new();
        for i in 0..=steps {
            let u = i as f64 / steps as f64;
            for (bone, v) in self.animal_pose(source, opts.start + (end - opts.start) * u, opts)? {
                let keys = tracks.entry(bone.clone()).or_insert_with(|| {
                    let old = self.anims.get(clip).and_then(|c| c.tracks.get(&bone));
                    old.into_iter().flatten().filter(|k| k.len() >= 4 && k[0] < first - 1e-9).cloned().collect()
                });
                // Stay near the key before, so that nothing spins the long way round.
                let prev = keys.last().map_or([0.0; 3], |k| [k[1], k[2], k[3]]);
                let e = nearest_euler(&Vec3::euler_xyz_deg_matrix(v[0], v[1], v[2]), prev);
                let mut key = vec![first + seconds * u, e[0], e[1], e[2]];
                if bone == "Hips" {
                    key.extend(&v[3..]);
                }
                keys.push(key);
            }
        }
        for (bone, keys) in &mut tracks {
            let old = self.anims.get(clip).and_then(|c| c.tracks.get(bone));
            keys.extend(old.into_iter().flatten().filter(|k| k.first().is_some_and(|&t| t > last + 1e-9)).cloned());
        }
        let entry = self.anims.entry(clip.to_string()).or_default();
        entry.tracks.extend(tracks);
        let length = entry.duration().max(last);
        entry.length = Some(length);
        Ok(length)
    }

    /// Store the moment `t` (seconds) of a built-in animal clip as named pose `pose`.
    pub fn add_animal_motion_pose(&mut self, pose: &str, source: &AnimalClip, t: f64, opts: &MotionOptions) -> Result<(), String> {
        if !t.is_finite() || t < 0.0 || t > source.length + 1e-6 {
            return Err(format!("t= must be 0 to {:.3} (the clip's length in seconds)", source.length));
        }
        let set = self.animal_pose(source, t, opts)?;
        self.poses.entry(pose.to_string()).or_default().extend(set.into_iter().map(|(bone, v)| (bone, v.to_vec())));
        Ok(())
    }
}

/// A rigged animal to start from: `land` (a dog), `air` (a bird) or `sea` (a fish).
pub fn mannequin(kind: &str) -> Option<&'static str> {
    match kind {
        "land" | "dog" => Some(include_str!("../../../../examples/lowpoly/dog.sculta")),
        "air" | "bird" => Some(include_str!("../../../../examples/lowpoly/bird.sculta")),
        "sea" | "fish" => Some(include_str!("../../../../examples/lowpoly/fish.sculta")),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
