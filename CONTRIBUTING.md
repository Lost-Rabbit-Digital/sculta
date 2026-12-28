# Contributing to Sculta

This is **Lost Rabbit Digital's fork** of Sculta. Upstream is `wrong-nebula/sculta`. Changes to this fork are made here, in `Lost-Rabbit-Digital/sculta`. Fork notes (remotes, what differs from upstream, syncing, and known test failures) are in [`docs/lrd-fork.md`](docs/lrd-fork.md).

Upstream accepts issues only and has pull requests disabled (upstream `CONTRIBUTING.md` on `upstream/main`, commit `bdf8553`). Do not open pull requests against `wrong-nebula/sculta`. Upstream changes come into this fork by syncing (see `docs/lrd-fork.md` §4).

Check [`ROADMAP.md`](ROADMAP.md) (including its "LRD fork" section) or the blueprints in [`contribute/`](contribute/README.md) to see what's planned.

*(If you're an AI agent, see [`AGENTS.md`](AGENTS.md) and [`SKILL.md`](SKILL.md).)*

## Build & Test

```bash
cargo test                # core unit, integration & fuzz-invariant tests
cargo build --release     # native CLI + MCP binaries
npm run build:wasm && npm test   # WASM bundle + npm smoke tests
```

Optional crates (excluded from `default-members`): `cargo build --release -p sculta-server`, `-p sculta-print`.

## Repo Layout

- `crates/sculta-core` — mesh kernel, booleans, ops, UVs, spatial queries, preview renderer, import/export
- `crates/sculta-lang` — `Sculta-Pipe` DSL, parser, evaluator, GBNF grammar
- `crates/sculta-cli` / `sculta-mcp` / `sculta-wasm` — CLI, stdio MCP server, and `sculta` WASM package
- `crates/sculta-server` — opt-in headless HTTP worker
- `crates/sculta-print`, `crates/sculta-cad` — opt-in 3D printing addon and CAD helpers (workspace members, not in `default-members`)
- `crates/sculta-gamedev`, `crates/sculta-cine` — fork-only crates (not present upstream; see `docs/lrd-fork.md` §2)
- `crates/sculta-hellforge` — opt-in exporter onto the joints of a skeleton file (only in Echo-0-Code/sculta; see `docs/hellforge.md`)
- `contribute/` — blueprints and notes for upcoming features and addons

## Four Rules to Keep in Mind

1. **Keep core tiny:** Core `sculta` stays ~1.7–1.8 MB native / ~0.8 MB WASM (pure Rust, minimal deps). (Upstream figure; this fork's release build measured 7,538,176 bytes on 2026-12-21, see `docs/lrd-fork.md` §5. Re-measure before relying on either number.)
2. **Keep MCP compact:** Core `sculta-mcp` stays under **800 `o200k` tokens** (currently 723).
3. **Strict watertightness by default:** `--strict` must reject non-manifold, open-boundary, inverted-winding, `NaN`, or zero-volume results and roll back cleanly.
4. **Domain pipelines live in opt-in crates:** Big domain workflows (3D printing, UE5, etc.) go in their own workspace crate excluded from `default-members` (`0` bytes / `0` tokens added to core). This fork already includes more than upstream core: rigging and skinned-GLB export are in `sculta-core` (`crates/sculta-core/src/rig.rs`, `rig_export.rs`; `sculta eval --rigged`, `sculta render --pose/--frames`). The shot renderer (`sculta shot`, `crates/sculta-cine`) is pulled into the default `sculta` binary by `crates/sculta-cli`. Game-asset map baking is in the opt-in `crates/sculta-gamedev` (`src/bake.rs` PBR maps; `sculta-gamedev bake-light`, `src/light.rs`). It also path traces with `"style": "photoreal"`. Shape keys and animation retargeting are not in this repo and remain separate companion apps.

## Sending Changes to This Fork

1. **Branch from `main`.** Name branches by type, as the existing branches do: `feat/<topic>`, `fix/<topic>`, `docs/<topic>`.
2. **Test the crates you changed.** For example `cargo test -p sculta-core` or `cargo test -p sculta-lang`. Run `npm run build:wasm && npm test` if you change the WASM package or the npm surface.
3. **Open a pull request into `Lost-Rabbit-Digital/sculta` `main`.** Use a PR body that states what changed and which tests you ran, including any test failures.
4. **Keep licence and credit text.** Do not remove `LICENSE`, the `GPL-3.0-or-later` lines in `Cargo.toml` and the crate manifests, the licence section of `README.md`, or upstream author credit. Do not rewrite history to change authorship.

Size of change:

- **Bug fix or small improvement?** Just open a PR with a test covering the change.
- **Big new feature, op, or addon crate?** Open an issue in this repository first so we agree on the shape before you spend time building it. Link the matching item in [`ROADMAP.md`](ROADMAP.md) or the blueprint in [`contribute/`](contribute/README.md).

License: `GPL-3.0-or-later` ([`LICENSE`](LICENSE)).
