//! `sculta-hellforge`: write a script's model for HellForge, on the joints of an existing skeleton or
//! on its own.
//!
//! Exit codes: `0` success, `1` the export failed, `2` wrong use.

use sculta_core::Scene;
use sculta_hellforge::{check, export, Axes, Options, Skeleton};
use sculta_lang::{eval_script_typed, Dialect};
use std::process::ExitCode;

const HELP: &str = "\
sculta-hellforge: HellForge models from Sculta scripts

USAGE:
  sculta-hellforge export <model.sculta> --out <file.glb> [OPTIONS]
      Parts on one joint hang there as rigid meshes, parts that bend become one skinned mesh `skin`.
      Clips go into the model and into <file>_anims.json, HellForge's `animations` file
      --skeleton <file.gltf|glb>  Put the model onto the joints of this file. Without it, the bones
                            of the script become the joints
      --joint-scale <n>     Without --skeleton: hang the joints from one scaled by n, for clips that
                            move a joint more than 10 m from its parent
      --one-mesh            Put every part into the skinned mesh
      --part-meshes         Write every part as a mesh node of its own, named after the part
      --own-uvs             Keep the UVs and materials of the parts, and lay out no atlas
      --images              With --own-uvs: keep the images of the materials in the file, for viewers
      --loop <clip,...>     Clips that repeat
      --layers <file.json>  Take the `layers` of the clip file from here. Without it, each clip starts
                            on an event of its name
      --body <joint>        Name the mesh of this joint `body` (the others are `mesh_<joint>`)
      --material <name>     Name of the one material (default: m_weapon)
      --atlas-size <px>     Texture side the UV atlas is laid out for (default: 2048)
      --textures            Bake the textures too, next to the model: <file>_data.png (relief, shadow,
                            wear), <file>_zones_0.png, <file>_zones_1.png and <file>_lut_rows.json
      --zones <file.json>   Materials of your own names: {\"PAINT\": {\"like\": \"body\", \"row\": 3}, ...}
      --drop-hidden         Drop faces no one can see, and turn faces that only show their back
      --root <joint>        First joint to read (default: `root` in a .gltf, every node in a .glb)
      --keep <node,...>     Nodes of the skeleton file that carry a mesh and are joints too, because the
                            mod moves them; a name can end in *
      --axes z-up|y-up      Axes of the skeleton file (default: z-up for a .gltf, y-up for a .glb)
  sculta-hellforge check <model.sculta>
      Look for loose parts, faces seen from behind and faces that flicker; export does it too
  sculta-hellforge joints <file.gltf|glb> [--root <joint>] [--keep <node,...>] [--axes z-up|y-up]
      Print a bone(...) line per joint, to start a script from
";

/// Why the program stops: wrong use, or a failure.
enum Stop {
    Usage(String),
    Failed(String),
}

#[derive(Default)]
struct Args {
    input: Option<String>,
    skeleton: Option<String>,
    out: Option<String>,
    root: Option<String>,
    axes: Option<Axes>,
    keep: Vec<String>,
    scale: Option<f64>,
    layers: Option<String>,
    options: Options,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first().map(|(first, rest)| (first.as_str(), rest)) {
        Some(("export", rest)) => parse(rest, true).and_then(run_export),
        Some(("check", rest)) => run_check(rest),
        Some(("joints", rest)) => parse(rest, false).and_then(run_joints),
        Some(("help" | "--help" | "-h", _)) => {
            print!("{HELP}");
            Ok(())
        }
        Some((other, _)) => Err(Stop::Usage(format!("unknown command '{other}'"))),
        None => Err(Stop::Usage("no command given".into())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Stop::Usage(e)) => {
            eprintln!("error: {e}\n\n{HELP}");
            ExitCode::from(2)
        }
        Err(Stop::Failed(e)) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
    }
}

fn parse(args: &[String], exporting: bool) -> Result<Args, Stop> {
    let mut out = Args::default();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| Stop::Usage(format!("{arg} needs a value")));
        match arg.as_str() {
            "--root" => out.root = Some(value()?),
            "--keep" => out.keep.extend(value()?.split(',').map(|n| n.trim().to_string())),
            "--axes" => {
                out.axes = Some(match value()?.as_str() {
                    "z-up" => Axes::ZUp,
                    "y-up" => Axes::YUp,
                    other => return Err(Stop::Usage(format!("--axes is z-up or y-up, not '{other}'"))),
                });
            }
            "--skeleton" if exporting => out.skeleton = Some(value()?),
            "--out" | "-o" if exporting => out.out = Some(value()?),
            "--body" if exporting => out.options.body = Some(value()?),
            "--material" if exporting => out.options.material = value()?,
            "--textures" if exporting => out.options.textures = true,
            "--drop-hidden" if exporting => out.options.drop_hidden = true,
            "--zones" if exporting => {
                let path = value()?;
                out.options.zones = serde_json::from_slice(&read(&path)?).map_err(|e| Stop::Usage(format!("{path}: {e}")))?;
            }
            "--one-mesh" if exporting => out.options.one_mesh = true,
            "--own-uvs" if exporting => out.options.own_uvs = true,
            "--part-meshes" if exporting => out.options.part_meshes = true,
            "--images" if exporting => out.options.images = true,
            "--loop" if exporting => out.options.loops.extend(value()?.split(',').map(|c| c.trim().to_string())),
            "--layers" if exporting => out.layers = Some(value()?),
            "--joint-scale" if exporting => {
                let text = value()?;
                out.scale = Some(text.parse().map_err(|_| Stop::Usage(format!("--joint-scale is a number, not '{text}'")))?);
            }
            "--atlas-size" if exporting => {
                let text = value()?;
                out.options.atlas_size =
                    text.parse().map_err(|_| Stop::Usage(format!("--atlas-size is a number of pixels, not '{text}'")))?;
            }
            file if !file.starts_with('-') && out.input.is_none() => out.input = Some(file.into()),
            other => return Err(Stop::Usage(format!("unexpected '{other}'"))),
        }
    }
    Ok(out)
}

