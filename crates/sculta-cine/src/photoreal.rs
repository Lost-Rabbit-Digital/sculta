//! Settings of the opt-in photoreal look (`"style": "photoreal"` or `--photoreal`):
//! the frame is path traced (`crate::path`) instead of rasterised, so light bounces,
//! reflects, refracts and scatters in the air. Without the style none of this runs.

use crate::math::V3;
use crate::shot::{Scalar, Shot};
use serde::Deserialize;

/// The `photoreal` object of a shot file; every part may be left out.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Photoreal {
    /// Paths per pixel.
    pub samples: usize,
    /// Times light may bounce after the first surface the camera sees.
    pub bounces: usize,
    /// Work bounced light out ahead, per patch, rather than follow every path to its end.
    pub cache: bool,
    /// Filter out the noise that is left.
    pub denoise: bool,
    /// Most light one path may bring by way of a bounce, against stray bright pixels; 0 is no limit.
    pub clamp: f32,
    /// Poses that moving parts are traced in over the shutter. Hair and skin are set up again for
    /// each, so fewer make a frame quicker; more keep a fast swing from showing as steps.
    pub poses: usize,
    /// Picks another noise pattern.
    pub seed: u32,
    /// Air that light scatters in: shafts of sunlight.
    pub haze: Option<Haze>,
    /// Openings that the sky shines in through.
    pub portals: Vec<Portal>,
    /// People, made from MakeHuman's files.
    pub humans: Vec<crate::human::Human>,
    /// Strands of hair on parts.
    pub hair: Vec<crate::strands::Hair>,
    /// Layered eyes on parts.
    pub eyes: Vec<crate::eye::Look>,
    /// Materials that are skin, by name.
    pub skin: std::collections::BTreeMap<String, crate::flesh::Flesh>,
}

impl Default for Photoreal {
    fn default() -> Self {
        Photoreal { samples: 64, bounces: 8, cache: true, denoise: true, clamp: 10.0, poses: 8, seed: 0, haze: None, portals: Vec::new(), humans: Vec::new(), hair: Vec::new(), eyes: Vec::new(), skin: Default::default() }
    }
}

/// Evenly thick air inside a box.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Haze {
    /// Share of light scattered or absorbed per metre (roughly, while small), constant or keyed.
    pub density: Scalar,
    /// Share of that light which is scattered on, per channel.
    #[serde(default = "pale")]
    pub color: V3,
    /// Which way it scatters: 0 evenly, towards 1 mostly forwards.
    #[serde(default = "forwards")]
    pub anisotropy: f32,
    /// Two opposite corners (default: the bounds of the whole scene).
    #[serde(default, rename = "box")]
    pub bounds: Option<[V3; 2]>,
}

fn pale() -> V3 {
    [0.98; 3]
}

fn forwards() -> f32 {
    0.5
}

/// A window or skylight: a rectangle that light from the sky is looked for through.
/// It lets light through where the model does; it only tells the renderer where to look.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portal {
    /// Its middle.
    pub pos: V3,
    /// Width and height.
    pub size: [f32; 2],
    /// The way light travels through it, into the room.
    pub dir: V3,
}

/// Set the style up on a parsed shot.
pub(crate) fn set_up(shot: &mut Shot) -> Result<(), String> {
    let set = shot.photoreal.clone().unwrap_or_default();
    if !(1..=65536).contains(&set.samples) || !(0..=64).contains(&set.bounces) {
        return Err("photoreal.samples must be in 1..=65536 and photoreal.bounces in 0..=64".into());
    }
    if !(2..=64).contains(&set.poses) {
        return Err("photoreal.poses must be in 2..=64".into());
    }
    if set.clamp < 0.0 {
        return Err("photoreal.clamp must be 0 or more".into());
    }
    if let Some(h) = &set.haze {
        if !h.density.values().all(|d| d >= 0.0) || h.color.iter().any(|c| !(0.0..=1.0).contains(c)) || !(-0.95..=0.95).contains(&h.anisotropy) {
            return Err("photoreal.haze: density must be 0 or more, color in 0..=1 and anisotropy in -0.95..=0.95".into());
        }
    }
    for (i, p) in set.portals.iter().enumerate() {
        if p.size.iter().any(|&s| s <= 0.0) || crate::math::len(p.dir) < 1e-6 {
            return Err(format!("photoreal.portals {i}: size must be above 0 and dir not zero"));
        }
    }
    for (i, h) in set.humans.iter().enumerate() {
        h.check(&format!("photoreal.humans {i}"))?;
        if set.humans[..i].iter().any(|o| o.name == h.name) {
            return Err(format!("photoreal.humans {i}: there is a `{}` already; give each their own name", h.name));
        }
    }
    shot.style = Some("photoreal".into());
    shot.real = Some(set);
    Ok(())
}
