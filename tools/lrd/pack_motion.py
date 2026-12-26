"""Rebuild crates/sculta-core/assets/motion.bin, the clips built into sculta.

    python -I tools/lrd/pack_motion.py [--library D:/GodotLibrary] [--sculta target/release/sculta.exe]
    python -I tools/lrd/pack_motion.py --only-fight    # the `fight` pack alone; the others stay as they are

`fight` is made here, by fight_moves.py; the other packs need their downloads in the library.

Only CC0 packs belong here: the file is in a public repository and in every binary. Mixamo and
bought packs are not; use those from disk, as motion("run", "D:/clips/hero.glb", from="Run").
Rebuild sculta afterwards (the file is compiled in) and run `cargo test -p sculta-core motion`.
"""
import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
KAYKIT = "KayKit_Character_Animations_1.1/KayKit_Character_Animations_1.1/Animations/gltf"
UAL = "Universal Animation Library{0}/Universal Animation Library{0}[Standard]/Unreal-Godot/UAL{1}_Standard.glb"
# T-poses, and clips where the skeleton comes apart (they move every bone, which turns cannot carry).
SKIP = "A_TPose,T-Pose,Skeletons_Death,Skeletons_Death_Resurrect,Skeletons_Death_Pose"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--library", type=Path, default=Path("D:/GodotLibrary"))
    ap.add_argument("--sculta", type=Path, default=ROOT / "target/release/sculta.exe")
    ap.add_argument("--only-fight", action="store_true")
    args = ap.parse_args()
    base = args.library / "3D/Animations"
    packs = [
        ("ual1", "Quaternius, CC0", [base / UAL.format("", 1)]),
        ("ual2", "Quaternius, CC0", [base / UAL.format(" 2", 2)]),
        ("kaykit", "Kay Lousberg, CC0", sorted((base / KAYKIT / "Rig_Medium").glob("*.glb"))),
        ("kaykit_large", "Kay Lousberg, CC0", sorted((base / KAYKIT / "Rig_Large").glob("*.glb"))),
    ]
    if args.only_fight:
        packs = []
    for name, _, files in packs:
        if not files or not all(f.is_file() for f in files):
            print(f"{name}: source .glb files not found under {base}", file=sys.stderr)
            return 1
    specs = [f"{n}={c}={','.join(f.as_posix() for f in fs)}" for n, c, fs in packs]
    out = ROOT / "crates/sculta-core/assets/motion.bin"
    with tempfile.TemporaryDirectory() as tmp:
        script, glb = Path(tmp) / "fight.sculta", Path(tmp) / "fight.glb"
        subprocess.run([sys.executable, "-I", str(Path(__file__).with_name("fight_moves.py")), "-o", str(script)], check=True)
        subprocess.run([str(args.sculta), "eval", "--rigged", "--out", str(glb), str(script)], check=True, stdout=subprocess.DEVNULL)
        specs.append(f"fight=Lost Rabbit Digital, CC0={glb.as_posix()}")
        onto = ["--onto", str(out)] if args.only_fight else []
        return subprocess.call([str(args.sculta), "motion", "pack", "-o", str(out), *onto, "--skip", SKIP, *specs])


if __name__ == "__main__":
    sys.exit(main())
