//! sculta-lang: Parsers and transactional evaluators for Sculta's modeling languages.
//!
//! - `pipeline` (`Sculta-Pipe`, default): Declarative pipe notation
//!   (`name = prim(...) | op(...)`) with named keyword arguments and semantic selectors.
//! - `compact` (`Sculta-DSL`): Positional line-oriented notation
//!   (`new f box 4 2 .4` / `sub f cyl .5 1 @ ...`).

mod bare_expr;
pub mod compact;
mod fit_ops;
mod joint_ops;
mod kit_ops;
mod ornament_ops;
mod pipe_expr;
pub mod pipeline;
mod repair;

use sculta_core::{Observation, Scene, SceneError};
use std::fmt;
use std::time::Instant;

/// Typed error returned by `eval_script_typed`, eliminating string-sniffing at CLI/server boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LangError {
    InvariantViolation {
        context: String,
        part: String,
        reason: String,
    },
    Message(String),
}

impl LangError {
    pub fn from_scene(context: impl Into<String>, err: SceneError) -> Self {
        let context = context.into();
        match err {
            SceneError::InvariantViolation { part, reason } => Self::InvariantViolation {
                context,
                part,
                reason,
            },
            other => Self::Message(format!("{context}: {other}")),
        }
    }

    pub fn is_invariant_violation(&self) -> bool {
        matches!(self, Self::InvariantViolation { .. })
    }
}

impl fmt::Display for LangError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvariantViolation {
                context,
                part,
                reason,
            } => write!(
                f,
                "{context}: invariant violation on '{part}': {reason} (auto-rolled back)"
            ),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for LangError {}

