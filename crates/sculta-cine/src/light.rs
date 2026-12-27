//! Lights for one frame: suns with orthographic shadow maps, and point lights.

use crate::math::{add, cross, dot, lerp, mul, norm, scale, sub, Xform, V3};
use crate::shot::Shot;
use crate::{centres, Scene, View, Welded};

/// A light resolved for one frame.
pub struct FrameLight {
    /// Sun: unit vector towards the light. Point: position.
    pub vec: V3,
    pub point: bool,
    /// Linear radiance scale (colour x energy).
    pub rgb: V3,
    /// Spot: the cone it shines in.
    pub cone: Option<Cone>,
    /// Point or spot: metres beyond which it gives nothing (0 = no limit).
    pub range: f32,
    pub shadow: Option<Shadow>,
}

/// Shadow maps of one light.
pub enum Shadow {
    /// A sun's orthographic map, or a spot's perspective one.
    One(ShadowMap),
    /// A point light's six perspective maps: +X, -X, +Y, -Y, +Z, -Z.
    Cube(Vec<ShadowMap>),
}

impl Shadow {
    /// Fraction of light reaching `p` (normal `n`).
    pub fn lit(&self, p: V3, n: V3) -> f32 {
        match self {
            Shadow::One(m) => m.lit(p, n),
            Shadow::Cube(faces) => {
                let d = sub(p, faces[0].eye.unwrap_or([0.0; 3]));
                let a = d.map(f32::abs);
                let k = if a[0] >= a[1] && a[0] >= a[2] { 0 } else if a[1] >= a[2] { 1 } else { 2 };
                faces[2 * k + usize::from(d[k] < 0.0)].lit(p, n)
            }
        }
    }

    /// Whether light reaches `p` at all, from one depth test (for fog, where
    /// jitter and sub-frames do the filtering).
    pub fn reaches(&self, p: V3) -> bool {
        match self {
            Shadow::One(m) => m.reaches(p),
            Shadow::Cube(faces) => {
                let d = sub(p, faces[0].eye.unwrap_or([0.0; 3]));
                let a = d.map(f32::abs);
                let k = if a[0] >= a[1] && a[0] >= a[2] { 0 } else if a[1] >= a[2] { 1 } else { 2 };
                faces[2 * k + usize::from(d[k] < 0.0)].reaches(p)
            }
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        match self {
            Shadow::One(m) => m.bytes(),
            Shadow::Cube(faces) => faces.iter().map(ShadowMap::bytes).sum(),
        }
    }
}

/// Nearest distance a perspective shadow map sees, in metres.
const NEAR: f32 = 0.05;

/// A spot light's cone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cone {
    /// Unit direction the light travels along the cone's axis.
    pub axis: V3,
    /// Cosine of the half angle: no light outside it.
    pub cos_edge: f32,
    /// How far inside the edge, in cosine, the light takes to reach full strength.
    pub soft: f32,
}

impl Cone {
    /// Share of the light reaching direction `travel` (unit, from the lamp outwards),
    /// as Cycles masks spot lights: a smoothstep over the softened rim.
    pub fn mask(&self, travel: V3) -> f32 {
        let t = dot(travel, self.axis) - self.cos_edge;
        if t <= 0.0 {
            0.0
        } else if t < self.soft {
            let x = t / self.soft;
            x * x * (3.0 - 2.0 * x)
        } else {
            1.0
        }
    }
}

/// Windowed falloff to nothing at `range` metres (1 throughout with no range), on squared distance `r2`.
#[inline]
pub fn range_window(range: f32, r2: f32) -> f32 {
    if range <= 0.0 {
        return 1.0;
    }
    let q = r2 / (range * range);
    let w = (1.0 - q * q).max(0.0);
    w * w
}

/// Depths along a sun's light, on a grid of `size` by `size` texels over the
/// shadowed region. The grid is cut into tiles that are only drawn when a
/// look-up first needs them, so memory and time go where something in view is.
pub struct ShadowMap {
    size: usize,
    /// Perspective maps: the lamp. Texel coordinates are then in tangent space
    /// (x / z, y / z) and depth is -1 / z, which is linear across a triangle on screen.
    eye: Option<V3>,
    right: V3,
    up: V3,
    /// Direction the light travels.
    along: V3,
    origin: [f32; 2],
    texel: f32,
    /// Caster corners in texels (x, y) and depth along the light, and their triangles.
    verts: Vec<V3>,
    tris: Vec<[u32; 3]>,
    /// The triangles with holes, by index into `tris`, in order.
    holes: Vec<(u32, Hole)>,
    /// Per tile, the triangles that touch it: `list[start[t]..start[t + 1]]`.
    start: Vec<u32>,
    list: Vec<u32>,
    tiles: Vec<std::sync::OnceLock<Box<[f32]>>>,
}

