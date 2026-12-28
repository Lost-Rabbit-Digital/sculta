//! The textures of the weapon material: `base_data` and the two zone masks.

use crate::noise::Random;
use crate::tree::Tree;
use crate::wear::{Shape, Zone, ZONES};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use rayon::prelude::*;
use sculta_core::math::Vec3;
use sculta_core::PolyMesh;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::{PI, TAU};

/// Rays are cast in millimetres.
const MM: f64 = 1000.0;
/// How far a surface is looked for: what is nearer makes a crevice, then what makes a shadow.
const REACH: [f64; 2] = [4.0, 25.0];
/// Rays start this far off the surface.
const SKIN: f64 = 1e-3;
const SKY_RAYS: usize = 32;
/// Radius around a place, and how much a bend within it counts, for [`Shape::edge`].
const EDGES: [(f64, f64); 2] = [(2.5, 9.0), (7.0, 8.0)];
const EDGE_RAYS: usize = 16;
/// Turn between samples that spreads them evenly on a disc.
const GOLDEN_ANGLE: f64 = 2.399_963_229_728_653;
/// Height of the relief for a step of 1, in metres.
const RELIEF: f64 = 0.0004;
/// Samples per texel and side for the wear and the relief.
const FINE: usize = 2;
/// The slope of the relief is taken over this share of a texel, so that fine grain keeps its depth.
const SLOPE_STEP: f64 = 0.1;
const NOBODY: u32 = u32::MAX;

/// The images, as PNG files.
#[derive(Debug, Clone)]
pub struct Textures {
    /// Red and green: normal, with red turned round. Blue: occlusion. Alpha: wear mask.
    pub base_data: Vec<u8>,
    /// One channel per row of the colour table, rows 0 to 3 and 4 to 7, at half the size.
    pub zones: [Vec<u8>; 2],
    /// Colours of the zones for the colour table, as JSON: row, column, `#RRGGBB`.
    pub lut_rows: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneReport {
    pub zone: String,
    /// Row of the colour table.
    pub row: usize,
    /// Share of the texels in use.
    pub share: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TextureReport {
    pub size: u32,
    pub zones: Vec<ZoneReport>,
    /// Wear mask at 1, 5, 50, 95 and 99 % of the texels in use.
    pub wear_percentiles: [u8; 5],
}

/// What a material of a name of your own stands for.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct ZoneUse {
    /// The zone whose wear and relief it takes.
    pub like: String,
    /// The row of the colour table it uses, 0 to 7.
    pub row: usize,
    /// Cut panel seams and rows of rivets into the relief.
    #[serde(default)]
    pub panels: Option<Panels>,
}

/// Staggered sheet panels, in metres.
#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(default)]
pub struct Panels {
    pub width: f64,
    pub height: f64,
    /// Width of the seam between two panels.
    pub groove: f64,
    /// Rivets sit this far apart, within `band` of a seam.
    pub rivet: f64,
    pub rivet_radius: f64,
    pub band: f64,
}

impl Default for Panels {
    fn default() -> Self {
        Self { width: 1.1, height: 0.55, groove: 0.009, rivet: 0.09, rivet_radius: 0.009, band: 0.04 }
    }
}

/// Depth of a seam and height of a rivet, in millimetres.
const SEAM_DEPTH: f64 = 1.5;
const RIVET_HEIGHT: f64 = 1.5;

impl Panels {
    /// Height in millimetres at `at` (millimetres) on a face that looks along `normal`. The pattern
    /// is laid along the axis the face looks most along.
    fn height_at(&self, at: Vec3, normal: Vec3) -> f64 {
        let [x, y, z] = (at * (1.0 / MM)).to_array();
        let [a, b, c] = normal.to_array().map(f64::abs);
        let (u, v) = if a >= b && a >= c {
            (y, z)
        } else if b >= c {
            (x, z)
        } else {
            (x, y)
        };
        let row = (v / self.height).floor();
        let along = u + self.width * 0.5 * row.rem_euclid(2.0);
        let gap = |value: f64, pitch: f64| {
            let over = value.rem_euclid(pitch);
            over.min(pitch - over)
        };
        let seam = gap(v, self.height).min(gap(along, self.width));
        let half = self.groove * 0.5;
        if seam < half {
            return -SEAM_DEPTH * (1.0 - (seam / half).powi(2));
        }
        if seam > half + self.band {
            return 0.0;
        }
        let out = (gap(u, self.rivet).powi(2) + gap(v, self.rivet).powi(2)).sqrt() / self.rivet_radius;
        RIVET_HEIGHT * (1.0 - out * out).max(0.0)
    }
}

/// By material name. A name that is not here is read as a zone name.
pub type ZoneMap = BTreeMap<String, ZoneUse>;

/// A part with its final UVs.
pub struct Part<'a> {
    pub name: &'a str,
    pub mesh: &'a PolyMesh,
    /// Per face, whether its patch was made for it.
    pub own_patch: &'a [bool],
    pub joint: &'a str,
}