impl From<String> for LangError {
    fn from(s: String) -> Self {
        Self::Message(s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Pipe,
    Compact,
}

impl Dialect {
    pub fn parse_name(s: &str) -> Result<Self, String> {
        match s.to_lowercase().as_str() {
            "pipe" | "sculta-pipe" | "a" | "default" => Ok(Self::Pipe),
            "compact" | "dsl" | "sculta-dsl" | "b" => Ok(Self::Compact),
            _ => Err(format!("unknown dialect '{s}' (use 'pipe' or 'compact')")),
        }
    }
}

/// Evaluate a script in the chosen dialect against a Scene, returning a compact Observation.
/// On any error, the Scene is automatically rolled back to its pre-eval state (transactional!).
pub fn eval_script(scene: &mut Scene, dialect: Dialect, src: &str) -> Result<Observation, String> {
    eval_script_typed(scene, dialect, src).map_err(|e| e.to_string())
}

/// Typed variant of [`eval_script`] returning [`LangError`] so callers can distinguish
/// strict invariant violations without substring sniffing.
pub fn eval_script_typed(
    scene: &mut Scene,
    dialect: Dialect,
    src: &str,
) -> Result<Observation, LangError> {
    eval_script_with_unit_typed(scene, dialect, src, None)
}

/// Apply an optional starting unit inside the same undo/rollback boundary as the script.
pub fn eval_script_with_unit(
    scene: &mut Scene,
    dialect: Dialect,
    src: &str,
    unit: Option<sculta_core::Unit>,
) -> Result<Observation, String> {
    eval_script_with_unit_typed(scene, dialect, src, unit).map_err(|e| e.to_string())
}

/// Typed variant of [`eval_script_with_unit`] using `Scene::with_transaction`.
///
/// When a Sculta-Pipe script fails, the error gains a verified `; fix: <corrected line>`
/// (see `repair`). Scripts that evaluate today are unaffected: repair runs only on failure.
pub fn eval_script_with_unit_typed(
    scene: &mut Scene,
    dialect: Dialect,
    src: &str,
    unit: Option<sculta_core::Unit>,
) -> Result<Observation, LangError> {
    // Ignore a single UTF-8 BOM at the start of either dialect.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    match eval_script_core(scene, dialect, src, unit, None) {
        Err(LangError::Message(msg)) if dialect == Dialect::Pipe => {
            // The failed transaction already rolled `scene` back to its pre-eval state.
            // Fixes are tried on a copy that cannot read files, so a hint never shows
            // anything about a file that the failing script had not reached.
            let mut base = scene.clone();
            base.allow_fs_import = false;
            #[cfg(not(target_arch = "wasm32"))]
            let until = Some(Instant::now() + REPAIR_TIME_BUDGET);
            #[cfg(target_arch = "wasm32")]
            let until = None;
            Err(LangError::Message(repair::annotate(src, msg, |patched| {
                let mut scratch = base.clone();
                let tried = eval_script_core(&mut scratch, dialect, patched, unit, until);
                tried.map(|_| ()).map_err(|e| {
                    let e = e.to_string();
                    // Only the copy is kept from reading files: that is not the script's error.
                    match repair::error_line(&e) {
                        Some(n) if scene.allow_fs_import && e.contains("filesystem import disabled") => {
                            format!("line {n}: {}", repair::STOPPED)
                        }
                        _ => e,
                    }
                })
            })))
        }
        other => other,
    }
}

/// Wall-clock cap on verifying fixes for one failed eval, checked before every statement.
#[cfg(not(target_arch = "wasm32"))]
const REPAIR_TIME_BUDGET: std::time::Duration = std::time::Duration::from_millis(400);

/// `until`: when to give up, for trying out a fix.
fn eval_script_core(
    scene: &mut Scene,
    dialect: Dialect,
    src: &str,
    unit: Option<sculta_core::Unit>,
    until: Option<Instant>,
) -> Result<Observation, LangError> {
    #[cfg(not(target_arch = "wasm32"))]
    let t0 = Instant::now();
    let prev = scene.invariants_map();
    scene.with_transaction(|sc| {
        if let Some(unit) = unit {
            sc.unit = unit;
        }
        sc.require_unperturbed_session()
            .map_err(|e| LangError::from_scene("eval", e))?;
        sc.take_notes();
        sc.take_warnings();
        let (_, events) = sculta_core::boolean::with_tool_nudge_report(|| match dialect {
            Dialect::Pipe => pipeline::eval_pipe_inner(sc, src, until),
            Dialect::Compact => compact::eval_compact_inner(sc, src).map_err(|e| {
                if is_invariant_violation_err(&e) {
                    LangError::InvariantViolation {
                        context: String::new(),
                        part: String::new(),
                        reason: e,
                    }
                } else {
                    LangError::Message(e)
                }
            }),
        })?;
        sc.accept_boolean_nudges("eval: nested Boolean", "scene", &events)
            .map_err(|e| LangError::from_scene("eval", e))?;
        Ok::<(), LangError>(())
    })?;
    #[cfg(not(target_arch = "wasm32"))]
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    #[cfg(target_arch = "wasm32")]
    let ms = 0.0;
    let obs = scene.observe(ms, Some(&prev));
    scene.take_notes();
    scene.take_warnings();
    Ok(obs)
}

/// Returns true when an `eval_script` error string originated from a strict manifold/invariant
/// violation (`SceneError::InvariantViolation`), so CLIs can exit with the documented code `3`.
pub fn is_invariant_violation_err(err: &str) -> bool {
    err.contains("invariant violation on '")
}

/// Formal GBNF grammar for zero-syntax-error constrained decoding (llama.cpp / XGrammar / vLLM).
pub const SPEC_PIPE_GBNF: &str = include_str!("../../../grammar/sculta_pipe.gbnf");

/// Concise reference for Sculta-Pipe (~485 o200k tokens).
/// Keeps core MCP tool schemas strictly under 800 tokens; advanced topics load on demand via `spec_topic`.
pub const SPEC_PIPE: &str = r#"Sculta-Pipe (Z-up, watertight, default m; scalars persist):
# starts a comment. // is floor division.
name = expr | op (multi-line |; _tmp local; del("name"); def f(a=1)=expr; [e for i in range(n)], [e for i in xs], [e for (x,z) in pairs], [e for i in a for j in b] (a mesh list pipes as its union; [..]+[..]; add/cut/union([..])); len(list or string), sum(numbers); math +-*/ // % sqrt sin cos tan asin acos atan atan2 abs pi; + joins strings and numbers ("tile_"+i); last exports; pass --scene (CLI) or scene=true (MCP) to export/render ALL parts).
Prims (at=(x,y,z)|[...], z0=Z, rot=(rx,ry,rz)):
box(sx,sy,sz) cyl(r,h,segs=32,axis=z) [6:k*60deg] cone(r0,r1,h,segs=32) sphere(r,segs=32,rings=) icosphere(r,subdiv=1) torus(R,r,segs=32,rings=) pipe(ro,ri,h)
revolve([(r,z),...],segs=32) extrude2d([(x,y),...],z0,z1,holes=) loft([(z,[(x,y),...]),...],t=0) sheet([[(x,y,z),...],...],t=0.02,closed=false) mesh(points=,faces=) gear(z,m=,h=,bore=)
arc_tube(center=,rx=,rz=,start=-90,end=90,r=) terrain(size,cells,noise=) tube([(x,y,z),...],r=,overlap=false) thread(r0,r1,pitch,turns) text3d("T",height=,depth=)
Ops (| or op(m,...); add/cut take at=; cut(b, k=0.05) rounds the hollow's rim but rebuilds the whole part, see `spec --topic character`):
add(b,at=) cut(b,at=) intersect(b) mirror(x|y|z) array(n,step) radial(n,r=,axis=z) shell(t,open_top=true) subsurf(levels=1,crease=false)
bevel(edges,w,segs=1) [vertical|top_rim|bottom_rim|outer_rim|sharp|seam|between(a,b)|all] extrude(faces,d,along=normals?) inset(faces,amt,depth=0) [top|bottom|sides|all]
move(x,y,z) rot(rx,ry,rz) scale(sx,sy,sz) align(x|y|z,min|center|max,val) on(base) align_z0(z)
mat(name,color=(r,g,b[,a]),metallic=0,roughness=0.5,alpha=1,emissive=(r,g,b),transmission=0,double_sided=false,texture="wood|dir|x.png|x.tcgraph",tile=1) color(r,g,b[,a]) smooth(angle=35) flat() group(path) inst(p,at=,rot=,group=) units("mm") [m|cm|mm|um|in|ft] clearance(a,b) section(part,z) features(part)
Topics (inspect): deform(solidify,deform,wrap) curves(bezier,nurbs,sweep) uv(unwrap,tangents,decimate,vcolor) remesh(remesh,bisect,load) scene(group,inst,decal_anchor) character(blend,offset,paint) terrain(flatten,raise,ground_z) textures layers"#;

/// Compact 1-line usage signature for progressive-topic ops, attached inline on errors to save an `inspect(topic=...)` turn.
pub fn op_usage_hint(name: &str) -> Option<&'static str> {
    match name {
        "solidify" => Some("solidify(t, offset=-1.0, open_top=false)"),
        "deform" => Some("deform(\"bend\"|\"twist\"|\"taper\", axis=x|y|z, angle=45, factor=0.5, subdivs=0) | deform(\"curve\", path=[(x,y,z),...], axis=x|y|z) | deform(\"lattice\", corners=[8 pts]) | deform(\"noise\", amount=0.2, scale=1, octaves=4, seed=0)"),
        "bezier" => Some("bezier([(x,y,z),...], segs=24)"),
        "nurbs" | "bspline" => Some("nurbs([(x,y,z),...], degree=3, segs=32, weights=)"),
        "wrap" => Some("wrap(r) | wrap(profile=[(r,z),...], segs=96): model it flat facing the front (X around, Z along, -Y out), then wrap around the Z axis"),
        "sweep" => Some("sweep(profile2d, path3d, scale_end=1.0 | scale=[s | (width, thickness), ...], up=(x,y,z), twist=0.0, closed=false)"),
        "unwrap" | "uv" => Some("unwrap(angle=45, margin=0.01)"),
        "tangents" => Some("tangents(mode=\"mikk\"|\"radial\", origin=(x,y,z), axis=z)"),
        "decal_anchor" | "anchor" => Some("decal_anchor(name, size=(w,h[,d]), at=(x,y,z), normal=(0,0,1), up=(0,1,0), mode=)"),
        "vcolor" | "bake_color" => Some("vcolor(color=(r,g,b), low=, high=, axis=z, sun=(x,y,z), shadow=, ambient=0.35, steps=0, ao=0, faces=, multiply=false); as a brush: vcolor(color=, at=(x,y,z)|[...], radius=, strength=1, hardness=0, flat=false, mirror=false)"),
        "weight" => Some("weight(\"part\", \"Bone\", (x,y,z)|[...], radius, strength=1, hardness=0, mode=\"add\"|\"erase\"|\"smooth\", mirror=false)"),
        "animal_rig" => Some("animal_rig(spine=[hips, ..., neck base], head=[joint, nose], front=[blade, shoulder, elbow, wrist, ball, toe], back=[hip, knee, hock, ball, toe], tail=[...], neck=, jaw=, ear=, wing=, fin=, dorsal=): the left side only"),
        "decimate" | "lod" => Some("decimate(ratio=0.5, faces=, borders=false)"),
        "hull" => Some("hull()"),
        "collider" => Some("collider(part_or_mesh, n=4, name=)"),
        "fits" => Some("fits([\"head_1\", \"head_2\"], [\"body_*\"], min=0): every part of one list against every part of the others; fails when a pair overlaps or is closer than min"),
        "split" => Some("split(\"part\", axis=z, at=, pins=2, pin_r=, pin_h=, clearance=, wall=, name=): two halves part_a (pins) and part_b (holes)"),
        "snap_ball" => Some("snap_ball(r, neck=1.6*r, neck_r=0.7*r, slot=0.4*r): the ball stands on z=0, pointing +z"),
        "snap_socket" => Some("snap_socket(r, neck=1.6*r, clearance=0.04*r, lip=0.09*r): cut it from the other part, at the same place and turn as the ball"),
        "snap_test" => Some("snap_test(r, step=0.02*r, ...): one ball and three sockets to print first"),
        "acanthus" => Some("acanthus(length, width=0.6*length, lobes=4, fingers=5, curl=150, thick=)"),
        "volute" => Some("volute(r, turns=2.5, width=, depth=0.3*r, stem=r)"),
        "rosette" => Some("rosette(petals=6, r=1, depth=0.4*r)"),
        "egg_dart" => Some("egg_dart(n, width, height=1.2*width, depth=0.4*width)"),
        "beading" => Some("beading(n, r, reels=2)"),
        "fracture" => Some("fracture(part_or_mesh, n=8, seed=0, name=, inner=(r,g,b), inner_roughness=0.95, at=(x,y,z), grain=(0,0,1), stretch=1, pattern=\"voronoi\"|\"radial\")"),
        "remesh" => Some("remesh(voxel_size=0.0)"),
        "bisect" => Some("bisect(normal=(0,0,1), offset=0.0, clear_inner=false)"),
        "load_scene" => Some("load_scene(\"path.glb\", yup=, frames=)"),
        "retarget" => Some("retarget(\"Walk\", from=\"mocap.glb\", name=, map=[(\"Hips\", \"pelvis\")], feet=true, hands=[(\"RightHand\", \"Grip\")])"),
        "load_rig" => Some("load_rig(\"path.glb\", parts=true)"),
        "load_solid" => Some("load_solid(\"path.glb\", yup=)"),
        "load" | "import" => Some("load(\"path.glb|obj|stl\", yup=)"),
        "group" => Some("group(\"parent/child\") or group(\"parent/child\", [\"a\", \"b\"])"),
        "blend" => Some("blend([a, b, ...], k=0.05, voxel_size=) | a | blend(b_or_list, k=, voxel_size=); k=[k0, k1, ...]: one width per mesh"),
        "offset" => Some("offset(d, clip=mesh, round=0, voxel_size=)"),
        "paint" => Some("paint(\"dot|oval|ring|stroke|arc|polygon\", at=(x,y,z)|[...], dir=(0,1,0), size=d|(w,h), width=, points=[(u,v),...], mat=\"name\", color=(r,g,b), up=(0,0,1), rot=0, depth=0)"),
        "layer" => Some("layer(name, color=(r,g,b), metallic=0, roughness=0.5, opacity=1, texture=, tile=, atlas=1024, mat=)"),
        "mask" => Some("mask(name, invert=false, amount=1, scale=1, seed=0)"),
        "decal" => Some("decal(\"logo.png\", at=(x,y,z), dir=(0,1,0), up=(0,0,1), rot=0, size=d|(w,h), depth=, anchor=, atlas=)"),
        "lettering" => Some("lettering(\"TEXT\", at=(x,y,z), dir=(0,1,0), up=(0,0,1), rot=0, size=0.1, font=, color=(r,g,b), atlas=)"),
        "line" => Some("line([(x,y,z),...], width=0.01, smooth=false, color=(r,g,b), atlas=)"),
        "style" => Some("style(\"village\") or style(\"mine.json\")"),
        "chunk" => Some("chunk((w,d,h), mat=\"stone\", at=, rot=, taper=, wobble=, chamfer=, chips=, seed=0)"),
        "slab" => Some("slab([(x,z),...], thick, holes=[[(x,z),...]], chamfer=, mat=\"wood\", at=, rot=)"),
        "limb" => Some("limb([(x,y,z,half_width,half_depth,boxy=0.3),...], sides=8, mat=\"skin\" or one per stretch)"),
        "patch" => Some("patch((width,height), points=9, shape=\"splash|skirt\", mat=\"mud\", at=, rot=, seed=0)"),
        "arch" => Some("arch((width,height), depth=0.35, n=9, mat=\"stone\", at=, rot=, seed=0)"),
        "window" => Some("window((width,height), shutters=false, mat=\"wood\", pane=\"glass_dark\", shutter=\"wood_dark\", at=, rot=, seed=0)"),
        "door" => Some("door((width,height), round=false, mat=\"wood_dark\", frame=\"wood\", metal=\"iron\", at=, rot=, seed=0)"),
        "stairs" => Some("stairs((width,depth,height), n=5, mat=\"stone_warm\", at=, rot=, seed=0)"),
        "wheel" => Some("wheel(r, width=, spokes=8, mat=\"wood_dark\", spoke=\"wood\", hub=\"iron\", at=, rot=, seed=0)"),
        "fence" => Some("fence((length,height), mat=\"wood_dark\", rail=\"wood\", at=, rot=, seed=0)"),
        "cloth" => Some("cloth((across,deep), sag=, hem=0, stripes=1, mat=\"cloth\", stripe=\"plaster\", at=, rot=, seed=0)"),
        "turned" => Some("turned([(radius,z),...], sides=10, mat=\"stone_warm\", at=, rot=, seed=0)"),
        "timber" => Some("timber((x,y,z), (x,y,z), thick=0.15, mat=\"wood\", seed=0)"),
        "boards" => Some("boards((width,thickness,height), n=4, mat=\"wood_dark\", at=, rot=, seed=0)"),
        "cobbles" => Some("cobbles((width,height), n=5, mat=\"stone_warm\", at=, rot=, seed=0)"),
        "gable_roof" => Some("gable_roof((across,along), rise, over=0.35, rows=5, mat=\"roof\", under=\"roof_under\", trim=\"wood\", at=, rot=, seed=0)"),
        "foliage" => Some("foliage(r, squash=0.85, mat=\"leaf\", at=, seed=0)"),
        "kit" => Some("kit([piece, ...], shade=true)"),
        "settle" => Some("settle(sag=0, flare=0, spread=0, lean=0, eave=)"),
        "inst" | "instance" => Some("inst(proto, at=[(x,y,z),...], rot=[(rx,ry,rz),...], scale=, group=, name=)"),
        _ => None,
    }
}

/// Progressive on-demand domain specs (loaded only when requested).
pub fn spec_topic(topic: &str) -> Result<&'static str, String> {
    match topic.trim().to_lowercase().as_str() {
        "lowpoly" | "style" | "stylized" => Ok(
            "Sculta-Pipe // Chunky Low-Poly Models (Z-up, metres, front faces -Y):\n\
             - `style(\"village\")` (crooked, storybook) or `style(\"modern\")` (straighter) first, or your own `style(\"mine.json\")`: chamfer sizes, palette, unevenness and triangle budgets for the whole set. With a style, `mat(\"wood\")` takes its colour and `lint` checks parts against it\n\
             - Pieces: `chunk((w,d,h), mat=, taper=, at=, rot=)` block; `timber(a, b, thick=0.15)` beam, thicker at `a`; `boards((w,t,h), n=4)` door or fence, foot at z=0; `cobbles((w,h), n=5)` stones in a wall facing -Y; `gable_roof((across,along), rise, over=0.35, rows=5, trim=)` ridge along Y, eaves at z=0; `foliage(r)`; `turned([(radius,z),...], sides=10)` pots, barrels, domes\n\
             - `slab([(x,z),...], thick, holes=[...])` cuts a flat shape from its side outline, edges chamfered: blades, guns, signs, brackets, chair sides\n\
             - Ready-made, facing -Y: `door((w,h))` foot at z=0, `window((w,h), shutters=true)` middle at z=0, wall face at y=0 for both; `arch((w,h), depth)`; `stairs((w,d,h), n=5)` rising to +Y; `fence((length,h))`; `wheel(r)` axle along Y; `cloth((w,d), sag=, hem=, stripes=)`\n\
             - `patch((w,h), mat=\"mud\", shape=\"splash\"|\"skirt\")` hard-edged patch of another colour on a wall facing -Y: peeling plaster, moss, mud along the foot\n\
             - Moving parts: one named `kit` each, with `| pivot((x,y,z))` at its hinge. `sculta-gamedev compile --lowpoly` keeps them apart\n\
             - `kit([a, b, ...])` joins pieces as they are and shades them; never `add` or `union` them. Pieces should pass into each other\n\
             - `| settle(sag=0.15, flare=0.12, spread=0.05, lean=0.04, eave=2.2)` last: bends the whole building, so the parts follow one shape\n\
             - Everything needs a holder and a job. A piece that touches nothing (STYLE_FLOATING) or hangs by a corner (STYLE_BARELY_HELD) is reported with its place, and `compile --lowpoly` refuses it: sink it into what carries it. For each piece, know what holds it up and what it is for: hinges on the post side, beams ending on posts, shutters on the frame, wear only where weather or hands reach\n\
             - People: `limb([(x,y,z,half_width,half_depth,boxy),...], sides=8, mat=)` for trunk, head, arms, legs; `union` them into one skin, then `kit`. Start from examples/lowpoly/man.sculta or woman.sculta. A hand bone must reach the fingertips\n\
             - Animals: `style(\"animals\")`, the same `limb` skins, then `animal_rig(...)`. Start from examples/lowpoly/dog.sculta, bird.sculta or fish.sculta; topic `animal`\n\
             - Markings: `| mat(\"black\", at=(x,y,z)|[...], radius=, mirror=true)` recolours whole facets with a palette colour. Paint a piece before `union`, while both halves have the same facets\n\
             - Name pieces with `_`. Keep walls plain and put detail at doors, corners and roof edges. One big idea per model (a huge roof, a tiny door). Same `seed=` gives the same piece; a new one, another\n\
             - Look: `sculta shot` with `\"style\": \"lowpoly\"`, and `sculta lineup a.glb b.glb -o set.png` to compare a set. Game file: `sculta-gamedev compile x.sculta --lowpoly`"
        ),
        "ps1" | "psx" | "retro" => Ok(
            "Sculta-Pipe // Models for a PS1 look (Z-up, metres):\n\
             - Shape: few, big faces. `segs=6` to 8 on `cyl`, `sphere(r, segs=8, rings=5)`, `flat()` for hard facets; put the detail in the texture. A prop is 50 to 300 triangles, a figure 500 to 800\n\
             - Floors and walls: textures warp across big faces, so split those into cells of about a metre, e.g. `terrain(size=(8,8), cells=(8,8))` for a floor\n\
             - Surface: `mat(\"crate\", texture=\"wood\", style=\"retro\")` is 64 pixels in 16 colours, unfiltered; `texture_size=32` is coarser. For your own image use `texture=\"x.png\"`; `compile --ps1` shrinks it\n\
             - Shade baked into corners: `vcolor(color=, at=, radius=)`, or `compile --bake-ao`\n\
             - Characters: `sculta eval --rigged --game-ready --atlas-size 256`; the atlas stays unfiltered if every image in it is\n\
             - Look: `\"style\": \"ps1\"` in a shot, with `\"ps1\": {\"lighting\": \"vertex\"}` for light per corner; `sculta lineup a.glb b.glb --ps1 -o set.png` compares a set\n\
             - Game file: `sculta-gamedev compile x.sculta --out x.glb --ps1` (textures at most 256 px, 15-bit, unfiltered; no normal or roughness maps; one node per part; metres). `sculta-gamedev check x.sculta --ps1` holds it to 1000 triangles (`--max-tris`)\n\
             - Vertex jumping, texture warping and dither are drawn by the game's shader, not stored in the file"
        ),
        "terrain" => Ok(
            "Sculta-Pipe // Terrain (height field ground, Z-up):\n\
             - `terrain(size=(x,y), cells=(64,64), noise=[(frequency,height),...], ridged=false, seed=0, skirt=1)` — centred grid; each layer adds up to +-height; UVs in metres; skirt>0 closes it (walls + base that deep below the lowest point), skirt=0 is an open sheet\n\
             - `terrain(..., heightmap=\"h.png\", heights=(black,white))` — PNG (8/16 bit) or JPEG stretched over size, image top = +Y, noise adds to it; native CLI only, not WASM\n\
             - `terrain(..., anchor=(x,y), reach=min(size)/10)` — same cell count, finest at anchor (e.g. under the camera); cells are twice as wide `reach` away\n\
             - `flatten(path=[(x,y),...], width, z, falloff=width)` — exactly z within width/2 of the path, easing back over falloff (the level part reaches one grid cell further)\n\
             - `raise(at=(x,y), radius, height)` / `dig(at=(x,y), radius, depth)` — smooth mound or hollow\n\
             - `ground_color(low=, high=, steep=, slope=(25,40))` — COLOR_0 by height, turning to `steep` between the slope angles (degrees); multiplies the material colour; apply after shaping\n\
             - `ground_z(ground, x, y)` — surface height, to stand props on it: `inst(tree, at=[(x,y,ground_z(ground,x,y)) for (x,y) in spots])`"
        ),
        "textures" | "texture" => Ok(
            "Sculta-Pipe // Repeating PBR textures on parts:\n\
             - `mat(\"crate\", texture=\"wood\")` — a built-in surface: wood, stone, brick, metal, paint, rust, leather, cloth, concrete, ground. No `unwrap` needed\n\
             - `color=(r,g,b)` sets the surface's main colour (paint, brick, cloth; joints and chips keep theirs), `seed=2` another one of the same kind, `tile=1.5` the width of one repeat in scene units (default: life size), `roughness=0.7` scales the shine\n\
             - `style=\"retro\"` — colours only, 64 pixels wide in 16 colours, unfiltered; `texture_size=32` for coarser\n\
             - `texture=\"x.tcgraph\"` (your own recipe), a folder with `*basecolor.png`, `*normal.png`, `*orm.png`, or one PNG/JPEG; `./wood` names a folder called wood\n\
             - `texture_size=512` — pixels across; smaller files at 256\n\
             - Faces that have UVs keep them unless `tile=` is given. Put `mat()` after `cut()`: cut walls take the cutter's material. Round sides: `uv_project(project=\"cylinder\")` first\n\
             - Parts share images in one GLB; `--external-textures` shares them between GLBs. `sculta render` shows only the plain colour: check with `sculta shot` on the GLB\n\
             - Paint, wear and dirt on top: topic `layers`\n\
             - Native builds only, except images attached as assets"
        ),
        "layers" | "layer" | "mask" | "masks" => Ok(
            "Sculta-Pipe // Materials in layers, baked into one texture:\n\
             - `crate = box(1) | bevel(all, 0.03) | unwrap() | layer(\"steel\") | layer(\"paint\", color=(0.55,0.08,0.05), roughness=0.45) | mask(\"edge_wear\", invert=true) | layer(\"dirt\", color=(0.12,0.09,0.06), roughness=0.9) | mask(\"dirt_cavities\")`\n\
             - `layer(name, color=, metallic=0, roughness=0.5, opacity=1, texture=, tile=, atlas=1024, mat=)` lies over the part's material and the layers before it. Known without a colour: steel, iron, copper, brass, gold_polished, chrome, rust, wood_oak, marble, rubber, plastic_matte, snow, moss, ... (an unknown name lists all); `texture=\"rust\"` works as in mat()\n\
             - `mask(name, invert=false, amount=1, scale=1, seed=0)` shows the layer before it only there. Edges: edge_wear edge_chipped edges_soft edges_sharp edge_scratches. Hollows: dirt_cavities dust_cavities rust_cavities occluded. Facing up: dust_top snow_top moss_top sun_faded. Low down: ground_dirt moss_ground. Running down: rust_leaks water_stains dirt_streaks. Anywhere: paint_chips scratches grunge fingerprints. exposed, thin_areas\n\
             - Pictures, text and stripes in the texture, no new faces: `| decal(\"logo.png\", at=(0,-0.5,0), size=0.4)`, `| lettering(\"FRAGILE\", at=(0,-0.5,0.3), size=0.1, font=\"stencil.ttf\")` (size = height of a capital), `| line([(x,y,z),...], width=0.03, color=, smooth=true)`, `| paint(\"ring\", ..., texture=true)`. `dir=(0,1,0)` is the way you look at the surface: front; right side (-1,0,0), top (0,0,-1). A mask() after one wears it off\n\
             - The part needs `unwrap()`, after the last cut or add. Edges need a bevel or a sharp angle to wear\n\
             - Parts with the same mat() name and layers share one atlas; other names get their own. `atlas=512` for small props. Takes seconds a part\n\
             - Z is up. `sculta render` shows only a plain colour: check with `sculta shot` on the GLB. Native builds only"
        ),
        "deform" => Ok(
            "Sculta-Pipe // Deform & Solidify:\n\
             - `solidify(t, offset=-1.0, open_top=false)` — true vertex-normal offset shell (safe on concave/curved shapes)\n\
             - `deform(\"bend\"|\"twist\"|\"taper\", axis=x|y|z, angle=45, factor=0.5, subdivs=0)` — auto-subdivides & deforms\n\
             - `wrap(r=2)` / `wrap(profile=[(r,z),...], segs=96)` — lay a flat part around the Z axis: model it facing the front (X around, Z up the profile from its first point, -Y off the surface). The profile may curl past vertical, as a leaf tip does\n\
             - `deform(\"curve\", path=[(x,y,z),...], axis=x|y|z)` — parallel-transport curve warp (accepts `bezier()`/`nurbs()`)\n\
             - `deform(\"lattice\", corners=[8 Vec3 points in (x,y,z) bit order: 000,100,010,110,001,101,011,111])` — trilinear 3D FFD cage\n\
             - `deform(\"noise\", amount=0.2, scale=1, octaves=4, seed=0)` — push vertices along their normals by fractal noise (about +-amount; subdivide first for detail; stays watertight)"
        ),
        "curves" => Ok(
            "Sculta-Pipe // Curves & Sketch Holes:\n\
             - `bezier([(x,y,z),...], segs=24)` -> returns 3D path list for `tube()`, `sweep()`, `deform(\"curve\")`\n\
             - `nurbs([(x,y,z),...], degree=3, segs=32, weights=)` -> clamped Cox-de Boor NURBS 3D path\n\
             - `extrude2d(outer, z0, z1, holes=[[(x,y),...], ...])` -> watertight extrusion with inner holes (no booleans)\n\
             - `sweep(profile2d, path3d, scale_end=1.0, twist=0.0, closed=false)` -> tapered/twisted 3D rail sweep; `scale=[s or (width, thickness), ...]` along the path, `up=(x,y,z)` keeps the profile's +y side facing that way\n\
             - `tube([(x,y,z), ...], r=[r0, r1, ...])` tapers a round tube, one radius per point. `r=[(a0, b0), (a1, b1), ...]` makes an oval per point: `a` is the half-width sideways (across the path and `up`), `b` the half-height along `up=(x,y,z)` (default `up=(0,0,1)`, projected onto each section, so the oval's wide side stays where `up` puts it on a bent path). `up=` is only for oval sections; a closed tube takes one radius. Zero, negative or NaN radii, and an `up` parallel to the path, are errors."
        ),
        "uv" | "normals" => Ok(
            "Sculta-Pipe // Smooth Normals, Tangents & LSCM UVs:\n\
             - `smooth(angle=35, weighted=true)` / `flat()` — auto-smooth & area/angle-weighted normals in GLB\n\
             - Bare `smooth(50)` or bare `flat()` (no part) changes the default for every part that never calls `smooth()`/`flat()`\n\
             - `uv_project(rect=(u0,v0,u1,v1), faces=\"top\", project=\"planar\"|\"box\"|\"cylinder\"|\"sphere\", axis=\"z\", origin=(x,y,z), rotate=90, flip=\"u\", fit=\"keep\")` — put chosen faces in a chosen part of the texture ((0,0) bottom left); chain one per face group. Check with `--view uv`. `\"sphere\"` is equirectangular (use a 2:1 image): longitude across u, latitude down the image, front (-Y) at u=0.5, seam at the back, from the ball's centre or `origin=`; faces across the seam run past the rect.\n\
             - `unwrap(seams=[(x,y,z,nx,ny,nz), [(x,y,z),...], \"sharp:40\"], islands=[\"top\"])` — cut charts only where you say: planes, point lists that cut along the nearest edges and may stop partway, or edge selectors as in bevel (`\"sharp:40\"` creases, `\"between(tag:a,tag:b)\"`, `\"top_rim\"`); `islands=` cuts round a face selector\n\
             - `unwrap(angle=45, margin=0.01)` — pure-Rust LSCM conformal UV unwrap + MaxRects atlas pack into [0,1]^2 (auto-emits MikkTSpace glTF `TANGENT`)\n\
             - `tangents(mode=\"mikk\"|\"radial\", origin=, axis=)` — emit glTF `TANGENT` (`VEC4`); `\"radial\"` infers revolution axis for spun-metal anisotropy\n\
             - `vcolor(color=, low=, high=, axis=z, sun=, shadow=, ambient=0.35, steps=0, ao=0, faces=, multiply=false)` — bake per-corner vertex colors (gradients, directional/toon ramps, base/underside AO) exported as glTF 2.0 `COLOR_0`\n\
             - Paint with a brush: `vcolor(color=, at=(x,y,z)|[...], radius=, strength=1, hardness=0, flat=false, mirror=false)` over the colours already there; `flat=true` gives each face one colour, `mirror=true` paints both sides of x = 0. `mat(\"name\", at=, radius=, mirror=)` changes the material of whole faces instead\n\
             - `decimate(ratio=0.5, faces=, borders=false)` — Link-Condition QEM LOD reduction keeping WT=ok NM=0; `borders=true` first smooths the lines between materials, then keeps them in place (painted hair, boot tops)\n\
             - `collider(\"part\", n=4)` — convex decomposition of a concave part into up to n `part_i_convcolonly` hull parts (Godot imports each as a convex collision shape); axis-aligned cuts, hulls always cover the part\n\
             - `fracture(\"part\", n=8, seed=0, inner=(r,g,b), at=, grain=, stretch=)` — Voronoi-cut a closed part into watertight `part_frag{i}` chunks (group `part_frags`) for game destruction; cut faces tagged `inner` get their own material; `at` packs small chunks near an impact, `stretch` along `grain` makes splinters; `pattern=\"radial\"` breaks a pane like glass (spokes and rings around `at`); same seed, same chunks\n\
             - `hull()` — convex hull of a part (collision proxy). Godot imports `name_convcolonly` as a ConvexPolygonShape3D, `name_col` as a trimesh body: `crate_convcolonly = crate | hull()` with `--scene`"
        ),
        "remesh" => Ok(
            "Sculta-Pipe // Remesh, Bisect & Import:\n\
             - `retopo(faces=2000, iterations=6, crease=40, quads=false, loops=[(x,y,z,nx,ny,nz)], detail=[(x,y,z,radius,scale)], denoise=0, fill_holes=0, min_shell=0)` — rebuild to a triangle budget with even triangles on the original surface; sharp and material edges stay; UVs, vertex colours and requested loops are kept. Reports deviation. Scans: `denoise=3` removes noise that would read as sharp edges (also rounds real edges finer than the result), `fill_holes=64` closes holes of up to 64 edges, `min_shell=0.01` drops stray pieces under 1% of the largest area. `detail=[(0,0,1,0.1,0.5)]` gives edges half the normal length inside each sphere (radius above 0, scale 0.1 to 10), easing back to normal over one more radius; the total still meets `faces`.\n\
             - `remesh(voxel_size=0.0)` — Surface Nets voxel remesh (0 = auto diag/28; heals dirty/multi-shell meshes to watertight)\n\
             - `bisect(normal=(0,0,1), offset=0.0, clear_inner=false)` — plane cut with a planar cap unless an existing opening survives\n\
             - `load(\"path.glb|obj|stl\")` — import external 3D asset (or uploaded key in sculta-server)\n\
             - `features(part)` — compile & cache compact CAD facts (planes, bores/bosses, symmetry, wall thickness)"
        ),
        "scene" => Ok(
            "Sculta-Pipe // Multi-Object Scene Graph, Hierarchy & Instancing:\n\
             - `marker(\"hand_socket\", at=(x,y,z), rot=(rx,ry,rz))` — named empty node in `--scene` GLB (Godot `Node3D`: attach points, spawn points); rot is Euler degrees like `rot()`; `bone=\"RightHand\"` parents it to that bone in a `--rigged` GLB\n\
             - `part = expr | group(\"pavilion/drum\")` or `group(\"pavilion/drum\", [\"a\", \"b\"])` — build nested glTF parents. Both forms accept pivot=\"origin\" (default), \"base\", \"center\" or (x,y,z) in world units. Bounds include all descendants.\n\
             - `inst(proto, at=[(x,y,z),...], rot=[(rx,ry,rz),...], scale=..., group=\"pavilion/grille\", name=\"bar\")` — spawn lightweight instances sharing 1 `Arc<PolyMesh>` prototype (O(1) RAM, 1-line observe summary, shared glTF mesh).\n\
             - `part | decal_anchor(\"label\", size=(w,h[,d]), at=(x,y,z), normal=(0,0,1), up=(0,1,0), mode=\"foil_sticker\")` — attach an OBB decal projection frame (auto-transforms with part & exports in glTF `extras` / `asset.extras.sculta_decals`).\n\
             - For three instances, use `scale=[(sx,sy,sz)]` for a shared scale or `scale=[(s,s,s), ...]` for individual sizes. A flat triple of unequal numbers is ambiguous.\n\
             - Automatic O(V) GLB deduplication also collapses identical/translated/rotated/scaled parts into 1 shared glTF mesh automatically.\n\
             - Engine-ready GLB nodes: bare `pivot(\"base\"|\"center\"|\"origin\")` sets every part's origin (geometry is stored relative to it; world placement unchanged); per part `| pivot(\"base\")` or a hinge point `| pivot((x,y,z))` (set last). A scene that uses part pivots keeps one mesh per part (no deduplication).\n\
             - Pass `scene: true` to MCP `export` (or `--scene` in `sculta eval` / `sculta render` / `sculta draw`) to export ALL named parts & instances together (`.glb`/`.blend` hierarchy, `.obj` `o <name>` groups, multi-`<object>` `.3mf`, multi-solid `.step`, combined `.stl`, and full-scene `.png`/`.svg` previews). Without `--scene`, only the last-modified part exports.\n\
             - Prefix temporary/helper meshes with `_` (e.g. `_bar = ...`) so they stay local and do not appear in `scene.parts` or `scene: true` exports; remove an existing named part or instance set with `del(\"name\")`."
        ),
        "rig" | "pose" => Ok(
            "Sculta-Pipe // Rig, Pose & Clips (the default GLB stays the rest pose; skinned export is opt-in):\n\
             - `bone(\"Name\", \"Parent\", (hx,hy,hz), (tx,ty,tz))` — parent \"\" for the root; define parents first. Z-up model coordinates.\n\
             - `bind(\"part\", \"Bone\")` rigid, or `bind(\"part\", [\"A\",\"B\"])` smooth skin to the two nearest bones. Unbound parts stay fixed.\n\
             - `pose(\"name\", \"Bone\", (rx,ry,rz), ...)` — degrees, Euler XYZ like `rot()`, about the bone head on the model's own axes; a child follows its parent. A 6-tuple adds an (ox,oy,oz) offset.\n\
             - `key(\"clip\", t, \"Bone\", (rx,ry,rz), ...)` — one key per call; keys are linearly interpolated as written (no wrapping: 0 then 720 is two turns) and held outside the first/last key.\n\
             - `spin(\"clip\", \"Prop\", axis=y, rpm=600, duration=2.4, start=0, from=0)` — a steady spin as two keys; `turns=` instead of `rpm`, negative to reverse. `axis=(x,y,z)` turns about any direction through the bone's head (a key a degree, so use it for slanted shafts, not for a plain x/y/z).\n\
             - `reach(\"pose\", \"ElbowR\", (x,y,z), bend=(x,y,z))` / `reach_key(\"clip\", t, ...)` — IK: turns the bone and its parent (or `chain=N` bones) so its tail lands on the target (model coordinates); `bend` is where the elbow/knee points. Pose ancestors first; an unreachable target is an error. `reach_path(\"clip\", t0, t1, \"bone\", from, to, bend=, fps=30, lift=0)` walks that tail along the straight line from `from` to `to` over t0..t1, solving every frame against the parents as keyed then and writing `fps` keys a second (at most 1000; `lift` arches it up, for a swing). `twist=deg` turns the end bone about its own axis (palm, foot roll) without moving its tip. `aim=(x,y,z)` and `up=(x,y,z)` point the one child bone (a hand on 'ElbowR') along `aim` with its upper side (+Z at rest, -Y if the bone is vertical) toward `up`, both world directions.\n\
             - `shape(\"smile\", \"head\", variant)` — a morph target: `variant` is the part with moved vertices (same count and order: move, scale, rot, deform without subdivs). Or brush it: `shape(\"smile\", \"head\", at=(x,y,z) or [points], radius=, move=(dx,dy,dz), hardness=0)`; repeated brushes add up. Parts sharing a shape name move together. Define shapes after the part is finished.\n\
             - `key(\"clip\", t, \"smile\", 0.8)` — a number instead of angles keys a shape's weight; bones and shapes mix in one call. Exported by `--rigged`; `--pose` previews show bones only.\n\
             - `bone(..., orient=true)` — rigged export only: the joint rests with +Y from head to tail, for engine aim constraints (Godot `LookAtModifier3D.forward_axis`); the motion is unchanged. Not for loaded rigs.\n\
             - `limit(\"ElbowR\", min=(x,y,z), max=(x,y,z))` — Euler-degree bounds that `reach` clamps to (a limit wins over the target; check with `--pose`).\n\
             - `bind(part, bones, falloff=4, influences=2)` — higher falloff keeps vertices to one bone; up to 4 influences.\n\
             - `bind(part, \"all\", smooth=12)` — every bone defined so far, weights seeded on the nearest bone and smoothed over the surface (influences default 4). Best for one blended body; legs never borrow the other leg's bones.\n\
             - `bind(part, from=\"body\")` — a clothing shell takes the body's bones and, per vertex, the weights of the nearest point on the body's surface, so sleeves follow the arms and shorts the thighs.\n\
             - `weight(\"part\", \"Bone\", (x,y,z), radius, strength=1, hardness=0)` — sphere brush moving weight to a bone; several centres paint a stroke. `mode=\"erase\"` takes weight from the bone, `mode=\"smooth\"` evens out a joint (bone \"\"), `mirror=true` paints the other side's bone too (Left/Right, _l/_r). Brushes apply in order, over any bind.\n\
             - Weight painting, step by step: bind, then `sculta render --scene --pose weights` (a colour per bone, and a check that prints a ready `weight(...)` line for each fault), `--pose weights:LeftHand` (heat map of one bone), paint, look again, then look at a clip.\n\
             - `spring(\"Root\", \"End\", stiffness=, drag=, gravity=, end_length=)` marks a spring-bone chain for the game.\n\
             - Skinned GLB: `sculta eval --rigged --out model.glb script.sculta` (MCP `export` `rigged: true`; CLI `--game-ready` joins bound parts into one mesh, material and colour atlas; `--bone-names godot|unity|unreal|blender|mixamo|FILE.json` renames humanoid bones) writes skeleton, weights, one animation per clip, `model.glb.springs.json`, and per-bone capsule `model.glb.hitboxes.json` (Godot: `tools/lrd/hitboxes.gd`). `sculta-gamedev rigged x.sculta --out x.glb --tscn x.tscn` (MCP `gamedev_rigged`) adds a CharacterBody3D scene; `compile` drops the skeleton.\n\
             - CLI: `sculta render --pose NAME|FILE[,..] [--time T[,..] | --frames N] [--cols N] [--frame-to rest|union|x0,y0,z0,x1,y1,z1] [--view V | --camera FILE] [--rig rig.json] -o out.png script.sculta`; several poses/times make one contact sheet, framed on all cells together unless `--frame-to rest` (or a box) fixes the camera. MCP: `eval`/`export` `pose` + `frames` with a .png path.\n\
             - `--rig` takes the same JSON as tools/lrd/rig_model.py (bones, bind, anims) plus optional `poses`; `rest` is always a valid pose.\n\
             - Humanoids: do not key a walk by hand. `motion(\"walk\", \"kaykit/Walking_A\")` lays a ready-made clip on the rig; see `--topic motion`. Animals: `animal_rig(...)` and `motion(\"walk\", \"land/Walk\")`; see `--topic animal`."
        ),
        "motion" | "motions" | "animation" => {
            static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            Ok(TEXT.get_or_init(|| format!("{SPEC_MOTION}{}", sculta_core::motion::library_index())))
        }
        "animal" | "animals" | "creature" => {
            static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            Ok(TEXT.get_or_init(|| format!("{SPEC_ANIMAL}{}", sculta_core::rig::animal::index())))
        }
        "character" | "characters" | "soft" => Ok(
            "Sculta-Pipe // Soft Characters: Smooth Union, Painted Faces, Clothing Shells:\n\
             - `body = blend([head, torso, arm_l, ...], k=0.06, voxel_size=0.01)` (or `a | blend(b_or_list, k=)`; `k=[k0, k1, ...]` gives one width per mesh, where `k[i]` is the width where mesh `i` joins the ones before it, so `k[0]` has no effect) — smooth union: per-voxel signed distance to each closed input, combined with polynomial smooth-min, so every join is a fillet about `k` wide instead of a crease. Watertight. Each face keeps the material of the input it lies closest to, and material borders are split along the line where they meet, so a shirt-coloured torso and skin-coloured head stay two clean regions. Inputs are rebuilt from their mesh, so give spheres and tubes 64+ segments or their facets show. ~0.5-5 s for a 10-20 primitive figure at voxel 0.01; voxel_size defaults to min(size/100, k/2).\n\
             - `shirt = body | offset(0.015, clip=box(...), round=0.01)` — grow a surface along its normals (the iso-surface at distance d; negative shrinks). `clip=` keeps only what lies inside a closed mesh (or a list, unioned) and `round=` rounds that cut into a soft hem. Use `clip=box(...) | cut(sphere(...))` to keep a collar clear of the head.\n\
             - `| paint(\"dot\", at=(x,y,z), dir=(0,1,0), size=0.03, mat=\"eye\", color=(r,g,b))` — project a flat 2D shape along `dir` onto the first surface it meets and give those faces their own named material (the GLB carries one primitive per material, so a game can recolour by name). Faces the outline crosses are split along it (and refined near it), so edges are clean and the mesh stays watertight. Shapes: `dot`/`circle` (size = diameter), `oval`/`ellipse` (size=(w,h)), `ring` (size=(w,h) outer, width=line), `stroke`/`line` (points=[(u,v),...] relative to at, width=), `arc`/`smile`/`brow` (size=(width, sag); negative sag arches up), `polygon` (points=). `at=[...]` paints several (eyes, freckles). `dir` defaults to (0,1,0), which is what the front view looks along; `u` runs to screen right, `v` up (`up=` changes it, `rot=` turns the shape). `depth=0.002` insets the paint (negative embosses).\n\
             - Rig a single soft mesh: `bind(\"body\", \"all\", smooth=12)` — every vertex starts on its nearest bone (distance scaled by how thick the body is around each bone, so a big head keeps its surface) and weights are then averaged over the surface 12 times, up to 4 influences. `weight(...)` brushes still apply. Export with `sculta eval --rigged`.\n\
             - `body = body | cut(eye, k=0.02, voxel_size=0.005)` — a smooth hollow (eye sockets, nostrils, the gap between toes); the hard `cut` leaves an edge. Like `blend`, it REBUILDS THE WHOLE PART from a voxel grid: sharp edges everywhere soften by about a voxel, UVs, vertex colours and face tags are dropped (faces are tagged `sdf`), and the triangle count rises a lot (a 1 m box cut by a 0.3 m sphere at k=0.05 gave 22066 faces). `k` must be > 0; leave it out for a hard cut, and `voxel_size=` needs `k=`. `at=` and a list of cutters are one pass; an unpainted cutter's walls take the part's first colour. A piece thinner than the voxel is lost, with a warning.\n\
             - Recipe: `blend` the body from soft primitives with k 0.05-0.1, `paint` the face, `offset` + `clip` clothes, `smooth(80)`, then bones + `bind(..., smooth=)`. See examples/cute_camper.sculta."
        ),
        other => Err(format!("unknown spec topic '{other}' (valid: deform, curves, uv, textures, remesh, scene, rig, motion, animal, character, lowpoly, ps1)")),
    }
}

const SPEC_ANIMAL: &str = r#"Sculta-Pipe // Animals: Rigs and Ready-Made Clips for Land, Air and Sea:
- Start from one that works: `sculta motion mannequin land|air|sea` prints a German shepherd, a bald eagle, a shark (examples/lowpoly/dog, bird, fish.sculta); orangutan.sculta and walrus.sculta are there too. Move its rings and landmarks to make another animal; the clips fit any size and build.
- Look at photos of the real animal first and compare your renders: `python tools/lrd/references.py find "<Latin name>"` in the Sculta repo collects CC0 ones.
- `animal_rig(spine=[...], head=[joint, nose], ...)` makes the skeleton from joints in model coordinates. Give the LEFT side only (+X when facing -Y); the right is mirrored. Only `spine` is required:
  - `spine` hips to base of the neck, 2-5 points. `neck` points between spine and head, for long necks. `jaw=[hinge, tip]`, `ear=[...]`, `tail=[root, ..., tip]`
  - `front=[top of the shoulder blade, shoulder, elbow, wrist, ball of the foot, toe tip]` (the last two are optional), `back=[hip, knee, hock, ball of the foot, toe tip]` (likewise). Dogs, cats and horses stand on their toes: elbow and hock point back, knee ahead. A hoof is a short last bone
  - `wing=[shoulder, elbow, wrist, tip]`, model it spread; `fin=[root, ..., tip]` a paired fin or flipper; `dorsal=[...]`. Apes: the long arms are `front`, no tail. Seals and walruses: the fore flippers are `front`, the hind part `tail`, and land/Shuffle moves them. A bird has back + wing, a bat or dragon front + back + wing or just both, a snake spine + tail
- Bones: Hips, Spine, Chest, UpperChest, Neck, Neck2.., Head, Jaw, LeftEar1.., Tail1.., Dorsal1.., LeftShoulder/UpperArm/LowerArm/Hand/Fingers (front leg), LeftUpperLeg/LowerLeg/Foot/Toes, LeftWing1.., LeftFin1... Then `bind("body", "all", smooth=6)`, and paint what the check finds (topic `rig`, weight painting). Fins and wing tips usually need a brush.
- `motion("walk", "land/Walk")` after the rig; `motion_pose("sitting", "land/Sit", 0.9)` for one moment. Options as for people: `speed=`, `at=`, `start=`, `end=`, `mirror=`, `bones="all"|"body"|"head"|"tail"|"legs"|"wings"|"fins"` or bone names. Layer them: `motion("x", "land/Walk")`, then `motion("x", "land/Bark", bones="head")`.
- Clips are worked out on the rig, so standing feet do not slip. All stay in place; `sculta motion list land` gives each gait's speed in hip heights per second: times the height of the hips, that is how fast to move the animal.
- Look: `sculta motion show "land/Walk,land/Run" --on cat.sculta -o sheet.png`. Export: `sculta eval --rigged --out cat.glb cat.sculta`.
- Clips (`*` loops; a clip that does not loop ends in its new pose, `Sit` into `Sit_Idle`). `land/` clips fold the wings; whales and dolphins use Swim_Dolphin, turtles and rays Paddle, snakes and eels Slither or Swim:
"#;

const SPEC_MOTION: &str = r#"Sculta-Pipe // Ready-Made Humanoid Motion (start from these, then edit; hand-keyed walks look wrong):
- `motion("walk", "kaykit/Walking_A")` retargets a clip onto the script's rig as clip "walk". Write it after the bones. Any size and proportions, T-pose, A-pose or arms hanging; the hips' travel is scaled and the lower foot kept at the source's height.
- The rig needs humanoid bone names: Hips, Spine, Chest, UpperChest, Neck, Head, then Left/Right + Shoulder, UpperArm, LowerArm, Hand, UpperLeg, LowerLeg, Foot, Toes. Hips and both UpperArms are required, the rest optional. Mixamo, Unreal, KayKit and Blender spellings work too. Z up, either way round: the left arm says which way it faces (-Y with its left at +X, +Y with it at -X). Extra bones (tail, prop, fingers) are left alone.
- Options: `speed=1`, `start=0`, `end=` (source seconds), `at=0` (where it starts in the clip), `mirror=true`, `in_place=true` (no drift), `bones="all"|"upper"|"lower"|"arms"|"legs"` or a list of bones.
- Layer: `motion("carry", "ual1/Walk", bones="lower")` then `motion("carry", "ual2/Walk_Carry", bones="upper")`. Chain: a second `motion(..., at=1.2)` on the same clip. Keys already there for the same bones and times are replaced. Give layered loops equal lengths with `speed=`.
- `motion_pose("aim", "kaykit/Ranged_Bow_Aiming_Idle", 0.5)` stores one moment as a named pose (t in seconds; `mirror=`, `bones=`). Then `pose("aim", "Head", (0,0,20))` overrides a bone.
- A clip from disk: `motion("run", "hero.glb", from="Run")`: any skinned humanoid .glb whose rest pose is a standing T- or A-pose (not .fbx: convert it first).
- Look before you export: `sculta motion show "kaykit/Throw,ual1/Jump" -o sheet.png` draws clips on a mannequin, one row each; `sculta render --pose walk --frames 8 --cols 8 --view right -o walk.png my.sculta` draws your model. Add `--view front` for arms and lean.
- `sculta motion mannequin > hero.sculta` prints a whole humanoid to start from (the figure's left blue, right orange). `sculta motion list walk` filters names with lengths.
- Clips turn bones only: no fingers or faces, and held props are yours to add (bind them to a Hand). glTF has no loop flag; set it in the engine.
- Weapons: `fight/` clips hold a weapon that, with the right arm hanging, has its grip in the fist and its point straight ahead: bind it to RightHand. `Duel_*_A` and `Duel_*_B` are pairs whose blades meet when the two stand 1.8 m apart. `sculta shot` films several fighters in step (`"fight"`, docs/shot.md).

Built-in clips, all CC0 (* ends in the pose it starts in, so it can repeat):
"#;

/// Concise reference and EBNF for Sculta-DSL (compact positional notation).
pub const SPEC_COMPACT: &str = r#"Sculta-DSL (Z-up, default meters, watertight 3D line DSL; last modified part exports):
# starts a comment.
EBNF:
  stmt := 'new' ID prim | ('add'|'sub'|'int') ID (ID|prim) ['@' x y z (',' x y z)*] | mod | tx
  prim := 'box' sx sy sz [opts] | 'cyl' r h [segs] [ax] [opts] | 'cone' r0 r1 h [segs] [ax] [opts]
        | 'sph' r [opts] | 'ico' r [subdiv] [opts] | 'tor' R r [opts] | 'rev' segs r0,z0 r1,z1 ...
        | 'arc' cx cy cz rx rz a0 a1 r [segs] | 'tube' r x0,y0,z0 ... | 'ext2' z0 z1 x0,y0 ...
  opts := ('@' x y z | 'z0' z | 'ax' x|y|z | 'rot' rx ry rz)*
  mod  := 'bev' ID vertical|top_rim|bottom_rim|outer_rim|sharp|all w [segs]
        | 'shl' ID t [open|closed] | 'ext' ID top|bottom|sides d | 'ins' ID top|bottom a [d]
        | 'subdiv' ID n | 'mov'|'rot'|'scl' ID a b c | 'z0' ID z | 'mir' ID x|y|z
  tx   := 'ckpt' ID | 'rb' ID | 'undo' | 'units' m|cm|mm|um|in|ft
Notes: centered unless `@ x y z` or `z0 z`. `cyl` 6 segs vertices at k*60deg. Open `rev` profiles close to r=0. Repeat the first r,z pair for a ring. `arc` is XZ ellipse (deg)."#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_unknown_kwargs_and_clamp_warnings() {
        let mut s = Scene::new();
        s.strict_manifold = true;
        // Unknown kwarg rejected
        let err = eval_script(&mut s, Dialect::Pipe, "p = box(1, 1, 1, foo=3)").unwrap_err();
        assert!(err.contains("unknown keyword argument 'foo'"), "err={err}");

        // Typo triggers "did you mean" suggestion
        let err2 = eval_script(&mut s, Dialect::Pipe, "p = box(1, 1, 1, widht=2)").unwrap_err();
        assert!(err2.contains("did you mean 'width'"), "err2={err2}");

        let err3 = eval_script(
            &mut s,
            Dialect::Pipe,
            "p = box(1, 1, 1) | bevel(vertical, 0.1, wdth=0.2)",
        )
        .unwrap_err();
        assert!(err3.contains("did you mean 'width'"), "err3={err3}");

        // Equal counts connect directly, so there is no resampling clamp.
        let obs = eval_script(
            &mut s,
            Dialect::Pipe,
            "p = loft([(0, [(-1,-1),(1,-1),(1,1),(-1,1)]), (2, [(-0.5,-0.5),(0.5,-0.5),(0.5,0.5),(-0.5,0.5)])], segs=200)",
        )
        .unwrap();
        assert!(obs.ok);
        assert!(obs.warnings.is_empty(), "{:?}", obs.warnings);

        // Mixed counts require resampling and must warn about the clamp.
        let obs = eval_script(
            &mut s,
            Dialect::Pipe,
            "p = loft([(0, [(-1,-1),(1,-1),(1,1),(-1,1)]), (2, [(-0.5,-0.5),(0.5,-0.5),(0,0.5)])], segs=200)",
        )
        .unwrap();
        assert!(obs.ok);
        assert!(
            obs.warnings
                .iter()
                .any(|w| w.contains("loft: segs=200 clamped to 128")),
            "expected clamp warning, got {:?}",
            obs.warnings
        );
        assert!(obs.text.contains("WARN:"));
    }