/// Where a caster lets light through: its image's alpha below `cutoff`.
#[derive(Clone)]
struct Hole {
    uv: [[f32; 2]; 3],
    maps: std::sync::Arc<crate::tex::PbrMaps>,
    cutoff: f32,
    nearest: bool,
}

impl Hole {
    fn solid(&self, w: V3) -> bool {
        let Some(map) = &self.maps.alpha else { return true };
        let uv = crate::mix_uv(self.uv, w);
        let a = if self.nearest { map.nearest(uv) } else { map.sample(uv, 0.0) };
        a[0] >= self.cutoff
    }
}

/// Texels along a tile's side.
const TILE: usize = 64;

/// What can throw and catch shadows in one frame.
pub(crate) struct Casters<'a> {
    pub scene: &'a Scene,
    pub welded: &'a [std::sync::Arc<Welded>],
    pub view: &'a View,
    /// Tangents of the half angles of view.
    pub tan: [f32; 2],
    pub xf: &'a [Xform],
    pub alpha: &'a [f32],
    /// Whether textures show hard-edged texels.
    pub nearest: bool,
    /// Per sub-frame: where each part is, and whether the camera sees it.
    pub receivers: &'a [(&'a [Xform], &'a [bool])],
}

/// The direction a sun's light travels for a Blender-style XYZ Euler rotation (local -Z).
pub fn sun_travel(rot: V3) -> V3 {
    Xform::from_euler_deg([0.0; 3], rot, 1.0).dir([0.0, 0.0, -1.0])
}

/// A light at one frame, before any shadow map: what [`FrameLight`] holds, and
/// whether a sun casts shadows.
pub(crate) struct LightState {
    pub vec: V3,
    pub point: bool,
    pub rgb: V3,
    pub cone: Option<Cone>,
    pub range: f32,
    pub shadow: bool,
    /// Half the angle a sun's disc spans in radians, or a lamp's radius in metres (photoreal style).
    pub size: f32,
}

/// Degrees the sun's disc spans.
const SUN_DISC: f32 = 0.53;

fn half_disc(degrees: f32) -> f32 {
    0.5 * degrees.clamp(0.0, 90.0).to_radians()
}

/// The shot's lights resolved at frame `f`, then daylight's sun.
pub(crate) fn light_state(shot: &Shot, f: f32) -> Vec<LightState> {
    let mut out: Vec<LightState> = shot
        .lights
        .iter()
        .map(|l| {
            let rgb = scale(l.color.at(f), l.energy.at(f));
            let along = || norm(l.dir.as_ref().map_or_else(|| sun_travel(l.rot.as_ref().map_or([0.0; 3], |r| r.at(f))), |d| d.at(f)));
            if l.kind == "point" || l.kind == "spot" {
                let x = l.group.as_ref().map(|g| shot.group_xform(g, f));
                let p = l.pos.as_ref().map_or([0.0; 3], |t| t.at(f));
                let p = x.as_ref().map_or(p, |x| x.point(p));
                let cone = (l.kind == "spot").then(|| {
                    let axis = along();
                    let axis = x.as_ref().map_or(axis, |x| norm(x.dir(axis)));
                    let half = 0.5 * l.angle.as_ref().map_or(45.0, |a| a.at(f)).clamp(0.0, 180.0);
                    let cos_edge = half.to_radians().cos();
                    let blend = l.blend.as_ref().map_or(0.15, |b| b.at(f)).clamp(0.0, 1.0);
                    Cone { axis, cos_edge, soft: (1.0 - cos_edge) * blend }
                });
                let range = l.range.as_ref().map_or(0.0, |r| r.at(f).max(0.0));
                let rgb = scale(rgb, 1.0 / (4.0 * std::f32::consts::PI));
                let shadow = l.shadow.unwrap_or(cone.is_some()) && rgb != [0.0; 3];
                let size = l.radius.as_ref().map_or(0.03, |r| r.at(f).max(0.0));
                return LightState { vec: p, point: true, rgb, cone, range, shadow, size };
            }
            let along = along();
            LightState { vec: scale(along, -1.0), point: false, rgb, cone: None, range: 0.0, shadow: l.shadow.unwrap_or(true) && rgb != [0.0; 3], size: half_disc(l.angle.as_ref().map_or(SUN_DISC, |a| a.at(f))) }
        })
        .collect();
    if let Some(d) = shot.world.as_ref().and_then(|w| w.daylight.as_ref()).filter(|d| d.sun) {
        let (to, rgb) = crate::sky::daylight_sun(d);
        if rgb != [0.0; 3] {
            out.push(LightState { vec: to, point: false, rgb, cone: None, range: 0.0, shadow: true, size: half_disc(SUN_DISC) });
        }
    }
    out
}

