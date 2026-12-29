//! `acanthus`, `volute`, `rosette`, `egg_dart` and `beading`; see [`sculta_core::ornament`].

use crate::kit_ops::Args;
use crate::pipeline::Val;
use sculta_core::ornament::{self, Acanthus, Volute};
use sculta_core::PolyMesh;
use std::collections::HashMap;

pub(crate) const CALLS: [&str; 5] = ["acanthus", "volute", "rosette", "egg_dart", "beading"];
const NAMED: usize = usize::MAX;

/// Make one of [`CALLS`].
#[inline(never)]
pub(crate) fn make(name: &str, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str, op_id: u32) -> Result<PolyMesh, String> {
    let a = Args { pos, kw, ctx };
    match name {
        "acanthus" => {
            let length = a.need(0, "length")?.as_num(ctx)?;
            let width = a.num(1, "width", 0.6 * length)?;
            ornament::acanthus(
                &Acanthus {
                    length,
                    width,
                    lobes: a.count(NAMED, "lobes", 4.0)?,
                    fingers: a.count(NAMED, "fingers", 5.0)?,
                    curl: a.num(NAMED, "curl", 150.0)?,
                    thick: a.num(NAMED, "thick", 0.032 * length.min(1.7 * width))?,
                },
                op_id,
            )
        }
        "volute" => {
            let r = a.need(0, "r")?.as_num(ctx)?;
            ornament::volute(
                &Volute { r, turns: a.num(1, "turns", 2.5)?, width: a.opt("width")?, depth: a.num(NAMED, "depth", 0.3 * r)?, stem: a.num(NAMED, "stem", r)? },
                op_id,
            )
        }
        "rosette" => {
            let r = a.num(1, "r", 1.0)?;
            ornament::rosette(a.count(0, "petals", 6.0)?, r, a.num(2, "depth", 0.4 * r)?, op_id)
        }
        "egg_dart" => {
            let width = a.need(1, "width")?.as_num(ctx)?;
            ornament::egg_dart(a.count(0, "n", 1.0)?, width, a.num(2, "height", 1.2 * width)?, a.num(3, "depth", 0.4 * width)?, op_id)
        }
        _ => ornament::beading(a.count(0, "n", 1.0)?, a.need(1, "r")?.as_num(ctx)?, a.count(NAMED, "reels", 2.0)?, op_id),
    }
    .map_err(|e| format!("{ctx}: {e}"))
}