struct Triangle {
    corners: [Vec3; 3],
    normal: Vec3,
    /// In texels, from the top left.
    uv: [[f64; 2]; 3],
    /// Number in [`ZONES`].
    zone: usize,
    /// Row of the colour table.
    row: usize,
    panels: Option<Panels>,
    /// Edges are looked for among the parts of one joint.
    joint: usize,
    own_patch: bool,
}

/// The surface under a texel, in millimetres.
struct Place<'a> {
    triangle: &'a Triangle,
    at: Vec3,
    /// Way over the surface from one texel to the next, right and up.
    right: Vec3,
    up: Vec3,
}

/// Bake the textures of `parts`, whose lengths are in units of `metres`.
pub fn bake(parts: &[Part], size: u32, metres: f64, zones: &ZoneMap) -> Result<(Textures, TextureReport), String> {
    let triangles = triangles(parts, size, metres * MM, zones)?;
    let side = size as usize;
    let owners = owners(&triangles, side);
    let used: Vec<usize> = (0..owners.len()).filter(|&i| owners[i] != NOBODY).collect();
    if used.is_empty() {
        return Err("the model has no surface to bake".into());
    }
    let place = |texel: usize, dx: f64, dy: f64| triangles[owners[texel] as usize].place(texel, side, dx, dy);

    let shapes = shapes(&triangles, &owners, side);
    let shapes = smooth(&shapes, &owners, side);

    let mut data = vec![[0_u8; 4]; owners.len()];
    data.par_iter_mut().enumerate().filter(|(i, _)| owners[*i] != NOBODY).for_each(|(i, out)| {
        let mut wear = 0.0;
        let mut normal = Vec3::ZERO;
        let zone = &ZONES[triangles[owners[i] as usize].zone];
        for s in 0..FINE * FINE {
            let mid = |k: usize| (k as f64 + 0.5) / FINE as f64;
            let place = place(i, mid(s % FINE), mid(s / FINE));
            wear += zone.wear(place.at * (1.0 / MM), place.triangle.normal, &shapes[i]);
            normal += seams(&place, relief(zone, &place, &shapes[i]));
        }
        let occlusion = byte(shapes[i].open[1]).max(zone.occlusion_floor);
        let [x, y] = encode(normal);
        *out = [x, y, occlusion, zone.level(wear / (FINE * FINE) as f64)];
    });

    let report = report(size, &used, &data, |i| triangles[owners[i] as usize].zone);
    let nearest = fill(&used, side);
    let data: Vec<u8> = nearest.iter().flat_map(|&i| data[i]).collect();
    let half = side / 2;
    let mut zones = [vec![0_u8; half * half * 4], vec![0_u8; half * half * 4]];
    for i in 0..half * half {
        let texel = nearest[i / half * 2 * side + i % half * 2];
        let row = triangles[owners[texel] as usize].row;
        zones[row / 4][i * 4 + row % 4] = 255;
    }
    let textures = Textures { base_data: png(&data, size)?, zones: [png(&zones[0], size / 2)?, png(&zones[1], size / 2)?], lut_rows: lut_rows()? };
    Ok((textures, report))
}

