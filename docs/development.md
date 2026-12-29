# How bimmux is built

## Design

```text
  [BIMCraft .bimc]    ──┐   ┌─► [bimmux audit / clash]  ──┐   ┌─► [bimmux Core CLI (Rust)]
  [Rhino / Blender]   ──┼─► │   [bimmux render / mcp]   ├─► │     pull / plan / apply / verify / export
  [SketchUp / IFC/Py] ──┘   └─► [extras/* (opt-in)]     ┘   └─► [C# Revit Daemon (2024–2026)]
                        Scene/BIM IR v0.4 (JSON / NDJSON + out-of-band blobs)
                                      └─► [bimmux-cockpit (Tauri 2 + WebGPU 3D UI)]
```

- **Unix philosophy:** Small single-purpose tools reading and writing a neutral **Scene/BIM IR v0.4** (strict superset of v0.1..v0.3) via `stdin`/`stdout` or files, keeping heavy geometry out-of-band on disk. Unknown subcommands dispatch to external `bimmux-<tool>` plugins.
- **Process isolation:** 3D tools and Revit run in separate processes. A thin C# Revit add-in auto-starts with Revit and serves local Named Pipe JSON-RPC.
- **Idempotent sync (`pull` / `plan` / `apply` / `verify`):** Stable `sync_key ↔ UniqueId` tracking with split `geom_hash` / `meta_hash` in Revit `ExtensibleStorage`, `SketchEditScope` in-place slab updates, `UniqueId` adoption for existing Revit elements, batched applies (`--batch-seconds`), partial transfers (`--only`), shared parameter binding (`--shared-params`, `project_info`), read-only `bimmux guard lock` protection, and 2D drawings sync + live `drawing_qa` (R1–R7 via `bimmux verify --drawings`).
- **Own Revit types & geometry fidelity:** Builds dedicated Revit types (`BimBuilder.OwnTypes.cs`, `BimBuilder.RailingTypes.cs`) for columns, stairs, toposolids, ramps (sloped `FloorType` and `ExtensibleStorage` DirectShape round-trip), and railings (posts, balusters, glass panels). `bimmux-clash` and `bimmux verify` evaluate triangulated `toposolid` meshes and typed railing geometry.
- **Native parametric families (BIMCraft ↔ Revit):** Compiles `.bimc` definitions into native Revit `.rfa` files (Tier 1 library binding, Tier 2 formula-driven sketches with Void cuts, conditional visibility, flexing 2D Plan Swing & Flex Gate, plus nested/shared DAG, `<Family Type...>`, face-hosted, 4-point adaptive, MEP connectors, Provenance Guard, and lossless round-trip).
- **Single interactive 3D UI (`bimmux-cockpit`) + headless agent render (`bimmux render`):** Interactive 3D inspection (WebGPU `@ifc-lite/renderer/core` over binary `BPV1` with local Three.js WebGL2 fallback, 3D-diff, section box, parametric lenses, clash/audit workspace) lives exclusively in `bimmux-cockpit` (opened directly from CLI via `bimmux cockpit [file|-]`). For headless agents and CI, synchronous `bimmux render <input|-> -o shot.png` captures PNG views directly with zero Python and zero Revit.

## Directory Layout

```text
bimmux/
├── LICENSE                         # MIT License ({arch++})
├── README.md
├── install.ps1                     # One-line binary release installer
├── uninstall.ps1                   # Clean uninstaller
├── install-all.ps1                 # Developer source-build installer
├── docs/                           # Commands, development, building workflow, CAD guideline & release notes
├── skill/SKILL.md                  # Agent skill reference
├── schema/                         # Scene/BIM IR v0.1..v0.4, geometry-defaults, export-preset, family-map
├── Cargo.toml                      # Root Cargo workspace (single Cargo.lock)
├── crates/                         # Shared pure-Rust crates (ir, rpc, workspace, geom, clash, viewer, audit, import)
├── cli/                            # Sync Rust Core CLI (`bimmux.exe`: sync, clash, audit, verify, render, cockpit, mcp + plugin dispatch)
├── apps/                           # External native Rust plugins (`bimmux-bimcraft`, `bimmux-import` w/ pure-Rust IFC)
├── cockpit/                        # Local-first Tauri 2 + React + axum multi-project Cockpit (links crates/* in-process)
├── revit-daemon/                   # Multi-target C# Revit add-in (Revit 2024 net48, 2025, 2026 net8.0-windows)
├── adapters/
│   ├── bimcraft/                   # BIMCraft PyAddins (`Sync to Revit`, `Pull from Revit`)
│   ├── rhino/                      # Headless rhino3dm + live Rhino 8/9 via rhinocode.exe
│   ├── py/                         # Python / CadQuery / build123d / trimesh SDK (bimmux_py)
│   ├── blender/                    # Headless Blender 4.x/5.x roundtrip adapter
│   └── sketchup/                   # Headless .skp (SketchUpAPI.dll) + Live SketchUp Ruby bridge
├── extras/                         # Opt-in heavy & regional Python plugins (struct, insolation, report, inspect, agr)
├── ui/                             # Pure Cockpit Viewport Stage & headless render stage (`ui/webgpu`, `viewer_template.html`)
├── scripts/pack-release.ps1        # Windows x64 release packager
└── tests/                          # Schema validation, unit tests & live Revit/CAD smoke suites
```

## Building from Source & Tests

```powershell
python tests/validate_schema.py
pytest tests/unit
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
dotnet test revit-daemon/tests/Bimmux.RevitDaemon.Tests/Bimmux.RevitDaemon.Tests.csproj -c Release -p:UseNuGetRevitApi=true
```

## Local CI (`act` & Self-Hosted Runners)

- **Local Docker run with `nektos/act`:** Run the Linux headless suite locally before pushing (uses `.actrc`):
  ```powershell
  act -j python-schema-and-adapters
  ```
- **Opt-in self-hosted GitHub Actions runners:** `.github/workflows/ci.yml` routes `push` and same-repository `pull_request` jobs to `[self-hosted, windows|linux, x64, bimmux-local]` only when repository variable `USE_SELF_HOSTED` is set to `true`. Fork pull requests and unset/`false` runs always stay on GitHub-hosted `windows-latest` / `ubuntu-latest` runners.
- **Windows self-hosted service prerequisites:** Ensure Git Bash (`Git\bin`) precedes `System32` in the runner service `PATH` (avoiding the WSL `bash.exe` stub), set a runner-writable `DOTNET_INSTALL_DIR`, pre-seed Python 3.12 in `RUNNER_TOOL_CACHE` if running under a non-admin service account, use `en-US` locale for the service account to match `windows-latest`, and optionally configure local `sccache` (`RUSTC_WRAPPER`) since remote `Swatinem/rust-cache` is skipped on self-hosted runners.
