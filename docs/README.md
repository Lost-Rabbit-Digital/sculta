# Sculta Documentation

Sculta (`v0.4.6`) is a headless, pure-Rust 3D polyhedral modeling engine built for AI agents, edge runtimes, CI pipelines, and developers. It runs through a native CLI (`sculta`), a zero-dependency universal npm WASM package (`sculta` for Node.js, Cloudflare Workers, Edge, and browsers), an MCP stdio server (`sculta-mcp`), an opt-in HTTP microservice (`sculta-server`), an offline Python sandbox kit (`sandbox/sculta.py`), and opt-in addon crates for shot rendering (`sculta shot`), game assets (`sculta-gamedev`), 3D printing (`sculta-print`), and mechanical CAD (`sculta-cad`).

```mermaid
flowchart LR
  subgraph Callers
    A["AI Agent (MCP / CLI)"]
    B["JS / Edge / Browser App"]
    C["HTTP Client / Sandbox"]
  end
  subgraph Surfaces["Runtime Surfaces"]
    S1["sculta-cli / sculta-mcp"]
    S2["sculta (WASM / workerd / edge)"]
    S3["sculta-server (HTTP / scratch)"]
  end
  subgraph Addons["Addon Crates"]
    CINE["sculta-cine (sculta shot)"]
    GAME["sculta-gamedev (game assets, bake-light)"]
    TEX["sculta-texture (tiling PBR textures)"]
    PRT["sculta-print (3D printing)"]
    CAD["sculta-cad (CAD and STEP import)"]
  end
  subgraph Core["Shared Pure-Rust Core"]
    L["sculta-lang (Pipe / DSL / GBNF)"]
    K["sculta-core (f64 PolyMesh + CoW + Invariants)"]
  end
  subgraph Outputs["Verified Artifacts"]
    O1["GLB / STEP / 3MF / STL / OBJ"]
    O2["4-View PNG / 3-View SVG"]
    O3["Shot frames / game assets"]
  end
  A --> S1
  A --> S2
  B --> S2
  C --> S3
  S1 --> L
  S1 --> CINE
  S2 --> L
  S3 --> L
  L --> K
  CINE --> K
  GAME --> L
  GAME --> K
  PRT --> L
  CAD --> L
  K --> O1
  K --> O2
  CINE --> O3
  GAME --> O3
```

The arrows follow the workspace `Cargo.toml` dependencies: `sculta-cli` depends on `sculta-core`, `sculta-lang`, and `sculta-cine`; `sculta-cine` depends only on `sculta-core`; `sculta-lang` depends on `sculta-core`; and the server, WASM, gamedev, print, and CAD crates depend on the core and language crates.

## Choose a starting point