    #[test]
    fn test_units_statement_sets_scene_unit_and_exports() {
        for (dialect, script) in [
            (Dialect::Pipe, "units(\"mm\")\ncase = box(100, 50, 20)"),
            (Dialect::Pipe, "case = box(100, 50, 20)\nunits(unit=\"MM\")"),
            (Dialect::Compact, "units mm\nnew case box 100 50 20"),
        ] {
            let mut s = Scene::new();
            s.strict_manifold = true;
            let obs = eval_script(&mut s, dialect, script).unwrap();
            assert_eq!(s.unit, sculta_core::Unit::Millimeter, "script: {script}");
            assert!(obs.text.contains("unit=mm"), "obs={}", obs.text);
            let mesh = s.merged_mesh(None).unwrap();
            let step = String::from_utf8(s.export_mesh_bytes(&mesh, "step").unwrap()).unwrap();
            assert!(step.contains("SI_UNIT(.MILLI.,.METRE.)"));
            let zip = s.export_mesh_bytes(&mesh, "3mf").unwrap();
            assert!(String::from_utf8_lossy(&zip).contains("<model unit=\"millimeter\""));
        }
    }

    #[test]
    fn test_units_default_and_errors_roll_back() {
        let mut s = Scene::new();
        let obs = eval_script(&mut s, Dialect::Pipe, "p = box(1, 1, 1)").unwrap();
        assert_eq!(s.unit, sculta_core::Unit::Meter);
        assert!(
            !obs.text.contains("unit="),
            "default metre scenes omit the unit= suffix"
        );

        let err = eval_script(&mut s, Dialect::Pipe, "units(\"parsec\")").unwrap_err();
        assert!(err.contains("unknown unit 'parsec'"), "err={err}");
        assert!(eval_script(&mut s, Dialect::Pipe, "units()").is_err());
        assert!(eval_script(&mut s, Dialect::Compact, "units").is_err());

        // A later failure in the same script undoes the unit change too.
        assert!(eval_script(
            &mut s,
            Dialect::Pipe,
            "units(\"in\")\nq = box(1, 1, nope=2)"
        )
        .is_err());
        assert_eq!(s.unit, sculta_core::Unit::Meter);
    }

