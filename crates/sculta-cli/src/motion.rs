//! `sculta motion`: browse the built-in humanoid and animal clips, look at them, print a mannequin.

use sculta_core::motion::{self, Motion, Pack};
use sculta_core::rig::{animal, render_posed_png, PoseRequest};
use sculta_core::Scene;
use sculta_lang::{eval_script, Dialect};
use std::fs;
use std::path::Path;

pub const HELP: &str = r#"COMMANDS:
  list [WORDS | FILE.glb] [--json]
      Built-in clips whose names hold every word, or the clips in a skinned humanoid .glb.
      Animals: land/, air/ and sea/. "loops" marks a clip that ends in the pose it starts in;
      a gait also gives its speed over the ground, in hip heights per second.
  show CLIP[,CLIP..] [-o OUT.png] [--frames N] [--view V] [--size PX] [--on SCRIPT.sculta]
      Contact sheet, one row per clip, on the built-in mannequin (or on SCRIPT's rig).
      land/ clips are shown on a dog, air/ on an eagle, sea/ on a shark.
      Several clips from one file: show FILE.glb --from CLIP[,CLIP..]
  mannequin [human | land | air | sea]
      Print a mannequin script to start a character from: a rigged humanoid (the default), dog,
      eagle or shark.
  pack -o FILE [--onto FILE] [--skip NAME,..] NAME=CREDIT=FILE.glb[,FILE.glb..] ...
      Build the library file (see tools/lrd/pack_motion.py). --onto keeps the packs of another
      library file and adds these to it, or replaces those of the same name.

In a script: motion("walk", "kaykit/Walking_A") after the bones. `sculta spec --topic motion`
(humanoids) and `--topic animal`."#;

type Flags<'a> = Vec<(&'a str, Option<&'a str>)>;

fn split<'a>(args: &'a [String], valued: &[&str], bare: &[&str]) -> Result<(Vec<&'a str>, Flags<'a>), String> {
    let (mut words, mut flags) = (Vec::new(), Vec::new());
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        if valued.contains(&a) {
            flags.push((a, Some(it.next().ok_or(format!("{a} needs a value"))?)));
        } else if bare.contains(&a) {
            flags.push((a, None));
        } else if a.starts_with('-') {
            return Err(format!("unknown option '{a}' (valid: {})", valued.iter().chain(bare).copied().collect::<Vec<_>>().join(", ")));
        } else {
            words.push(a);
        }
    }
    Ok((words, flags))
}

fn value<'a>(flags: &Flags<'a>, names: &[&str]) -> Option<&'a str> {
    flags.iter().rev().find(|f| names.contains(&f.0)).and_then(|f| f.1)
}

fn is_file(source: &str) -> bool {
    source.to_ascii_lowercase().ends_with(".glb")
}

fn read(path: &str) -> Result<Vec<Motion>, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {path}: {e}"))?;
    Motion::from_glb(&bytes).map_err(|e| format!("{path}: {e}"))
}

pub fn run(args: &[String]) -> Result<String, String> {
    let (cmd, rest) = args.split_first().ok_or("motion needs a command: list, show, mannequin or pack")?;
    match cmd.as_str() {
        "list" => list(rest),
        "show" => show(rest),
        "mannequin" => mannequin(rest),
        "pack" => pack(rest),
        other => Err(format!("unknown motion command '{other}' (valid: list, show, mannequin, pack)")),
    }
}

fn mannequin(args: &[String]) -> Result<String, String> {
    let (words, _) = split(args, &[], &[])?;
    let script = match words[..] {
        [] | ["human" | "humanoid"] => motion::MANNEQUIN,
        [kind] => animal::mannequin(kind).ok_or(format!("no mannequin '{kind}' (have: human, land, air, sea)"))?,
        _ => return Err("mannequin takes one kind: human, land, air or sea".into()),
    };
    Ok(script.trim_end().to_string())
}

/// One line of `list`.
struct Row {
    name: String,
    seconds: f64,
    loops: bool,
    /// Hip heights per second, for the gaits of animals.
    speed: Option<f64>,
    credit: String,
}

fn list(args: &[String]) -> Result<String, String> {
    let (words, flags) = split(args, &[], &["--json"])?;
    let loaded;
    let (packs, words): (&[Pack], &[&str]) = match words.split_first() {
        Some((file, rest)) if is_file(file) => {
            loaded = [Pack { name: String::new(), credit: (*file).to_string(), clips: read(file)? }];
            (&loaded, rest)
        }
        _ => (motion::library(), &words),
    };
    let wanted = |full: &str| {
        let lower = full.to_ascii_lowercase();
        words.iter().all(|w| lower.contains(&w.to_ascii_lowercase()))
    };
    let mut rows: Vec<Row> = Vec::new();
    for p in packs {
        for m in &p.clips {
            let name = if p.name.is_empty() { m.name.clone() } else { format!("{}/{}", p.name, m.name) };
            rows.push(Row { name, seconds: m.length, loops: m.looped, speed: None, credit: p.credit.clone() });
        }
    }
    if packs.first().is_none_or(|p| !p.name.is_empty()) {
        rows.extend(animal::CLIPS.iter().map(|c| Row {
            name: c.full_name(),
            seconds: c.length,
            loops: c.looped,
            speed: c.ground_speed(),
            credit: "Sculta, worked out on the rig".into(),
        }));
    }
    rows.retain(|r| wanted(&r.name));
    if rows.is_empty() {
        return Err("no clip matches; `sculta motion list` shows them all".into());
    }
    if !flags.is_empty() {
        let rows: Vec<_> = rows
            .iter()
            .map(|r| {
                let mut row = serde_json::json!({"name": r.name, "seconds": (r.seconds * 1000.0).round() / 1000.0, "loops": r.loops, "credit": r.credit});
                if let Some(v) = r.speed {
                    row["hip_heights_per_second"] = serde_json::json!((v * 1000.0).round() / 1000.0);
                }
                row
            })
            .collect();
        return serde_json::to_string_pretty(&rows).map_err(|e| e.to_string());
    }
    let wide = rows.iter().map(|r| r.name.len()).max().unwrap_or(0);
    Ok(rows
        .iter()
        .map(|r| {
            let speed = r.speed.map_or(String::new(), |v| format!("  {v:.2} hip heights/s"));
            format!("{:wide$}  {:5.2} s{}{speed}", r.name, r.seconds, if r.loops { "  loops" } else { "" })
        })
        .collect::<Vec<_>>()
        .join("\n"))
}