/// The shot's lights at frame `f`, with a shadow map per sun, set up on up to `threads` threads.
pub(crate) fn frame_lights(shot: &Shot, casters: &Casters, f: f32, threads: usize) -> Result<Vec<FrameLight>, String> {
    let mut out = Vec::with_capacity(shot.lights.len());
    // A lamp that is off now (a flash before and after its moment) costs nothing.
    for l in light_state(shot, f).into_iter().filter(|l| l.rgb != [0.0; 3]) {
        let shadow = l.shadow.then_some(l.cone);
        out.push((FrameLight { vec: l.vec, point: l.point, rgb: l.rgb, cone: l.cone, range: l.range, shadow: None }, shadow));
    }
    let (size, local) = (shot.shadows.size, shot.shadows.local_size);
    let build = |l: &FrameLight, cone: Option<Cone>| -> Result<Shadow, String> {
        if !l.point {
            return Ok(Shadow::One(build_shadow(casters, scale(l.vec, -1.0), size, shot.shadows.distance)?));
        }
        match cone {
            Some(c) => {
                // The cone and a few texels more, so filtering at its rim stays on the map.
                let half = c.cos_edge.clamp(-1.0, 1.0).acos().min(80f32.to_radians());
                let tan = half.tan() * (1.0 + 8.0 / local as f32) + 1e-3;
                Ok(Shadow::One(build_local(casters, l.vec, c.axis, tan, local)?))
            }
            None => {
                // Faces overlap by three texels each side, so filtering never leaves the face it starts on.
                let tan = 1.0 / (1.0 - 6.0 / local as f32);
                let axes = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
                let faces = axes.iter().map(|&a| build_local(casters, l.vec, a, tan, local)).collect::<Result<Vec<_>, _>>()?;
                Ok(Shadow::Cube(faces))
            }
        }
    };
    let jobs: Vec<usize> = (0..out.len()).filter(|&i| out[i].1.is_some()).collect();
    let maps: Vec<Result<Shadow, String>> = if threads > 1 {
        std::thread::scope(|s| {
            let handles: Vec<_> = jobs.iter().map(|&i| {
                let (l, cone) = (&out[i].0, out[i].1.flatten());
                s.spawn(move || build(l, cone))
            }).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("shadow thread panicked".into()))).collect()
        })
    } else {
        jobs.iter().map(|&i| build(&out[i].0, out[i].1.flatten())).collect()
    };
    for (&i, map) in jobs.iter().zip(maps) {
        out[i].0.shadow = Some(map?);
    }
    Ok(out.into_iter().map(|(l, _)| l).collect())
}

/// A part's bounds in a shadow map: texel columns and rows, and depth along the light.
#[derive(Clone, Copy)]
struct Reach {
    lo: V3,
    hi: V3,
}

impl Reach {
    /// Bounds of a sphere, widened by `texels`; `None` if it lies wholly behind a lamp.
    fn new(map: &ShadowMap, centre: V3, radius: f32, texels: f32) -> Option<Reach> {
        let c = map.project(centre);
        let Some(eye) = map.eye else {
            let r = radius / map.texel + texels;
            return Some(Reach { lo: [c[0] - r, c[1] - r, c[2] - radius], hi: [c[0] + r, c[1] + r, c[2] + radius] });
        };
        let z = dot(sub(centre, eye), map.along);
        if z + radius < NEAR {
            return None;
        }
        if z - radius < NEAR {
            // Around the lamp: anywhere on the map, from the lamp outwards.
            let inf = f32::INFINITY;
            return Some(Reach { lo: [-inf, -inf, -inf], hi: [inf, inf, -1.0 / (z + radius)] });
        }
        let r = radius / ((z - radius) * map.texel) + texels;
        Some(Reach { lo: [c[0] - r, c[1] - r, -1.0 / (z - radius)], hi: [c[0] + r, c[1] + r, -1.0 / (z + radius)] })
    }

    fn union(self, o: Reach) -> Reach {
        Reach { lo: [0, 1, 2].map(|k| self.lo[k].min(o.lo[k])), hi: [0, 1, 2].map(|k| self.hi[k].max(o.hi[k])) }
    }

