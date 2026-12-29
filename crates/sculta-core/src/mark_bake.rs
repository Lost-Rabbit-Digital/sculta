//! Draws marks into the texels of a layered material's atlas. Each texel asks what lies at its
//! place on the surface, so a mark goes over UV seams and never appears mirrored.

use crate::export::srgb_to_linear;
use crate::layers::Layer;
use crate::lettering::{render_text, FONT};
use crate::marks::{Art, Mark, Place, FACING};
use crate::math::Vec3;
use crate::paint::Shape2d;
use rayon::prelude::*;
use texturecraft_geom::{surface_at, Bvh, Mesh, UvGBuffer};

/// Samples per texel, each way.
const GRID: usize = 4;
/// Texels per em lettering is drawn with before it is scaled into the atlas.
const TEXT_PX: f32 = 256.0;
const MAX_IMAGE_SIDE: u32 = 8192;

/// A mark over a whole atlas: linear colour, and how much of each texel it covers.
pub(crate) struct Drawn {
    pub color: Vec<[f32; 3]>,
    pub cover: Vec<f32>,
    pub notes: Vec<String>,
}

/// A piece of surface as big as a texel.
#[derive(Clone, Copy)]
struct Texel {
    at: Vec3,
    across: Vec3,
    down: Vec3,
    normal: Vec3,
}

pub(crate) fn draw(layer: &Layer, mark: &Mark, mesh: &Mesh, gbuf: &UvGBuffer) -> Result<Drawn, String> {
    let texels = Texels::new(mesh, gbuf);
    match mark {
        Mark::Stamp { art, places } => stamp(layer, art, places, &texels),
        Mark::Line { width, paths } => line(layer, *width, paths, mesh, &texels),
    }
}

/// From the baker's axes (Y up) to the script's (Z up).
fn point(p: [f32; 3]) -> Vec3 {
    Vec3::new(f64::from(p[0]), -f64::from(p[2]), f64::from(p[1]))
}

struct Texels<'a> {
    mesh: &'a Mesh,
    gbuf: &'a UvGBuffer,
    /// By triangle: a step of one texel across and down, on the surface.
    steps: Vec<[Vec3; 2]>,
}

impl<'a> Texels<'a> {
    fn new(mesh: &'a Mesh, gbuf: &'a UvGBuffer) -> Self {
        let size = [f64::from(gbuf.width), f64::from(gbuf.height)];
        let steps = mesh.indices.chunks_exact(3).map(|t| {
            let p = [0, 1, 2].map(|k| point(mesh.positions[t[k] as usize].to_array()));
            let uv = [0, 1, 2].map(|k| mesh.uvs[t[k] as usize].to_array().map(f64::from));
            let (e1, e2) = (p[1] - p[0], p[2] - p[0]);
            let [d1, d2] = [1, 2].map(|k| [uv[k][0] - uv[0][0], uv[k][1] - uv[0][1]]);
            let det = d1[0] * d2[1] - d1[1] * d2[0];
            if det.abs() < 1e-18 {
                return [Vec3::ZERO; 2];
            }
            [(e1 * d2[1] - e2 * d1[1]) / (det * size[0]), (e2 * d1[0] - e1 * d2[0]) / (det * size[1])]
        });
        Self { mesh, gbuf, steps: steps.collect() }
    }

    /// What `f` finds at every covered texel, `none` elsewhere.
    fn map<T: Clone + Send + Sync>(&self, none: &T, f: impl Fn(&Texel) -> Option<T> + Sync) -> Vec<T> {
        let one = |i: usize| {
            let s = self.gbuf.surface(self.mesh, i)?;
            let [across, down] = self.steps[s.tri as usize];
            f(&Texel { at: point(s.pos.to_array()), across, down, normal: point(s.geo_nrm.to_array()) })
        };
        (0..self.gbuf.tri.len()).into_par_iter().map(|i| one(i).unwrap_or_else(|| none.clone())).collect()
    }
}

/// Offsets of the samples from a texel's middle, in texels.
fn samples() -> impl Iterator<Item = (f64, f64)> {
    let at = |k: usize| (k as f64 + 0.5) / GRID as f64 - 0.5;
    (0..GRID * GRID).map(move |i| (at(i % GRID), at(i / GRID)))
}

