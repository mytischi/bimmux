# `bimmux`

> Local out-of-process CLI bridge between 3D/BIM tools (BIMCraft, Rhino, Blender, SketchUp, Python/CadQuery/build123d, IFC/GLB) and **Autodesk Revit 2024–2026**.

Part of [`{arch++}`](https://archplusplus.com/bimmux/) · MIT License.

---

## Quick Install (Windows x64)

No Rust, `.NET SDK`, or `git` required. Run in PowerShell:

```powershell
irm https://raw.githubusercontent.com/mytischi/bimmux/main/install.ps1 | iex
```

What gets installed (no administrator rights needed):
- **`bimmux.exe`** (Rust Core CLI: Revit sync, `bimmux clash`, `bimmux audit`, `bimmux render`, `bimmux cockpit`, `bimmux pack-scene`, `bimmux metrics`, `bimmux map`, `bimmux export`, `bimmux mcp`, `bimmux update` + git-style `bimmux-<tool>` plugin dispatch) → `%LOCALAPPDATA%\bimmux\bin` (added to User `PATH`).
- **Native Rust plugins:** **`bimmux-bimcraft.exe`** (`.bimc` ↔ IR v0.3) and **`bimmux-import.exe`** (OBJ/STL/GLB/glTF + pure-Rust IFC2x3/IFC4/IFC4X3 via `ifc-lite`).
- **`bimmux-cockpit.exe`** (local-first Tauri 2 + React + axum multi-project 3D Cockpit with WebGPU/WebGL2 viewport, 3D-diff, section box, clash/audit workspace, and `--headless --lan` server).
- **`Bimmux.RevitDaemon.dll`** + `.addin` manifest for detected **Revit 2024** (`net48`), **Revit 2025**, and **Revit 2026** (`net8.0-windows`).
- **`bimmux_bridge.rb`** live Ruby bridge for detected **SketchUp 2021–2026**.
- **Python host adapters** (Rhino, Blender, SketchUp, `bimmux_py`) when Python 3 is installed. Optional heavy/regional plugins (`extras/struct`, `extras/insolation`, `extras/report`, `extras/inspect`, `extras/agr`) live in `extras/` and are opt-in.
- **Agent skill (`SKILL.md` + bundled docs)** → `%USERPROFILE%\.agents\skills\bimmux\` (and `%USERPROFILE%\.claude\skills\bimmux\` when `%USERPROFILE%\.claude` exists).

Optional Python extras (only needed for specific adapters/filters):
```powershell
pip install pyyaml jsonschema rhino3dm ifcopenshell shapely trimesh matplotlib
```

Updating or removing:
```powershell
bimmux update                                # download latest release, verify SHA-256, update CLI & plugins
bimmux update --check                        # check for updates only
bimmux update --from bimmux-windows-x64.zip  # offline / air-gapped upgrade
```
If Revit is open during an update, the new `Bimmux.RevitDaemon.dll` is staged (`.pending`) and applied next time `bimmux up`, `bimmux doctor`, or `bimmux update --apply-pending` runs after Revit closes.

To uninstall cleanly: `powershell -File "$env:LOCALAPPDATA\bimmux\app\uninstall.ps1"`.  
Offline ZIP bundles are published on [GitHub Releases](https://github.com/mytischi/bimmux/releases/latest).

---

## Design

```text
  [BIMCraft .bimc]    ──┐   ┌─► [bimmux audit / clash]  ──┐   ┌─► [bimmux Core CLI (Rust)]
  [Rhino / Blender]   ──┼─► │   [bimmux render / mcp]   ├─► │     pull / plan / apply / export
  [SketchUp / IFC/Py] ──┘   └─► [extras/* (opt-in)]     ┘   └─► [C# Revit Daemon (2024–2026)]
                        Scene/BIM IR v0.3 (JSON / NDJSON + out-of-band blobs)
                                      └─► [bimmux-cockpit (Tauri 2 + WebGPU 3D UI)]
```

- **Unix philosophy:** Small single-purpose tools reading and writing a neutral **Scene/BIM IR v0.3** via `stdin`/`stdout` or files, keeping heavy geometry out-of-band on disk. Unknown subcommands dispatch to external `bimmux-<tool>` plugins.
- **Process isolation:** 3D tools and Revit run in separate processes. A thin C# Revit add-in auto-starts with Revit and serves local Named Pipe JSON-RPC.
- **Idempotent sync (`pull` / `plan` / `apply`):** Stable `sync_key ↔ UniqueId` tracking with split `geom_hash` / `meta_hash` in Revit `ExtensibleStorage`, `SketchEditScope` in-place slab updates, `UniqueId` adoption for existing Revit elements, and read-only `bimmux guard lock` protection.
- **Native parametric families (BIMCraft ↔ Revit):** Compiles `.bimc` definitions into native Revit `.rfa` files (Tier 1 library binding, Tier 2 formula-driven sketches with Void cuts, conditional visibility, flexing 2D Plan Swing & Flex Gate, plus nested/shared DAG, `<Family Type...>`, face-hosted, 4-point adaptive, MEP connectors, Provenance Guard, and lossless round-trip).
- **Single interactive 3D UI (`bimmux-cockpit`) + headless agent render (`bimmux render`):** Interactive 3D inspection (WebGPU `@ifc-lite/renderer/core` over binary `BPV1` with local Three.js WebGL2 fallback, 3D-diff, section box, parametric lenses, clash/audit workspace) lives exclusively in `bimmux-cockpit` (opened directly from CLI via `bimmux cockpit [file|-]`). For headless agents and CI, synchronous `bimmux render <input|-> -o shot.png` captures PNG views directly with zero Python and zero Revit.

---

## Directory Layout

```text
bimmux/
├── LICENSE                         # MIT License ({arch++})
├── README.md
├── install.ps1                     # One-line binary release installer
├── uninstall.ps1                   # Clean uninstaller
├── install-all.ps1                 # Developer source-build installer
├── docs/                           # Building workflow for agents & CAD modeling guideline
├── skill/SKILL.md                  # Agent skill reference
├── schema/                         # Scene/BIM IR v0.1..v0.3, geometry-defaults, export-preset
├── Cargo.toml                      # Root Cargo workspace (single Cargo.lock)
├── crates/                         # Shared pure-Rust crates (ir, rpc, workspace, geom, clash, viewer, audit)
├── cli/                            # Sync Rust Core CLI (`bimmux.exe`: sync, clash, audit, render, cockpit, mcp + plugin dispatch)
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

---

## Common Workflows

### 1. Discovery, Guards & Idempotent Sync
```powershell
bimmux doctor
bimmux targets
bimmux up --revit 2026
bimmux guard lock --doc-pattern "PROD_*"
bimmux --target 2026 --doc MyModel pull --catalog --out catalog.json
bimmux --target 2026 --doc MyModel plan model.ir.json --fallback-types
bimmux --target 2026 --doc MyModel apply model.ir.json --fallback-types --prune
```

### 2. BIMCraft ↔ Revit Parametric Families, Studio Mapping & Live Watch
```powershell
# Generate a company-agnostic family mapping profile from your Revit template or .rfa/.gsm library
bimmux map init --target 2026 --out .bimmux/family-map.yaml
bimmux map init --dir D:\Studio\RevitFamilies --out .bimmux/family-map.yaml

# Audit coverage against live Revit (checks loaded families, parameters & type_policy)
bimmux map check house.bimc --target 2026 --strict

# Convert .bimc -> Scene/BIM IR v0.3 (auto-applies .bimmux/family-map.yaml cascade) and apply to Revit
bimmux bimcraft read house.bimc -o house.ir.json
bimmux --target 2026 --doc MyModel apply house.ir.json --fallback-types

# Live watch: save in BIMCraft -> auto-sync Revit + update live IR for Cockpit
bimmux watch house.bimc --apply --target 2026 --emit-ir live.ir.json --fallback-types

# Pull back from Revit into a BIMCraft .bimc project preserving sync_key & UniqueId
bimmux --target 2026 --doc MyModel pull --origin internal -o pulled.ir.json
bimmux bimcraft write updated.bimc pulled.ir.json --base house.bimc
```

### 3. Interactive 3D Cockpit (`bimmux cockpit`) & Headless Agent Render (`bimmux render`)
```powershell
# Open any IR / .bimc / IFC file (or piped stdin) in bimmux-cockpit (reuses running instance)
bimmux cockpit curr.ir.json --watch
python gen.py | bimmux clash --filter - | bimmux cockpit -

# Headless zero-Python PNG render for agents & CI (iso / top / plan / front / back / left / right)
bimmux render curr.ir.json --compare prev.ir.json --clash --view iso --size 1600x1000 --out preview.png

# Deterministic Rust 3D audit + headless render + Revit screenshot
bimmux-rhino read concept.3dm --map mapping.yaml `
  | bimmux audit - --profile bim-ready --prev prev.ir.json --fail-on fail `
  | bimmux --target 2026 apply - --fallback-types
bimmux --target 2026 capture --out revit_3d.png --view iso3d --width 1600
```

### 4. Rust 3D Clash Detection (`bimmux clash`)
```powershell
# Read-only clash check on live Revit + linked models -> BCF 2.1 + HTML
bimmux --target 2026 --doc TowerA clash --revit --matrix schema/examples/clash-matrix.example.yaml --bcf clashes.bcfzip --html clashes.html

# Incremental filter against a frozen base model (< 1 ms per patch)
python gen_mep.py | bimmux clash --base frame.ir.json --filter - --bcf out.bcf | bimmux --target 2026 apply --colors -
```

### 5. Batch Documentation Export (`bimmux export`, Read-Only Safe)
```powershell
bimmux --target 2026 --doc TowerA export --list
bimmux --target 2026 --doc TowerA export --profile export-preset.v1.yaml --plan
bimmux --target 2026 --doc TowerA export --profile export-preset.v1.yaml --zip
```
Shares `schema/export-preset.v0.1.json` with [`bimplot`](https://github.com/mytischi/bimplot).

### 6. Multi-3D Adapters & Logs
```powershell
python adapters/py/examples/parametric_pavilion.py | bimmux --target 2026 apply - --fallback-types
bimmux-blender read concept.blend --level "Level 1" | bimmux --target 2026 apply - --fallback-types
bimmux-sketchup read concept.skp --map mapping.yaml | bimmux --target 2026 apply - --fallback-types
bimmux-import read site_model.ifc | bimmux --target 2026 apply - --fallback-types

bimmux logs --errors --since 1h --json
bimmux logs --daemon --tail 30
```

---

## Building from Source & Tests

```powershell
python tests/validate_schema.py
pytest tests/unit
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
dotnet test revit-daemon/tests/Bimmux.RevitDaemon.Tests/Bimmux.RevitDaemon.Tests.csproj -c Release -p:UseNuGetRevitApi=true
```