    /// Where a caster with these bounds can darken a receiver with bounds `on`.
    fn shades(self, on: Reach) -> Option<Reach> {
        let both = Reach { lo: [0, 1, 2].map(|k| self.lo[k].max(on.lo[k])), hi: [0, 1, 2].map(|k| self.hi[k].min(on.hi[k])) };
        (both.lo[0] <= both.hi[0] && both.lo[1] <= both.hi[1] && self.lo[2] <= on.hi[2]).then_some(both)
    }
}

fn build_shadow(c: &Casters, along: V3, size: usize, distance: f32) -> Result<ShadowMap, String> {
    let helper = if along[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
    let right = norm(cross(helper, along));
    let up = cross(along, right);
    let half = 0.5 * distance;
    let centre = add(c.view.eye, scale(c.view.fwd, half));
    let radius = (half * half + (c.tan[0] * distance).powi(2) + (c.tan[1] * distance).powi(2)).sqrt();
    let texel = 2.0 * radius / size as f32;
    // Snap to whole texels so the map does not shimmer as the camera moves.
    let snap = |v: f32| (v / texel).floor() * texel;
    let origin = [snap(dot(centre, right)) - radius, snap(dot(centre, up)) - radius];
    cast(c, ShadowMap::empty(size, None, along, origin, texel))
}

/// A perspective map from a lamp at `eye` looking along `along`, out to `tan` either side.
fn build_local(c: &Casters, eye: V3, along: V3, tan: f32, size: usize) -> Result<ShadowMap, String> {
    cast(c, ShadowMap::empty(size, Some(eye), along, [-tan, -tan], 2.0 * tan / size as f32))
}

/// Gather the casters that can darken something in view into `map`, binned by tile.
fn cast(c: &Casters, mut map: ShadowMap) -> Result<ShadowMap, String> {
    let (size, n) = (map.size, map.size.div_ceil(TILE));
    let parts = &c.scene.parts;
    let opaque = |m: u32| c.scene.mats[m as usize].alpha >= 0.5;
    // Where each part in view can be looked up over the shutter; a look-up spans a few texels.
    let seen: Vec<Reach> = (0..parts.len())
        .filter_map(|pi| {
            c.receivers
                .iter()
                .filter(|(_, seen)| seen[pi])
                .filter_map(|(xf, _)| Reach::new(&map, xf[pi].point(parts[pi].center), parts[pi].radius * xf[pi].scale, 5.0))
                .reduce(Reach::union)
        })
        .collect();
    for (pi, part) in parts.iter().enumerate() {
        let x = &c.xf[pi];
        if c.alpha[pi] < 0.5 || x.scale <= 0.0 || !part.tri_mat.iter().any(|&m| opaque(m)) {
            continue;
        }
        let Some(me) = Reach::new(&map, x.point(part.center), part.radius * x.scale, 1.0) else { continue };
        if !seen.iter().any(|&r| me.shades(r).is_some()) {
            continue;
        }
        let first = map.verts.len() as u32;
        let geo = &c.welded[pi];
        let world: Vec<V3> = geo.verts.iter().map(|&p| x.point(p)).collect();
        // A perspective map cannot hold corners at or behind the lamp: clip their triangles.
        let behind: Vec<bool> = match map.eye {
            Some(e) => world.iter().map(|&p| dot(sub(p, e), map.along) < NEAR).collect(),
            None => Vec::new(),
        };
        let at: Vec<V3> = world.iter().map(|&p| map.project(p)).collect();
        map.verts.extend(at);
        for (ti, t) in geo.tris.iter().enumerate().filter(|(ti, _)| opaque(part.tri_mat[*ti])) {
            let m = &c.scene.mats[part.tri_mat[ti] as usize];
            let hole = match (m.alpha_map(), &m.maps) {
                (Some(_), Some(maps)) => {
                    // A blended texel casts where it is at least half opaque, as whole materials do.
                    let cutoff = match m.alpha_mode {
                        crate::AlphaMode::Mask(cutoff) => cutoff,
                        _ => 0.5 / m.alpha,
                    };
                    let uv = [part.uv[3 * ti], part.uv[3 * ti + 1], part.uv[3 * ti + 2]];
                    Some(Hole { uv, maps: std::sync::Arc::clone(maps), cutoff, nearest: c.nearest })
                }
                _ => None,
            };
            match map.eye {
                Some(eye) if t.iter().any(|&v| behind[v as usize]) => cast_clipped(&mut map, eye, t.map(|v| world[v as usize]), hole.as_ref()),
                _ => {
                    map.holes.extend(hole.map(|h| (map.tris.len() as u32, h)));
                    map.tris.push(t.map(|v| v + first));
                }
            }
        }
    }
    // Bin the triangles by tile: count, then fill.
    let tiles_of = |t: &[u32; 3]| -> Option<[usize; 4]> {
        let p = t.map(|v| map.verts[v as usize]);
        let (x0, x1) = centres(p[0][0], p[1][0], p[2][0], size)?;
        let (y0, y1) = centres(p[0][1], p[1][1], p[2][1], size)?;
        Some([x0 / TILE, x1 / TILE, y0 / TILE, y1 / TILE])
    };
    let mut count = vec![0u32; n * n];
    for t in &map.tris {
        if let Some([x0, x1, y0, y1]) = tiles_of(t) {
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    count[ty * n + tx] += 1;
                }
            }
        }
    }
    for (i, k) in count.iter().enumerate() {
        map.start[i + 1] = map.start[i] + k;
    }
    let total = map.start[n * n] as usize;
    map.list.try_reserve_exact(total).map_err(|_| format!("not enough memory to bin {total} shadow casters; use fewer --threads"))?;
    map.list.resize(total, 0);
    let mut fill = map.start.clone();
    for (ti, t) in map.tris.iter().enumerate() {
        if let Some([x0, x1, y0, y1]) = tiles_of(t) {
            for ty in y0..=y1 {
                for tx in x0..=x1 {
                    let at = &mut fill[ty * n + tx];
                    map.list[*at as usize] = ti as u32;
                    *at += 1;
                }
            }
        }
    }
    Ok(map)
}

