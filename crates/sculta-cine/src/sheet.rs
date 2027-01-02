//! Contact sheets (`sculta shot --sheet`): chosen frames of a shot, shrunk and
//! labelled with their frame and camera numbers, in one picture.

use crate::shot::{CameraCut, Shot};
use std::sync::Mutex;

/// Largest sheet, in pixels and along either side.
const MAX_PIXELS: usize = 64_000_000;
const MAX_SIDE: usize = 16_384;
const GAP: usize = 4;
const PAPER: u8 = 32;

/// Where camera `cut` comes in the shot file's `cameras`, counting from 1.
fn number(shot: &Shot, cut: &CameraCut) -> usize {
    shot.cameras.iter().position(|c| std::ptr::eq(c, cut)).map_or(0, |i| i + 1)
}

/// The `--safe shorts` area of a 9:16 frame: x 48..888 and y 288..1248 of 1080x1920, clear of the
/// captions and buttons a vertical video player lays over it.
const SHORTS: [f64; 4] = [48.0 / 1080.0, 288.0 / 1920.0, 888.0 / 1080.0, 1248.0 / 1920.0];
const GUIDE: [u8; 3] = [255, 0, 255];

/// A `--safe` value: `shorts`, or `left,top,right,bottom` as fractions of the frame.
pub fn parse_safe(text: &str) -> Result<[f64; 4], String> {
    if text == "shorts" {
        return Ok(SHORTS);
    }
    let bad = || format!("--safe takes `shorts` or left,top,right,bottom as fractions of the frame, such as 0.05,0.15,0.82,0.65, not `{text}`");
    let values: Vec<f64> = text.split(',').map(|v| v.trim().parse().map_err(|_| bad())).collect::<Result<_, String>>()?;
    match values[..] {
        [l, t, r, b] if 0.0 <= l && l < r && r <= 1.0 && 0.0 <= t && t < b && b <= 1.0 => Ok([l, t, r, b]),
        _ => Err(bad()),
    }
}

/// `per_camera` frames of each camera's time on screen within the shot's frames,
/// in time order. Picture `k` of `n` is `(k + 0.7) / n` of the way through, so
/// two sit at 35 % and 85 %. A camera on for only a few frames gives fewer.
pub fn pick_frames(shot: &Shot, per_camera: usize) -> Vec<i32> {
    if !shot.edit.is_empty() {
        return pick_edited(shot, per_camera);
    }
    let [first, last] = shot.frames.map(i64::from);
    let mut starts: Vec<i64> = shot.cameras.iter().map(|c| i64::from(c.start)).collect();
    starts.sort_unstable();
    starts.dedup();
    let mut out: Vec<i32> = Vec::new();
    for (i, &start) in starts.iter().enumerate() {
        // The first cut also covers the frames before its start.
        let from = if i == 0 { first } else { start.max(first) };
        let to = starts.get(i + 1).map_or(last + 1, |&next| next.min(last + 1));
        if to <= from {
            continue;
        }
        for k in 0..per_camera {
            // In tenths, so that round numbers land exactly.
            let along = (to - from) * (10 * k as i64 + 7) / (10 * per_camera as i64);
            let f = (from + along).min(to - 1) as i32;
            if out.last() != Some(&f) {
                out.push(f);
            }
        }
    }
    out
}

/// As [`pick_frames`], from an edited shot: `each` frames of every take, or of
/// every camera's part of one.
fn pick_edited(shot: &Shot, each: usize) -> Vec<i32> {
    let all = shot.edited();
    let mut out: Vec<i32> = Vec::new();
    let mut from = 0;
    for i in 1..=all.len() {
        // A new take jumps; a new camera is another one.
        let same = all.get(i).is_some_and(|m| {
            let step = m.at - all[i - 1].at;
            step > 0.0 && step <= 2.0 * all[i - 1].speed.max(m.speed) && std::ptr::eq(shot.camera_at(m.cut), shot.camera_at(all[i - 1].cut))
        });
        if same {
            continue;
        }
        for k in 0..each {
            let f = (from + ((i - from) * (10 * k + 7) / (10 * each)).min(i - from - 1)) as i32 + 1;
            if out.last() != Some(&f) {
                out.push(f);
            }
        }
        from = i;
    }
    out
}

/// The cameras (numbered from 1) that are not on in any of the shot's frames.
pub fn unused_cameras(shot: &Shot) -> Vec<usize> {
    let mut used = vec![false; shot.cameras.len()];
    for f in pick_frames(shot, 1) {
        if let Some(u) = number(shot, shot.camera_at(shot.moment(f).cut)).checked_sub(1) {
            used[u] = true;
        }
    }
    used.iter().enumerate().filter(|(_, &u)| !u).map(|(i, _)| i + 1).collect()
}

/// How a frame becomes a picture on the sheet.
#[derive(Clone, Copy, Debug)]
enum Shrink {
    /// Area average to the picture's size.
    Smooth,
    /// Keep one pixel of every `k` x `k` block (the PS1 look).
    Every(usize),
}

