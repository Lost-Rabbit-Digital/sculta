//! Survey grids as height maps: GeoTIFF files, and text files with a line `x y z` per point.

use crate::terrain::{HeightMap, Survey};

/// Largest grid read, points per side and in all.
const MAX_SIDE: usize = 8192;
const MAX_POINTS: usize = 4097 * 4097;
/// Values beyond this stand for a point without a height.
const NO_DATA: f64 = 1e30;

pub(crate) fn is_tiff(b: &[u8]) -> bool {
    [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"].iter().any(|m| b.starts_with(*m))
}

fn fits(w: usize, h: usize) -> Result<(), String> {
    if w < 2 || h < 2 {
        return Err(format!("the grid is {w} x {h} points; it needs 2 or more each way"));
    }
    if w.max(h) > MAX_SIDE || w * h > MAX_POINTS {
        return Err(format!("the grid is {w} x {h} points; the limit is {MAX_SIDE} per side and {MAX_POINTS} in all"));
    }
    Ok(())
}

/// Rows from the top (+Y), `NaN` where there is no height.
fn grid(w: usize, h: usize, mut z: Vec<f64>, size: Option<(f64, f64)>) -> Result<HeightMap, String> {
    let filled = fill(w, h, &mut z)?;
    let (lo, hi) = z.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &v| (a.min(v), b.max(v)));
    let top = if hi > lo { hi - lo } else { 1.0 };
    Ok(HeightMap {
        width: w,
        height: h,
        values: z.into_iter().map(|v| (v - lo) as f32).collect(),
        top: top as f32,
        survey: Some(Survey { size, heights: (lo, lo + top), filled }),
    })
}

/// Give points without a height the average of those next to them, from the edges of a gap inwards.
fn fill(w: usize, h: usize, z: &mut [f64]) -> Result<usize, String> {
    let around = |i: usize| {
        let (x, y) = (i % w, i / w);
        (y.saturating_sub(1)..=(y + 1).min(h - 1)).flat_map(move |j| (x.saturating_sub(1)..=(x + 1).min(w - 1)).map(move |k| j * w + k)).filter(move |&k| k != i)
    };
    let missing = z.iter().filter(|v| v.is_nan()).count();
    if missing == z.len() {
        return Err("none of its points has a height".into());
    }
    let mut edge: Vec<usize> = (0..z.len()).filter(|&i| z[i].is_nan() && around(i).any(|k| !z[k].is_nan())).collect();
    while !edge.is_empty() {
        let found: Vec<f64> = edge
            .iter()
            .map(|&i| {
                let (sum, n) = around(i).map(|k| z[k]).filter(|v| !v.is_nan()).fold((0.0, 0), |(s, n), v| (s + v, n + 1));
                sum / f64::from(n)
            })
            .collect();
        for (&i, v) in edge.iter().zip(found) {
            z[i] = v;
        }
        let mut next: Vec<usize> = edge.iter().flat_map(|&i| around(i)).filter(|&k| z[k].is_nan()).collect();
        next.sort_unstable();
        next.dedup();
        edge = next;
    }
    Ok(missing)
}

/// First value, step and count of the evenly spaced places that `values` are at.
fn spacing(values: impl Iterator<Item = f64>, name: &str) -> Result<(f64, f64, usize), String> {
    let mut v: Vec<f64> = values.collect();
    v.sort_unstable_by(f64::total_cmp);
    v.dedup();
    let mut gaps: Vec<f64> = v.windows(2).map(|p| p[1] - p[0]).collect();
    let (Some(&lo), Some(&hi), false) = (v.first(), v.last(), gaps.is_empty()) else {
        return Err(format!("all points have the same {name}"));
    };
    gaps.sort_unstable_by(f64::total_cmp);
    let steps = ((hi - lo) / gaps[gaps.len() / 2]).round();
    if !steps.is_finite() || steps >= MAX_POINTS as f64 {
        return Err(format!("its points are too far apart along {name} to grid: that is more than {MAX_POINTS} points"));
    }
    let step = (hi - lo) / steps;
    if v.iter().any(|x| { let s = (x - lo) / step; (s - s.round()).abs() > 0.1 }) {
        return Err(format!("its points are not on an even grid along {name}; grid the survey first (scattered soundings are not joined up here)"));
    }
    Ok((lo, step, steps as usize + 1))
}