/// Add what a perspective map can hold of a world-space triangle that reaches
/// behind its lamp: the part in front, cut a little outside the map's edges so
/// that texel coordinates stay small enough to rasterise exactly. A triangle with
/// holes keeps them: its image coordinates follow the cut.
fn cast_clipped(map: &mut ShadowMap, eye: V3, tri: [V3; 3], hole: Option<&Hole>) {
    let (along, right, up) = (map.along, map.right, map.up);
    // `origin` is minus the tangent of the map's half angle.
    let lean = scale(along, -1.25 * map.origin[0]);
    // Each plane keeps the points `d` (from the lamp) with `dot(d, n) >= least`.
    let planes = [(along, NEAR), (sub(lean, right), 0.0), (add(lean, right), 0.0), (sub(lean, up), 0.0), (add(lean, up), 0.0)];
    // Each corner carries its weights on the whole triangle, to place it in the image.
    let [a, b, c] = tri.map(|p| sub(p, eye));
    let mut poly = vec![(a, [1.0, 0.0, 0.0]), (b, [0.0, 1.0, 0.0]), (c, [0.0, 0.0, 1.0])];
    for (n, least) in planes {
        let mut kept = Vec::with_capacity(poly.len() + 1);
        for (i, &(p, pw)) in poly.iter().enumerate() {
            let (q, qw) = poly[(i + 1) % poly.len()];
            let (dp, dq) = (dot(p, n) - least, dot(q, n) - least);
            if dp >= 0.0 {
                kept.push((p, pw));
            }
            if (dp >= 0.0) != (dq >= 0.0) {
                let t = dp / (dp - dq);
                kept.push((lerp(p, q, t), lerp(pw, qw, t)));
            }
        }
        poly = kept;
    }
    let first = map.verts.len() as u32;
    for &(d, _) in &poly {
        let at = map.project(add(d, eye));
        map.verts.push(at);
    }
    for k in 2..poly.len() {
        if let Some(h) = hole {
            let uv = [0, k - 1, k].map(|i| crate::mix_uv(h.uv, poly[i].1));
            map.holes.push((map.tris.len() as u32, Hole { uv, ..h.clone() }));
        }
        map.tris.push([0, k - 1, k].map(|i| first + i as u32));
    }
}