/// A sheet being filled. Frames may arrive in any order, from any thread.
pub struct Sheet {
    frames: Vec<i32>,
    cameras: Vec<usize>,
    /// Size of the rendered frames.
    source: [usize; 2],
    shrink: Shrink,
    /// Size of one picture.
    pub picture: [usize; 2],
    pub cols: usize,
    /// Height of the label strip above each picture, and the size of its letters.
    label: usize,
    letters: usize,
    /// Size of the whole sheet.
    pub size: [usize; 2],
    rgb: Mutex<Vec<u8>>,
    /// A safe area to outline on each picture, as `left, top, right, bottom` fractions.
    safe: Option<[f64; 4]>,
}

impl Sheet {
    /// Lay out a sheet of `frames`, in that order, each picture at most
    /// `cell_width` pixels wide. Without `cols` the sheet comes out near 16:9,
    /// with a multiple of `group` pictures to a row.
    pub fn new(shot: &Shot, frames: &[i32], cell_width: usize, cols: Option<usize>, group: usize) -> Result<Self, String> {
        let [first, last] = shot.written();
        if let Some(f) = frames.iter().find(|f| !(first..=last).contains(f)) {
            return Err(format!("sheet: frame {f} is outside the shot's frames {first}..{last}"));
        }
        let n = frames.len();
        if n == 0 {
            return Err("sheet: no frames".into());
        }
        if !(32..=8192).contains(&cell_width) {
            return Err("sheet: the picture width must be in 32..=8192".into());
        }
        if cols == Some(0) {
            return Err("sheet: at least 1 column".into());
        }
        let source = shot.retro.as_ref().map_or([shot.width, shot.height], |r| r.out);
        let (shrink, picture) = match &shot.retro {
            Some(r) => {
                // A whole number that also keeps every PS1 pixel the same size.
                let u = r.upscale;
                let mut k = source[0].div_ceil(cell_width).max(1);
                while u % k != 0 && k % u != 0 {
                    k += 1;
                }
                (Shrink::Every(k), source.map(|v| (v / k).max(1)))
            }
            None => {
                let w = cell_width.min(source[0]);
                (Shrink::Smooth, [w, ((source[1] * w + source[0] / 2) / source[0]).max(1)])
            }
        };
        let [pw, ph] = picture;
        let letters = if text_width("F00000 CAM 00", 2) + 4 <= pw { 2 } else { 1 };
        let label = 5 * letters + 6;
        let cols = cols.unwrap_or_else(|| {
            let fit = (n as f64 * 16.0 / 9.0 * (ph + label) as f64 / pw as f64).sqrt().round() as usize;
            fit.max(1).next_multiple_of(group.max(1))
        });
        let cols = cols.min(n);
        let rows = n.div_ceil(cols);
        let size = [cols.saturating_mul(pw + GAP) - GAP, rows.saturating_mul(ph + label + GAP) - GAP];
        if size[0] > MAX_SIDE || size[1] > MAX_SIDE || size[0].saturating_mul(size[1]) > MAX_PIXELS {
            return Err(format!(
                "sheet: {n} pictures of {pw}x{ph} make {}x{}, over the limit of {MAX_SIDE} a side and {} million pixels; use fewer frames, a smaller --cell-width or another --cols",
                size[0],
                size[1],
                MAX_PIXELS / 1_000_000
            ));
        }
        let cameras = frames.iter().map(|&f| number(shot, shot.camera_at(shot.moment(f).cut))).collect();
        let sheet = Sheet { frames: frames.to_vec(), cameras, source, shrink, picture, cols, label, letters, size, rgb: Mutex::new(vec![PAPER; 3 * size[0] * size[1]]), safe: None };
        sheet.draw_labels()?;
        Ok(sheet)
    }

    /// Outline `area` (see [`parse_safe`]) on every picture. The frames themselves are untouched.
    pub fn guide(&mut self, area: [f64; 4]) {
        self.safe = Some(area);
    }

    /// Top left corner of the `i`th picture.
    pub fn corner(&self, i: usize) -> [usize; 2] {
        [(i % self.cols) * (self.picture[0] + GAP), (i / self.cols) * (self.picture[1] + self.label + GAP) + self.label]
    }

