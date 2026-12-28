//! Zones of a weapon texture, and how worn and how rough each is at a place on the surface.
//!
//! The game draws the wear itself: the weapon shader chips paint and bares metal where the wear
//! mask is above the middle, and dirties where it is below. So the mask holds edges, chips,
//! scratches and crevices, not colours. Lengths are in metres.

use crate::noise::{fractal, nearest};
use sculta_core::math::Vec3;
use std::sync::LazyLock;

/// A surface finish: one row of the colour table, with its share of each kind of wear.
#[derive(Debug, PartialEq)]
pub struct Zone {
    pub name: &'static str,
    /// Row of the weapon material's colour table.
    pub row: usize,
    finish: Finish,
    /// Share of the wear that is kept, so that accents stay in colour.
    keep: f64,
    /// Lowest occlusion value: accents turn grey in dark crevices.
    pub occlusion_floor: u8,
    /// How strongly the fine relief shows in the normals.
    pub relief: f64,
    /// Colours of the row, by column.
    pub colours: &'static [(&'static str, &'static str)],
}

#[derive(Debug, PartialEq)]
struct Finish {
    /// Level of an untouched flat face.
    flat: f64,
    scratch: f64,
    chip: f64,
    mottle: f64,
    handling: f64,
    rub: f64,
    /// How deep a chip cuts.
    chip_depth: f64,
}

/// The metal row bares bright steel over a small range, so its flat faces sit lower, and broad
/// patches stay off it: whole faces would turn silver.
const METAL: Finish = Finish { flat: 0.43, scratch: 0.15, chip: 0.14, mottle: 0.015, handling: 0.0, rub: 0.0, chip_depth: 0.25 };
const PAINT: Finish = Finish { flat: 0.5, scratch: 0.45, chip: 0.28, mottle: 0.05, handling: 0.10, rub: 0.30, chip_depth: 0.3 };
const POLYMER: Finish = Finish { flat: 0.5, scratch: 0.10, chip: 0.07, mottle: 0.0, handling: 0.02, rub: 0.03, chip_depth: 0.25 };
const ACCENT: Finish = Finish { flat: 0.5, scratch: 0.22, chip: 0.18, mottle: 0.04, handling: 0.05, rub: 0.16, chip_depth: 0.25 };

/// Level of the wear mask of a glowing part, where the shader adds no dirt.
const GLOW_LEVEL: u8 = 40;
/// The wear mask stays within the range of the game's own weapons.
const RANGE: (f64, f64) = (70.0, 187.0);

pub static ZONES: [Zone; 6] = [
    Zone { name: "metal", row: 6, finish: METAL, keep: 0.55, occlusion_floor: 0, relief: 0.35, colours: &[("0", "#26292D")] },
    Zone {
        name: "gold",
        row: 5,
        finish: PAINT,
        keep: 0.30,
        occlusion_floor: 200,
        relief: 0.15,
        colours: &[("0", "#C2922A"), ("2", "#9A7420"), ("5", "#D9B25A"), ("6", "#D9B25A")],
    },
    Zone { name: "glow", row: 2, finish: ACCENT, keep: 0.0, occlusion_floor: 255, relief: 0.15, colours: &[("0", "#5CC8FF")] },
    Zone { name: "poly", row: 3, finish: POLYMER, keep: 0.60, occlusion_floor: 0, relief: 0.6, colours: &[("0", "#121316")] },
    Zone { name: "body", row: 1, finish: PAINT, keep: 0.75, occlusion_floor: 0, relief: 0.15, colours: &[("0", "#17191C")] },
    Zone {
        name: "blue",
        row: 4,
        finish: PAINT,
        keep: 0.30,
        occlusion_floor: 200,
        relief: 0.15,
        colours: &[("0", "#1C4FA8"), ("2", "#173F86"), ("5", "#3A66B4"), ("6", "#3A66B4")],
    },
];

/// What rays and neighbouring faces tell about a place, each in 0..1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shape {
    /// How sharply the surface bends within 2.5 mm and within 7 mm.
    pub edge: [f64; 2],
    /// Open share of the sky, looking 4 mm and 25 mm far.
    pub open: [f64; 2],
}

/// 0 below `lo`, 1 above `hi`, straight between.
fn band(x: f64, lo: f64, hi: f64) -> f64 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Marks on the surface that both the wear mask and the relief show.
struct Marks {
    chip: f64,
    scratch: f64,
}

