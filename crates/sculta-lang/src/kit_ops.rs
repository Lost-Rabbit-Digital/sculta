//! `style(...)`, the low-poly building blocks and `settle(...)`; see [`sculta_core::stylized`].

use crate::pipeline::{mesh_list, whole_count_named, Val};
use sculta_core::stylized::{self, Block, GableRoof, Settle, Style};
use sculta_core::{math::Vec3, PolyMesh, Scene};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const CALLS: [&str; 8] = ["chunk", "turned", "timber", "boards", "cobbles", "gable_roof", "foliage", "kit"];
const MAX_STYLE_BYTES: usize = 1 << 20;

/// `style("village")` or `style("mine.json")`.
pub(crate) fn set_style(scene: &mut Scene, name: &str, ctx: &str) -> Result<(), String> {
    let style = if name.to_ascii_lowercase().ends_with(".json") {
        let bytes = scene.read_asset_bytes(name, MAX_STYLE_BYTES).map_err(|e| format!("{ctx}: {e}"))?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| format!("{ctx}: '{name}' is not text"))?;
        Style::from_json(&text)
    } else {
        Style::named(name)
    };
    scene.style = Some(Arc::new(style.map_err(|e| format!("{ctx}: {e}"))?));
    Ok(())
}

struct Args<'a> {
    pos: &'a [Val],
    kw: &'a HashMap<String, Val>,
    ctx: &'a str,
}

impl Args<'_> {
    fn get(&self, i: usize, key: &str) -> Option<&Val> {
        self.kw.get(key).or_else(|| self.pos.get(i))
    }

    fn need(&self, i: usize, key: &str) -> Result<&Val, String> {
        self.get(i, key).ok_or_else(|| format!("{}: missing '{key}'", self.ctx))
    }

    fn num(&self, i: usize, key: &str, usual: f64) -> Result<f64, String> {
        self.get(i, key).map_or(Ok(usual), |v| v.as_num(self.ctx))
    }

    fn opt(&self, key: &str) -> Result<Option<f64>, String> {
        self.kw.get(key).map(|v| v.as_num(self.ctx)).transpose()
    }

    fn count(&self, i: usize, key: &str, usual: f64) -> Result<usize, String> {
        whole_count_named(self.num(i, key, usual)?, key, self.ctx)
    }

    fn mat<'v>(&'v self, key: &str, usual: &'v str) -> Result<&'v str, String> {
        self.kw.get(key).map_or(Ok(usual), |v| v.as_str(self.ctx))
    }

    fn pair(&self, i: usize, key: &str) -> Result<[f64; 2], String> {
        crate::pipeline::point2(self.need(i, key)?, self.ctx).map(|(a, b)| [a, b])
    }

    /// `seed=`, mixed with `at=` so that equal pieces in two places differ.
    fn seed(&self) -> Result<u64, String> {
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
