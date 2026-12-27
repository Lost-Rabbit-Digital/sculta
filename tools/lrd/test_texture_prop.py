"""python tools/lrd/test_texture_prop.py (needs neither TextureCraft nor Sculta)

The programs are replaced by this file run with `--fake`, which parses
texturecraft-cli's command line the way its clap definition does.
"""

import argparse
import io
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

import texture_prop

RECIPES = Path(__file__).parent / "recipes"


def fake(name, argv):
    """Stands in for a program: logs its arguments and writes the files it would."""
    home = Path(os.environ["FAKE_HOME"])
    with open(home / "calls.jsonl", "a", encoding="utf-8") as log:
        log.write(json.dumps([name, *argv]) + "\n")
    settings = json.loads((home / "settings.json").read_text())
    if name == "sculta":
        Path(argv[argv.index("--out") + 1]).write_bytes(b"glb")
    elif name == "sculta-gamedev":
        assert argv[0] == "compile"
        Path(argv[argv.index("--out") + 1]).write_bytes(b"textured glb")
    else:
        fake_texturecraft(argv, settings)


def fake_texturecraft(argv, settings):
    parser = argparse.ArgumentParser(prog="texturecraft-cli")
    parser.add_argument("--no-prefs", action="store_true")
    parser.add_argument("--gpu-raytracing", choices=["true", "false"])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("info").add_argument("input")
    new = commands.add_parser("new")
    new.add_argument("input")
    new.add_argument("output")
    new.add_argument("--resolution", type=int)
    commands.add_parser("batch").add_argument("script")
    export = commands.add_parser("export")
    export.add_argument("input")
    export.add_argument("dir")
    export.add_argument("--preset")
    export.add_argument("--size", type=int)
    args = parser.parse_args(argv)
    assert args.no_prefs, "--no-prefs is missing"
    materials = settings.get("materials", ["wood", "metal"])
    if args.command == "info":
        uv = {"uvsGenerated": settings.get("generated", False), "overlapRatio": 0}
        print(json.dumps({"textureSets": materials, "uv": uv}))
    elif args.command == "new":
        Path(args.output).write_text("project")
    elif args.command == "batch":
        script = json.loads(Path(args.script).read_text(encoding="utf-8"))
        assert Path(script["open"]).is_file()
        bakes = [s for s in script["steps"] if s["id"] == "bake.run"]
        if bakes and args.gpu_raytracing != "false":
            if settings.get("gpu") == "hang":
                hang()
            if settings.get("gpu") == "crash":
                sys.exit("error: the GPU went away")
        if bakes and settings.get("cpu") == "hang":
            hang()
        if settings.get("layers") == "fail" and not bakes:
            sys.exit("error: step 1 (`material.apply`) failed: unknown material")
        Path(script["save"]).write_text("project")
        if bakes:
            where = "CPU" if args.gpu_raytracing == "false" else "GPU"
            print(json.dumps({"results": [{"tracer": [where] * len(materials)}]}))
    else:
        assert args.preset == "Godot 4 (ORM)"
        Path(args.dir).mkdir()
        for material in materials:
            stem = material.replace(" ", "_")
            for kind in ("albedo", "orm", "normal"):
                (Path(args.dir) / f"model_{stem}_{kind}.png").write_bytes(b"png")


def hang():
    """Starts a child that keeps writing a file, then waits far too long."""
    beat = Path(os.environ["FAKE_HOME"]) / "heartbeat"
    code = "import sys,time\nfor n in range(600):\n open(sys.argv[1],'w').write(str(n)); time.sleep(0.05)"
    subprocess.Popen([sys.executable, "-c", code, str(beat)])
    time.sleep(30)