    #[test]
    fn test_multi_segment_general_and_seam_bevel() {
        let mut s = Scene::new();
        s.strict_manifold = true;
        let obs1 = eval_script(
            &mut s,
            Dialect::Pipe,
            "a = box(2, 2, 2) | bevel(all, 0.3, segs=1)",
        )
        .unwrap();
        assert!(obs1.ok);
        let f1 = s.get_part("a").unwrap().faces.len();

        let obs4 = eval_script(
            &mut s,
            Dialect::Pipe,
            "b = box(2, 2, 2) | bevel(all, 0.3, segs=4)\n\
             d = box(3, 3, 2) | bevel(between(top, sides), 0.2, segs=3)",
        )
        .unwrap();
        assert!(obs4.ok, "{}", obs4.text);
        assert!(
            obs4.warnings.is_empty(),
            "unexpected warnings: {:?}",
            obs4.warnings
        );
        assert!(s.get_part("b").unwrap().faces.len() > f1 * 4);

        let obs_seam = eval_script(
            &mut s,
            Dialect::Pipe,
            "c = box(4, 4, 1) | cut(cyl(0.8, 3)) | bevel(seam, 0.12, segs=3)",
        )
        .unwrap();
        assert!(obs_seam.ok, "{}", obs_seam.text);
        assert!(
            !obs_seam
                .warnings
                .iter()
                .any(|w| w.contains("fell back to 1-segment")),
            "seam bevel should emit multi-segment fillet, got {:?}",
            obs_seam.warnings
        );

        // segs > 8 still emits clamp warning cleanly
        let obs_clamp = eval_script(
            &mut s,
            Dialect::Pipe,
            "e = box(2, 2, 2) | bevel(all, 0.3, segs=12)",
        )
        .unwrap();
        assert!(
            obs_clamp
                .warnings
                .iter()
                .any(|w| w.contains("clamped to 8")),
            "expected segs clamp warning, got {:?}",
            obs_clamp.warnings
        );
    }