fn triangles(parts: &[Part], size: u32, mm: f64, map: &ZoneMap) -> Result<Vec<Triangle>, String> {
    let mut joints: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for part in parts {
        let joint = joints.iter().position(|j| *j == part.joint).unwrap_or_else(|| {
            joints.push(part.joint);
            joints.len() - 1
        });
        for (f, face) in part.mesh.faces.iter().enumerate() {
            let material = part.mesh.materials.get(usize::from(face.mat_id)).or(part.mesh.materials.last());
            let name = material.map(|m| m.name.as_str());
            let own = name.and_then(|n| map.get(n));
            let zone = own.map_or(name, |u| Some(u.like.as_str())).and_then(Zone::of).ok_or_else(|| no_zone(part.name, name))?;
            let row = own.map_or(zone.row, |u| u.row);
            if row > 7 {
                return Err(format!("zone '{}' uses row {row}; the colour table has rows 0 to 7", name.unwrap_or_default()));
            }
            let zone = ZONES.iter().position(|z| z == zone).unwrap_or_default();
            for t in part.mesh.triangulate_face_corners(f) {
                let corners = t.map(|c| part.mesh.verts[face.verts[c]] * mm);
                let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]);
                let uv = t.map(|c| {
                    let [u, v] = face.uvs[c].map(f64::from);
                    [u * f64::from(size), (1.0 - v) * f64::from(size)]
                });
                out.push(Triangle { corners, normal: normal.normalized(), uv, zone, row, panels: own.and_then(|u| u.panels), joint, own_patch: part.own_patch[f] });
            }
        }
    }
    Ok(out)
}

fn no_zone(part: &str, material: Option<&str>) -> String {
    let has = material.map_or("faces without a material".into(), |m| format!("the material '{m}'"));
    let names: Vec<&str> = ZONES.iter().map(|z| z.name).collect();
    format!("part '{part}' has {has}; textures need a material named {}, or one of these with an ending like _2", names.join(", "))
}

impl Triangle {
    fn has_area(&self) -> bool {
        self.normal.len_sq() > 0.5
    }

    /// Twice its area in the texture; negative if it runs clockwise there.
    fn uv_area(&self) -> f64 {
        let [a, b, c] = self.uv;
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    }

    /// The surface at `dx`, `dy` inside a texel, or in the plane beyond the triangle.
    fn place(&self, texel: usize, side: usize, dx: f64, dy: f64) -> Place<'_> {
        let [a, b, c] = self.uv;
        let (p, q) = (self.corners[1] - self.corners[0], self.corners[2] - self.corners[0]);
        let area = self.uv_area();
        let right = (p * (c[1] - a[1]) - q * (b[1] - a[1])) * (1.0 / area);
        let down = (q * (b[0] - a[0]) - p * (c[0] - a[0])) * (1.0 / area);
        let (x, y) = ((texel % side) as f64 + dx, (texel / side) as f64 + dy);
        Place { triangle: self, at: self.corners[0] + right * (x - a[0]) + down * (y - a[1]), right, up: down * -1.0 }
    }
}

/// The triangle that each texel shows, by the middle of the texel.
fn owners(triangles: &[Triangle], side: usize) -> Vec<u32> {
    let mut out = vec![NOBODY; side * side];
    for (n, t) in triangles.iter().enumerate().filter(|(_, t)| t.own_patch && t.has_area()) {
        let area = t.uv_area();
        if area.abs() < 1e-9 {
            continue;
        }
        let range = |axis: usize| {
            let ends = t.uv.map(|c| c[axis]);
            let lo = ends.into_iter().fold(f64::INFINITY, f64::min);
            let hi = ends.into_iter().fold(0.0, f64::max);
            (lo - 0.5).ceil().max(0.0) as usize..((hi + 0.5).floor() as usize).min(side)
        };
        for y in range(1) {
            for x in range(0) {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let inside = (0..3).all(|k| {
                    let (a, b) = (t.uv[k], t.uv[(k + 1) % 3]);
                    ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) / area >= -1e-9
                });
                let texel = &mut out[y * side + x];
                if inside && *texel == NOBODY {
                    *texel = n as u32;
                }
            }
        }
    }
    out
}

/// What the rays find at every texel in use.
fn shapes(triangles: &[Triangle], owners: &[u32], side: usize) -> Vec<Shape> {
    let rays = Rays::new(triangles);
    let mut out = vec![Shape::default(); owners.len()];
    out.par_iter_mut().enumerate().filter(|(i, _)| owners[*i] != NOBODY).for_each(|(i, shape)| {
        *shape = rays.shape(&triangles[owners[i] as usize].place(i, side, 0.5, 0.5), &mut Random::new(i as u64));
    });
    out
}

