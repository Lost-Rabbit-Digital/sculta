//! `sculta shot`: render every frame of an animated shot in one process.
use std::path::Path;
use std::time::Instant;

pub fn run(args: &[String]) -> Result<(), String> {
    let mut shot_path = None;
    let mut out = None;
    let mut range = None;
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut timings = false;
    let (mut changed, mut draft, mut nearest) = (false, false, false);
    let mut style = None;
    let mut compare = None;
    let mut audio = None;
    let (mut cook, mut texture_size) = (None, None);
    let (mut sheet_path, mut cols, mut per_camera, mut cell_width) = (None, None, None, None);
    let mut safe = None;
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value", args[i]));
        match args[i].as_str() {
            "--out" | "-o" => {
                out = Some(value(i)?);
                i += 1;
            }
            "--frames" => {
                range = Some(value(i)?);
                i += 1;
            }
            "--sheet" => {
                sheet_path = Some(value(i)?);
                i += 1;
            }
            "--cols" => {
                cols = Some(count(&args[i], &value(i)?, usize::MAX)?);
                i += 1;
            }
            "--per-camera" => {
                per_camera = Some(count(&args[i], &value(i)?, 100)?);
                i += 1;
            }
            "--cell-width" => {
                cell_width = Some(count(&args[i], &value(i)?, 8192)?);
                i += 1;
            }
            "--safe" => {
                safe = Some(sculta_cine::sheet::parse_safe(&value(i)?)?);
                i += 1;
            }
            "--threads" => {
                threads = value(i)?.parse().map_err(|_| "--threads takes a number")?;
                i += 1;
            }
            "--audio" => {
                audio = Some(value(i)?);
                i += 1;
            }
            "--cook" => {
                cook = Some(value(i)?);
                i += 1;
            }
            "--texture-size" => {
                texture_size = Some(value(i)?.parse::<u32>().map_err(|_| "--texture-size takes a number")?);
                i += 1;
            }
            "--timings" => timings = true,
            "--changed" => changed = true,
            "--draft" => draft = true,
            "--nearest" => nearest = true,
            "--ps1" | "--photoreal" | "--lowpoly" => {
                let s = &args[i][2..];
                if style.is_some_and(|old| old != s) {
                    return Err("pick one of --ps1, --photoreal and --lowpoly".into());
                }
                style = Some(s);
            }
            "--compare" => {
                compare = Some(value(i)?);
                i += 1;
            }
            a if a.starts_with('-') => return Err(format!("unknown option {a}")),
            a => shot_path = Some(a.to_string()),
        }
        i += 1;
    }
    let shot_path = shot_path.ok_or(
        "usage: sculta shot SHOT.json (-o f_%04d.png | --sheet SHEET.png [--safe shorts|L,T,R,B] | --cook DIR [--texture-size PX]) [--frames A..B] [--threads N] [--changed] [--draft] [--nearest] [--ps1|--photoreal|--lowpoly] [--timings] [--audio MIX.wav] [--compare REF_%04d.png]",
    )?;
    if sheet_path.is_none() {
        if out.is_none() && cook.is_none() {
            return Err("--out PATTERN is required, e.g. -o frames/f_%04d.png (or --sheet SHEET.png)".into());
        }
        if cols.is_some() || per_camera.is_some() || cell_width.is_some() || safe.is_some() {
            return Err("--cols, --per-camera, --cell-width and --safe go with --sheet".into());
        }
    } else {
        if changed {
            return Err("--changed skips frames, which a --sheet needs; leave one out".into());
        }
        if per_camera.is_some() && range.is_some() {
            return Err("--per-camera picks frames itself; leave out --frames".into());
        }
        if compare.is_some() && out.is_none() {
            return Err("--compare reads the written frames; add -o".into());
        }
    }
    if cook.is_none() && texture_size.is_some() {
        return Err("--texture-size goes with --cook".into());
    }
    let t0 = Instant::now();
    let (mut shot, root) = sculta_cine::read_shot_styled(Path::new(&shot_path), style)?;
    for note in &shot.notes {
        eprintln!("{note}");
    }
    if draft {
        // Quick look checks: two sub-frames and coarse shadows, or few paths.
        shot.samples = shot.samples.min(2);
        shot.shadows.size = shot.shadows.size.min(1024);
        shot.shadows.local_size = shot.shadows.local_size.min(512);
        if let Some(real) = &mut shot.real {
            real.samples = real.samples.min(16);
        }
    }
    if nearest {
        shot.texture_filter = "nearest".into();
    }
    if let Some(dir) = &cook {
        cook_models(&shot, &root, Path::new(dir), texture_size.unwrap_or(2048))?;
        if out.is_none() && sheet_path.is_none() {
            return Ok(());
        }
    }
    let per_camera = per_camera.unwrap_or(2);
    let mut frames: Vec<i32> = match range.as_deref() {
        None if sheet_path.is_some() => sculta_cine::sheet::pick_frames(&shot, per_camera),
        None => (shot.written()[0]..=shot.written()[1]).collect(),
        Some(r) => parse_frames(r, if sheet_path.is_some() { MAX_SHEET_FRAMES } else { usize::MAX })?,
    };
    // Laid out before the models load, so a bad request fails at once.
    let sheet = match &sheet_path {
        Some(path) => {
            let group = if range.is_some() { 1 } else { per_camera };
            let mut sheet = sculta_cine::sheet::Sheet::new(&shot, &frames, cell_width.unwrap_or(270), cols, group)?;
            if let Some(area) = safe {
                sheet.guide(area);
            }
            let pictures = frames.len();
            // The sheet keeps the order given; a frame asked for twice renders once.
            let mut seen = std::collections::HashSet::new();
            frames.retain(|&f| seen.insert(f));
            make_parent(path)?;
            Some((sheet, path, pictures))
        }
        None => None,
    };
    if let Some(wav) = &audio {
        let (first, last) = (frames.iter().min().copied().unwrap_or(0), frames.iter().max().copied().unwrap_or(0));
        let secs = sculta_cine::speech::write_audio(&shot, &root, first, last, Path::new(wav))?;
        println!("audio: {wav}, {secs:.2} s from frame {first}");
    }
    let scene = sculta_cine::load_scene(&shot, &root)?;
    let load = t0.elapsed().as_secs_f64();
    if let Some(out) = &out {
        make_parent(out)?;
    }
    let all = frames.len();
    // `--changed` never comes without `-o`.
    let pattern = out.clone().unwrap_or_default();
    let keys_path = sculta_cine::keys::keys_path(&pattern);
    let mut keys = std::collections::HashMap::new();
    let frames = if changed {
        let r = sculta_cine::Renderer::bare(&shot, &scene);
        keys = frames.iter().map(|&f| (f, r.frame_key(f))).collect();
        let old = sculta_cine::keys::read_keys(&keys_path);
        let todo: Vec<i32> = frames
            .iter()
            .copied()
            .filter(|f| old.get(f) != keys.get(f) || !sculta_cine::frame_path(&pattern, *f).exists())
            .collect();
        println!("--changed: {} of {} frames to render, {} unchanged", todo.len(), all, all - todo.len());
        todo
    } else {
        frames
    };
    let log = std::sync::Mutex::new(if changed {
        Some(std::fs::OpenOptions::new().create(true).append(true).open(&keys_path).map_err(|e| format!("{}: {e}", keys_path.display()))?)
    } else {
        None
    });
    let each = |f: i32, t: &sculta_cine::timing::Timings| {
        if timings {
            println!("frame {f}: {}", t.line(1));
        }
        if let (Ok(mut log), Some(k)) = (log.lock(), keys.get(&f)) {
            if let Some(file) = log.as_mut() {
                use std::io::Write;
                // A key goes down only once its frame is on disk, so a stopped render resumes.
                let _ = writeln!(file, "{f} {k:016x}");
            }
        }
    };
    let (secs, time) = match &sheet {
        Some((sheet, path, _)) => sculta_cine::render_sheet(&shot, &scene, sheet, &frames, Path::new(path), out.as_deref(), threads, &each)?,
        None => sculta_cine::render_frames(&shot, &scene, &frames, &pattern, threads, &each)?,
    };
    let tris: usize = scene.parts.iter().map(|p| p.tri_mat.len()).sum();
    println!(
        "OK frames={} parts={} tris={} load={:.2}s render={:.2}s ({:.1} ms/frame wall, {} threads)",
        frames.len(),
        scene.parts.len(),
        tris,
        load,
        secs,
        1000.0 * secs / frames.len().max(1) as f64,
        threads
    );
    if timings && !frames.is_empty() {
        println!("mean CPU per frame: {}", time.line(frames.len()));
    }
    if let Some((sheet, path, pictures)) = &sheet {
        let [w, h] = sheet.size;
        println!("sheet: {path} {w}x{h}, {pictures} pictures of {}x{}, {} per row", sheet.picture[0], sheet.picture[1], sheet.cols);
        let unused = sculta_cine::sheet::unused_cameras(&shot);
        if range.is_none() && !unused.is_empty() {
            let list: Vec<String> = unused.iter().map(usize::to_string).collect();
            println!("sheet: camera {} never on in frames {}..{}, so not shown", list.join(", "), shot.written()[0], shot.written()[1]);
        }
    }
    if let Some(reference) = compare {
        let mut worst: Option<(i32, sculta_cine::Diff)> = None;
        for &f in &frames {
            let d = sculta_cine::compare_png(&sculta_cine::frame_path(&pattern, f), &sculta_cine::frame_path(&reference, f))?;
            println!("compare frame {f}: psnr={:.1} dB worst={} off>4={:.3}%", d.psnr, d.worst, 100.0 * d.off);
            if worst.is_none_or(|(_, w)| d.psnr < w.psnr) {
                worst = Some((f, d));
            }
        }
        if let Some((f, d)) = worst {
            println!("compare: lowest psnr {:.1} dB at frame {f} (worst pixel {}, {:.3}% off by more than 4)", d.psnr, d.worst, 100.0 * d.off);
        }
    }
    Ok(())
}

