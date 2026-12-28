# Sculta: LRD fork notes (internal)

Internal notes for Lost Rabbit Digital (LRD) developers. These are factual notes from the repository and its git history as of **2026-12-21**. They are **not legal advice**.

The fork keeps the name **Sculta**. Its licence is unchanged (GPL-3.0-or-later).

## 1. What this fork is

Remotes (`git remote -v`):

```
origin    https://github.com/Lost-Rabbit-Digital/sculta.git  (fetch/push)
upstream  https://github.com/wrong-nebula/sculta.git         (fetch/push)
```

```mermaid
flowchart LR
    UP["upstream: wrong-nebula/sculta"] -->|"git fetch upstream, then merge"| OR["origin/main: Lost-Rabbit-Digital/sculta"]
    OR -->|"feature branch + PR"| PR["Lost-Rabbit-Digital/sculta main"]
```

Facts from history:

- The root commit is `2ea700b` (2026-12-03, `wrong-nebula`, "Initial open-source release: Forma v0.4 ..."). `git log --reverse` shows it first. The project was renamed from Forma to Sculta in `caef997` (`wrong-nebula`, 2026-12-07).
- `git rev-list --count HEAD` reports 841 commits.
- The last commit that `origin/main` shares with `upstream/main` is the merge base `ad920b8` (2026-12-13, "Merge pull request #664 from wrong-nebula/codex/explicit-export-target"). `git merge-base origin/main upstream/main` returns it.
- `git rev-list --count origin/main..upstream/main` reports **6** upstream commits that origin does not have. `git rev-list --count upstream/main..origin/main` reports **185** origin commits that upstream does not have.
- Upstream merges have already come into this repo. For example `b488416` ("Merge remote-tracking branch 'upstream/main' into pr-556") is an ancestor of `origin/main`.

Upstream policy differs from ours. In `bdf8553` (2026-12-15, upstream, not yet in origin/main) upstream's `CONTRIBUTING.md` says: "Sculta accepts contributions through GitHub Issues only. Pull requests are disabled." (`git show upstream/main:CONTRIBUTING.md`). Our `CONTRIBUTING.md` still describes pull requests to this repo. Do not open PRs against `wrong-nebula/sculta`.

## 2. What is ours and what is upstream

Source: `git diff --name-status upstream/main origin/main`. "A" means the file exists only on origin/main. "D" means the file exists only on upstream/main. "M" means the file exists on both with different content. The diff includes both LRD changes and upstream commits that origin does not have yet.

Counts from that command: **106 A**, **4 D**, **49 M**.

### Crates that exist only on origin/main

- `crates/sculta-cine`: 21 files. `git ls-tree --name-only upstream/main crates/` shows no `sculta-cine` directory upstream.
- `crates/sculta-gamedev`: 30 files. Also absent from `upstream/main` `crates/`.
- Both are workspace members in `Cargo.toml` on origin/main (`git show origin/main:Cargo.toml`, lines 12-13). Upstream's workspace has no entries for them (`git show upstream/main:Cargo.toml | grep -c 'cine\|gamedev'` returns 0).

### Additions and changes inside shared crates

- `crates/sculta-core`: 11 files added on origin only. Examples: `src/fracture.rs`, `src/hull.rs`, `src/paint.rs`, `src/retopo.rs`, `src/rig.rs`, `src/rig_export.rs`, `src/sdf.rs`, `src/uv_place.rs`, `tests/decimate_borders.rs`, `tests/deform_noise.rs`, `tests/floating_shells.rs`. 15 existing files differ from upstream.
- `crates/sculta-lang`: 12 files added on origin only (for example `tests/collider_op.rs`, `tests/cute_character_ops.rs`, `tests/fracture_op.rs`, `tests/hull_op.rs`, `tests/marker_op.rs`). 2 existing files differ.
- `crates/sculta-cli`: 5 files added on origin only (`src/pose.rs`, `src/shot.rs`, `tests/eval_limits.rs`, `tests/rig_conventions.rs`, `tests/rig_pose.rs`). 2 existing files differ.
- `crates/sculta-cad`: 1 file added on origin only, 1 file differs. `crates/sculta-mcp` and `crates/sculta-server`: 1 file differs each.
- `crates/sculta-print`: no entries in the diff output, so its files match upstream/main.

### LRD-specific files at the repo root

- `docs/lrd-pipeline.md`, `docs/shot.md`
- `tools/lrd/` (`bake_clip.gd`, `hitboxes.gd`, `material_maps.py` and its test, `rig_model.py`, `springs.gd`, `.gitignore`)
- `examples/lrd/build_walkers.py`, `examples/cute_camper.sculta`, `examples/rig/humanoid.sculta`
- `bench/shot/` (8 files)
- `.github/workflows/lrd.yml`

Also on origin/main only: `docs/assets/` (6 files, rig images such as `docs/assets/rig/bow.png`; upstream/main does not have them, `git diff --name-status upstream/main origin/main`).

The LRD-named paths are only on origin/main (`git ls-tree -r --name-only origin/main | grep -i lrd`).