impl Zone {
    /// The zone that a material of this name belongs to: `gold`, or `gold_` with any ending.
    pub fn of(material: &str) -> Option<&'static Self> {
        let name = material.split_once('_').map_or(material, |(zone, _)| zone);
        ZONES.iter().find(|z| z.name == name)
    }

    /// Moves the pattern, so that zones do not wear alike.
    fn shift(&self) -> Vec3 {
        Vec3::new(3.1, 1.7, 2.3) * (self.row as f64 * 0.37)
    }

    fn marks(&self, at: Vec3, normal: Vec3, shape: &Shape) -> Marks {
        let shift = self.shift();
        let near_edge = shape.edge[1] * (1.0 - crevice(shape));
        let chip = if near_edge > 0.0 {
            // Ragged patches along edges, where kit and ground knock the finish off.
            let ragged = fractal(at * 45.0 + shift, 4, 0.5) + 0.35 * fractal(at * 320.0 + shift, 3, 0.5);
            near_edge * band(ragged, 0.70, 0.76)
        } else {
            0.0
        };
        // Gathered where the gun takes knocks, so some faces are scarred and others nearly clean.
        let gathered = band(fractal(at * 5.0 + shift + Vec3::new(2.0, 9.0, 0.0), 3, 0.5), 0.30, 0.46);
        let scratch = if gathered > 0.0 { gathered * scratches(at, normal, shift) } else { 0.0 };
        Marks { chip, scratch }
    }

    /// The wear mask, before [`Self::level`].
    pub fn wear(&self, at: Vec3, normal: Vec3, shape: &Shape) -> f64 {
        let (f, shift) = (&self.finish, self.shift());
        let Marks { chip, scratch } = self.marks(at, normal, shape);
        let crevice = crevice(shape);
        let dirt = band(1.0 - shape.open[1], 0.15, 0.70);
        let grime = if dirt > 0.0 { dirt * band(fractal(at * 28.0 + shift, 4, 0.5), 0.35, 0.65) } else { 0.0 };
        // Broad patches under a hand, a sling or a pack strap, and the finish scuffed through in them.
        let handling = band(fractal(at * 9.0 + shift + Vec3::new(11.0, 0.0, 0.0), 3, 0.5), 0.55, 0.70);
        let rub = if handling > 0.0 { handling * band(fractal(at * 160.0 + shift, 4, 0.5), 0.52, 0.58) } else { 0.0 };
        let mottle = fractal(at * 12.0 + shift, 3, 0.5) - 0.5;
        (f.flat + 0.21 * shape.edge[0] * (1.0 - crevice) + f.chip * chip + f.scratch * scratch - 0.19 * crevice - 0.08 * grime
            + f.handling * handling
            + f.rub * rub
            + f.mottle * mottle)
            .clamp(0.0, 1.0)
    }

    /// The wear mask as the texture stores it.
    pub fn level(&self, wear: f64) -> u8 {
        if self.name == "glow" {
            return GLOW_LEVEL;
        }
        let flat = (self.finish.flat * 255.0).round();
        (flat + self.keep * (wear * 255.0 - flat)).clamp(RANGE.0, RANGE.1).round() as u8
    }

    /// Height of the fine relief, without a unit: brushed metal, stippled polymer or painted skin,
    /// with the scratches and chips cut in.
    pub fn height(&self, at: Vec3, normal: Vec3, shape: &Shape) -> f64 {
        let skin = match self.name {
            // Brushed along the gun, with casting pits.
            "metal" => {
                let along = Vec3::new(at.x * 900.0, at.y * 25.0, at.z * 900.0);
                0.6 * fractal(along, 7, 0.55) + 0.4 * fractal(at * 2500.0, 3, 0.55)
            }
            "poly" => 1.0 - nearest(at * 1100.0).distance,
            _ => 0.5 * fractal(at * 700.0, 4, 0.55),
        };
        let Marks { chip, scratch } = self.marks(at, normal, shape);
        skin - 0.9 * scratch - self.finish.chip_depth * chip
    }
}

fn crevice(shape: &Shape) -> f64 {
    band(1.0 - shape.open[0], 0.10, 0.55)
}

/// Turn; points per metre across and along; share of the points without a scratch.
type Family = ([[f64; 3]; 3], f64, f64, f64);

/// Straight scratches about 2 mm wide and 2 to 7 cm long, in three directions.
///
/// Space is turned, stretched and strewn with points. Around a few of the points lies a thin slab,
/// which meets the surface in a straight line.
fn scratches(at: Vec3, normal: Vec3, shift: Vec3) -> f64 {
    const HALF_WIDTH: f64 = 0.0011;
    static FAMILIES: LazyLock<[Family; 3]> = LazyLock::new(|| {
        [
            (Vec3::euler_xyz_deg_matrix(0.0, 0.0, 0.0), 30.0, 9.0, 0.58),
            (Vec3::euler_xyz_deg_matrix(29.0, 11.0, 52.0), 36.0, 12.0, 0.62),
            (Vec3::euler_xyz_deg_matrix(69.0, 0.0, -34.0), 40.0, 14.0, 0.66),
        ]
    });
    let mut deepest = 0.0_f64;
    for (i, (turn, across, along, none)) in FAMILIES.iter().enumerate() {
        // A face along the slab would show it as a blotch.
        let facing = 1.0 - band(normal.mul_mat3(turn).x.abs(), 0.45, 0.75);
        if facing <= 0.0 {
            continue;
        }
        let i = i as f64;
        let turned = at.mul_mat3(turn) + shift + Vec3::new(7.3, 3.9, 0.0) * i;
        let cell = nearest(Vec3::new(turned.x * across, turned.y * along, turned.z * across));
        let kept = band(cell.random[0], *none, none + 0.01);
        let half = HALF_WIDTH * across * (0.7 + 0.6 * (i * 0.37).fract());
        let line = (1.0 - cell.offset.x.abs() / half).clamp(0.0, 1.0);
        let length = 1.0 - band(cell.offset.y.abs(), 0.15, 0.45);
        deepest = deepest.max(kept * line * length * facing * (0.55 + 0.45 * cell.random[1]));
    }
    deepest
}