    #[test]
    fn test_deform_curve_positional_axis() {
        let mut s = Scene::new();
        s.strict_manifold = true;
        let obs = eval_script(
            &mut s,
            Dialect::Pipe,
            "p = box(2, 0.4, 0.4) | deform(\"curve\", [(0,0,0), (1,0.3,0), (2,0,0)], \"x\")",
        )
        .unwrap();
        assert!(obs.ok, "{}", obs.text);
        let p = s.get_part("p").unwrap();
        let bb = p.aabb();
        assert!(
            bb.max.y > 0.35,
            "expected X-axis curve warp to displace in Y, got bbox={bb:?}"
        );
    }

    #[test]
    fn test_features_query_in_pipe() {
        let mut s = Scene::new();
        s.strict_manifold = true;
        let obs = eval_script(
            &mut s,
            Dialect::Pipe,
            "units(\"mm\")\n\
             plate = box(40, 20, 4) | cut(cyl(5, 10))\n\
             n = features(plate)\n",
        )
        .unwrap();
        assert!(obs.ok, "{}", obs.text);
        assert!(obs.text.contains("features(plate):"), "{}", obs.text);
        assert!(obs.text.contains("planes(6):"), "{}", obs.text);
        assert!(obs.text.contains("cylinders(1):"), "{}", obs.text);
        assert!(obs.text.contains("bore axis=+z r=5.000"), "{}", obs.text);
        assert!(obs.text.contains("unit=mm"), "{}", obs.text);
        assert_eq!(s.get_scalar("n"), Some(7.0));
    }

