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
- **`bimmux.exe`** (Rust CLI: Revit sync, `bimmux bimcraft`, `bimmux map`, `bimmux watch`, `bimmux clash`, `bimmux pack-scene`, `bimmux export`, `bimmux update`) → `%LOCALAPPDATA%\bimmux\bin` (added to User `PATH`).
- **`Bimmux.RevitDaemon.dll`** + `.addin` manifest for detected **Revit 2024** (`net48`), **Revit 2025**, and **Revit 2026** (`net8.0-windows`).
- **`bimmux_bridge.rb`** live Ruby bridge for detected **SketchUp 2021–2026**.
- **Python adapters, filters, 3D viewer (`bimmux-view`) & MCP wrapper (`bimmux-mcp`)** when Python 3 is installed.
- **Agent skill (`SKILL.md`)** → `%USERPROFILE%\.agents\skills\bimmux\SKILL.md`.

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
  [BIMCraft .bimc]    ──┐   ┌─► [bimmux-audit / clash] ──┐   ┌─► [bimmux CLI (Rust)]
  [Rhino / Blender]   ──┼─► │   [bimmux-struct (FEA)]   ├─► │     pull / plan / apply / export
  [SketchUp / Python] ──┘   └─► [bimmux-insolation / agr]┘   └─► [C# Revit Daemon (2024–2026)]
                        Scene/BIM IR v0.3 (JSON / NDJSON + out-of-band blobs)
```

- **Unix philosophy:** Small single-purpose tools reading and writing a neutral **Scene/BIM IR v0.3** via `stdin`/`stdout` or files, keeping heavy geometry out-of-band on disk.
- **Process isolation:** 3D tools and Revit run in separate processes. A thin C# Revit add-in auto-starts with Revit and serves local Named Pipe JSON-RPC.
- **Idempotent sync (`pull` / `plan` / `apply`):** Stable `sync_key ↔ UniqueId` tracking with split `geom_hash` / `meta_hash` in Revit `ExtensibleStorage`, `SketchEditScope` in-place slab updates, `UniqueId` adoption for existing Revit elements, and read-only `bimmux guard lock` protection.
- **Native parametric families (BIMCraft ↔ Revit):** Compiles `.bimc` definitions into native Revit `.rfa` files (Tier 1 library binding, Tier 2 formula-driven sketches with Void cuts, conditional visibility, flexing 2D Plan Swing & Flex Gate, plus nested/shared DAG, `<Family Type...>`, face-hosted, 4-point adaptive, MEP connectors, Provenance Guard, and lossless round-trip).
- **Read-only 3D inspection (`bimmux-view`):** Local WebGPU (`@ifc-lite/renderer/core` over binary `BPV1`) viewer with WebGL2 fallback, 3D-diff (`--compare`), section box, clash overlay, and offline single-file HTML export.

---

## Directory Layout

```text
bimmux/
├── LICENSE                         # MIT License ({arch++})
├── README.md
├── install.ps1                     # One-line binary release installer
├── uninstall.ps1                   # Clean uninstaller
├── install-all.ps1                 # Developer source-build installer
├── docs/                           # User handbook & CAD modeling guideline
├── skill/SKILL.md                  # Agent skill reference
├── schema/                         # Scene/BIM IR v0.1..v0.3, geometry-defaults, export-preset
├── Cargo.toml                      # Root Cargo workspace (single Cargo.lock)
├── crates/                         # Shared pure-Rust libraries (bimmux-ir, bimmux-rpc, bimmux-workspace, bimmux-geom, bimmux-clash)
├── cli/                            # Rust CLI (bimmux.exe + git-style `bimmux <tool>` -> `bimmux-<tool>` plugin dispatch)
├── cockpit/                        # Local-first Tauri 2 + React + axum multi-project Cockpit (links crates/* in-process)
├── revit-daemon/                   # Multi-target C# Revit add-in (Revit 2024 net48, 2025, 2026 net8.0-windows)
├── adapters/
│   ├── bimcraft/                   # BIMCraft PyAddins (`Sync to Revit`, `Pull from Revit`)
│   ├── rhino/                      # Headless rhino3dm + live Rhino 8/9 via rhinocode.exe
│   ├── py/                         # Python / CadQuery / build123d / trimesh SDK (bimmux_py)
│   ├── blender/                    # Headless Blender 4.x/5.x roundtrip adapter
│   ├── sketchup/                   # Headless .skp (SketchUpAPI.dll) + Live SketchUp Ruby bridge
│   └── mesh/                       # OBJ / STL / GLB / glTF 2.0 / IFC importer (bimmux-import)
├── filters/                        # Composable analysis & QA filters (audit, inspect, struct, insolation, agr, report)
├── ui/                             # bimmux-view (WebGPU/WebGL 3D viewer)
├── mcp/                            # Optional 4-tool stdio MCP wrapper (bimmux-mcp)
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

# Live watch: save in BIMCraft -> auto-sync Revit + update bimmux-view in lockstep
bimmux watch house.bimc --apply --target 2026 --emit-ir live.ir.json --fallback-types

# Pull back from Revit into a BIMCraft .bimc project preserving sync_key & UniqueId
bimmux --target 2026 --doc MyModel pull --origin internal -o pulled.ir.json
bimmux bimcraft write updated.bimc pulled.ir.json --base house.bimc
```

### 3. 3D Inspection (`bimmux-view`) & Self-Verification
```powershell
# Interactive WebGPU/WebGL 3D viewer with 3D-diff, section box, measurements & offline HTML
bimmux-view curr.ir.json --compare prev.ir.json --watch
python gen.py | bimmux clash --filter - | bimmux-view - --out preview.html

# Deterministic 3D audit + 6-view visual diff + Revit screenshot
bimmux-rhino read concept.3dm --map mapping.yaml `
  | bimmux-audit - --profile bim-ready --prev prev.ir.json --fail-on fail `
  | bimmux-inspect - --diff prev.ir.json --out inspect_6view.png --passthrough `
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