impl ShadowMap {
    fn empty(size: usize, eye: Option<V3>, along: V3, origin: [f32; 2], texel: f32) -> ShadowMap {
        let helper = if along[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
        let right = norm(cross(helper, along));
        let up = cross(along, right);
        let n = size.div_ceil(TILE);
        ShadowMap {
            size,
            eye,
            right,
            up,
            along,
            origin,
            texel,
            verts: Vec::new(),
            tris: Vec::new(),
            holes: Vec::new(),
            start: vec![0; n * n + 1],
            list: Vec::new(),
            tiles: (0..n * n).map(|_| std::sync::OnceLock::new()).collect(),
        }
    }

    /// Memory held now: casters, bins and the tiles drawn so far.
    pub(crate) fn bytes(&self) -> usize {
        let drawn = self.tiles.iter().filter(|t| t.get().is_some()).count();
        self.verts.len() * 12 + self.tris.len() * 12 + (self.list.len() + self.start.len()) * 4 + drawn * TILE * TILE * 4
    }

    /// Depths of tile `t`, drawn on first use; `None` where nothing casts.
    #[inline]
    fn tile(&self, t: usize) -> Option<&[f32]> {
        let (a, b) = (self.start[t] as usize, self.start[t + 1] as usize);
        if a == b {
            return None;
        }
        Some(self.tiles[t].get_or_init(|| {
            let n = self.size.div_ceil(TILE);
            let at = [(t % n) * TILE, (t / n) * TILE];
            let dims = [TILE.min(self.size - at[0]), TILE.min(self.size - at[1])];
            let mut depth = vec![f32::INFINITY; TILE * TILE].into_boxed_slice();
            for &ti in &self.list[a..b] {
                let p = self.tris[ti as usize].map(|v| {
                    let q = self.verts[v as usize];
                    [q[0] - at[0] as f32, q[1] - at[1] as f32, q[2]]
                });
                match self.holes.binary_search_by_key(&ti, |h| h.0).ok().map(|i| &self.holes[i].1) {
                    None => raster_depth(&mut depth, dims, p, |_, _| true),
                    Some(hole) => raster_depth(&mut depth, dims, p, |w, d| {
                        // A perspective map's weights want the same correction as the camera's.
                        hole.solid(if self.eye.is_some() { [0, 1, 2].map(|k| w[k] * p[k][2] / d) } else { w })
                    }),
                }
            }
            depth
        }))
    }

    #[inline]
    fn project(&self, p: V3) -> [f32; 3] {
        match self.eye {
            None => [
                (dot(p, self.right) - self.origin[0]) / self.texel,
                (dot(p, self.up) - self.origin[1]) / self.texel,
                dot(p, self.along),
            ],
            Some(e) => {
                let d = sub(p, e);
                let iz = 1.0 / dot(d, self.along).max(NEAR);
                [(dot(d, self.right) * iz - self.origin[0]) / self.texel, (dot(d, self.up) * iz - self.origin[1]) / self.texel, -iz]
            }
        }
    }

    /// One depth test at `p`, with the usual bias.
    pub fn reaches(&self, p: V3) -> bool {
        let bias = match self.eye {
            None => self.texel,
            Some(e) => {
                let z = dot(sub(p, e), self.along);
                if z < NEAR {
                    return true;
                }
                self.texel / z
            }
        };
        let q = self.project(p);
        if q[0] < 0.0 || q[1] < 0.0 || q[0] >= self.size as f32 || q[1] >= self.size as f32 {
            return true;
        }
        let (x, y) = (q[0] as usize, q[1] as usize);
        let n = self.size.div_ceil(TILE);
        match self.tile((y / TILE) * n + x / TILE) {
            Some(d) => q[2] - bias <= d[(y % TILE) * TILE + x % TILE],
            None => true,
        }
    }

    /// Fraction of light reaching `p` (normal `n`), 3x3 percentage-closer filtered.
    pub fn lit(&self, p: V3, n: V3) -> f32 {
        // A texel's width at `p` in metres, and the depth bias of one texel.
        let (width, bias) = match self.eye {
            None => (self.texel, self.texel),
            Some(e) => {
                let z = dot(sub(p, e), self.along);
                if z < NEAR {
                    return 1.0;
                }
                // Depth is -1 / z, so a step of `texel * z` metres is `texel / z` in depth.
                (self.texel * z, self.texel / z)
            }
        };
        let q = self.project(add(p, scale(n, 1.5 * width)));
        let (x, y) = (q[0] - 0.5, q[1] - 0.5);
        if x < 0.0 || y < 0.0 || x >= (self.size - 1) as f32 || y >= (self.size - 1) as f32 {
            return 1.0;
        }
        let (x0, y0) = (x as usize, y as usize);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let s = self.size;
        let mut acc = 0.0;
        // Bilinear PCF over a 3x3 footprint.
        let n = s.div_ceil(TILE);
        let mut last = (usize::MAX, None);
        let mut tap = |xx: usize, yy: usize| -> f32 {
            let (xx, yy) = (xx.min(s - 1), yy.min(s - 1));
            let t = (yy / TILE) * n + xx / TILE;
            if last.0 != t {
                last = (t, self.tile(t));
            }
            match last.1 {
                Some(d) if q[2] - bias > d[(yy % TILE) * TILE + xx % TILE] => 0.0,
                _ => 1.0,
            }
        };
        let mut grid = [[0.0f32; 4]; 4];
        for (j, row) in grid.iter_mut().enumerate() {
            for (i, v) in row.iter_mut().enumerate() {
                *v = tap((x0 + i).saturating_sub(1), (y0 + j).saturating_sub(1));
            }
        }
        for j in 0..3 {
            for i in 0..3 {
                let a = grid[j][i] + (grid[j][i + 1] - grid[j][i]) * fx;
                let b = grid[j + 1][i] + (grid[j + 1][i + 1] - grid[j + 1][i]) * fx;
                acc += a + (b - a) * fy;
            }
        }
        acc / 9.0
    }
}

/// Draw a triangle (texel x, y and depth) into a tile of `dims` texels, keeping the nearest depth.
fn raster_depth(depth: &mut [f32], dims: [usize; 2], p: [V3; 3], keep: impl Fn(V3, f32) -> bool) {
    let area = (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[1][1] - p[0][1]) * (p[2][0] - p[0][0]);
    if area.abs() < 1e-12 {
        return;
    }
    let Some((x0, x1)) = centres(p[0][0], p[1][0], p[2][0], dims[0]) else { return };
    let Some((y0, y1)) = centres(p[0][1], p[1][1], p[2][1], dims[1]) else { return };
    let inv = 1.0 / area;
    let edge = |a: [f32; 3], c: [f32; 3], x: f32, y: f32| (c[0] - a[0]) * (y - a[1]) - (c[1] - a[1]) * (x - a[0]);
    for y in y0..=y1 {
        let py = y as f32 + 0.5;
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            let w0 = edge(p[1], p[2], px, py) * inv;
            let w1 = edge(p[2], p[0], px, py) * inv;
            let w2 = 1.0 - w0 - w1;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }
            let d = w0 * p[0][2] + w1 * p[1][2] + w2 * p[2][2];
            let i = y * TILE + x;
            if d < depth[i] && keep([w0, w1, w2], d) {
                depth[i] = d;
            }
        }
    }
}