const MAX_SHEET_FRAMES: usize = 10_000;

fn count(option: &str, value: &str, most: usize) -> Result<usize, String> {
    match value.parse() {
        Ok(n) if (1..=most).contains(&n) => Ok(n),
        _ if most == usize::MAX => Err(format!("{option} takes a number from 1 up")),
        _ => Err(format!("{option} takes a number from 1 to {most}")),
    }
}

fn make_parent(path: &str) -> Result<(), String> {
    match Path::new(path).parent() {
        Some(dir) if !dir.as_os_str().is_empty() => std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display())),
        _ => Ok(()),
    }
}

#[cfg(feature = "cook")]
fn cook_models(shot: &sculta_cine::shot::Shot, root: &Path, dir: &Path, size: u32) -> Result<(), String> {
    for made in sculta_cine::cook::cook(shot, root, dir, size)? {
        println!("cooked {}: {} materials", made.file.display(), made.materials.len());
        for m in &made.materials {
            println!("  {}: {size} px, {:.1} mm a texel", m.name, 1000.0 * m.texel);
        }
        for note in &made.notes {
            println!("  note: {note}");
        }
    }
    Ok(())
}

#[cfg(not(feature = "cook"))]
fn cook_models(_: &sculta_cine::shot::Shot, _: &Path, _: &Path, _: u32) -> Result<(), String> {
    Err("this build of sculta cannot cook materials".into())
}