    fn draw_labels(&self) -> Result<(), String> {
        let mut rgb = self.rgb.lock().map_err(|e| format!("sheet: {e}"))?;
        for (i, (&f, &camera)) in self.frames.iter().zip(&self.cameras).enumerate() {
            let [x, y] = self.corner(i);
            let long = format!("F{f} CAM {camera}");
            let text = if text_width(&long, self.letters) + 4 <= self.picture[0] { long } else { format!("F{f} C{camera}") };
            let s = self.letters;
            for (n, c) in text.chars().enumerate() {
                for (row, bits) in glyph(c).into_iter().enumerate() {
                    for col in (0..3).filter(|col| bits & (4 >> col) != 0) {
                        let (px, py) = (2 + (4 * n + col) * s, 3 + row * s);
                        // A label too long for its picture is cut off.
                        for dx in (px..px + s).filter(|&dx| dx < self.picture[0]) {
                            for dy in py..py + s {
                                let at = 3 * ((y - self.label + dy) * self.size[0] + x + dx);
                                rgb[at..at + 3].fill(255);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Shrink the finished frame `f` and put it in each place the sheet shows it.
    pub fn add(&self, f: i32, frame: &[u8]) -> Result<(), String> {
        let [sw, sh] = self.source;
        let [pw, ph] = self.picture;
        if frame.len() != 3 * sw * sh {
            return Err(format!("sheet: frame {f} is not {sw}x{sh}"));
        }
        let small = match self.shrink {
            Shrink::Every(k) => {
                let mut out = Vec::with_capacity(3 * pw * ph);
                for y in 0..ph {
                    for x in 0..pw {
                        let at = 3 * ((y * k + k / 2).min(sh - 1) * sw + (x * k + k / 2).min(sw - 1));
                        out.extend_from_slice(&frame[at..at + 3]);
                    }
                }
                out
            }
            Shrink::Smooth if [pw, ph] == [sw, sh] => frame.to_vec(),
            Shrink::Smooth => {
                let full = image::ImageBuffer::<image::Rgb<u8>, &[u8]>::from_raw(sw as u32, sh as u32, frame).ok_or("sheet: frame size")?;
                image::imageops::thumbnail(&full, pw as u32, ph as u32).into_raw()
            }
        };
        let mut rgb = self.rgb.lock().map_err(|e| format!("sheet: {e}"))?;
        for i in (0..self.frames.len()).filter(|&i| self.frames[i] == f) {
            let [x, y] = self.corner(i);
            for (row, line) in small.chunks_exact(3 * pw).enumerate() {
                let at = 3 * ((y + row) * self.size[0] + x);
                rgb[at..at + 3 * pw].copy_from_slice(line);
            }
            if let Some([l, t, r, b]) = self.safe {
                let across = |v: f64, n: usize| ((v * n as f64).round() as usize).min(n - 1);
                let (x0, x1, y0, y1) = (across(l, pw), across(r, pw), across(t, ph), across(b, ph));
                let mut mark = |dx: usize, dy: usize| {
                    let at = 3 * ((y + dy) * self.size[0] + x + dx);
                    rgb[at..at + 3].copy_from_slice(&GUIDE);
                };
                for dx in x0..=x1 {
                    mark(dx, y0);
                    mark(dx, y1);
                }
                for dy in y0..=y1 {
                    mark(x0, dy);
                    mark(x1, dy);
                }
            }
        }
        Ok(())
    }

    /// The finished sheet as PNG bytes.
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let rgb = self.rgb.lock().map_err(|e| format!("sheet: {e}"))?;
        crate::encode_png(self.size[0], self.size[1], &rgb)
    }
}

fn text_width(text: &str, s: usize) -> usize {
    (4 * text.len()).saturating_sub(1) * s
}

/// The label letters, 3 x 5.
fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 3, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '-' => [0, 0, 7, 0, 0],
        'A' => [2, 5, 7, 5, 5],
        'C' => [3, 4, 4, 4, 3],
        'F' => [7, 4, 6, 4, 4],
        'M' => [5, 7, 7, 5, 5],
        _ => [0; 5],
    }
}

#[cfg(test)]
mod safe_tests {
    use super::*;

    #[test]
    fn safe_areas_are_read_and_checked() {
        assert_eq!(parse_safe("shorts").unwrap(), SHORTS);
        assert_eq!(parse_safe("0, 0.25,1,0.75").unwrap(), [0.0, 0.25, 1.0, 0.75]);
        for bad in ["", "tiktok", "0,0,1", "0.5,0,0.5,1", "0,0,1.2,1", "0,0,1,nan"] {
            assert!(parse_safe(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_outline_is_drawn_on_the_picture_and_nowhere_else() {
        let shot: Shot = serde_json::from_str(r#"{"width": 40, "height": 80, "fps": 24, "frames": [1, 1], "models": [], "cameras": [{"start": 1, "lens": 35, "eye": [0, -5, 0], "target": [0, 0, 0]}]}"#).unwrap();
        let mut sheet = Sheet::new(&shot, &[1], 40, None, 1).unwrap();
        sheet.guide([0.25, 0.25, 0.75, 0.75]);
        sheet.add(1, &vec![0; 3 * 40 * 80]).unwrap();
        let rgb = sheet.rgb.lock().unwrap();
        let [x, y] = sheet.corner(0);
        let at = |dx: usize, dy: usize| &rgb[3 * ((y + dy) * sheet.size[0] + x + dx)..][..3];
        assert_eq!(at(10, 20), GUIDE);
        assert_eq!(at(30, 60), GUIDE);
        assert_eq!(at(20, 40), [0, 0, 0]);
        assert_eq!(at(9, 20), [0, 0, 0]);
    }
}
