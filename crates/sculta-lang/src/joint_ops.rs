//! `split(...)`, `snap_ball(...)`, `snap_socket(...)` and `snap_test(...)`; see [`sculta_core::joints`].

use crate::kit_ops::Args;
use crate::pipeline::Val;
use sculta_core::joints::{self, Snap, SplitOpts};
use sculta_core::{PolyMesh, Scene};
use std::collections::HashMap;

pub(crate) const CALLS: [&str; 3] = ["snap_ball", "snap_socket", "snap_test"];

/// Make one of [`CALLS`].
#[inline(never)]
pub(crate) fn make(name: &str, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str, op_id: u32) -> Result<PolyMesh, String> {
    // Clearance and lip are cut into the socket only, and slot into the ball only: elsewhere they would be ignored.
    let (unused, home): (&[&str], &str) = match name {
        "snap_ball" => (&["clearance", "lip"], "snap_socket"),
        "snap_socket" => (&["slot"], "snap_ball"),
        _ => (&[], ""),
    };
    if let Some(key) = unused.iter().find(|k| kw.contains_key(**k)) {
        return Err(format!("{ctx}: {key}= does not change {name}; set it on {home}"));
    }
    let a = Args { pos, kw, ctx };
    let r = a.need(0, "r")?.as_num(ctx)?;
    let usual = Snap::new(r);
    let snap = Snap {
        r,
        neck: a.num(1, "neck", usual.neck)?,
        neck_r: a.num(usize::MAX, "neck_r", usual.neck_r)?,
        slot: a.num(usize::MAX, "slot", usual.slot)?,
        clearance: a.num(usize::MAX, "clearance", usual.clearance)?,
        lip: a.num(usize::MAX, "lip", usual.lip)?,
    };
    match name {
        "snap_ball" => joints::snap_ball(&snap, op_id),
        "snap_socket" => joints::snap_socket(&snap, op_id),
        _ => joints::snap_test(&snap, a.num(usize::MAX, "step", 0.5 * snap.clearance)?, op_id),
    }
    .map_err(|e| format!("{ctx}: {e}"))
}

/// `split("part", axis=z, at=, pins=2, ...)`: replaces the part with `part_a` and `part_b`.
pub(crate) fn split(scene: &mut Scene, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
    let a = Args { pos, kw, ctx };
    let source = a.need(0, "part")?;
    let (mesh, named) = match source {
        Val::Str(name) => (scene.get_part(name).map(|m| (**m).clone()).map_err(|e| format!("{ctx}: {e}"))?, Some(name.clone())),
        other => (other.as_mesh(ctx)?, None),
    };
    let base = match (kw.get("name"), &named) {
        (Some(v), _) => v.as_str(ctx)?.to_string(),
        (None, Some(name)) => name.clone(),
        (None, None) => return Err(format!("{ctx}: split(mesh, name=\"body\") needs name= when given a mesh")),
    };
    let axis = match crate::pipeline::axis_letter(a.get(1, "axis"), ctx)? {
        'x' => 0,
        'y' => 1,
        _ => 2,
    };
    let opts = SplitOpts {
        axis,
        at: a.opt("at")?,
        pins: a.count(usize::MAX, "pins", 2.0)?,
        pin_r: a.opt("pin_r")?,
        pin_h: a.opt("pin_h")?,
        clearance: a.opt("clearance")?,
        wall: a.opt("wall")?,
    };
    let op_id = scene.next_op();
    let halves = joints::split(&mesh, &opts, op_id).map_err(|e| format!("{ctx}: {e}"))?;
    for (side, half) in [("a", halves.low), ("b", halves.high)] {
        scene.set_part(format!("{base}_{side}"), half).map_err(|e| format!("{ctx}: {e}"))?;
    }
    if let Some(name) = named {
        scene.remove_part(&name).map_err(|e| format!("{ctx}: {e}"))?;
    }
    Ok(())
}

/// Warn when a cut has just left a socket with a wall too thin to hold the ball.
pub(crate) fn check_socket_wall(scene: &mut Scene, mesh: &PolyMesh, ctx: &str) {
    let sockets = mesh.faces.iter().enumerate().filter(|(_, f)| f.has_tag(joints::SOCKET_TAG));
    let mut size = sculta_core::math::Aabb::empty();
    for (_, f) in sockets {
        f.verts.iter().for_each(|&v| size.include(mesh.verts[v]));
    }
    if !size.is_valid() {
        return;
    }
    let s = size.size();
    let limit = 0.12 * s.x.min(s.y).min(s.z);
    if let Some((wall, at)) = joints::thin_socket_wall(mesh, limit) {
        scene.push_warning(format!(
            "{ctx}: the wall around a snap socket is only {wall:.3} thick near ({:.3}, {:.3}, {:.3}); it may crack when the ball goes in (aim for {limit:.3} or more)",
            at.x, at.y, at.z
        ));
    }
}
