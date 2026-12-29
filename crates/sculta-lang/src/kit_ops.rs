//! `style(...)`, the low-poly building blocks and `settle(...)`; see [`sculta_core::stylized`].

use crate::pipeline::{mesh_list, whole_count_named, Val};
use sculta_core::stylized::{self, Block, Cloth, GableRoof, PatchShape, Ring, Settle, Style};
use sculta_core::{math::Vec3, PolyMesh, Scene};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const CALLS: [&str; 18] = [
    "chunk", "slab", "limb", "turned", "timber", "boards", "cobbles", "patch", "arch", "window", "door", "stairs", "wheel", "fence", "cloth",
    "gable_roof", "foliage", "kit",
];
const MAX_STYLE_BYTES: usize = 1 << 20;

/// `style("village")` or `style("mine.json")`.
pub(crate) fn set_style(scene: &mut Scene, name: &str, ctx: &str) -> Result<(), String> {
    let style = if name.to_ascii_lowercase().ends_with(".json") {
        let beside = scene.script_dir.as_ref().map(|d| d.join(name).to_string_lossy().into_owned());
        let bytes = scene
            .read_asset_bytes(name, MAX_STYLE_BYTES)
            .or_else(|e| beside.as_deref().and_then(|p| scene.read_asset_bytes(p, MAX_STYLE_BYTES).ok()).ok_or(e))
            .map_err(|e| format!("{ctx}: {e}"))?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| format!("{ctx}: '{name}' is not text"))?;
        Style::from_json(&text)
    } else {
        Style::named(name)
    };
    scene.style = Some(Arc::new(style.map_err(|e| format!("{ctx}: {e}"))?));
    Ok(())
}

pub(crate) struct Args<'a> {
    pub(crate) pos: &'a [Val],
    pub(crate) kw: &'a HashMap<String, Val>,
    pub(crate) ctx: &'a str,
}

impl Args<'_> {
    pub(crate) fn get(&self, i: usize, key: &str) -> Option<&Val> {
        self.kw.get(key).or_else(|| self.pos.get(i))
    }

    pub(crate) fn need(&self, i: usize, key: &str) -> Result<&Val, String> {
        self.get(i, key).ok_or_else(|| format!("{}: missing '{key}'", self.ctx))
    }

    pub(crate) fn num(&self, i: usize, key: &str, usual: f64) -> Result<f64, String> {
        self.get(i, key).map_or(Ok(usual), |v| v.as_num(self.ctx))
    }

    pub(crate) fn opt(&self, key: &str) -> Result<Option<f64>, String> {
        self.kw.get(key).map(|v| v.as_num(self.ctx)).transpose()
    }

    pub(crate) fn count(&self, i: usize, key: &str, usual: f64) -> Result<usize, String> {
        whole_count_named(self.num(i, key, usual)?, key, self.ctx)
    }

    pub(crate) fn mat<'v>(&'v self, key: &str, usual: &'v str) -> Result<&'v str, String> {
        self.kw.get(key).map_or(Ok(usual), |v| v.as_str(self.ctx))
    }

    pub(crate) fn pair(&self, i: usize, key: &str) -> Result<[f64; 2], String> {
        crate::pipeline::point2(self.need(i, key)?, self.ctx).map(|(a, b)| [a, b])
    }

    /// `seed=`, mixed with `at=` so that equal pieces in two places differ.
    pub(crate) fn seed(&self) -> Result<u64, String> {
        let mut seed = self.count(usize::MAX, "seed", 0.0)? as u64;
        if let Some(Ok(at)) = self.kw.get("at").map(|v| v.as_vec3(self.ctx)) {
            for v in at.to_array() {
                seed = (seed.rotate_left(17) ^ (v + 0.0).to_bits()).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            }
        }
        Ok(seed)
    }
}