/// The triangles, and where rays go from a place on them.
struct Rays<'a> {
    triangles: &'a [Triangle],
    all: Tree,
    /// Per joint, the triangles of its parts.
    joints: Vec<Tree>,
    /// Even spread over the sky, more of it straight up: distance from the middle, and angle.
    sky: [(f64, f64); SKY_RAYS],
    /// Spread over a disc of radius 1 as [`falloff`] has it.
    disc: [(f64, f64); EDGE_RAYS],
}

impl<'a> Rays<'a> {
    fn new(triangles: &'a [Triangle]) -> Self {
        let spread = |i: usize, n: usize| ((i as f64 + 0.5) / n as f64, i as f64 * GOLDEN_ANGLE);
        let tree = |keep: &dyn Fn(&Triangle) -> bool| {
            Tree::new(triangles.iter().enumerate().filter(|(_, t)| t.has_area() && keep(t)).map(|(i, t)| (i, t.corners)))
        };
        let joints = triangles.iter().map(|t| t.joint + 1).max().unwrap_or(0);
        Self {
            triangles,
            all: tree(&|_| true),
            joints: (0..joints).map(|joint| tree(&|t| t.joint == joint)).collect(),
            sky: std::array::from_fn(|i| {
                let (share, angle) = spread(i, SKY_RAYS);
                (share.sqrt(), angle)
            }),
            disc: std::array::from_fn(|i| {
                let (share, angle) = spread(i, EDGE_RAYS);
                (falloff_radius(share), angle)
            }),
        }
    }

    fn shape(&self, place: &Place, random: &mut Random) -> Shape {
        let normal = place.triangle.normal;
        let right = place.right.normalized();
        let axes = [normal, right, normal.cross(right)];
        Shape {
            open: self.open(place.at, axes, random.next() * TAU),
            edge: EDGES.map(|(radius, gain)| {
                let bend = self.mean_normal(place, axes, radius, random.next() * TAU).dot(normal);
                ((1.0 - bend) * gain).clamp(0.0, 1.0)
            }),
        }
    }

    /// Share of the rays into the sky that get as far as each [`REACH`].
    fn open(&self, at: Vec3, [normal, right, other]: [Vec3; 3], turn: f64) -> [f64; 2] {
        let mut open = [0_usize; 2];
        for (r, angle) in self.sky {
            let (sin, cos) = (angle + turn).sin_cos();
            let ray = normal * (1.0 - r * r).sqrt() + right * (r * cos) + other * (r * sin);
            let mut hit = f64::INFINITY;
            self.all.hits(at + normal * SKIN, ray, REACH[1], |t, _| {
                hit = t;
                // Nearer than the shortest reach, the exact distance is of no use.
                if t < REACH[0] { 0.0 } else { t }
            });
            for (open, reach) in open.iter_mut().zip(REACH) {
                *open += usize::from(hit >= reach);
            }
        }
        open.map(|n| n as f64 / SKY_RAYS as f64)
    }

    /// Mean direction of the surfaces within `radius`, the near ones counting most. At a sharp edge
    /// it is the normal of a rounded one. The first of `axes` is the normal at the place.
    ///
    /// Lines through a ball around the place find the surfaces. They run along three axes, so that
    /// no surface is missed for lying along the lines, and each find is weighed by how likely it was.
    fn mean_normal(&self, place: &Place, axes: [Vec3; 3], radius: f64, turn: f64) -> Vec3 {
        const SHARE: [f64; 3] = [0.5, 0.25, 0.25];
        let joined = &self.joints[place.triangle.joint];
        let mut sum = Vec3::ZERO;
        for (i, (r, angle)) in self.disc.into_iter().enumerate() {
            let axis = [0, 1, 0, 2][i % 4];
            let (sin, cos) = (angle + turn).sin_cos();
            let (line, a, b) = (axes[axis], axes[(axis + 1) % 3], axes[(axis + 2) % 3]);
            let reach = radius * (1.0 - r * r).sqrt();
            let start = place.at + (a * cos + b * sin) * (r * radius) + line * reach;
            joined.hits(start, line * -1.0, 2.0 * reach, |t, hit| {
                let normal = self.triangles[hit].normal;
                let off = start - line * t - place.at;
                let square = off.len_sq();
                let likely: f64 = (0..3)
                    .map(|k| {
                        let aside = (square - axes[k].dot(off).powi(2)).max(0.0).sqrt();
                        SHARE[k] * falloff(aside / radius) * axes[k].dot(normal).abs()
                    })
                    .sum();
                if likely > 0.0 {
                    sum += normal * (falloff(square.sqrt() / radius) / likely);
                }
                2.0 * reach
            });
        }
        if sum.len_sq() > 1e-12 { sum.normalized() } else { place.triangle.normal }
    }
}