/// Scene-linear light too faint to change an 8-bit pixel at ordinary exposures.
const FAINT: f32 = 1e-5;

/// Surface inputs for [`shade`], in linear RGB.
pub struct Surface {
    pub base: V3,
    pub metallic: f32,
    pub roughness: f32,
    pub ao: f32,
}

/// Direction to `l` from `p` and the light arriving from it, before shadows and the
/// surface's angle; none where it is too faint to show (`peak` bounds the highlight).
#[inline]
pub(crate) fn arriving(l: &FrameLight, p: V3, peak: f32) -> Option<(V3, V3)> {
    Some(if l.point {
        let d = sub(l.vec, p);
        let r2 = dot(d, d).max(1e-4);
        let mut rgb = scale(l.rgb, 1.0 / r2);
        if rgb[0].max(rgb[1]).max(rgb[2]) * peak < FAINT {
            return None;
        }
        let ldir = scale(d, 1.0 / r2.sqrt());
        let mut k = range_window(l.range, r2);
        if let Some(c) = &l.cone {
            k *= c.mask(scale(ldir, -1.0));
        }
        if k <= 0.0 {
            return None;
        }
        if k < 1.0 {
            rgb = scale(rgb, k);
        }
        (ldir, rgb)
    } else {
        (l.vec, l.rgb)
    })
}

/// Direct light at a point, kept apart from the surface's colour and metalness so
/// that those stay per pixel when the light is per vertex or face (PS1 look).
#[derive(Clone, Copy, Default)]
pub(crate) struct Direct {
    /// What a matte white surface would scatter.
    diffuse: V3,
    /// The highlight, by the parts that the surface's own reflectance and white scale.
    own: V3,
    white: V3,
}