| If you want to... | Start here |
| --- | --- |
| Let a coding agent install and verify Sculta for you | [Agent-driven setup runbook (`docs/agent-setup.md`)](agent-setup.md) |
| Build and verify your first 3D part from scratch | [Tutorial: Build your first watertight part](tutorials/first-part.md) |
| Connect Claude Code, Cursor, Codex, ChatGPT VM, or a local LLM | [How to connect AI agents (MCP, CLI, GBNF, and Sandboxes)](how-to/connect-ai-agents.md) |
| Embed `sculta` in Node.js, Cloudflare Workers, Edge, or browsers | [How to embed sculta in JS, Edge, and Browsers](how-to/embed-wasm-js.md) |
| Deploy to AWS, Cloudflare, Docker, `boat.dev`, or air-gapped VMs | [How to deploy Sculta (HTTP, Docker, Cloud, and Sandboxes)](how-to/deploy-http-server.md) |
| Model in millimeters/inches or clean up existing meshes | [How to work with units and process existing meshes](how-to/units-and-mesh-processing.md) |
| Export transparent or transmissive materials to GLB | [How to export transparent materials to GLB](how-to/transparent-glb-materials.md) |
| Build chunky low-poly models that look like one set | [The low-poly style](lowpoly.md) |
| Make characters and clips that look like an animated feature | [The feature-animation look](feature-animation.md) |
| Collect CC0 reference photos and compare a model with them | [Reference photos](lowpoly.md#reference-photos) |
| Make and animate a dog, a bird, a fish, an ape or a walrus | [Animals](lowpoly.md#animals) |
| Fix skin weights by painting them | [Painting weights](lowpoly.md#painting-weights) |
| Render an animated camera track or turntable | [`sculta shot` reference](shot.md) |
| Render 2D game sprites with a team mask and shadow | [`sculta sprite`](sprite.md) |
| Use Sculta output in Godot 4.7 (LRD pipeline) | [Lost Rabbit Digital pipeline](lrd-pipeline.md) |
| Export models, bending parts and clips for HellForge | [HellForge export](hellforge.md) |
| Look up CLI flags, exit codes, and native vs WASM parity | [Reference: CLI (sculta and sculta)](reference/cli.md) |
| Look up `Sculta-Pipe`, `Sculta-DSL`, spec topics, and formats | [Reference: Language, units, and formats](reference/language-and-formats.md) |
| Look up MCP tool schemas, JS/TS/Edge API, and HTTP endpoints | [Reference: MCP, JS/TS, and HTTP APIs](reference/apis.md) |
| Understand why Sculta uses polyhedral invariants and strict budgets | [Explanation: Why Sculta exists](explanation/why-sculta.md) |
| Understand the 10-crate workspace and transactional kernel | [Explanation: Architecture](explanation/architecture.md) |

## Agent entry points

These root files are packaged inside the `sculta` npm tarball and tuned for coding agents:

- [`docs/agent-setup.md`](agent-setup.md): Self-contained interactive setup runbook for coding agents (with truncation guard and per-step checks).
- [`SKILL.md`](../SKILL.md): Drop-in agent skill with five smoke-tested `Sculta-Pipe` recipes.
- [`AGENTS.md`](../AGENTS.md): Compact agent workflow rules and CLI/MCP invocation guide.
- [`llms.txt`](../llms.txt): Self-contained machine-readable language cheat sheet and repository index.
- [`grammar/sculta_pipe.gbnf`](../grammar/sculta_pipe.gbnf): Formal GBNF grammar for constrained local-LLM decoding.

## Contributor docs and blueprints

- [`CONTRIBUTING.md`](../CONTRIBUTING.md): Hard budgets for binary size, MCP tokens, strict manifoldness, and opt-in crates.
- [`ROADMAP.md`](../ROADMAP.md): Project roadmap and milestone status.
- [`contribute/README.md`](../contribute/README.md): Design blueprints for planned opt-in addons (`sculta-print`, `sculta-ue`, craftsmanship, retopology feasibility).

## Archived benchmark and engineering reports

Historical phase reports and verification records remain at their original paths:

- [Extended Benchmark Report (12 models across 10 labs)](EXTENDED_BENCHMARK_REPORT.md)
- [Independent Automated Verification Report](VERIFICATION_REPORT.md)
- [Phase 1.1: Blender 5.3 Architecture Audit](PHASE1_ARCHITECTURE_AUDIT.md)
- [Phase 1.2: Headless Blender Baseline Report](PHASE1_BASELINE_REPORT.md)
- [Phase 2.4: Command Language Ablation](PHASE2_LANGUAGE_ABLATION.md)
- [Autoresearch Hill-Climb Log](AUTORESEARCH_HILLCLIMB.md)
- [Interactive HTML Showcase (`docs/showcase.html`)](showcase.html)

## Complete file index

Every file tracked under `docs/` (`git ls-files docs`):

| File | What it contains |
| --- | --- |
| [`AUTORESEARCH_HILLCLIMB.md`](AUTORESEARCH_HILLCLIMB.md) | Archived `v0.2`–`v0.4` kernel optimization log with size and token history |
| [`EXTENDED_BENCHMARK_REPORT.md`](EXTENDED_BENCHMARK_REPORT.md) | Archived benchmark of 12 late-2026 models, Sculta against headless Blender 5.3 |
| [`PHASE1_ARCHITECTURE_AUDIT.md`](PHASE1_ARCHITECTURE_AUDIT.md) | Archived `v0.1` Blender 5.3 architecture audit and build-versus-slice decision |
| [`PHASE1_BASELINE_REPORT.md`](PHASE1_BASELINE_REPORT.md) | Archived `v0.1` baseline evaluation of headless Blender 5.3 (`bpy`) |
| [`PHASE2_LANGUAGE_ABLATION.md`](PHASE2_LANGUAGE_ABLATION.md) | Archived `v0.1` command-language ablation and Pareto frontier study |
| [`README.md`](README.md) | This index and the map of the documentation set |
| [`VERIFICATION_REPORT.md`](VERIFICATION_REPORT.md) | Archived `v0.2` release-gate verification with independent automated checks |
| [`agent-setup.md`](agent-setup.md) | Runbook a coding agent follows to install and verify Sculta for a person |
| [`assets/bake-atlas-views.jpg`](assets/bake-atlas-views.jpg) | Before-and-after atlas views of a baked hall, shown in `lrd-pipeline.md` |
| [`assets/bake-bounces.jpg`](assets/bake-bounces.jpg) | Image asset for bounced-light baking; no docs file references it |
| [`assets/rig/rest.png`](assets/rig/rest.png) | Rig render in its rest pose, shown in `lrd-pipeline.md` |
| [`assets/rig/cheer.png`](assets/rig/cheer.png) | Rig render of the cheer pose, shown in `lrd-pipeline.md` |
| [`assets/rig/bow.png`](assets/rig/bow.png) | Rig render of the bow pose, shown in `lrd-pipeline.md` |
| [`assets/rig/wave_sheet.png`](assets/rig/wave_sheet.png) | Contact sheet of the wave animation, shown in `lrd-pipeline.md` |
| [`explanation/architecture.md`](explanation/architecture.md) | Crate membership, transactional kernel, localized booleans, rig, shot and game-asset paths |
| [`explanation/why-sculta.md`](explanation/why-sculta.md) | Design rationale, contributor budgets, and what the LRD fork adds to upstream |
| [`how-to/connect-ai-agents.md`](how-to/connect-ai-agents.md) | Connect AI agents over MCP, the shell CLI, GBNF decoding, or an air-gapped sandbox |
| [`how-to/deploy-http-server.md`](how-to/deploy-http-server.md) | Run `sculta-server` and deploy it as a container, cloud service, or static binary |
| [`how-to/embed-wasm-js.md`](how-to/embed-wasm-js.md) | Use the npm WASM package in Node.js, Bun, Deno, Workers, Edge, and browsers |
| [`how-to/transparent-glb-materials.md`](how-to/transparent-glb-materials.md) | Export alpha-blended and transmissive GLB materials, with a two-sphere comparison |
| [`how-to/units-and-mesh-processing.md`](how-to/units-and-mesh-processing.md) | Declare model units, then import, normalize, bisect, heal, or decimate existing meshes |
| [`hellforge.md`](hellforge.md) | `sculta-hellforge`: script, skeleton file, model file and clip file of the HellForge export (by Echo-0-Code) |
| [`sprite.md`](sprite.md) | `sculta sprite`: sprite, team mask and shadow PNGs from a job file, and `tools/sprite-bpy` (by Echo-0-Code) |
| [`lrd-pipeline.md`](lrd-pipeline.md) | How Lost Rabbit Digital uses Sculta output in Godot 4.7 projects (fork-only) |
| [`reference/apis.md`](reference/apis.md) | MCP tool schemas, the JS/TS/Edge API, and HTTP endpoints |
| [`reference/cli.md`](reference/cli.md) | `sculta` and npm CLI flags, subcommands, exit codes, and native versus WASM parity |
| [`reference/language-and-formats.md`](reference/language-and-formats.md) | `Sculta-Pipe` and `Sculta-DSL` syntax, selectors, spec topics, units, and formats |
| [`feature-animation.md`](feature-animation.md) | The feature-animation look: faces, light, movement, settings, small files (fork-only) |
| [`lowpoly.md`](lowpoly.md) | The low-poly style: style files, building pieces, `kit`, `settle`, people, animals, weight painting, moving parts, game export, `sculta lineup` (fork-only) |
| [`shot.md`](shot.md) | `sculta shot` reference for animated camera-track and keyed-part renders (fork-only) |
| [`showcase.html`](showcase.html) | Interactive single-page HTML showcase |
| [`tutorials/first-part.md`](tutorials/first-part.md) | Tutorial: build a watertight bracket, verify it, and export GLB and 3MF |