/// `A..B` (inclusive), `N`, or a comma list of either; at most `most` frames.
fn parse_frames(s: &str, most: usize) -> Result<Vec<i32>, String> {
    let mut out = Vec::new();
    for item in s.split(',') {
        let bad = || format!("bad --frames item `{item}`");
        let (a, b) = item.split_once("..").unwrap_or((item, item));
        let (a, b): (i32, i32) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
        let n = usize::try_from(i64::from(b) - i64::from(a) + 1).unwrap_or(0);
        if n > most.saturating_sub(out.len()) {
            return Err(format!("sheet: over {most} frames asked for"));
        }
        out.extend(a..=b);
    }
    Ok(out)
}

/// `sculta lineup A.glb B.glb... -o SET.png`: models side by side at one scale.
pub fn lineup(args: &[String]) -> Result<(), String> {
    let (mut out, mut size, mut mood, mut glbs) = (None, [1600, 1000], "clay".to_string(), Vec::new());
    let mut ps1 = false;
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        let mut value = || rest.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--out" | "-o" => out = Some(value()?.clone()),
            "--mood" => mood.clone_from(value()?),
            "--ps1" => ps1 = true,
            "--size" => {
                let v = value()?;
                let sides: Vec<usize> = v.split('x').filter_map(|n| n.parse().ok()).filter(|n| (16..=8192).contains(n)).collect();
                size = sides.try_into().map_err(|_| format!("--size {v}: expected WIDTHxHEIGHT, each 16 to 8192"))?;
            }
            a if a.starts_with('-') => return Err(format!("unknown option {a}")),
            _ => glbs.push(a.clone()),
        }
    }
    let out = out.ok_or("--out FILE.png is required")?;
    let [w, h] = size;
    let (shot, scene, sizes) = sculta_cine::lineup::lineup(&glbs, w, h, &mood, ps1)?;
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let png = sculta_cine::encode_png(w, h, &sculta_cine::render_rgb_on(&shot, &scene, 1, threads))?;
    make_parent(&out)?;
    std::fs::write(&out, png).map_err(|e| format!("write {out}: {e}"))?;
    for (glb, [x, y, z]) in glbs.iter().zip(sizes) {
        println!("{glb}: {x:.2} x {y:.2} x {z:.2}");
    }
    Ok(())
}