### Upstream-only files (not yet on origin/main)

- `.github/workflows/release-macos-windows.yml`
- `scripts/install.ps1`, `scripts/install.sh`
- `tests/npm_docs_examples.mjs`

These come with the 6 upstream commits listed in section 1. The upstream commits are `c259a99`, `4e5e8f2`, `0458c43`, `72f85d5`, `f50ff23`, and `bdf8553`, in that order from oldest to newest (`git log origin/main..upstream/main`).

### Authorship

`git log --format='%an' | sort | uniq -c | sort -rn` over the 841 commits on HEAD gives:
`wrong-nebula` 237, `Nebula` 193, `David McHale` 171, `Tadeu Tupinambá.` 67, `ShuaixinHuang` 29, `Claude` 17, and others.

Upstream history keeps the original author names. Do not rewrite history to remove or change authorship.

## 3. Licence (internal notes, not legal advice)

Facts:

- `LICENSE` is the GNU GPL version 3 text. Upstream changed to MIT with `45f7851` (2026-12-28, first release v0.6.0), after rewriting code whose authors had not agreed. Its earlier releases stay under the GPL, and so does the code we took before that commit.
- `Cargo.toml:26` sets `license = "GPL-3.0-or-later"` for the workspace. Crates use `license.workspace = true` (for example `crates/sculta-core/Cargo.toml:6`, `crates/sculta-cine/Cargo.toml:6`). Some crates set the same value directly: `crates/sculta-cad/Cargo.toml:5`, `crates/sculta-gamedev/Cargo.toml:6`, `crates/sculta-print/Cargo.toml:6`.
- `vendor/texturecraft` holds five crates of `storytold/texturecraft`, MIT OR Apache-2.0, used by `layer()` and by `sculta-gamedev bake-maps`. `crates/sculta-core/src/layer_presets.rs` and `lettering.rs` are copied from it. The font of `lettering()` is Hack, from the `epaint_default_fonts` crate.
- `crates/sculta-texture` and the library it uses, `vendor/craft-material-graph` (from `storytold/craft-libs`), are MIT OR Apache-2.0. Keep Sculta's own code out of the first, or it becomes GPL. Keep `LICENSE-MIT`, `LICENSE-APACHE` and `NOTICE` in the second.
- `README.md:314-316` states "GNU General Public License v3.0 or later (`GPL-3.0-or-later`)".
- Contributors include authors other than `David McHale`, who accounts for 171 of 841 commits (see the authorship counts above). Keep `LICENSE`, the licence line in `Cargo.toml` and `README.md`, and upstream credit in place.
- An unmerged branch `origin/chore/contribution-licensing` (commit `3444efa`, 2026-12-09, subject "chore: add contribution licensing terms and DCO check; reword Blender references") is not in `origin/main`. Whether to merge it is an open decision.

Stated position (from the project owner; not verified against any document in this repo): GPL conditions attach to distributing the tool, not to using it in-house or to the models and games it produces. Treat this as a working assumption and confirm it with counsel before relying on it.

## 4. Syncing upstream

Current state: `upstream/main` has 6 commits that origin lacks (section 1). Run these from a clean checkout. They are the usual steps, not a record of a run:

```bash
git fetch origin
git fetch upstream
git log --oneline origin/main..upstream/main      # what is pending
git switch -c sync/upstream-YYYY-MM-DD origin/main
git merge upstream/main
```

Then run the build and test steps in section 5 and open a PR into `Lost-Rabbit-Digital/sculta`.

Expected conflicts and follow-ups, based on the 6 pending commits:

- `CONTRIBUTING.md` and `ROADMAP.md` (both changed upstream in `c259a99`, `0458c43` and `bdf8553`, per `git log origin/main..upstream/main -- ROADMAP.md CONTRIBUTING.md`). Keep our fork text when merging.
- `wasm/sculta.wasm` differs by 8 bytes between `origin/main` and `upstream/main` (`git cat-file -s`). Rebuild it with `npm run build:wasm` (defined in `package.json:57`) rather than taking either side.
- Upstream's release checklist (`CONTRIBUTING.md` on upstream/main, "Release checklist") sets versions in the Cargo workspace and npm package. Our version is still `0.4.6` (`Cargo.toml:23`).

### Work from Echo-0-Code/sculta