/// How much a surface counts at a distance of 0..1; over the disc it adds up to 1.
fn falloff(r: f64) -> f64 {
    10.0 / PI * (1.0 - r).max(0.0).powi(3)
}

/// The radius with a share of [`falloff`] inside it.
fn falloff_radius(share: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let r: f64 = (lo + hi) * 0.5;
        if 1.0 - (1.0 - r).powi(4) * (1.0 + 4.0 * r) < share {
            lo = r;
        } else {
            hi = r;
        }
    }
    lo
}

/// Average over the 3 by 3 texels in use, against the grain of the few rays.
fn smooth(shapes: &[Shape], owners: &[u32], side: usize) -> Vec<Shape> {
    (0..shapes.len())
        .into_par_iter()
        .map(|i| {
            if owners[i] == NOBODY {
                return Shape::default();
            }
            let (x, y) = (i % side, i / side);
            let (mut sum, mut count) = (Shape::default(), 0.0);
            for y in y.saturating_sub(1)..(y + 2).min(side) {
                for j in (x.saturating_sub(1)..(x + 2).min(side)).map(|x| y * side + x).filter(|&j| owners[j] != NOBODY) {
                    for k in 0..2 {
                        sum.edge[k] += shapes[j].edge[k];
                        sum.open[k] += shapes[j].open[k];
                    }
                    count += 1.0;
                }
            }
            Shape { edge: sum.edge.map(|v| v / count), open: sum.open.map(|v| v / count) }
        })
        .collect()
}

/// Normal of the fine relief at a place: x to the right in the texture, y up, z out.
fn relief(zone: &Zone, place: &Place, shape: &Shape) -> Vec3 {
    let height = |at: Vec3| zone.height(at * (1.0 / MM), place.triangle.normal, shape);
    let here = height(place.at);
    let slope = |step: Vec3| (height(place.at + step * SLOPE_STEP) - here) / (step.len() * SLOPE_STEP / MM).max(1e-9);
    let tilted = Vec3::new(-slope(place.right) * RELIEF, -slope(place.up) * RELIEF, 1.0).normalized();
    (tilted * zone.relief + Vec3::Z * (1.0 - zone.relief)).normalized()
}

/// Tilt `normal` by the slope of the panel seams and rivets at `place`.
fn seams(place: &Place, normal: Vec3) -> Vec3 {
    let Some(panels) = place.triangle.panels else {
        return normal;
    };
    let height = |at: Vec3| panels.height_at(at, place.triangle.normal);
    let here = height(place.at);
    // Height and way are both in millimetres. The step stays inside a seam also on a coarse texture.
    let slope = |way: Vec3| {
        let step = way * (0.5 / way.len()).min(1.0);
        (height(place.at + step) - here) / step.len().max(1e-9)
    };
    (normal + Vec3::new(-slope(place.right), -slope(place.up), 0.0)).normalized()
}

/// Red and green of a normal. The weapon shader turns x round, so it is stored turned round.
fn encode(normal: Vec3) -> [u8; 2] {
    let n = normal.normalized();
    [byte(0.5 - 0.5 * n.x), byte(0.5 + 0.5 * n.y)]
}

fn byte(v: f64) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Per texel, the nearest one in use, so that small versions of the texture show no gaps.
fn fill(used: &[usize], side: usize) -> Vec<usize> {
    let mut out = vec![usize::MAX; side * side];
    for &i in used {
        out[i] = i;
    }
    let mut open: VecDeque<usize> = used.iter().copied().collect();
    while let Some(i) = open.pop_front() {
        let (x, y) = (i % side, i / side);
        let around = [(x > 0).then(|| i - 1), (x + 1 < side).then(|| i + 1), (y > 0).then(|| i - side), (y + 1 < side).then(|| i + side)];
        for next in around.into_iter().flatten() {
            if out[next] == usize::MAX {
                out[next] = out[i];
                open.push_back(next);
            }
        }
    }
    out
}