    #[test]
    fn test_topic_usage_hints_on_error_and_spec_discovery() {
        for op in [
            "solidify", "deform", "bezier", "nurbs", "sweep", "unwrap", "decimate", "remesh",
            "bisect", "load",
        ] {
            assert!(
                SPEC_PIPE.contains(op),
                "SPEC_PIPE should advertise topic op '{op}'"
            );
        }
        let mut s = Scene::new();
        s.strict_manifold = true;

        let e_solidify =
            eval_script(&mut s, Dialect::Pipe, "a = box(1,1,1) | solidify()").unwrap_err();
        assert!(
            e_solidify.contains("(usage: solidify(t, offset=-1.0, open_top=false))"),
            "{e_solidify}"
        );

        let e_deform = eval_script(&mut s, Dialect::Pipe, "a = box(1,1,1) | deform()").unwrap_err();
        assert!(e_deform.contains("(usage: deform("), "{e_deform}");

        let e_sweep = eval_script(&mut s, Dialect::Pipe, "a = sweep()").unwrap_err();
        assert!(
            e_sweep.contains("(usage: sweep(profile2d, path3d"),
            "{e_sweep}"
        );

        let e_bisect =
            eval_script(&mut s, Dialect::Pipe, "a = box(1,1,1) | bisect(normal=123)").unwrap_err();
        assert!(
            e_bisect.contains("(usage: bisect(normal=(0,0,1), offset=0.0, clear_inner=false))"),
            "{e_bisect}"
        );

        let e_load = eval_script(&mut s, Dialect::Pipe, "a = load()").unwrap_err();
        assert!(
            e_load.contains("(usage: load(\"path.glb|obj|stl\", yup=))"),
            "{e_load}"
        );
    }
}
