#!/usr/bin/env python3
"""Cook a MaterialCraft material into the maps `sculta-gamedev --texture` reads.

    python tools/lrd/material_maps.py brick.sbs out/brick --size 1024
    sculta-gamedev compile wall.sculta --out wall.glb --texture stone=out/brick

MaterialCraft writes occlusion, roughness and metallic as separate images; glTF
wants them packed into one (R, G, B), which needs Pillow. Set MATERIALCRAFT_CLI
if materialcraft-cli is not on PATH.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

from PIL import Image


def find_cli():
    cli = os.environ.get("MATERIALCRAFT_CLI") or shutil.which("materialcraft-cli")
    if not cli:
        sys.exit("materialcraft-cli not found: add it to PATH or set MATERIALCRAFT_CLI")
    return cli


# Usage in the CLI's map list -> what it is called in messages.
USAGES = {
    "baseColor": "base colour",
    "normal": "normal",
    "ambientOcclusion": "ambient occlusion",
    "roughness": "roughness",
    "metallic": "metallic",
}
# File name endings Sculta looks for in a texture folder.
ENDINGS = {"baseColor": ("basecolor.png", "albedo.png"), "normal": ("normal.png",)}
ORM_ENDINGS = ("orm.png", "occlusionroughnessmetallic.png")
# Channels of the packed image, with the value of a missing map: unoccluded, fully rough, not metal.
ORM = (("ambientOcclusion", 255), ("roughness", 255), ("metallic", 0))


def grey(path):
    """The image in 8 bits. Pillow's own conversion clips 16 bit images, which the CLI writes."""
    with Image.open(path) as image:
        if image.mode.startswith("I"):
            image = image.convert("I").point(lambda v: v * (1 / 257) + 0.5)
        return image.convert("L")


def pack(folder, maps):
    """Makes `folder` a texture folder for Sculta from the CLI's `maps` list.

    A graph's author names its outputs, and so the files; only `usage` says what a map is.
    Returns the names of the files Sculta will read, and warnings.
    """
    found = {}
    for entry in maps:
        usage = entry["usage"]
        if usage in USAGES:
            if usage in found:
                sys.exit(f"the graph has several {USAGES[usage]} outputs: {found[usage].name}, {entry['file']}")
            found[usage] = folder / entry["file"]
    if not found:
        listed = ", ".join(f"{m['identifier']} ({m['usage']})" for m in maps) or "none"
        sys.exit(f"nothing to pack: the graph has no PBR outputs, only: {listed}. Pick another graph with --graph?")
    warnings = [f"no {label} output in the graph" for usage, label in USAGES.items() if usage not in found]

    written = []
    for usage, endings in ENDINGS.items():
        if usage in found:
            path = found[usage]
            if not path.name.lower().endswith(endings):
                path = path.replace(folder / endings[0])
            written.append(path.name)
    packed = [usage for usage, _ in ORM if usage in found]
    if packed:
        images = {usage: grey(found[usage]) for usage in packed}
        size = images[packed[0]].size
        channels = [
            images[usage].resize(size) if usage in images else Image.new("L", size, fill) for usage, fill in ORM
        ]
        Image.merge("RGB", channels).save(folder / "orm.png")
        written.append("orm.png")

    # Sculta refuses a folder with two maps of a kind, such as one left by another material.
    for endings in (*ENDINGS.values(), ORM_ENDINGS):
        hits = sorted(p.name for p in folder.iterdir() if p.name.lower().endswith(endings))
        if len(hits) > 1:
            sys.exit(f"{folder} holds {' and '.join(hits)}; use an empty folder per material")
    return written, warnings


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", help=".sbs, .mcraft, .mcmat or 'sample'")
    parser.add_argument("out", type=Path, help="folder for this one material")
    parser.add_argument("--size", default="1024")
    parser.add_argument("--set", action="append", default=[], metavar="ID=VALUE", help="graph input")
    parser.add_argument("--graph", help="SBS path or index, for a package with several graphs")
    args = parser.parse_args()

    command = [find_cli(), "export", args.source, str(args.out), "--profile", "maps",
               "--normal-format", "opengl", "--size", args.size]
    for value in args.set:
        command += ["--set", value]
    if args.graph is not None:
        command += ["--graph", args.graph]
    done = subprocess.run(command, stdout=subprocess.PIPE, encoding="utf-8")
    if done.returncode:
        sys.exit(f"materialcraft-cli failed ({done.returncode})")
    written, warnings = pack(args.out, json.loads(done.stdout)["maps"])
    for warning in warnings:
        print(f"warning: {warning}", file=sys.stderr)
    print(f"{args.out}: {', '.join(written)}")


if __name__ == "__main__":
    main()