/// An image and its halved copies, colour multiplied by alpha.
struct Pyramid {
    levels: Vec<(usize, usize, Vec<[f32; 4]>)>,
}

impl Pyramid {
    fn new(width: usize, height: usize, texels: Vec<[f32; 4]>) -> Self {
        let mut levels = vec![(width, height, texels)];
        while let Some((w, h, from)) = levels.last().filter(|l| l.0 > 1 || l.1 > 1) {
            let (w, h) = (*w, *h);
            let (nw, nh) = (w.div_ceil(2), h.div_ceil(2));
            let half = (0..nw * nh).map(|i| {
                let (x, y) = (i % nw * 2, i / nw * 2);
                let read = |dx: usize, dy: usize| from[(y + dy).min(h - 1) * w + (x + dx).min(w - 1)];
                let four = [read(0, 0), read(1, 0), read(0, 1), read(1, 1)];
                [0, 1, 2, 3].map(|k| four.iter().map(|p| p[k]).sum::<f32>() * 0.25)
            });
            let half = half.collect();
            levels.push((nw, nh, half));
        }
        Self { levels }
    }

    /// At 0 to 1 across and down, for samples `step` texels of the full image apart.
    fn read(&self, u: f64, v: f64, step: f64) -> [f32; 4] {
        if !(0.0..=1.0).contains(&u) || !(0.0..=1.0).contains(&v) {
            return [0.0; 4];
        }
        let level = step.max(1.0).log2().round() as usize;
        let (w, h, texels) = &self.levels[level.min(self.levels.len() - 1)];
        let (x, y) = (u * *w as f64 - 0.5, v * *h as f64 - 0.5);
        let (fx, fy) = ((x - x.floor()) as f32, (y - y.floor()) as f32);
        let read = |dx: f64, dy: f64| {
            let x = (x.floor() + dx).clamp(0.0, *w as f64 - 1.0) as usize;
            let y = (y.floor() + dy).clamp(0.0, *h as f64 - 1.0) as usize;
            texels[y * w + x]
        };
        let (a, b, c, d) = (read(0.0, 0.0), read(1.0, 0.0), read(0.0, 1.0), read(1.0, 1.0));
        [0, 1, 2, 3].map(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
    }
}

enum Ready<'a> {
    Image(Pyramid),
    Shape(&'a Shape2d),
}

fn stamp(layer: &Layer, art: &Art, places: &[Place], texels: &Texels) -> Result<Drawn, String> {
    // `grow` is the art's half width and height in the place's own measure; `small` is the size
    // of what must stay legible, in the same.
    let (ready, grow, small) = match art {
        Art::Image { data, fit } => {
            let mut reader = image::ImageReader::new(std::io::Cursor::new(&data[..])).with_guessed_format().map_err(|e| e.to_string())?;
            let mut limits = image::Limits::default();
            (limits.max_image_width, limits.max_image_height) = (Some(MAX_IMAGE_SIDE), Some(MAX_IMAGE_SIDE));
            reader.limits(limits);
            let image = reader.decode().map_err(|e| format!("'{}' is not a usable PNG or JPEG: {e}", layer.name))?.to_rgba8();
            let (w, h) = (image.width() as usize, image.height() as usize);
            let pixels = image.pixels().map(|p| {
                let [r, g, b, a] = p.0.map(|v| f32::from(v) / 255.0);
                [srgb_to_linear(r) * a, srgb_to_linear(g) * a, srgb_to_linear(b) * a, a]
            });
            let side = w.max(h) as f64;
            let grow = if *fit { [w as f64 / side, h as f64 / side] } else { [1.0; 2] };
            (Ready::Image(Pyramid::new(w, h, pixels.collect())), grow, None)
        }
        Art::Text { text, font } => {
            let drawn = render_text(font.as_deref().unwrap_or(FONT), 0, text, TEXT_PX, 0.5)?;
            let (w, h) = (drawn.width as usize, drawn.height as usize);
            let capital = f64::from(drawn.capital);
            let pixels = drawn.coverage.iter().map(|c| [f32::from(*c) / 255.0; 4]).collect();
            (Ready::Image(Pyramid::new(w, h, pixels)), [w as f64 / capital, h as f64 / capital], Some(2.0))
        }
        Art::Shape(shape) => (Ready::Shape(shape), [1.0; 2], None),
    };
    let facing: Vec<Vec3> = places.iter().map(Place::normal).collect();
    let reach = match &ready {
        Ready::Shape(shape) => [shape.extent(); 2],
        Ready::Image(_) => grow,
    };

    // Colour times cover, cover, and how many texels one unit of the place is long.
    let found = texels.map(&([0.0f32; 4], 0.0f64), |t| {
        let (mut out, mut density) = ([0.0f32; 4], 0.0f64);
        for (place, facing) in places.iter().zip(&facing) {
            if t.normal.dot(*facing) < FACING {
                continue;
            }
            let ([x, y, z], [ax, ay, _], [dx, dy, _]) = (place.local(t.at), place.local_dir(t.across), place.local_dir(t.down));
            let (wide, high) = (ax.abs() + dx.abs(), ay.abs() + dy.abs());
            if z.abs() > 1.0 || x.abs() > reach[0] + wide || y.abs() > reach[1] + high {
                continue;
            }
            density = density.max(1.0 / ax.hypot(dx).max(ay.hypot(dy)).max(1e-12));
            let mut sum = [0.0f32; 4];
            for (sx, sy) in samples() {
                let (px, py) = (x + ax * sx + dx * sy, y + ay * sx + dy * sy);
                let texel = match &ready {
                    Ready::Image(image) => {
                        let (w, h, _) = &image.levels[0];
                        let step = (wide / grow[0] * *w as f64).max(high / grow[1] * *h as f64) * 0.5 / GRID as f64;
                        image.read(px / grow[0] * 0.5 + 0.5, 0.5 - py / grow[1] * 0.5, step)
                    }
                    Ready::Shape(shape) => [f32::from(u8::from(shape.sdf([px, py]) <= 0.0)); 4],
                };
                (0..4).for_each(|k| sum[k] += texel[k] / (GRID * GRID) as f32);
            }
            (0..4).for_each(|k| out[k] = sum[k] + out[k] * (1.0 - sum[3]));
        }
        Some((out, density))
    });
    let mut notes = Vec::new();
    if !found.iter().any(|f| f.0[3] > 0.0) {
        notes.push(format!("'{}' shows nowhere: nothing faces it within its depth", layer.name));
    }
    let density = found.iter().filter(|f| f.0[3] > 0.0).map(|f| f.1).fold(0.0, f64::max);
    if let Some(high) = small.map(|s| s * density).filter(|h| *h > 0.0 && *h < 12.0) {
        notes.push(format!("the letters of '{}' are {high:.0} texels high and hard to read; make them bigger or raise atlas=", layer.name));
    }
    let color = found.iter().map(|(c, _)| if c[3] > 0.0 { [c[0], c[1], c[2]].map(|v| v / c[3]) } else { [1.0; 3] }).collect();
    Ok(Drawn { color, cover: found.iter().map(|f| f.0[3]).collect(), notes })
}

/// A point on the surface, and which way the surface faces there.
#[derive(Clone, Copy)]
struct OnSurface {
    at: Vec3,
    normal: Vec3,
}

/// Neighbouring pieces of a line, and a ball around them.
struct Run {
    pieces: Vec<[OnSurface; 2]>,
    center: Vec3,
    radius: f64,
}

fn line(layer: &Layer, width: f64, paths: &[Vec<Vec3>], mesh: &Mesh, texels: &Texels) -> Result<Drawn, String> {
    const MOST: usize = 200_000;
    let bvh = Bvh::new(mesh);
    let snap = |p: Vec3| -> Option<OnSurface> {
        let hit = bvh.nearest([p.x as f32, p.z as f32, -p.y as f32].into(), f32::MAX, &|_| true)?;
        let s = surface_at(mesh, hit.tri, hit.u, hit.v)?;
        Some(OnSurface { at: point(s.pos.to_array()), normal: point(s.geo_nrm.to_array()) })
    };
    let step = width * 0.25;
    let (mut pieces, mut gap) = (Vec::new(), None);
    for path in paths {
        for ends in path.windows(2) {
            let parts = ((ends[1] - ends[0]).len() / step).ceil().max(1.0);
            if parts > MOST as f64 || pieces.len() > MOST {
                return Err(format!("'{}' is too long for its width", layer.name));
            }
            let points: Vec<OnSurface> = (0..=parts as usize).filter_map(|i| snap(ends[0].lerp(ends[1], i as f64 / parts))).collect();
            for two in points.windows(2) {
                if let Some(missed) = follow(&snap, two[0], two[1], step * 1.5, 32, &mut pieces) {
                    gap = Some(missed);
                }
            }
        }
    }
    let runs: Vec<Run> = pieces.chunks(32).map(|pieces| {
        let ends = || pieces.iter().flatten().map(|e| e.at);
        let center = ends().fold(Vec3::ZERO, |a, b| a + b) / (pieces.len() * 2) as f64;
        Run { pieces: pieces.to_vec(), center, radius: ends().map(|p| (p - center).len()).fold(0.0, f64::max) }
    }).collect();

    let half = width * 0.5;
    let found = texels.map(&(0.0f32, 0.0f64), |t| {
        let texel = t.across.len().max(t.down.len());
        let reach = half + texel;
        let near: Vec<&[OnSurface; 2]> = runs
            .iter()
            .filter(|r| (t.at - r.center).len() <= r.radius + reach)
            .flat_map(|r| &r.pieces)
            .filter(|[a, b]| a.normal.dot(t.normal).max(b.normal.dot(t.normal)) > -0.2 && distance(t.at, a.at, b.at) <= reach)
            .collect();
        if near.is_empty() {
            return None;
        }
        let inside = samples().filter(|(x, y)| {
            let p = t.at + t.across * *x + t.down * *y;
            near.iter().any(|[a, b]| distance(p, a.at, b.at) <= half)
        });
        Some((inside.count() as f32 / (GRID * GRID) as f32, width / texel.max(1e-12)))
    });
    let mut notes = Vec::new();
    if let Some([a, b]) = gap {
        notes.push(format!(
            "'{}' has a gap between ({:.3}, {:.3}, {:.3}) and ({:.3}, {:.3}, {:.3}): it goes through the part there; add points along the surface",
            layer.name, a.x, a.y, a.z, b.x, b.y, b.z
        ));
    }
    let texels_wide = found.iter().filter(|f| f.0 > 0.0).map(|f| f.1).fold(0.0, f64::max);
    if texels_wide < 1.5 {
        notes.push(format!("'{}' is {texels_wide:.1} texels wide and hardly shows; make it wider or raise atlas=", layer.name));
    }
    Ok(Drawn { color: vec![[1.0; 3]; found.len()], cover: found.iter().map(|f| f.0).collect(), notes })
}

/// Join two points along the surface by halving the way between them. Returns the ends of a gap
/// that halving does not close.
fn follow(
    snap: &impl Fn(Vec3) -> Option<OnSurface>,
    a: OnSurface,
    b: OnSurface,
    step: f64,
    left: u32,
    out: &mut Vec<[OnSurface; 2]>,
) -> Option<[Vec3; 2]> {
    let far = (b.at - a.at).len();
    if far <= step {
        out.push([a, b]);
        return None;
    }
    let Some(mid) = snap(a.at.lerp(b.at, 0.5)).filter(|_| left > 0) else { return Some([a.at, b.at]) };
    let stuck = |end: &OnSurface| (mid.at - end.at).len() < far * 1e-3;
    if stuck(&a) || stuck(&b) {
        return Some([a.at, b.at]);
    }
    let first = follow(snap, a, mid, step, left - 1, out);
    first.or(follow(snap, mid, b, step, left - 1, out))
}

fn distance(p: Vec3, a: Vec3, b: Vec3) -> f64 {
    let ab = b - a;
    let t = if ab.len_sq() > 0.0 { ((p - a).dot(ab) / ab.len_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (p - a - ab * t).len()
}