/// A clip to draw: recorded, or worked out on an animal's rig.
enum Clip {
    Recorded(Motion),
    Animal(&'static animal::AnimalClip),
}

fn show(args: &[String]) -> Result<String, String> {
    let (words, flags) = split(args, &["-o", "--out", "--frames", "--view", "--size", "--on", "--from"], &[])?;
    let [names] = words[..] else { return Err("show takes one argument: a clip, or several joined by commas".into()) };
    let number = |key: &str, default: usize| value(&flags, &[key]).map_or(Ok(default), |v| v.parse().map_err(|_| format!("{key} needs a whole number")));
    let frames = number("--frames", 8)?.clamp(1, 32);
    let from = value(&flags, &["--from"]);

    let clips: Vec<Clip> = if is_file(names) {
        let all = read(names)?;
        match from {
            Some(list) => list.split(',').map(|n| motion::pick(all.clone(), Some(n)).map(Clip::Recorded)).collect::<Result<_, _>>()?,
            None => vec![Clip::Recorded(motion::pick(all, None).map_err(|e| e.replace("from=", "--from"))?)],
        }
    } else {
        let one = |n: &str| if animal::is_animal(n) { animal::find(n).map(Clip::Animal) } else { motion::find(n).cloned().map(Clip::Recorded) };
        names.split(',').map(one).collect::<Result<_, _>>()?
    };
    let packs: std::collections::BTreeSet<&str> = clips.iter().map(|c| if let Clip::Animal(a) = c { a.pack } else { "human" }).collect();
    let script = match value(&flags, &["--on"]) {
        Some(path) => fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?,
        None if packs.len() > 1 => {
            let kinds: Vec<&str> = packs.into_iter().collect();
            return Err(format!("these clips are for different mannequins ({}): show them one kind at a time, or name a rig with --on", kinds.join(", ")));
        }
        None => packs.first().and_then(|p| animal::mannequin(p)).unwrap_or(motion::MANNEQUIN).to_string(),
    };
    let mut scene = Scene::new();
    eval_script(&mut scene, Dialect::Pipe, &script)?;
    let mut rig = (*scene.rig).clone();
    let mut poses = Vec::new();
    for (i, clip) in clips.iter().enumerate() {
        // Numbered, so the same clip twice (or a clip the script has) keeps its own row.
        let options = motion::MotionOptions::default();
        let label = match clip {
            Clip::Recorded(m) => format!("{}:{}", i + 1, m.name),
            Clip::Animal(a) => format!("{}:{}", i + 1, a.name),
        };
        match clip {
            Clip::Recorded(m) => rig.add_motion(&label, m, &options)?,
            Clip::Animal(a) => rig.add_animal_motion(&label, a, &options)?,
        };
        poses.push(label);
    }
    let req = PoseRequest { poses, times: Vec::new(), frames: Some(frames), cols: Some(frames), ..Default::default() };
    let size = number("--size", (frames * 200).clamp(512, 2400))?;
    let (png, notes) = render_posed_png(&scene, &rig, &req, size, value(&flags, &["--view"]).unwrap_or("right"), None)?;
    let out = value(&flags, &["-o", "--out"]).unwrap_or("motion.png");
    fs::write(out, png).map_err(|e| format!("write {out}: {e}"))?;
    Ok(format!("{}\nwrote {out}", notes.join("\n")))
}

fn pack(args: &[String]) -> Result<String, String> {
    let (specs, flags) = split(args, &["-o", "--out", "--onto", "--skip"], &[])?;
    let out = value(&flags, &["-o", "--out"]).ok_or("pack needs -o FILE")?;
    let skip: Vec<&str> = value(&flags, &["--skip"]).map_or(Vec::new(), |s| s.split(',').collect());
    let mut packs = Vec::new();
    for spec in specs {
        let mut parts = spec.splitn(3, '=');
        let (Some(name), Some(credit), Some(files)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!("'{spec}' is not NAME=CREDIT=FILE.glb[,FILE.glb..]"));
        };
        let mut clips: Vec<Motion> = Vec::new();
        for file in files.split(',') {
            for mut m in read(file)? {
                if skip.contains(&m.name.as_str()) || clips.iter().any(|c| c.name == m.name) {
                    continue;
                }
                if let Some(short) = m.name.strip_suffix("_Loop") {
                    m.name = short.to_string();
                    m.looped = true;
                }
                clips.push(m);
            }
        }
        clips.sort_by(|a, b| a.name.cmp(&b.name));
        packs.push(Pack { name: name.into(), credit: credit.into(), clips });
    }
    let bytes = match value(&flags, &["--onto"]) {
        Some(old) => motion::pack_onto(&fs::read(old).map_err(|e| format!("read {old}: {e}"))?, &packs)?,
        None => motion::pack(&packs)?,
    };
    fs::write(Path::new(out), &bytes).map_err(|e| format!("write {out}: {e}"))?;
    Ok(format!("{out}: {} clips, {} bytes", packs.iter().map(|p| p.clips.len()).sum::<usize>(), bytes.len()))
}