[Echo-0-Code/sculta](https://github.com/Echo-0-Code/sculta) is a fork of this one, under the same licence. Its main branch was merged on 2026-12-28 up to `239dfad`, with the original commits and authors. Do not squash that merge: it would drop the credit and make the next sync harder.

| From there | Where |
| --- | --- |
| UV atlas: turned charts are no longer mirrored, fast packing | `crates/sculta-gamedev/src/uvs.rs` |
| `mesh(points=, faces=)` | `crates/sculta-core/src/primitives.rs`, `crates/sculta-lang/src/pipeline.rs` |
| `tube(..., r=[...])`, and imports of up to 2,000,000 faces (the server keeps 200,000) | `crates/sculta-core/src/primitives.rs`, `import.rs` |
| `transparent` and `ground_shadow` in `sculta render --camera` | `crates/sculta-core/src/render.rs`, `src/render/camera.rs` |
| `sculta sprite`, and a stand-in `bpy` for Blender sprite recipes | `crates/sculta-cine/src/sprite.rs`, `tools/sprite-bpy`, [`sprite.md`](sprite.md) |
| HellForge exporter: hidden faces, shared atlas space, wear textures, model checks | `crates/sculta-hellforge`, [`hellforge.md`](hellforge.md) |

To take over later work:

```bash
git fetch https://github.com/Echo-0-Code/sculta.git main
git log --oneline HEAD..FETCH_HEAD      # what is pending
git merge FETCH_HEAD
```

### Fixes ported from upstream 0.6.0

Taken on 2026-12-28 from `wrong-nebula/sculta` at `b7079ac` (v0.6.0, MIT), not by merging. Their licence notice is in [`LICENSE-UPSTREAM-MIT`](../LICENSE-UPSTREAM-MIT). The numbers are upstream issues.

| Fix | Where |
| --- | --- |
| GLB export no longer drops very thin triangles (`9b5d74b`) | `export.rs` |
| A shallow cut into a coarse cylinder works at any rotation (877) | `boolean.rs` |
| A sphere can be cut into a cylinder of the same radius (802) | `boolean.rs` |
| `inset` works on faces with holes and on faces split into triangles (799) | `ops.rs` |
| `bevel("all")` skips flat edges, and rim bevels warn about skipped holes (838, 839) | `selector.rs`, `ops.rs` |
| OBJ import reads CR line ends, OBJ export writes normals and UVs (845, 897) | `import.rs`, `export.rs` |
| Box cuts with one side keep surfaces, tags and smoothing (805) | `boolean/boxes.rs`, `remesh.rs` |

The last one replaces our own `box_difference_direct`, which lost them. Tests: `crates/sculta-core/tests/upstream_fixes.rs` and `crates/sculta-lang/tests/upstream_fixes.rs`.

## 5. Build and test

Default workspace members are `sculta-core`, `sculta-lang`, `sculta-cli`, `sculta-mcp` (`Cargo.toml` `default-members`). `sculta-print`, `sculta-cad`, `sculta-gamedev`, `sculta-cine`, `sculta-server`, `sculta-wasm` are opt-in.

```bash
cargo build --release
cargo test -p sculta-core -p sculta-lang -p sculta-cad -p sculta-cine -p sculta-gamedev
npm run build:wasm && npm test       # package.json:57-58
```

### Observed on 2026-12-21

These results come from the 2026-12-21 verification run that this document records. They were not re-run while writing this file.

- (a) `cargo test -p sculta-core --test fuzz_invariants` aborts with `STATUS_STACK_BUFFER_OVERRUN` on Windows debug builds. The same failure appears on unpatched HEAD.
- (b) `cargo test -p sculta-lang --test lang_expressiveness` overflows the stack in `test_parametric_def_macros` (defined at `crates/sculta-lang/tests/lang_expressiveness.rs:124`). It passes when run with `RUST_MIN_STACK=67108864` set.
- (c) `cargo test -p sculta-core --test decimate_borders` fails in `borders_hold_their_line` (defined at `crates/sculta-core/tests/decimate_borders.rs:57`) on `origin/main`. The test file is listed as added on origin/main only (`git diff --name-status upstream/main origin/main`), so upstream/main has no copy of it. The run's notes label this failure as upstream; that label is not verified here. Fixed on 2026-12-24: a collapse could fall back to the inner end of an edge and pull the border with it.
- (a) and (b) were fixed on 2026-12-24. (a) was not a stack overflow: seed 253 of the chain fuzzer outran the debug time limits, and restoring the panic hook while panicking aborted the run. (b) is covered by `RUST_MIN_STACK` in `.cargo/config.toml`.
- Apart from (a) to (c), the `cargo test` runs for `sculta-lang`, `sculta-core`, `sculta-cad`, `sculta-cine` and `sculta-gamedev` passed in that run.

### Other observed facts (2026-12-21)

- `sculta --version` on a release binary built from current main prints `sculta 0.4.6`.
- The same binary is **7,538,176 bytes** (`ls -l`). `ROADMAP.md` and `CONTRIBUTING.md` say "~1.7–1.8 MB native". That figure does not match this build.
- `sculta print --help` on the same binary prints `ERR: unknown subcommand 'print'`. The git-style `sculta print` dispatch described in `contribute/sculta-print.md` is not in this build (see that file).
- `tests/e2e/` has 222 `@h.test_case(...)` decorators across `test_tier1_features.py` (95), `test_tier2_boundaries.py` (95), `test_tier3_cross_feature.py` (20) and `test_tier4_scenarios.py` (12). The suite was not run on 2026-12-21.

## 6. Open work

Open items for this fork are listed in the "LRD fork" section of `ROADMAP.md`. They are derived from the evidence above.
