//! sculta: Unix-composable headless 3D modeling CLI for AI agents.

use sculta_core::{LintOptions, LintProfile, MeshInvariants, Scene, Unit};
use sculta_lang::{
    eval_script_typed, spec_topic, Dialect, SPEC_COMPACT, SPEC_PIPE, SPEC_PIPE_GBNF,
};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process;

mod camera;
mod shot;
mod motion;
mod pose;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Write one line to stdout, returning `false` cleanly when a downstream pipe (`head`, `grep -q`, etc.) closes early.
fn write_stdout_line(line: &str) -> bool {
    let mut out = io::stdout().lock();
    match writeln!(out, "{line}").and_then(|()| out.flush()) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
        Err(e) => {
            eprintln!("ERR: stdout write failed: {e}");
            process::exit(1);
        }
    }
}

const SCRIPT_OPTIONS: &str = "[--dialect|-d pipe|compact] [--unit|-u UNIT] [--strict|--no-strict] [--no-fs] [--allow-import-dir|--fs-root DIR] [--json] [--critique] [--profile general|mechanical|print] [--raw-box] [--contact-tolerance LEN] [--report-disjoint] [--scene] [--pivot origin|center|base] [--smooth DEG] [--external-textures] [--max-statements N] [--max-macro-calls N] [--max-faces N]";
const SHOT_HELP: &str = r#"OPTIONS:
  --out, -o PATTERN    Frame paths; %04d or #### is the frame number (optional with --sheet)
  --frames A..B|N,..   Frames to render (default: the shot's "frames" range; with --sheet,
                       the frames it picks)
  --sheet FILE.png     One contact sheet of the frames, each labelled with its frame and camera
                       number: two per camera, 35% and 85% through its time on screen.
                       With -o, those same frames are written too
  --per-camera N       Pictures per camera on the sheet (default 2)
  --cols N             Pictures per row (default: a sheet near 16:9)
  --cell-width PX      Widest a picture on the sheet may be (default 270). The PS1 look shrinks
                       by a whole number that keeps its pixels square; otherwise smoothly
  --threads N          Worker threads (default: all cores); with fewer frames than threads,
                       each frame is split into bands
  --changed            Skip frames whose inputs are unchanged and whose file exists
                       (per-frame keys are kept in a keys file beside the frames)
  --cook DIR           Write the models to DIR with the look of the shot's "materials" at its first
                       frame (tiles, procedural, wear) baked into their images, for a game
  --texture-size PX    Width of each cooked image (default 2048)
  --draft              2 samples and shadow maps of at most 1024, for look checks
  --nearest            Hard-edged texels instead of smoothed ones, for pixel-art textures
                       (as "texture_filter": "nearest" in the shot file)
  --ps1                PS1 look: snapped vertices, affine textures, dithered 15-bit
                       colour, low resolution (as "style": "ps1")
  --photoreal          Path tracing: bounced light, reflections, glass, light shafts
                       (as "style": "photoreal")
  --lowpoly            Low-poly look: warm sun, cool shadows, soft contact shading, glow
                       (as "style": "lowpoly")
  --timings            CPU time per stage (shadows, raster, ao, shade, ...), per frame and on average
  --audio FILE.wav     Mix the shot's "speech" lines to one sound file that starts with the first
                       frame rendered (ffmpeg -framerate FPS -i f_%04d.png -i FILE.wav out.mp4)
  --compare PATTERN    After rendering, PSNR, worst pixel and share of pixels >4 levels off
                       against the same frame of PATTERN

SHOT FILE KEYS (docs/shot.md):
  width height fps frames root background models groups cameras cull
  world lights shadows materials post samples shutter ao fog
  speech               lines said on screen: [{"track": "halt.mouth.json", "start": 12, "group": "guard"}]
  edit                 cuts and slow motion: [{"from": 10, "to": 60, "speed": 0.5}], see docs/shot.md
  motion_blur          "samples" (default) or "smooth": streaks instead of a copy per sub-frame
  shading              "adaptive" (default): reuse a spot's colour across sub-frames once they agree;
                       "quick": settle sooner, for grainy film; "full": shade every sub-frame (exact, slower; use it for references)
  texture_filter       "linear" (default) or "nearest" (hard-edged texels, for pixel art)"#;