impl Direct {
    /// As the second of [`shade`]'s two values, at a point of roughness `roughness`.
    pub(crate) fn at(p: V3, n: V3, v: V3, roughness: f32, lights: &[FrameLight]) -> Direct {
        let a = (roughness * roughness).max(0.002);
        let a2 = a * a;
        let nv = dot(n, v).max(1e-4);
        let peak = 1.0 + 1.0 / (4.0 * (0.25 * a2) * std::f32::consts::PI * a2);
        let mut sum = Direct::default();
        for l in lights {
            let Some((ldir, rgb)) = arriving(l, p, peak) else { continue };
            let nl = dot(n, ldir);
            if nl <= 0.0 {
                continue;
            }
            let vis = l.shadow.as_ref().map_or(1.0, |m| m.lit(p, n));
            if vis <= 0.0 {
                continue;
            }
            let h = norm(add(ldir, v));
            let nh = dot(n, h).max(0.0);
            let fw = (1.0 - dot(v, h).max(0.0)).powi(5);
            let dd = nh * nh * (a2 - 1.0) + 1.0;
            let d = a2 / (std::f32::consts::PI * dd * dd);
            let k = a * 0.5;
            let g = (nl / (nl * (1.0 - k) + k)) * (nv / (nv * (1.0 - k) + k));
            let spec = d * g / (4.0 * nl * nv).max(1e-4);
            let e = scale(rgb, nl * vis);
            sum.diffuse = add(sum.diffuse, scale(e, (1.0 - fw) / std::f32::consts::PI));
            sum.own = add(sum.own, scale(e, spec * (1.0 - fw)));
            sum.white = add(sum.white, scale(e, spec * fw));
        }
        sum
    }

    /// The blend of three corners' light at weights `w`.
    pub(crate) fn mix(c: &[Direct; 3], w: [f32; 3]) -> Direct {
        let of = |v: [V3; 3]| add(add(scale(v[0], w[0]), scale(v[1], w[1])), scale(v[2], w[2]));
        Direct { diffuse: of([c[0].diffuse, c[1].diffuse, c[2].diffuse]), own: of([c[0].own, c[1].own, c[2].own]), white: of([c[0].white, c[1].white, c[2].white]) }
    }

    /// What `s` sends back of it.
    pub(crate) fn on(&self, s: &Surface) -> V3 {
        let f0 = add(scale([0.04; 3], 1.0 - s.metallic), scale(s.base, s.metallic));
        let matte = (1.0 - s.metallic) * (1.0 - (f0[0] + f0[1] + f0[2]) / 3.0);
        add(add(scale(mul(s.base, self.diffuse), matte), mul(f0, self.own)), self.white)
    }
}

/// The first of [`shade`]'s two values: the flat ambient term, the same from every side.
pub(crate) fn ambient_on(s: &Surface, ambient: V3) -> V3 {
    let f0 = add(scale([0.04; 3], 1.0 - s.metallic), scale(s.base, s.metallic));
    scale(add(mul(scale(s.base, 1.0 - s.metallic), ambient), mul(f0, scale(ambient, 0.5))), s.ao)
}

/// Principled-style light: a flat ambient term, then direct light with Lambert
/// diffuse plus GGX specular. Returned apart, as occlusion treats them differently.
pub fn shade(s: &Surface, p: V3, n: V3, v: V3, lights: &[FrameLight], ambient: V3) -> (V3, V3) {
    let f0 = add(scale([0.04; 3], 1.0 - s.metallic), scale(s.base, s.metallic));
    let diff = scale(s.base, (1.0 - s.metallic) / std::f32::consts::PI);
    let a = (s.roughness * s.roughness).max(0.002);
    let a2 = a * a;
    let nv = dot(n, v).max(1e-4);
    let amb = ambient_on(s, ambient);
    let mut col = [0.0; 3];
    // Most the specular lobe can send back per unit of light, to skip lamps too far to matter.
    let k2 = 0.25 * a2;
    let peak = 1.0 + 1.0 / (4.0 * k2 * std::f32::consts::PI * a2);
    for l in lights {
        let Some((ldir, rgb)) = arriving(l, p, peak) else { continue };
        let nl = dot(n, ldir);
        if nl <= 0.0 {
            continue;
        }
        let vis = l.shadow.as_ref().map_or(1.0, |m| m.lit(p, n));
        if vis <= 0.0 {
            continue;
        }
        let h = norm(add(ldir, v));
        let nh = dot(n, h).max(0.0);
        let vh = dot(v, h).max(0.0);
        let dd = nh * nh * (a2 - 1.0) + 1.0;
        let d = a2 / (std::f32::consts::PI * dd * dd);
        let k = a * 0.5;
        let g = (nl / (nl * (1.0 - k) + k)) * (nv / (nv * (1.0 - k) + k));
        let fw = (1.0 - vh).powi(5);
        let f = add(scale(f0, 1.0 - fw), [fw; 3]);
        let spec = scale(f, d * g / (4.0 * nl * nv).max(1e-4));
        let kd = 1.0 - (f[0] + f[1] + f[2]) / 3.0;
        let brdf = add(scale(diff, kd), spec);
        col = add(col, scale(mul(brdf, rgb), nl * vis));
    }
    (amb, col)
}