/// Make one of [`CALLS`]. Without `style()`, the village style is used.
#[inline(never)]
pub(crate) fn make(scene: &Scene, name: &str, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str, op_id: u32) -> Result<PolyMesh, String> {
    let style = match &scene.style {
        Some(s) => Arc::clone(s),
        None => Arc::new(Style::named("village")?),
    };
    let a = Args { pos, kw, ctx };
    let seed = a.seed()?;
    match name {
        "chunk" => {
            let mut b = Block::new(a.need(0, "size")?.as_vec3(ctx)?, Vec3::ZERO);
            b.taper = match kw.get("taper") {
                Some(v @ Val::List(_)) => crate::pipeline::point2(v, ctx).map(|(x, y)| [x, y])?,
                Some(v) => [v.as_num(ctx)?; 2],
                None => [1.0; 2],
            };
            (b.wobble, b.chamfer, b.chips) = (a.opt("wobble")?, a.opt("chamfer")?, a.opt("chips")?);
            stylized::chunk(&style, &b, a.mat("mat", "stone")?, seed, op_id)
        }
        "slab" => {
            let outline = a.need(0, "outline")?.as_vec2_list(ctx)?;
            let holes = match kw.get("holes") {
                Some(Val::List(items)) => items.iter().map(|h| h.as_vec2_list(ctx)).collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err(format!("{ctx}: holes is a list of outlines [[(x,z),...], ...]")),
                None => Vec::new(),
            };
            stylized::slab(&style, &outline, &holes, a.need(1, "thick")?.as_num(ctx)?, a.opt("chamfer")?, a.mat("mat", "wood")?, op_id)
        }
        "limb" => {
            let Val::List(items) = a.need(0, "rings")? else { return Err(format!("{ctx}: rings is a list of (x, y, z, half width, half depth, boxy)")) };
            let mut rings = Vec::with_capacity(items.len());
            for item in items {
                let numbers = match item {
                    Val::List(v) => v.iter().map(|n| n.as_num(ctx)).collect::<Result<Vec<f64>, _>>()?,
                    _ => Vec::new(),
                };
                let (&[x, y, z, w, d], rest) = numbers.split_first_chunk::<5>().ok_or_else(|| format!("{ctx}: a ring is (x, y, z, half width, half depth) or with a sixth, boxy 0..1"))?;
                if rest.len() > 1 {
                    return Err(format!("{ctx}: a ring takes at most 6 numbers"));
                }
                rings.push(Ring { at: Vec3::new(x, y, z), half: [w, d], boxy: rest.first().copied().unwrap_or(0.3) });
            }
            let mats = match kw.get("mat") {
                Some(Val::List(names)) => names.iter().map(|n| n.as_str(ctx)).collect::<Result<Vec<_>, _>>()?,
                Some(one) => vec![one.as_str(ctx)?],
                None => vec!["skin"],
            };
            stylized::limb(&style, &rings, a.count(1, "sides", 8.0)?, &mats, op_id)
        }
        "patch" => {
            let shape = match a.mat("shape", "splash")? {
                "splash" => PatchShape::Splash,
                "skirt" => PatchShape::Skirt,
                other => return Err(format!("{ctx}: shape '{other}' must be splash or skirt")),
            };
            stylized::patch(&style, a.pair(0, "size")?, shape, a.count(1, "points", 9.0)?, a.mat("mat", "mud")?, seed, op_id)
        }
        "arch" => stylized::arch(&style, a.pair(0, "size")?, a.num(1, "depth", 0.35)?, a.count(2, "n", 9.0)?, a.mat("mat", "stone")?, seed, op_id),
        "window" => {
            let shutters = kw.get("shutters").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(false);
            stylized::window(&style, a.pair(0, "size")?, shutters, [a.mat("mat", "wood")?, a.mat("pane", "glass_dark")?, a.mat("shutter", "wood_dark")?], seed, op_id)
        }
        "door" => stylized::door(&style, a.pair(0, "size")?, kw.get("round").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(false), [a.mat("mat", "wood_dark")?, a.mat("frame", "wood")?, a.mat("metal", "iron")?], seed, op_id),
        "stairs" => stylized::stairs(&style, a.need(0, "size")?.as_vec3(ctx)?, a.count(1, "n", 5.0)?, a.mat("mat", "stone_warm")?, seed, op_id),
        "wheel" => {
            let r = a.need(0, "r")?.as_num(ctx)?;
            let mats = [a.mat("mat", "wood_dark")?, a.mat("spoke", "wood")?, a.mat("hub", "iron")?];
            stylized::wheel(&style, r, a.num(1, "width", r * 0.24)?, a.count(2, "spokes", 8.0)?, mats, seed, op_id)
        }
        "fence" => stylized::fence(&style, a.pair(0, "size")?, [a.mat("mat", "wood_dark")?, a.mat("rail", "wood")?], seed, op_id),
        "cloth" => {
            let size = a.pair(0, "size")?;
            let c = Cloth { size, sag: a.num(1, "sag", 0.12 * size[0].min(size[1]))?, hem: a.num(2, "hem", 0.0)?, stripes: a.count(3, "stripes", 1.0)? };
            stylized::cloth(&style, &c, [a.mat("mat", "cloth")?, a.mat("stripe", "plaster")?], seed, op_id)
        }
        "turned" => {
            let outline = a.need(0, "outline")?.as_vec2_list(ctx)?;
            stylized::turned(&style, &outline, a.count(1, "sides", 10.0)?, a.mat("mat", "stone_warm")?, seed, op_id)
        }
        "timber" => {
            let ends = [a.need(0, "start")?.as_vec3(ctx)?, a.need(1, "end")?.as_vec3(ctx)?];
            stylized::timber(&style, ends, a.num(2, "thick", 0.15)?, a.mat("mat", "wood")?, seed, op_id)
        }
        "boards" => stylized::boards(&style, a.need(0, "size")?.as_vec3(ctx)?, a.count(1, "n", 4.0)?, a.mat("mat", "wood_dark")?, seed, op_id),
        "cobbles" => stylized::cobbles(&style, a.pair(0, "size")?, a.count(1, "n", 5.0)?, a.mat("mat", "stone_warm")?, seed, op_id),
        "gable_roof" => {
            let roof = GableRoof { size: a.pair(0, "size")?, rise: a.need(1, "rise")?.as_num(ctx)?, over: a.num(2, "over", 0.35)?, rows: a.count(3, "rows", 5.0)? };
            stylized::gable_roof(&style, &roof, [a.mat("mat", "roof")?, a.mat("under", "roof_under")?, a.mat("trim", "wood")?], seed, op_id)
        }
        "foliage" => stylized::foliage(&style, a.need(0, "r")?.as_num(ctx)?, a.num(1, "squash", 0.85)?, a.mat("mat", "leaf")?, seed, op_id),
        _ => {
            let pieces = match a.need(0, "pieces")? {
                Val::List(items) => mesh_list(items.clone(), ctx)?,
                one => vec![one.as_mesh(ctx)?],
            };
            let shade = kw.get("shade").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(true);
            stylized::assemble(&style, &pieces, shade)
        }
    }
    .map_err(|e| if e.starts_with(ctx) { e } else { format!("{ctx}: {e}") })
}

pub(crate) fn settle(mesh: &mut PolyMesh, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
    let a = Args { pos, kw, ctx };
    let zero = |key| a.num(usize::MAX, key, 0.0);
    let s = Settle { eave: a.opt("eave")?, sag: a.num(0, "sag", 0.0)?, flare: zero("flare")?, spread: zero("spread")?, lean: zero("lean")? };
    stylized::settle(mesh, &s).map_err(|e| format!("{ctx}: {e}"))
}