class Wrapper(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="texture prop ", ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.home = Path(folder.name)
        self.settings()
        environment = {"FAKE_HOME": str(self.home)}
        for variable, name in (
            ("TEXTURECRAFT_CLI", "texturecraft-cli"),
            ("SCULTA", "sculta"),
            ("SCULTA_GAMEDEV", "sculta-gamedev"),
        ):
            environment[variable] = str(self.program(name))
        patch = mock.patch.dict(os.environ, environment)
        patch.start()
        self.addCleanup(patch.stop)
        self.model = self.home / "my crate.sculta"
        self.model.write_text("box(1)")
        self.recipe = self.write_recipe({"steps": [{"id": "material.apply", "params": {"material": "x"}}]})

    def program(self, name):
        script = Path(__file__).resolve()
        if os.name == "nt":
            path = self.home / f"{name}.cmd"
            path.write_text(f'@"{sys.executable}" "{script}" --fake {name} %*\n')
        else:
            path = self.home / name
            path.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" --fake {name} "$@"\n')
            path.chmod(0o755)
        return path

    def settings(self, **values):
        (self.home / "settings.json").write_text(json.dumps(values))

    def write_recipe(self, recipe):
        path = self.home / "a recipe.json"
        path.write_text(json.dumps(recipe))
        return path

    def run_wrapper(self, *extra):
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            texture_prop.main([str(self.model), "--recipe", str(self.recipe), *extra])
        return out.getvalue(), err.getvalue()

    def calls(self, name="texturecraft-cli"):
        lines = (self.home / "calls.jsonl").read_text().splitlines()
        return [call[1:] for call in map(json.loads, lines) if call[0] == name]

    def test_one_command_from_script_to_textured_glb(self):
        self.recipe = self.write_recipe({"size": 512, "steps": [{"id": "layer.add.fill"}]})
        out, _ = self.run_wrapper()
        glb = self.home / "my crate_textured.glb"
        self.assertEqual(glb.read_bytes(), b"textured glb")
        self.assertIn("baked on: GPU", out)
        calls = self.calls()
        self.assertEqual([c[1] for c in calls], ["info", "new", "batch", "batch", "export"])
        self.assertTrue(all(c[0] == "--no-prefs" for c in calls))
        self.assertEqual(calls[1][-2:], ["--resolution", "512"])
        self.assertEqual(calls[4][-4:], ["--preset", "Godot 4 (ORM)", "--size", "512"])
        compiled = self.calls("sculta-gamedev")[0]
        self.assertEqual(compiled[compiled.index("--collider") + 1], "none")
        self.assertEqual(compiled[compiled.index("--name") + 1], "my crate")
        self.assertEqual([a.split("=")[0] for a in compiled if "=" in a], ["wood", "metal"])
        self.assertFalse(list(self.home.glob("*.tcraft")))

    def test_open_keeps_the_project_and_extra_arguments_reach_compile(self):
        self.run_wrapper("--open", "--out", str(self.home / "out dir" / "c.glb"), "--", "--height", "1.2")
        self.assertEqual((self.home / "out dir" / "c.tcraft").read_text(), "project")
        self.assertEqual(self.calls("sculta-gamedev")[0][-2:], ["--height", "1.2"])

    def test_a_glb_is_used_as_it_is(self):
        self.model = self.home / "prop.glb"
        self.model.write_bytes(b"glb")
        self.run_wrapper()
        self.assertEqual(self.calls("sculta"), [])

    def check_nothing_survives(self):
        beat = self.home / "heartbeat"
        self.assertTrue(beat.exists(), "the fake's child never started")
        before = beat.read_text()
        time.sleep(0.5)
        self.assertEqual(beat.read_text(), before, "a child process is still running")

    def test_a_hung_gpu_bake_is_stopped_and_done_on_the_cpu(self):
        self.settings(gpu="hang")
        out, err = self.run_wrapper("--bake-timeout", "3")
        self.assertIn("baking again on the CPU", err)
        self.assertIn("baked on: CPU", out)
        batches = [c for c in self.calls() if "batch" in c]
        self.assertEqual(batches[0][:2], ["--no-prefs", "batch"])
        self.assertEqual(batches[1][:4], ["--no-prefs", "--gpu-raytracing", "false", "batch"])
        self.check_nothing_survives()

    def test_a_failed_gpu_bake_also_falls_back(self):
        self.settings(gpu="crash")
        out, err = self.run_wrapper()
        self.assertIn("the GPU went away", err)
        self.assertIn("baked on: CPU", out)

    def test_a_hung_cpu_bake_fails_and_leaves_no_output(self):
        self.settings(gpu="hang", cpu="hang")
        with self.assertRaisesRegex(SystemExit, "took longer than 3 s"):
            self.run_wrapper("--bake-timeout", "3", "--timeout", "3")
        self.assertFalse((self.home / "my crate_textured.glb").exists())
        self.check_nothing_survives()

    def test_an_interrupt_stops_the_running_program(self):
        # Windows stops it with taskkill, which reads one answer of its own.
        answers = [KeyboardInterrupt, ("", ""), ("", "")]
        with mock.patch.object(subprocess.Popen, "communicate", side_effect=answers):
            with mock.patch.object(texture_prop, "stop", wraps=texture_prop.stop) as stopped:
                with self.assertRaises(KeyboardInterrupt):
                    texture_prop.run([os.environ["SCULTA"], "eval", "--out", str(self.home / "a.glb")], 30)
        stopped.assert_called_once()

    def test_a_failing_step_reports_the_programs_message(self):
        self.settings(layers="fail")
        with self.assertRaisesRegex(SystemExit, "unknown material"):
            self.run_wrapper()

    def test_missing_uvs_stop_before_any_bake(self):
        self.settings(generated=True)
        with self.assertRaisesRegex(SystemExit, r"unwrap\(\)"):
            self.run_wrapper()
        self.assertEqual([c[1] for c in self.calls()], ["info"])

    def test_missing_programs_are_named(self):
        with mock.patch.dict(os.environ, {"TEXTURECRAFT_CLI": "", "PATH": ""}):
            with self.assertRaisesRegex(SystemExit, "set TEXTURECRAFT_CLI"):
                self.run_wrapper()

    def test_the_model_is_never_overwritten(self):
        self.model = self.home / "prop.glb"
        self.model.write_bytes(b"glb")
        with self.assertRaises(SystemExit):
            self.run_wrapper("--out", str(self.model))
        self.assertEqual(self.model.read_bytes(), b"glb")


class Recipes(unittest.TestCase):
    def test_the_shipped_recipes_load(self):
        names = sorted(p.name for p in RECIPES.glob("*.json"))
        self.assertGreaterEqual(len(names), 2)
        for name in names:
            texture_prop.load_recipe(RECIPES / name)

    def test_bad_recipes_are_refused(self):
        step = {"id": "material.apply"}
        for recipe, message in (
            ({"steps": []}, "no steps"),
            ({"size": 1000, "steps": [step]}, "power of two"),
            ({"steps": [{"id": "file.save"}]}, "not allowed"),
            ({"steps": [{}]}, "needs an `id`"),
            ({"step": [step]}, "unknown recipe keys: step"),
        ):
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder) / "r.json"
                path.write_text(json.dumps(recipe))
                with self.assertRaisesRegex(SystemExit, message):
                    texture_prop.load_recipe(path)

    def test_a_material_can_have_its_own_steps(self):
        recipe = {"steps": [{"id": "a"}], "sets": {"metal": [{"id": "b"}], "glass": []}}
        steps = texture_prop.layer_steps(recipe, ["wood", "metal", "glass"])
        self.assertEqual(
            [s["id"] for s in steps], ["textureSet.select", "a", "textureSet.select", "b"]
        )
        self.assertEqual(steps[2]["params"], {"ts": 1})
        with self.assertRaisesRegex(SystemExit, "no material glass"):
            texture_prop.layer_steps(recipe, ["wood", "metal"])


if __name__ == "__main__":
    if sys.argv[1:2] == ["--fake"]:
        fake(sys.argv[2], sys.argv[3:])
    else:
        unittest.main()
