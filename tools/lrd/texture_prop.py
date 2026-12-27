#!/usr/bin/env python3
"""Texture a prop with TextureCraft's command line and compile it back into a .glb.

    python tools/lrd/texture_prop.py crate.sculta --recipe tools/lrd/recipes/worn_paint.json
    python tools/lrd/texture_prop.py crate.sculta --recipe recipe.json --open -- --height 1.2

The model is a .sculta script or an unwrapped .glb. Arguments after `--` go to
`sculta-gamedev compile`. Set TEXTURECRAFT_CLI, SCULTA or SCULTA_GAMEDEV if a
program is not on PATH. Sculta's own layers (docs/textures.md) need none of this.
"""

import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

PRESET = "Godot 4 (ORM)"
# The steps a recipe may not run: they would replace the project or touch files of their own.
FORBIDDEN = ("project.", "file.", "bake.")


def fail(message):
    sys.exit(f"texture_prop: {message}")


def find(variable, name):
    program = os.environ.get(variable) or shutil.which(name)
    if not program:
        fail(f"{name} not found: add it to PATH or set {variable}")
    return program


class Tools:
    def __init__(self):
        self.texturecraft = find("TEXTURECRAFT_CLI", "texturecraft-cli")
        self.sculta_gamedev = find("SCULTA_GAMEDEV", "sculta-gamedev")

    def cli(self, *arguments, timeout, gpu=None):
        """A TextureCraft command that ignores the desktop app's settings."""
        command = [self.texturecraft, "--no-prefs"]
        if gpu is not None:
            command += ["--gpu-raytracing", "true" if gpu else "false"]
        return run(command + [str(a) for a in arguments], timeout)


class Failed(Exception):
    """A program that exited with an error or ran out of time."""


def stop(process):
    """Ends `process` and everything it started."""
    if os.name == "nt":
        subprocess.run(["taskkill", "/F", "/T", "/PID", str(process.pid)], capture_output=True)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    process.kill()
    try:
        process.communicate(timeout=10)
    except subprocess.TimeoutExpired:
        pass


def run(command, timeout):
    """Runs `command` in its own process group and returns (stdout, stderr)."""
    group = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == "nt" else {"start_new_session": True}
    name = Path(command[0]).name
    process = subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, encoding="utf-8", errors="replace", **group
    )
    try:
        out, err = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        stop(process)
        raise Failed(f"{name} took longer than {timeout:g} s") from None
    except BaseException:
        stop(process)
        raise
    if process.returncode:
        raise Failed(f"{name} failed ({process.returncode}): {(err or out).strip()}")
    return out, err


def load_recipe(path):
    try:
        recipe = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        fail(f"cannot read the recipe {path}: {error}")
    if not isinstance(recipe, dict):
        fail("the recipe must be a JSON object")
    unknown = sorted(set(recipe) - {"description", "size", "bake", "steps", "sets"})
    if unknown:
        fail(f"unknown recipe keys: {', '.join(unknown)}")
    size = recipe.get("size", 1024)
    if type(size) is not int or size not in (128, 256, 512, 1024, 2048, 4096):
        fail(f"recipe size must be a power of two from 128 to 4096, not {size!r}")
    sets = recipe.get("sets", {})
    if not isinstance(recipe.get("bake", {}), dict) or not isinstance(sets, dict):
        fail("recipe `bake` and `sets` must be objects")
    for steps in (recipe.get("steps", []), *sets.values()):
        if not isinstance(steps, list):
            fail("recipe steps must be a list")
        for step in steps:
            if not isinstance(step, dict) or not isinstance(step.get("id"), str):
                fail(f"each step needs an `id`: {step!r}")
            if step["id"].startswith(FORBIDDEN):
                fail(f"step `{step['id']}` is not allowed in a recipe")
    if not recipe.get("steps") and not any(sets.values()):
        fail("the recipe has no steps")
    return {"size": size, "bake": recipe.get("bake", {}), "steps": recipe.get("steps", []), "sets": sets}


def layer_steps(recipe, materials):
    """The batch steps that put the recipe on each texture set (one per material)."""
    unused = sorted(set(recipe["sets"]) - set(materials))
    if unused:
        fail(f"the model has no material {', '.join(unused)}; it has {', '.join(materials)}")
    steps = []
    for index, material in enumerate(materials):
        own = recipe["sets"].get(material, recipe["steps"])
        if own:
            steps += [{"id": "textureSet.select", "params": {"ts": index}}, *own]
    return steps


def check_uvs(report):
    """Returns the model's materials, or stops if textures painted on it would not fit."""
    uv = report.get("uv") or {}
    if uv.get("uvsGenerated"):
        # TextureCraft would paint on UVs of its own, which compile never sees.
        fail("the model has parts without UVs: add `| unwrap()` to each part")
    if uv.get("overlapRatio", 0) > 0.01:
        print(
            f"warning: {uv['overlapRatio']:.0%} of the UV area is shared, so faces will share paint",
            file=sys.stderr,
        )
    materials = report.get("textureSets") or []
    if not materials:
        fail("the model has no materials to texture")
    return materials