fn write(path: &str, data: &[u8]) -> Result<(), Stop> {
    std::fs::write(path, data).map_err(|e| Stop::Failed(format!("write {path}: {e}")))
}

fn read(path: &str) -> Result<Vec<u8>, Stop> {
    std::fs::read(path).map_err(|e| Stop::Failed(format!("read {path}: {e}")))
}

fn skeleton(path: &str, args: &Args) -> Result<Skeleton, Stop> {
    Skeleton::read_keeping(&read(path)?, args.root.as_deref(), args.axes, &args.keep).map_err(Stop::Failed)
}

/// The model that a script makes.
fn scene(path: &str) -> Result<Scene, Stop> {
    let script = String::from_utf8(read(path)?).map_err(|_| Stop::Failed(format!("{path} is not UTF-8 text")))?;
    let mut scene = Scene::new();
    eval_script_typed(&mut scene, Dialect::Pipe, &script).map_err(|e| Stop::Failed(format!("{path}: {e}")))?;
    Ok(scene)
}

fn print_json(report: &impl serde::Serialize) -> Result<(), Stop> {
    println!("{}", serde_json::to_string_pretty(report).map_err(|e| Stop::Failed(e.to_string()))?);
    Ok(())
}

fn run_check(args: &[String]) -> Result<(), Stop> {
    match args {
        [input] if !input.starts_with('-') => print_json(&check(&scene(input)?)),
        _ => Err(Stop::Usage("check needs one script".into())),
    }
}

fn run_joints(args: Args) -> Result<(), Stop> {
    let file = args.input.as_deref().ok_or_else(|| Stop::Usage("joints needs a skeleton file".into()))?;
    print!("{}", skeleton(file, &args)?.bone_lines());
    Ok(())
}

/// The `layers` in a file that holds only them, or in a whole clip file.
fn layers(path: &str) -> Result<serde_json::Value, Stop> {
    let mut json: serde_json::Value =
        serde_json::from_slice(&read(path)?).map_err(|e| Stop::Failed(format!("{path} is not plain JSON: {e}")))?;
    let list = if json.is_object() { json["layers"].take() } else { json };
    if list.is_array() { Ok(list) } else { Err(Stop::Failed(format!("{path} has no list of layers"))) }
}

fn run_export(mut args: Args) -> Result<(), Stop> {
    args.options.layers = args.layers.as_deref().map(layers).transpose()?;
    let (Some(input), Some(out)) = (&args.input, &args.out) else {
        return Err(Stop::Usage("export needs a script and --out".into()));
    };
    let joints = match &args.skeleton {
        Some(_) if args.scale.is_some() => {
            return Err(Stop::Usage("--joint-scale is for joints from the script; scale a joint in the --skeleton file instead".into()));
        }
        Some(file) => skeleton(file, &args)?,
        None => Skeleton::from_script(args.scale.unwrap_or(1.0)).map_err(Stop::Failed)?,
    };
    let scene = scene(input)?;
    let done = export(&scene, &joints, &args.options).map_err(Stop::Failed)?;
    write(out, &done.glb)?;
    let stem = out.strip_suffix(".glb").unwrap_or(out);
    if let Some(animations) = &done.animations {
        write(&format!("{stem}_anims.json"), animations.as_bytes())?;
    }
    if let Some(textures) = &done.textures {
        write(&format!("{stem}_data.png"), &textures.base_data)?;
        write(&format!("{stem}_zones_0.png"), &textures.zones[0])?;
        write(&format!("{stem}_zones_1.png"), &textures.zones[1])?;
        write(&format!("{stem}_lut_rows.json"), textures.lut_rows.as_bytes())?;
    }
    print_json(&done.report)
}