/// Run the speech program with `args`: a program of its own, so Sculta carries no voice model.
/// `SCULTA_VOICE` names it; otherwise `lrd-voice` beside this program, then on the PATH.
fn voice(args: &[String]) -> Result<i32, String> {
    let name = format!("lrd-voice{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(&name))).filter(|p| p.is_file());
    let program = std::env::var_os("SCULTA_VOICE").map(std::path::PathBuf::from).or(beside).unwrap_or_else(|| name.into());
    let status = process::Command::new(&program)
        .args(args)
        .status()
        .map_err(|e| format!("cannot run the speech program `{}`: {e}; set SCULTA_VOICE to it", program.display()))?;
    Ok(status.code().unwrap_or(1))
}

const POSE_OPTIONS: &str = "[--rig rig.json] [--pose NAME|FILE[,..]] [--time T[,..] | --frames N] [--cols N] [--frame-to rest|union|BOX]";
const PREVIEW_OPTIONS: &str = "[--size PX] [--view quad|front|back|right|left|top|iso|uv]";

fn command_usage(cmd: &str) -> Option<String> {
    let options = match cmd {
        "eval" | "lint" => format!(
            "{SCRIPT_OPTIONS} [--out|-o FILE] [--render PNG] [--draw SVG] {PREVIEW_OPTIONS} {POSE_OPTIONS} [file|-]"
        ),
        "render" => format!(
            "{SCRIPT_OPTIONS} (--out|-o|--render) PNG [--draw SVG] [{PREVIEW_OPTIONS} | --camera FILE] {POSE_OPTIONS} [file|-]"
        ),
        "draw" => format!(
            "{SCRIPT_OPTIONS} (--out|-o|--draw) SVG|DXF [--section [x=|y=|z=]AT] [--render PNG] {PREVIEW_OPTIONS} [file|-]"
        ),
        "inspect" => "[--unit|-u m|cm|mm|um|in|ft] [--yup|--no-yup] [--json] <file.(glb|obj|stl)>".into(),
        "spec" => "[--dialect|-d pipe|compact] [--topic|-t TOPIC | TOPIC] [--gbnf]".into(),
        "shot" => "SHOT.json ((--out|-o) PATTERN | --sheet FILE.png | --cook DIR [--texture-size PX]) [--frames A..B|N[,..]] [--per-camera N] [--cols N] [--cell-width PX] [--threads N] [--changed] [--draft] [--nearest] [--ps1|--photoreal|--lowpoly] [--timings] [--audio FILE.wav] [--compare PATTERN]".into(),
        "lineup" => "A.glb [B.glb ...] (--out|-o) SET.png [--size WIDTHxHEIGHT] [--mood clay|day|dusk] [--ps1]   (models side by side at one scale)".into(),
        "sprite" => "JOB.json... [--threads N]   (sprite, team mask and shadow PNGs; see docs/sprite.md)".into(),
        "voice" => "ARGS...   (runs $SCULTA_VOICE or lrd-voice: say TEXT -o FILE.wav, lipsync FILE.wav, ...)".into(),
        "motion" => "list [WORDS | FILE.glb] [--json] | show CLIP[,CLIP..] [-o PNG] [--frames N] [--view V] [--size PX] [--on SCRIPT] [--from CLIP[,..]] | mannequin | pack".into(),
        "version" => return Some("sculta version | sculta --version | sculta -V".into()),
        _ => return None,
    };
    Some(format!("sculta {cmd} {options}"))
}

fn print_help() {
    let general_gap = LintOptions::for_profile(LintProfile::General).grazing_ratio;
    let mechanical_gap = LintOptions::for_profile(LintProfile::Mechanical).grazing_ratio;
    let usage = ["eval", "lint", "render", "draw", "inspect", "spec", "motion", "shot", "lineup", "sprite", "voice", "version"]
        .iter()
        .filter_map(|cmd| command_usage(cmd))
        .collect::<Vec<_>>()
        .join("\n  ");
    write_stdout_line(&format!(
        "sculta {VERSION} — pure-Rust headless 3D polyhedral modeling engine for AI agents\n\n\
         USAGE:\n  {usage}\n  sculta help [subcommand]\n  sculta --help\n\n\
         KEY OPTIONS:\n\
           --scene               Export/render/draw ALL named parts together\n\
                                 (default without --scene exports ONLY the last-modified part)\n\
           --out, -o FILE        Write a mesh or PNG. Repeat or separate paths with commas for eval and lint.\n\
           --render PNG          Render studio preview PNG (combine with --scene for full assembly)\n\
           --view VIEW           Preview angle: quad|front|back|right|left|top|iso|uv (default: quad)\n\
           --size PX             Preview PNG size in pixels (default: 512)\n\
           --camera FILE         Render one JSON camera frame (eye, target, up, width, height,\n\
                                 and ortho_height or fov_y_degrees; optional transparent,\n\
                                 ground_shadow [x,y,z] light direction)\n\
           --rigged              Write a skinned .glb with skeleton and animation clips (needs a rig;\n\
                                 implies --scene; spring bones go to <out>.springs.json)\n\
           --game-ready          With --rigged: join all bound parts into one skinned mesh with one material\n\
                                 and one colour texture atlas\n\
           --atlas-size PX       Atlas side for --game-ready: a power of two from 64 to 2048 (default 2048)\n\
           --roughness-map       With --game-ready: add a second texture that keeps each part's roughness and\n\
                                 metalness (default: one averaged value)\n\
           --external-textures   Save a .glb's images beside it, so models that share one share its file\n\
           --bone-names NAME     With --rigged: name humanoid bones for keep|godot|unity|unreal|blender|mixamo,\n\
                                 or as a JSON file says (default: keep)\n\
           --rig FILE            Rig JSON (bones, bind, poses, anims); replaces any rig defined in the script\n\
           --pose NAME|FILE[,..] Render posed: `rest`, a pose or clip from the rig, or a pose JSON file\n\
                                 ({{\"Bone\": [rx,ry,rz]}} degrees). Needs a PNG output; shows ALL parts.\n\
                                 Several poses or times make a contact sheet in one PNG\n\
           --time T[,T..]        Seconds to sample a clip at (default 0)\n\
           --frames N            Sample the clip at N evenly spaced times, first to last key\n\
           --cols N              Contact sheet columns (default: up to 4); a sheet uses one --view (default front)\n\
           --frame-to rest|union|x0,y0,z0,x1,y1,z1\n\
                                 Frame every cell on the rest pose, on all cells together (default), or on a\n\
                                 box, so the camera stays put; parts leaving a fixed frame are cut\n\
           --draw SVG|DXF        3-view orthographic blueprint SVG, or a 1:1 DXF of --view (combine with --scene for full assembly)\n\
           --section [z=]AT      With a DXF: the outline of a cut at that height, or at x=AT or y=AT\n\
           --unit, -u UNIT       Model unit: m|cm|mm|um|in|ft (default: m)\n\
           --strict/--no-strict  Enforce watertight manifold geometry and reject perturbed Boolean results (default: --strict)\n\
           --critique            Run deterministic craftsmanship lint & assembly contact checks\n\
           --contact-tolerance L Absolute NEAR_GAP window in model units\n\
                                 (default: {general_gap:e} * each pair's bounding-box diagonal, {mechanical_gap:e} with --profile mechanical|print)\n\
           --report-disjoint     Also list DISJOINT pairs in the contact graph\n\
           --json                Emit machine-readable JSON observation to stdout\n\
           --pivot MODE          glTF node origin for every part: origin|center|base (default: origin)\n\
           --smooth DEG          Default auto-smooth angle for parts that never call smooth()/flat() (0 = flat)\n\
           --max-statements N    Script statement limit (default: 4096, 0 = none), for generated scripts\n\
           --max-macro-calls N   Total macro-call limit (default: 2048, 0 = none)\n\
           --max-faces N         Face limit for each part (default: 200000, 0 = none). Above it, blend() may also use a finer grid\n\
         \n\
         EXAMPLES:\n\
           sculta eval --scene --out scene.glb --render preview.png scene.sculta\n\
           sculta render --pose wave --frames 4 --view front -o sheet.png figure.sculta\n\
           sculta spec --topic deform     # also: curves, uv, remesh, scene, rig, motion, character\n\
         \n\
         EXIT CODES:\n\
           0  Success\n\
           1  Script, I/O, or export error\n\
           2  Invalid CLI usage or flag\n\
           3  Strict manifold/invariant check failed"
    ));
}

// A following flag cannot be an option value. Leave negative numbers and "-" alone.
fn option_value(args: &[String], i: usize) -> Option<&str> {
    let value = args.get(i + 1)?;
    if value.starts_with("--") || matches!(value.as_bytes(), [b'-', c] if c.is_ascii_alphabetic()) {
        return None;
    }
    Some(value)
}

fn set_input_file(input: &mut Option<String>, arg: &str) {
    if input.is_some() {
        eprintln!("ERR: unexpected extra input file '{arg}' (only one script file is accepted)");
        process::exit(2);
    }
    *input = Some(arg.to_string());
}

fn is_help(arg: &str) -> bool {
    matches!(arg, "--help" | "-h")
}

fn unknown_command(cmd: &str) -> ! {
    if cmd == "docs" {
        eprintln!("ERR: unknown subcommand 'docs'. Run `sculta spec` for the language reference or `sculta --help` for usage.");
    } else {
        eprintln!("ERR: unknown subcommand '{cmd}'. Run `sculta --help`.");
    }
    process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_help();
        return;
    };
    if is_help(cmd)
        || (cmd == "help" && args.get(1).is_none_or(|arg| is_help(arg) || arg == "help"))
    {
        print_help();
        return;
    }
    let help_flag = args[1..].iter().take_while(|arg| arg.as_str() != "--").any(|arg| is_help(arg));
    if cmd == "help" || (!matches!(cmd, "--version" | "-V") && help_flag) {
        let topic = if cmd == "help" { &args[1] } else { cmd };
        let usage = command_usage(topic).unwrap_or_else(|| unknown_command(topic));
        let extra = match topic {
            "shot" => format!("\n\n{SHOT_HELP}"),
            "motion" => format!("\n\n{}", motion::HELP),
            _ => String::new(),
        };
        write_stdout_line(&format!("USAGE:\n  {usage}{extra}\n\n  -h, --help  Print this help"));
        return;
    }

    match cmd {
        "version" | "--version" | "-V" => {
            write_stdout_line(&format!("sculta {VERSION}"));
            return;
        }
        "shot" => {
            if let Err(e) = shot::run(&args[1..]) {
                eprintln!("ERR: {e}");
                process::exit(1);
            }
            return;
        }
        "lineup" => {
            if let Err(e) = shot::lineup(&args[1..]) {
                eprintln!("ERR: {e}");
                process::exit(1);
            }
            return;
        }
        "sprite" => {
            if let Err(e) = sprite(&args[1..]) {
                eprintln!("ERR: {e}");
                process::exit(1);
            }
            return;
        }
        "voice" => match voice(&args[1..]) {
            Ok(code) => process::exit(code),
            Err(e) => {
                eprintln!("ERR: {e}");
                process::exit(1);
            }
        },
        "motion" => {
            match motion::run(&args[1..]) {
                Ok(text) => write_stdout_line(&text),
                Err(e) => {
                    eprintln!("ERR: {e}");
                    process::exit(1);
                }
            };
            return;
        }
        "spec" => {
            let mut dialect = Dialect::Pipe;
            let mut gbnf = false;
            let mut topic: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--dialect" | "-d" => {
                        if option_value(&args, i).is_none() {
                            eprintln!("ERR: --dialect requires value (pipe|compact)");
                            process::exit(2);
                        }
                        dialect = Dialect::parse_name(&args[i + 1]).unwrap_or_else(|e| {
                            eprintln!("ERR: {e}");
                            process::exit(2);
                        });
                        i += 2;
                    }
                    "--topic" | "-t" => {
                        if option_value(&args, i).is_none() {
                            eprintln!("ERR: --topic requires value (deform|curves|uv|textures|layers|remesh|scene|rig|motion|character)");
                            process::exit(2);
                        }
                        topic = Some(args[i + 1].clone());
                        i += 2;
                    }
                    "--gbnf" => {
                        gbnf = true;
                        i += 1;
                    }
                    arg if arg.starts_with('-') => {
                        eprintln!("ERR: unknown flag '{arg}' for `sculta spec`. Run `sculta --help`.");
                        process::exit(2);
                    }
                    arg if topic.is_none() => {
                        topic = Some(arg.to_string());
                        i += 1;
                    }
                    arg => {
                        eprintln!("ERR: unexpected argument '{arg}' for `sculta spec`. Run `sculta --help`.");
                        process::exit(2);
                    }
                }
            }
            if let Some(t) = topic {
                match spec_topic(&t) {
                    Ok(s) => {
                        write_stdout_line(s);
                    }
                    Err(e) => {
                        eprintln!("ERR: {e}");
                        process::exit(2);
                    }
                }
            } else if gbnf {
                write_stdout_line(SPEC_PIPE_GBNF);
            } else {
                write_stdout_line(match dialect {
                    Dialect::Pipe => SPEC_PIPE,
                    Dialect::Compact => SPEC_COMPACT,
                });
            }
            return;
        }
        "inspect" => {
            let mut unit = Unit::default();
            let mut as_json = false;
            let mut yup: Option<bool> = None;
            let mut mesh_file: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--unit" | "-u" => {
                        if option_value(&args, i).is_none() {
                            eprintln!("ERR: --unit requires value (m|cm|mm|um|in|ft)");
                            process::exit(2);
                        }
                        unit = Unit::parse(&args[i + 1]).unwrap_or_else(|e| {
                            eprintln!("ERR: {e}");
                            process::exit(2);
                        });
                        i += 2;
                    }
                    "--json" => {
                        as_json = true;
                        i += 1;
                    }
                    "--yup" => {
                        yup = Some(true);
                        i += 1;
                    }
                    "--no-yup" => {
                        yup = Some(false);
                        i += 1;
                    }
                    arg if arg.starts_with('-') => {
                        eprintln!("ERR: unknown flag '{arg}' for `sculta inspect`. Run `sculta --help`.");
                        process::exit(2);
                    }
                    arg if mesh_file.is_none() => {
                        mesh_file = Some(arg.to_string());
                        i += 1;
                    }
                    arg => {
                        eprintln!("ERR: unexpected extra argument '{arg}' for `sculta inspect`");
                        process::exit(2);
                    }
                }
            }
            let Some(path_str) = mesh_file else {
                eprintln!("ERR: `sculta inspect` requires a mesh file (.glb, .obj, or .stl)");
                process::exit(2);
            };
            let path = PathBuf::from(&path_str);
            let t0 = std::time::Instant::now();
            let mut scene = Scene::new();
            scene.unit = unit;
            // A GLB with several nodes is welded node by node, as `eval --scene` wrote it, so two
            // parts that touch do not share a vertex and each node is checked on its own.
            let is_glb = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb"));
            let loaded = match is_glb.then(|| scene.load_glb_parts(&path_str, yup)) {
                Some(Ok(parts)) => {
                    let mut parts = parts.into_iter();
                    let (name, mut mesh) = parts.next().expect("successful GLB import has a mesh");
                    let mut invs = Vec::new();
                    if !parts.as_slice().is_empty() {
                        invs.push((name, MeshInvariants::compute(&mesh)));
                        for (name, part) in parts {
                            invs.push((name, MeshInvariants::compute(&part)));
                            mesh.append_mesh(&part);
                        }
                    }
                    Ok((mesh, invs))
                }
                // Helper-only GLBs have no visual nodes. Keep the original mesh import for them.
                _ => scene.load_asset_mesh_with_opts(&path_str, yup).map(|mesh| (mesh, Vec::new())),
            };
            match loaded {
                Ok((mesh, part_invs)) => {
                    let inv = MeshInvariants::compute(&mesh);
                    let feats = sculta_core::features::extract_features(&mesh);
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let name = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("mesh");
                    // One line per node; the tags line is left out, it only repeats `imported`.
                    let part_lines: String = part_invs
                        .iter()
                        .filter_map(|(n, i)| Some(format!("\n  {}", i.summary_line(n).lines().next()?)))
                        .collect();
                    let text = format!(
                        "OK [{ms:.2}ms]\n{}{part_lines}\n{}",
                        inv.summary_line(name),
                        feats.summary(name, unit)
                    );
                    if as_json {
                        let mut report = serde_json::json!({
                            "ok": true,
                            "elapsed_ms": ms,
                            "part": name,
                            "unit": unit.symbol(),
                            "invariants": inv,
                            "features": feats,
                            "text": text,
                        });
                        if !part_invs.is_empty() {
                            report["parts"] = part_invs
                                .iter()
                                .map(|(n, i)| serde_json::json!({ "name": n, "invariants": i }))
                                .collect();
                        }
                        write_stdout_line(&report.to_string());
                    } else {
                        write_stdout_line(&text);
                    }
                }
                Err(e) => {
                    if as_json {
                        write_stdout_line(&serde_json::json!({ "ok": false, "error": e }).to_string());
                    } else {
                        eprintln!("ERR: {e}");
                    }
                    process::exit(1);
                }
            }
            return;
        }
        "eval" | "lint" | "render" | "draw" => {}
        other => unknown_command(other),
    }

    let is_lint_cmd = args[0] == "lint";
    let is_render_cmd = args[0] == "render";
    let is_draw_cmd = args[0] == "draw";
    let mut dialect = Dialect::Pipe;
    let mut unit: Option<Unit> = None;
    let mut export_settings = sculta_core::ExportSettings::default();
    let mut strict = true;
    let mut allow_fs_import = true;
    let mut fs_import_root: Option<PathBuf> = None;
    let mut critique = is_lint_cmd;
    let mut lint_profile = LintProfile::General;
    let mut include_raw_box = false;
    let mut contact_tolerance: Option<f64> = None;
    let mut report_disjoint = false;
    let mut as_json = false;
    let mut export_scene = false;
    let mut out_paths: Vec<PathBuf> = Vec::new();
    let mut render_path: Option<PathBuf> = None;
    let mut draw_path: Option<PathBuf> = None;
    let mut section: Option<(usize, f64)> = None;
    let mut render_size: usize = 512;
    let mut render_view: String = "quad".into();
    let mut camera_path = None;
    let mut pose_opts = pose::PoseOptions::default();
    let mut preset_option = false;
    let mut rigged = false;
    let mut external_textures = false;
    let mut game_ready = false;
    let mut atlas_size: Option<u32> = None;
    let mut roughness_map = false;
    let mut bone_names = None;
    let mut max_statements: Option<usize> = None;
    let mut max_macro_calls: Option<usize> = None;
    let mut max_faces: Option<usize> = None;
    let mut in_file: Option<String> = None;
    let mut options_ended = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--" if !options_ended => {
                options_ended = true;
                i += 1;
            }
            arg if options_ended => {
                set_input_file(&mut in_file, arg);
                i += 1;
            }
            "--dialect" | "-d" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --dialect requires value (pipe|compact)");
                    process::exit(2);
                }
                dialect = Dialect::parse_name(&args[i + 1]).unwrap_or_else(|e| {
                    eprintln!("ERR: {e}");
                    process::exit(2);
                });
                i += 2;
            }
            "--unit" | "-u" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --unit requires value (m|cm|mm|um|in|ft)");
                    process::exit(2);
                }
                unit = Some(Unit::parse(&args[i + 1]).unwrap_or_else(|e| {
                    eprintln!("ERR: {e}");
                    process::exit(2);
                }));
                i += 2;
            }
            "--out" | "-o" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --out requires path");
                    process::exit(2);
                }
                if is_render_cmd {
                    render_path = Some(PathBuf::from(&args[i + 1]));
                } else if is_draw_cmd {
                    draw_path = Some(PathBuf::from(&args[i + 1]));
                } else {
                    for part in args[i + 1].split(',') {
                        let p = part.trim();
                        if p.is_empty() {
                            eprintln!("ERR: --out list contains an empty path ('{}')", args[i + 1]);
                            process::exit(2);
                        }
                        out_paths.push(PathBuf::from(p));
                    }
                }
                i += 2;
            }
            "--render" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --render requires PNG path");
                    process::exit(2);
                }
                render_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--draw" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --draw requires an SVG or DXF path");
                    process::exit(2);
                }
                draw_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--camera" if is_render_cmd => {
                camera_path = Some(PathBuf::from(option_value(&args, i).unwrap_or_else(|| {
                    eprintln!("ERR: --camera requires a JSON file");
                    process::exit(2)
                })));
                i += 2;
            }
            "--rig" | "--pose" | "--time" | "--frames" | "--cols" | "--frame-to" if is_lint_cmd || is_draw_cmd => {
                eprintln!("ERR: {} applies to `sculta render` and `sculta eval`", args[i]);
                process::exit(2);
            }
            "--rig" => {
                let Some(v) = option_value(&args, i) else {
                    eprintln!("ERR: --rig requires a JSON file");
                    process::exit(2);
                };
                pose_opts.rig = Some(PathBuf::from(v));
                i += 2;
            }
            "--pose" => {
                let Some(v) = option_value(&args, i) else {
                    eprintln!("ERR: --pose requires a pose or clip name, a pose JSON file, or a comma list");
                    process::exit(2);
                };
                pose_opts.poses.extend(v.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()));
                i += 2;
            }
            "--time" => {
                let Some(v) = option_value(&args, i) else {
                    eprintln!("ERR: --time requires seconds (or a comma list)");
                    process::exit(2);
                };
                for t in v.split(',') {
                    match t.trim().parse::<f64>() {
                        Ok(t) if t.is_finite() => pose_opts.times.push(t),
                        _ => {
                            eprintln!("ERR: invalid --time '{t}': expected a number of seconds");
                            process::exit(2);
                        }
                    }
                }
                i += 2;
            }
            "--frame-to" => {
                let parsed = option_value(&args, i).map(sculta_core::rig::FrameTo::parse);
                match parsed {
                    Some(Ok(f)) => pose_opts.frame_to = Some(f),
                    Some(Err(e)) => {
                        eprintln!("ERR: {e}");
                        process::exit(2);
                    }
                    None => {
                        eprintln!("ERR: --frame-to requires rest, union, or a box x0,y0,z0,x1,y1,z1");
                        process::exit(2);
                    }
                }
                i += 2;
            }
            "--frames" | "--cols" => {
                let n = option_value(&args, i).and_then(|v| v.parse::<usize>().ok()).filter(|n| (1..=64).contains(n));
                let Some(n) = n else {
                    eprintln!("ERR: {} requires an integer from 1 to 64", args[i]);
                    process::exit(2);
                };
                if args[i] == "--frames" {
                    pose_opts.frames = Some(n);
                } else {
                    pose_opts.cols = Some(n);
                }
                i += 2;
            }
            "--size" => {
                preset_option = true;
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --size requires pixel integer");
                    process::exit(2);
                }
                render_size = args[i + 1].parse::<u32>().unwrap_or_else(|_| {
                    eprintln!("ERR: invalid --size '{}': expected positive integer up to 4294967295", args[i + 1]);
                    process::exit(2);
                }) as usize;
                if render_size == 0 {
                    eprintln!("ERR: invalid --size '0': expected positive integer");
                    process::exit(2);
                }
                i += 2;
            }
            "--section" => {
                let Some(v) = option_value(&args, i) else {
                    eprintln!("ERR: --section requires a height, or x=, y= or z= and a place");
                    process::exit(2);
                };
                let (axis, at) = v.split_once('=').unwrap_or(("z", v));
                let axis = ["x", "y", "z"].iter().position(|a| a.eq_ignore_ascii_case(axis.trim()));
                section = match (axis, at.trim().parse::<f64>()) {
                    (Some(axis), Ok(at)) if at.is_finite() => Some((axis, at)),
                    _ => {
                        eprintln!("ERR: --section expects a height such as 12.5, or x=0, y=0 or z=0 (got '{v}')");
                        process::exit(2);
                    }
                };
                i += 2;
            }
            "--view" => {
                preset_option = true;
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --view requires value (quad|front|back|right|left|top|iso|uv)");
                    process::exit(2);
                }
                render_view = args[i + 1].clone();
                i += 2;
            }
            "--strict" => {
                strict = true;
                i += 1;
            }
            "--no-strict" => {
                strict = false;
                i += 1;
            }
            "--no-fs" => {
                allow_fs_import = false;
                i += 1;
            }
            "--allow-import-dir" | "--fs-root" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: {} requires a directory path", args[i]);
                    process::exit(2);
                }
                fs_import_root = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--critique" => {
                critique = true;
                i += 1;
            }
            "--profile" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --profile requires value (general|mechanical|print)");
                    process::exit(2);
                }
                lint_profile = LintProfile::parse(&args[i + 1]).unwrap_or_else(|e| {
                    eprintln!("ERR: {e}");
                    process::exit(2);
                });
                critique = true;
                i += 2;
            }
            "--raw-box" => {
                include_raw_box = true;
                i += 1;
            }
            "--contact-tolerance" => {
                if option_value(&args, i).is_none() {
                    eprintln!("ERR: --contact-tolerance requires a length in model units");
                    process::exit(2);
                }
                match args[i + 1].parse::<f64>() {
                    Ok(t) if t.is_finite() && t > 0.0 => contact_tolerance = Some(t),
                    _ => {
                        eprintln!(
                            "ERR: --contact-tolerance must be a positive finite length (got '{}')",
                            args[i + 1]
                        );
                        process::exit(2);
                    }
                }
                i += 2;
            }
            "--report-disjoint" => {
                report_disjoint = true;
                i += 1;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            "--scene" => {
                export_scene = true;
                i += 1;
            }
            "--rigged" => {
                if is_lint_cmd || is_draw_cmd {
                    eprintln!("ERR: --rigged applies to `sculta eval`");
                    process::exit(2);
                }
                rigged = true;
                export_scene = true;
                i += 1;
            }
            "--external-textures" => {
                external_textures = true;
                i += 1;
            }
            "--game-ready" => {
                game_ready = true;
                i += 1;
            }
            "--bone-names" => {
                let Some(value) = args.get(i + 1) else {
                    eprintln!("ERR: --bone-names requires keep, godot, unity, unreal, blender, mixamo or a JSON file");
                    process::exit(2);
                };
                match pose::bone_names(value) {
                    Ok(names) => bone_names = Some(names),
                    Err(e) => {
                        eprintln!("ERR: --bone-names: {e}");
                        process::exit(2);
                    }
                }
                i += 2;
            }
            "--roughness-map" => {
                roughness_map = true;
                i += 1;
            }
            "--atlas-size" => {
                let Some(n) = args.get(i + 1).and_then(|v| v.parse::<u32>().ok()) else {
                    eprintln!("ERR: --atlas-size requires a size in pixels (e.g. 1024)");
                    process::exit(2);
                };
                atlas_size = Some(n);
                i += 2;
            }
            flag @ ("--max-statements" | "--max-macro-calls" | "--max-faces") => {
                let Some(n) = args.get(i + 1).and_then(|v| v.parse::<usize>().ok()) else {
                    eprintln!("ERR: {flag} requires a whole number (0 = no limit)");
                    process::exit(2);
                };
                let limit = match flag {
                    "--max-statements" => &mut max_statements,
                    "--max-faces" => &mut max_faces,
                    _ => &mut max_macro_calls,
                };
                *limit = Some(n);
                i += 2;
            }
            "--pivot" => {
                let Some(raw) = option_value(&args, i) else {
                    eprintln!("ERR: --pivot requires value (origin|center|base)");
                    process::exit(2);
                };
                // The flag is a scene-wide default (usage: "for every part"), so it takes only named modes.
                // A point pivot is per part in the script (pipeline.rs: `part | pivot((x, y, z))`).
                export_settings.pivot = sculta_core::Pivot::parse(raw).unwrap_or_else(|_| {
                    eprintln!(
                        "ERR: --pivot takes origin|center|base, got '{raw}'. \
                         A point pivot is per part in the script: `part | pivot((x, y, z))`"
                    );
                    process::exit(2);
                });
                i += 2;
            }
            "--smooth" => {
                let deg = args.get(i + 1).and_then(|v| v.parse::<f64>().ok()).filter(|d| d.is_finite() && *d >= 0.0);
                let Some(deg) = deg else {
                    eprintln!("ERR: --smooth requires an angle in degrees (e.g. 35; 0 = flat)");
                    process::exit(2);
                };
                export_settings.smooth_deg = Some(deg.min(180.0));
                i += 2;
            }
            arg if arg.starts_with('-') && arg != "-" => {
                eprintln!("ERR: unknown flag '{arg}'. Run `sculta --help`.");
                process::exit(2);
            }
            arg => {
                set_input_file(&mut in_file, arg);
                i += 1;
            }
        }
    }

    if is_render_cmd && render_path.is_none() {
        eprintln!("ERR: `sculta render` requires `--out preview.png`");
        process::exit(2);
    }
    if preset_option && camera_path.is_some() {
        eprintln!("ERR: --camera supplies both view and image dimensions");
        process::exit(2)
    }
    if game_ready && !rigged {
        eprintln!("ERR: --game-ready applies to a rigged export: add --rigged");
        process::exit(2);
    }
    if bone_names.is_some() && !rigged {
        eprintln!("ERR: --bone-names applies to a rigged export: add --rigged");
        process::exit(2);
    }
    if !game_ready && (atlas_size.is_some() || roughness_map) {
        eprintln!("ERR: --atlas-size and --roughness-map need --game-ready");
        process::exit(2);
    }
    let game = sculta_core::GameReady { atlas_size: atlas_size.unwrap_or(sculta_core::MAX_ATLAS_SIZE), roughness_map };
    if let Err(e) = game.validate() {
        eprintln!("ERR: --atlas-size: {e}");
        process::exit(2);
    }
    if rigged {
        let is_glb = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb"));
        let is_png = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
        if !out_paths.iter().any(is_glb) || out_paths.iter().any(|p| !is_glb(p) && !is_png(p)) {
            eprintln!("ERR: --rigged writes a skinned .glb: use --out model.glb (a .png preview may be added)");
            process::exit(2);
        }
    }
    // `--rig` alone also feeds a rigged export; the other pose options only draw.
    let draws_pose = !pose_opts.poses.is_empty()
        || !pose_opts.times.is_empty()
        || pose_opts.frames.is_some()
        || pose_opts.cols.is_some()
        || pose_opts.frame_to.is_some()
        || (pose_opts.rig.is_some() && !rigged);
    if draws_pose {
        let has_png = out_paths.iter().chain(render_path.iter()).any(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")));
        if !has_png {
            eprintln!("ERR: --pose/--rig/--time/--frames/--cols/--frame-to draw a PNG: add --render preview.png (or --out preview.png)");
            process::exit(2);
        }
        if pose_opts.poses.is_empty() && (pose_opts.frames.is_some() || !pose_opts.times.is_empty()) {
            eprintln!("ERR: --time and --frames need --pose <clip>");
            process::exit(2);
        }
    }
    if is_draw_cmd && draw_path.is_none() {
        eprintln!("ERR: `sculta draw` requires `--out blueprint.svg` or `--out drawing.dxf`");
        process::exit(2);
    }
    if let Some(ref png) = render_path {
        require_extension(if is_render_cmd { "--out" } else { "--render" }, png, "png");
    }
    let is_dxf = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dxf"));
    if let Some(path) = draw_path.as_ref().filter(|p| !is_dxf(p)) {
        require_extension(if is_draw_cmd { "--out" } else { "--draw" }, path, "svg");
    }
    if section.is_some() && !draw_path.as_deref().is_some_and(is_dxf) {
        eprintln!("ERR: --section goes with a .dxf drawing");
        process::exit(2);
    }

    let fail_io = |msg: String| -> ! {
        if as_json {
            write_stdout_line(&serde_json::json!({ "ok": false, "error": msg }).to_string());
        } else {
            eprintln!("ERR: {msg}");
        }
        process::exit(1);
    };

    let src = match in_file.as_deref() {
        None | Some("-") => {
            let mut buf = String::new();
            if let Err(e) = io::stdin().read_to_string(&mut buf) {
                fail_io(format!("stdin read failed: {e}"));
            }
            buf
        }
        Some(path) => match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => fail_io(format!("cannot read '{path}': {e}")),
        },
    };

    let mut scene = Scene::new();
    scene.script_dir = in_file.as_deref().filter(|p| *p != "-").and_then(|p| Path::new(p).parent()).map(|d| Box::new(d.to_path_buf()));
    scene.strict_manifold = strict;
    scene.allow_fs_import = allow_fs_import;
    scene.fs_import_root = fs_import_root;
    // Script statements `pivot(...)` / `smooth(...)` override these command-line defaults.
    scene.export_settings = export_settings;
    if let Some(n) = max_statements {
        scene.max_statements = n;
    }
    if let Some(n) = max_macro_calls {
        scene.max_macro_calls = n;
    }
    if let Some(n) = max_faces {
        scene.max_faces_per_part = n;
    }
    if let Some(u) = unit {
        scene.unit = u;
    }

    match eval_script_typed(&mut scene, dialect, &src) {
        Ok(mut obs) => {
            let total_objs = scene.part_names().len() + scene.total_instance_count();
            let wrote_any = !out_paths.is_empty() || render_path.is_some() || draw_path.is_some();
            if !export_scene && wrote_any && total_objs > 1 && !(pose_opts.is_set() && out_paths.is_empty() && draw_path.is_none()) {
                let last = scene.last_part_name().unwrap_or("last");
                let note = format!(
                    "scene has {total_objs} objects, but exported/rendered only the last part ('{last}') because --scene was not set. Pass --scene to export/render all {total_objs} objects together."
                );
                eprintln!("NOTE: {note}");
                // A caller that reads only the JSON on stdout must see it too.
                if as_json {
                    obs.warnings.push(note);
                }
            }
            if export_scene && wrote_any {
                let helpers = scene.consumed_helper_names();
                if !helpers.is_empty() {
                    eprintln!(
                        "NOTE: --scene includes {} consumed helper part(s) [{}]; prefix helpers with '_' or call del() to omit them from multi-part exports.",
                        helpers.len(),
                        helpers.join(", ")
                    );
                }
            }
            let fail_output = |msg: String| -> ! {
                if as_json {
                    write_stdout_line(&serde_json::json!({ "ok": false, "error": msg }).to_string());
                } else {
                    eprintln!("ERR: {msg}");
                }
                process::exit(1);
            };
            // Reject an unsupported later format before replacing any earlier output.
            if out_paths.len() > 1 {
                for out in &out_paths {
                    if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
                        continue; // CLI previews use the renderer, even for single parts.
                    }
                    if let Err(err) = sculta_core::export::validate_export_path(out, export_scene) {
                        fail_output(format!("{}: {err}", out.display()));
                    }
                }
            }
            for out in out_paths.iter().chain(render_path.iter()) {
                if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
                    let posed = if draws_pose {
                        Some(pose::render(&scene, &pose_opts, out, render_size, &render_view, camera_path.as_deref()))
                    } else {
                        None
                    };
                    let res = if let Some(posed) = posed {
                        posed.map(|legend| {
                            if !as_json {
                                for line in legend {
                                    write_stdout_line(&line);
                                }
                            }
                        })
                    } else if let Some(ref path) = camera_path {
                        camera::render(&scene, export_scene, path, out)
                    } else if export_scene {
                        scene.render_preview_scene_view(out, render_size, &render_view)
                    } else {
                        scene.render_preview_view(out, None, render_size, &render_view)
                    };
                    if let Err(e) = res {
                        fail_output(format!("render failed: {e}"));
                    }
                } else if rigged {
                    match pose::export_rigged(&scene, &pose_opts, out, game_ready.then_some(&game), bone_names.as_ref()) {
                        Ok(notes) => {
                            for note in notes {
                                eprintln!("NOTE: {note}");
                            }
                        }
                        Err(e) => fail_output(format!("rigged export failed: {e}")),
                    }
                } else if export_scene {
                    if let Err(e) = scene.export_scene_path(out) {
                        fail_output(format!("scene export failed: {e}"));
                    }
                } else if let Err(e) = scene.export(out, None) {
                    fail_output(format!("export failed: {e}"));
                }
                if external_textures && out.extension().is_some_and(|e| e.eq_ignore_ascii_case("glb")) {
                    match sculta_core::map_files::externalize_images(out) {
                        Ok(replaced) => replaced.iter().for_each(|f| eprintln!("NOTE: replaced {f}, which had other contents")),
                        Err(e) => fail_output(format!("external textures: {e}")),
                    }
                }
            }
            if let Some(ref svg) = draw_path {
                let res = if is_dxf(svg) {
                    scene.export_dxf(svg, None, export_scene, &render_view, section)
                } else if export_scene {
                    scene.export_blueprint_svg_scene(svg)
                } else {
                    scene.export_blueprint_svg(svg, None)
                };
                if let Err(e) = res {
                    fail_output(format!("draw failed: {e}"));
                }
            }
            let lint_report = if critique {
                let mut opts = LintOptions::for_profile(lint_profile);
                opts.include_raw_box = include_raw_box;
                opts.contact_tolerance = contact_tolerance;
                opts.report_disjoint = report_disjoint;
                Some(scene.lint(opts))
            } else {
                None
            };
            if is_lint_cmd {
                let rep = lint_report.expect("is_lint_cmd forces critique = true");
                if as_json {
                    let mut value = serde_json::to_value(&rep).expect("LintReport serialization is infallible");
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("warnings".into(), serde_json::json!(obs.warnings));
                        obj.insert("boolean_approximate".into(), serde_json::json!(obs.boolean_approximate));
                    }
                    write_stdout_line(&value.to_string());
                } else {
                    write_stdout_line(&rep.full_text());
                    for warning in &obs.warnings {
                        eprintln!("WARN: {warning}");
                    }
                }
            } else if as_json {
                if let Some(rep) = lint_report {
                    let mut val = serde_json::to_value(&obs)
                        .expect("Observation serialization is infallible");
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert(
                            "lint".into(),
                            serde_json::to_value(&rep)
                                .expect("LintReport serialization is infallible"),
                        );
                    }
                    write_stdout_line(&val.to_string());
                } else {
                    write_stdout_line(
                        &serde_json::to_string(&obs)
                            .expect("Observation serialization is infallible"),
                    );
                }
            } else if write_stdout_line(&obs.text) {
                if let Some(rep) = lint_report {
                    if let Some(crit) = rep.critique_text() {
                        write_stdout_line(&crit);
                    }
                }
            }
            if strict && !obs.ok {
                process::exit(3);
            }
        }
        Err(e) => {
            let msg = e.to_string();
            if as_json {
                write_stdout_line(&serde_json::json!({ "ok": false, "error": msg }).to_string());
            } else {
                eprintln!("ERR: {msg}");
            }
            if strict && e.is_invariant_violation() {
                process::exit(3);
            }
            process::exit(1);
        }
    }
}

/// Exit with a usage error unless `path` ends in `.{ext}` (any case): the render path always
/// gets PNG bytes and the draw path always gets SVG, whatever the file is called.
fn require_extension(flag: &str, path: &Path, ext: &str) {
    if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)) {
        eprintln!("ERR: {flag} expects a .{ext} path (got '{}')", path.display());
        process::exit(2);
    }
}

fn sprite(args: &[String]) -> Result<(), String> {
    let mut threads = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let mut jobs = Vec::new();
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        match a.as_str() {
            "--threads" => threads = rest.next().and_then(|n| n.parse().ok()).ok_or("--threads needs a number")?,
            a if a.starts_with('-') => return Err(format!("unknown option {a}")),
            a => jobs.push(a),
        }
    }
    if jobs.is_empty() {
        return Err("give at least one job file".into());
    }
    for job in jobs {
        sculta_cine::sprite::run_file(std::path::Path::new(job), threads)?;
    }
    Ok(())
}