def map_file(folder, material, kind):
    """The exported map of a material, as `--texture` will find it."""
    stem = re.sub(r"[^A-Za-z0-9._-]", "_", material).lower()
    return any(p.name.lower().endswith(f"{stem}_{kind}.png") for p in folder.iterdir())


def bake(tools, fresh, baked, work, recipe, args):
    """Bakes with the GPU allowed, then on the CPU alone if that fails or hangs.

    Returns where the rays ran, as TextureCraft reports it.
    """
    script = work / "bake.json"
    params = {**recipe["bake"], "ts": "all", "resolution": recipe["size"]}
    write_script(script, fresh, baked, [{"id": "bake.run", "params": params}])
    try:
        out, _ = tools.cli("batch", script, timeout=args.bake_timeout)
        return tracer(out)
    except Failed as error:
        print(f"warning: baking again on the CPU: {error}", file=sys.stderr)
    baked.unlink(missing_ok=True)
    out, _ = tools.cli("batch", script, timeout=args.timeout, gpu=False)
    return tracer(out)


def tracer(out):
    """Where `batch` says the rays of its bake ran."""
    try:
        return ", ".join(sorted(set(json.loads(out)["results"][0]["tracer"]))) or "nothing to bake"
    except (ValueError, LookupError, TypeError):
        return "unknown"


def write_script(path, opened, saved, steps):
    script = {"open": str(opened), "save": str(saved), "steps": steps}
    path.write_text(json.dumps(script), encoding="utf-8")


def texture(tools, args, recipe, work):
    model = args.model.resolve()
    raw = work / "model.glb"
    if model.suffix.lower() == ".sculta":
        sculta = find("SCULTA", "sculta")
        run([sculta, "eval", "--strict", "--scene", "--out", str(raw), str(model)], args.timeout)
    else:
        shutil.copyfile(model, raw)

    info, _ = tools.cli("info", raw, timeout=args.timeout)
    materials = check_uvs(json.loads(info))
    steps = layer_steps(recipe, materials)
    size = recipe["size"]

    fresh, baked, painted = work / "new.tcraft", work / "baked.tcraft", work / "painted.tcraft"
    tools.cli("new", raw, fresh, "--resolution", size, timeout=args.timeout)
    where = bake(tools, fresh, baked, work, recipe, args)
    script = work / "layers.json"
    write_script(script, baked, painted, steps)
    tools.cli("batch", script, timeout=args.timeout)

    maps = work / "maps"
    _, warnings = tools.cli("export", painted, maps, "--preset", PRESET, "--size", size, timeout=args.timeout)
    if warnings.strip():
        print(warnings.strip(), file=sys.stderr)
    missing = [m for m in materials if not map_file(maps, m, "albedo")]
    if missing:
        fail(f"TextureCraft exported no colour map for {', '.join(missing)}")
    if any(p.name.lower().endswith("_emission.png") for p in maps.iterdir()):
        print("warning: the emission map is not used: sculta-gamedev --texture has no slot for it", file=sys.stderr)

    command = [tools.sculta_gamedev, "compile", str(raw), "--out", str(args.out.resolve()), "--collider", "none"]
    command += ["--name", model.stem]
    for material in materials:
        command += ["--texture", f"{material}={maps}"]
    run(command + args.compile, args.timeout)
    if args.open:
        kept = args.out.resolve().with_suffix(".tcraft")
        shutil.copyfile(painted, kept)
        print(f"{kept}: open it in TextureCraft to finish by hand")
    print(f"{args.out}: {', '.join(materials)} at {size} px, baked on: {where}")


def parse(argv):
    compile_args = []
    if "--" in argv:
        cut = argv.index("--")
        argv, compile_args = argv[:cut], argv[cut + 1 :]
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("model", type=Path, help="a .sculta script or an unwrapped .glb")
    parser.add_argument("--recipe", required=True, type=Path, help="layers to apply, as JSON")
    parser.add_argument("--out", type=Path, help="default: <model>_textured.glb beside the model")
    parser.add_argument("--open", action="store_true", help="keep the .tcraft project beside the output")
    parser.add_argument("--bake-timeout", type=float, default=120, help="seconds for the GPU bake (120)")
    parser.add_argument("--timeout", type=float, default=600, help="seconds for every other step (600)")
    args = parser.parse_args(argv)
    if not args.model.is_file():
        parser.error(f"no such model: {args.model}")
    if args.model.suffix.lower() not in (".sculta", ".glb"):
        parser.error("the model must be a .sculta or .glb file")
    args.out = args.out or args.model.with_name(f"{args.model.stem}_textured.glb")
    if args.out.resolve() == args.model.resolve():
        parser.error("--out would replace the model")
    args.compile = compile_args
    return args


def main(argv=None):
    args = parse(sys.argv[1:] if argv is None else argv)
    recipe = load_recipe(args.recipe)
    tools = Tools()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="texture_prop_") as work:
        try:
            texture(tools, args, recipe, Path(work))
        except Failed as error:
            fail(str(error))


if __name__ == "__main__":
    main()