/// Points as text, one `x y z` a line in metres, apart by spaces, tabs, commas or semicolons, in any
/// order. Lines before the first point are taken for a heading, and `#` starts a comment.
pub fn read_xyz(text: &str) -> Result<HeightMap, String> {
    let mut points: Vec<[f64; 3]> = Vec::new();
    for (i, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut n = line.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|t| !t.is_empty()).map(|t| t.parse::<f64>().ok());
        match (n.next().flatten(), n.next().flatten(), n.next().flatten()) {
            (Some(x), Some(y), Some(z)) if x.is_finite() && y.is_finite() => points.push([x, y, z]),
            _ if points.is_empty() && i < 100 => {}
            _ if points.is_empty() => break,
            _ => return Err(format!("line {}: expected `x y z`", i + 1)),
        }
        if points.len() > MAX_POINTS {
            return Err(format!("more than {MAX_POINTS} points"));
        }
    }
    if points.is_empty() {
        return Err("not a PNG or JPEG image, a GeoTIFF or lines of `x y z`".into());
    }
    let (x0, dx, w) = spacing(points.iter().map(|p| p[0]), "x")?;
    let (y0, dy, h) = spacing(points.iter().map(|p| p[1]), "y")?;
    fits(w, h)?;
    if points.len() * 10 < w * h {
        return Err(format!("its {} points fill less than a tenth of a {w} x {h} grid; grid the survey first", points.len()));
    }
    let mut z = vec![f64::NAN; w * h];
    for p in &points {
        let (i, j) = (((p[0] - x0) / dx).round() as usize, ((p[1] - y0) / dy).round() as usize);
        if p[2].abs() < NO_DATA {
            z[(h - 1 - j.min(h - 1)) * w + i.min(w - 1)] = p[2];
        }
    }
    grid(w, h, z, Some((dx * (w - 1) as f64, dy * (h - 1) as f64)))
}

#[cfg(not(feature = "survey"))]
pub(crate) fn read_tiff(_: &[u8]) -> Result<HeightMap, String> {
    Err("this build of Sculta cannot read GeoTIFF; use the native `sculta` CLI, or save the survey as lines of `x y z`".into())
}

/// The first image of a GeoTIFF with one number per point, in the file's units of length.
#[cfg(feature = "survey")]
pub(crate) fn read_tiff(bytes: &[u8]) -> Result<HeightMap, String> {
    use tiff::decoder::{Decoder, DecodingResult as D};
    use tiff::tags::Tag;
    use tiff::ColorType;
    let fail = |e: tiff::TiffError| format!("GeoTIFF: {e}");
    let mut file = Decoder::new(std::io::Cursor::new(bytes)).map_err(fail)?;
    let (w, h) = file.dimensions().map_err(fail)?;
    let (w, h) = (w as usize, h as usize);
    fits(w, h)?;
    if !matches!(file.colortype().map_err(fail)?, ColorType::Gray(_)) {
        return Err("GeoTIFF: it has several numbers per point, like a picture; it needs one, the height".into());
    }
    let keys = file.find_tag(Tag::GeoKeyDirectoryTag).map_err(fail)?.and_then(|v| v.into_u16_vec().ok()).unwrap_or_default();
    // Entries of four numbers after a heading of four; those with 0 in the second hold their value.
    let key = |id: u16| keys.chunks_exact(4).skip(1).find(|k| k[0] == id && k[1] == 0).map(|k| k[3]);
    let metres = |unit: Option<u16>| match unit {
        Some(9002) => 0.3048,
        Some(9003) => 1200.0 / 3937.0,
        _ => 1.0,
    };
    let (across, up) = (metres(key(3076)), metres(key(4099)));
    let degrees = key(1024) == Some(2);
    let scale = file.find_tag(Tag::ModelPixelScaleTag).map_err(fail)?.and_then(|v| v.into_f64_vec().ok());
    let size = match scale.as_deref() {
        Some([x, y, ..]) if !degrees && *x > 0.0 && *y > 0.0 => Some((x * across * (w - 1) as f64, y * across * (h - 1) as f64)),
        _ => None,
    };
    let none = file.find_tag(Tag::GdalNodata).map_err(fail)?.and_then(|v| v.into_string().ok());
    let none = none.and_then(|s| s.trim_matches(['\0', ' ']).parse::<f64>().ok());
    let z: Vec<f64> = match file.read_image().map_err(fail)? {
        D::U8(v) => v.into_iter().map(f64::from).collect(),
        D::U16(v) => v.into_iter().map(f64::from).collect(),
        D::U32(v) => v.into_iter().map(f64::from).collect(),
        D::U64(v) => v.into_iter().map(|x| x as f64).collect(),
        D::I8(v) => v.into_iter().map(f64::from).collect(),
        D::I16(v) => v.into_iter().map(f64::from).collect(),
        D::I32(v) => v.into_iter().map(f64::from).collect(),
        D::I64(v) => v.into_iter().map(|x| x as f64).collect(),
        D::F16(v) => v.into_iter().map(f64::from).collect(),
        D::F32(v) => v.into_iter().map(f64::from).collect(),
        D::F64(v) => v,
    };
    if z.len() != w * h {
        return Err(format!("GeoTIFF: {} numbers for {w} x {h} points", z.len()));
    }
    // The tag is written as text, so a 32 bit file's value is only near it.
    let missing = |v: f64| !v.is_finite() || v.abs() >= NO_DATA || none.is_some_and(|n| (v - n).abs() <= 1e-6 * n.abs());
    grid(w, h, z.into_iter().map(|v| if missing(v) { f64::NAN } else { v * up }).collect(), size)
}