fn report(size: u32, used: &[usize], data: &[[u8; 4]], zone: impl Fn(usize) -> usize) -> TextureReport {
    let mut texels = [0_usize; ZONES.len()];
    let mut wear: Vec<u8> = Vec::with_capacity(used.len());
    for &i in used {
        texels[zone(i)] += 1;
        wear.push(data[i][3]);
    }
    wear.sort_unstable();
    let zones = ZONES.iter().zip(texels).filter(|(_, n)| *n > 0);
    TextureReport {
        size,
        zones: zones.map(|(z, n)| ZoneReport { zone: z.name.into(), row: z.row, share: n as f64 / used.len() as f64 }).collect(),
        wear_percentiles: [1, 5, 50, 95, 99].map(|p| wear[(wear.len() - 1) * p / 100]),
    }
}

fn lut_rows() -> Result<String, String> {
    let mut rows: BTreeMap<String, BTreeMap<&str, &str>> = BTreeMap::new();
    for zone in &ZONES {
        rows.insert(zone.row.to_string(), zone.colours.iter().copied().collect());
    }
    // Row 0 is what the shader falls back to.
    rows.insert("0".into(), ZONES[0].colours.iter().copied().collect());
    serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())
}

fn png(rgba: &[u8], side: u32) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(rgba, side, side, ExtendedColorType::Rgba8).map_err(|e| format!("write a texture: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One flat square metre laid 1:1 on a texture, so directions are easy to tell.
    fn flat() -> Triangle {
        Triangle {
            corners: [Vec3::ZERO, Vec3::X * MM, Vec3::Y * MM],
            normal: Vec3::Z,
            uv: [[0.0, 64.0], [64.0, 64.0], [0.0, 0.0]],
            zone: 0,
            row: 0,
            panels: None,
            joint: 0,
            own_patch: true,
        }
    }

    #[test]
    fn a_texel_finds_its_place_with_right_and_up_as_the_texture_shows_them() {
        let t = flat();
        let place = t.place(63 * 64, 64, 0.5, 0.5);
        let texel = MM / 64.0;
        assert!((place.at - Vec3::new(0.5, 0.5, 0.0) * texel).len() < 1e-9, "{:?}", place.at);
        assert!((place.right - Vec3::X * texel).len() < 1e-9 && (place.up - Vec3::Y * texel).len() < 1e-9);
    }

    /// The shader reads 1 - red, and green upward.
    #[test]
    fn a_surface_facing_right_and_up_is_dark_in_red_and_bright_in_green() {
        let [red, green] = encode(Vec3::new(0.3, 0.3, 0.9));
        assert!(red < 100 && green > 155, "{red} {green}");
    }

    #[test]
    fn a_slope_that_rises_to_the_right_faces_left() {
        let (t, zone) = (flat(), &ZONES[0]);
        let shape = Shape { open: [1.0; 2], ..Shape::default() };
        let mut agree = 0;
        for i in 0..200 {
            let mut place = t.place(i * 17 % 2000 + 64, 64, 0.5, 0.5);
            (place.right, place.up) = (Vec3::X * 0.1, Vec3::Y * 0.1);
            let height = |at: Vec3| zone.height(at * (1.0 / MM), Vec3::Z, &shape);
            let rises = height(place.at + place.right * SLOPE_STEP) > height(place.at);
            agree += usize::from(rises == (relief(zone, &place, &shape).x < 0.0));
        }
        assert_eq!(agree, 200);
    }

    #[test]
    fn the_falloff_adds_up_to_one() {
        let sum: f64 = (0..1000).map(|i| (f64::from(i) + 0.5) / 1000.0).map(|r| falloff(r) * TAU * r / 1000.0).sum();
        assert!((sum - 1.0).abs() < 1e-3, "{sum}");
        assert!((falloff_radius(1.0) - 1.0).abs() < 1e-2 && falloff_radius(0.0) < 1e-9);
    }
}
