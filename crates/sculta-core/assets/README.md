# Built-in motion

| File | What it is |
| --- | --- |
| `motion.bin` | 303 humanoid clips, compiled into `sculta`. Rebuild with `python -I tools/lrd/pack_motion.py`. |
| `mannequin.sculta` | The figure printed by `sculta motion mannequin`. Made here, GPL-3.0-or-later like the rest of the repo. |

Sources of `motion.bin`, all [CC0 1.0](https://creativecommons.org/publicdomain/zero/1.0/) (no credit required; given anyway):

- `ual1`, `ual2`: Universal Animation Library 1 and 2 (Standard) by [Quaternius](https://quaternius.com).
- `kaykit`, `kaykit_large`: [KayKit Character Animations](https://kaylousberg.itch.io/kaykit-character-animations) 1.1 by Kay Lousberg.
- `fight`: weapon moves made here by `tools/lrd/fight_moves.py`; the clips are CC0 too. `pack_motion.py --only-fight` rebuilds this pack alone.

Only the bone motion is here, retimed to 30 fps and thinned to about 1.5 degrees; no meshes or textures. **Add CC0
clips only.** This repository is public, so Mixamo and bought packs must not be packed: use them from disk with
`motion("run", "hero.glb", from="Run")`.
