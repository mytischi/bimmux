# `bimpipe`

> Local, agent-first, out-of-process **UNIX CLI bridge & composable pipeline** connecting 3D software (Rhino / `.3dm`, Blender, SketchUp / `.skp`, Python/CadQuery, OBJ/STL/GLB/IFC) and engineering/compliance filters with **Autodesk Revit**.

Part of the **`{arch++}`** ecosystem ([archplusplus.com/bimpipe](https://archplusplus.com/bimpipe/)).

---

## Quick Install (Windows x64 — 1 Command)

No Rust, `.NET SDK`, or `git` required. Run in PowerShell:

```powershell
irm https://raw.githubusercontent.com/mytischi/bimpipe/main/install.ps1 | iex
```

What this installs automatically (no administrator rights needed):
- **`bimpipe.exe`** (Rust Core CLI, `bimpipe clash` 3D engine, `bimpipe export` batch exporter) → `%LOCALAPPDATA%\bimpipe\bin` (added to User `PATH`).
- **`Bimpipe.RevitDaemon.dll`** + `.addin` manifest for detected **Revit 2024** (`net48`) and **Revit 2025–2026** (`net8.0-windows`).
- **`bimpipe_bridge.rb`** auto-starting live Ruby daemon for detected **SketchUp 2021–2026**.
- **Python adapters, filters, Micro-UI & MCP shims** (`bimpipe-rhino`, `bimpipe-blender`, `bimpipe-sketchup`, `bimpipe-import`, `bimpipe-struct`, `bimpipe-insolation`, `bimpipe-agr`, `bimpipe-report`, `bimpipe-audit`, `bimpipe-inspect`, `bimpipe-ui`, `bimpipe-mcp`) when Python 3 is installed.
- **AI Agent Skill (`SKILL.md`)** → `%USERPROFILE%\.agents\skills\bimpipe\SKILL.md`.

> Optional Python extras (only needed for specific adapters/filters):
> ```powershell
> pip install pyyaml jsonschema rhino3dm ifcopenshell shapely trimesh matplotlib
> ```
> **Updating an existing installation (1 command):**
> ```powershell
> bimpipe update              # downloads latest release, verifies SHA-256, hot-swaps bimpipe.exe + plugins
> bimpipe update --check      # check for updates only (also cached 24h in `bimpipe doctor`)
> bimpipe update --from bimpipe-windows-x64.zip  # offline / air-gapped office upgrade
> ```
> If Autodesk Revit is open during an update, the new `Bimpipe.RevitDaemon.dll` is automatically staged (`.pending`) and activated the next time `bimpipe up`, `bimpipe doctor`, or `bimpipe update --apply-pending` runs after Revit closes.
>
> To uninstall cleanly: `powershell -File "$env:LOCALAPPDATA\bimpipe\app\uninstall.ps1"`.
> Offline ZIP bundles are also available on [GitHub Releases](https://github.com/mytischi/bimpipe/releases/latest).

---

## Philosophy

```text
  [Rhino .3dm / Live] ──┐   ┌─► [bimpipe-struct (FEA)]    ─┐   ┌─► [bimpipe CLI (Rust)]
  [Blender / Python]  ──┼─► │   [bimpipe-insolation]       ├─► │     doctor / up / pull / plan / apply
  [Ephemeral Micro-UI]──┘   └─► [bimpipe-agr / clash]      ─┘   └─► [C# Revit Daemon (net48 + net8.0)]
                        Scene/BIM IR (JSON / NDJSON + out-of-band .3dm/.sat/.mesh)
```

- **UNIX composability:** Small single-purpose tools reading/writing neutral **Scene/BIM IR** via `stdin`/`stdout` or files.
- **Crash isolation & zero-click recovery:** Revit and 3D tools never share a process; the thin C# Revit Daemon auto-starts with Revit (`OnStartup` / `ApplicationInitialized`) and serves local Named Pipe JSON-RPC.
- **Idempotency (`pull` / `plan` / `apply`):** Stable `sync_key` ↔ Revit `UniqueId` tracking inside `ExtensibleStorage`.
- **Agent-first, no visual node graphs:** Logic lives in code/CLI; when manual tweaking is needed, an agent spins up a lightweight ephemeral web UI driving the same CLI.

---

## Directory Layout

```text
bimpipe/
├── LICENSE                            # MIT License ({arch++})
├── README.md
├── install.ps1                        # One-line binary release installer (no Rust/.NET/Git required)
├── uninstall.ps1                      # Clean uninstaller (binaries, PATH, Revit/SketchUp plugins, SKILL)
├── install-all.ps1                    # Developer source-build suite installer (Rust + .NET + adapters/filters/UI/MCP/SKILL)
├── scripts/
│   └── pack-release.ps1               # Packages self-contained Windows x64 GitHub Release ZIP + SHA-256
├── skill/
│   ├── SKILL.md                       # Token-efficient Agent Skill for AI coding agents
│   └── install.ps1
├── ui/                                # Ephemeral Micro-UI generator replacing Grasshopper manual sliders (bimpipe-ui)
│   ├── bimpipe_ui.py
│   ├── examples/                      # pavilion_params.schema.json + pavilion_gen.py
│   └── install.ps1
├── mcp/                               # Optional zero-dep 4-tool stdio MCP facade (bimpipe-mcp)
│   ├── bimpipe_mcp.py
│   └── install.ps1
├── schema/
│   ├── scene-ir.v0.1.json         # JSON Schema (Draft 2020-12) for Scene/BIM IR v0.1
│   ├── unix-contract.md           # Stream protocol, exit codes, sync_key/hash, RPC framing
│   ├── rir-command-matrix.md      # Reference matrix from mcneel/rhino.inside-revit -> bimpipe
│   └── examples/
│       ├── simple-box.ir.json          # Levels, grids, walls, floor w/ opening, columns
│       ├── facade-panels.ir.json       # Adaptive components + DirectShape (.3dm ref & mesh)
│       ├── annotated-struct.ir.json    # IR enriched with FEA & insolation filter annotations
│       ├── export-profile.example.yaml # DiRoots ProSheets-class batch PDF/DWG/IFC/NWC/PNG/CSV profile
│       └── clash-matrix.example.yaml   # Multi-discipline Rust clash matrix (AR vs KR vs MEP)
├── tests/
│   ├── validate_schema.py             # Validates schema, examples, and sync_key invariants
│   ├── live_revit_smoke.py            # 7-step live Revit E2E test (plan/apply/idempotency/update/prune/pull)
│   ├── live_rhino_revit_roundtrip.py  # 6-step live .3dm <-> Revit roundtrip (incl. ShapeImporter NURBS Brep)
│   ├── live_unix_pipeline.py          # 5-stage live UNIX pipe: rhino | struct (FEA) | insolation | agr | apply --colors
│   ├── live_inspect_smoke.py          # 5-step E2E test: bimpipe-audit + bimpipe-inspect (6-view SoM) + live Revit capture
│   ├── live_arc36_smoke.py            # 7-step E2E test: rhinocode.exe, --doc/guard, Wall Profile, Toposolid, CurtainGrid, .rfa, inserts/links
│   ├── live_export_smoke.py           # 5-step E2E test: ProSheets-class batch PDF/DWG/PNG/ZIP export under READ-ONLY guard
│   ├── live_observability_smoke.py    # 5-step E2E test: preflight SHORT_CURVE/UNCLOSED_LOOP, DOC_MISMATCH/READ_ONLY_GUARD, MISSING_TYPE/LEVEL available[], events.jsonl & bimpipe logs
│   ├── live_multi3d_smoke.py          # 7-step E2E test: bimpipe-py, build123d OCCT, Blender 5.x roundtrip, OBJ, binary STL, GLB, IFC4
│   ├── live_dx_smoke.py               # 3-step E2E test: SKILL.md, bimpipe-ui (HTTP + live Revit apply/capture), bimpipe-mcp (stdio JSON-RPC)
│   ├── live_clash_smoke.py            # 5-step E2E test: Rust parry3d-f64/rstar/rayon clash (IR, IFC4 IfcGuid, YAML matrix, live Revit read-only + BCF 2.1 PNG)
│   └── live_sketchup_smoke.py         # 5-step E2E test: Headless .skp (SketchUpAPI.dll) + Live SketchUp 2026 Ruby bridge <-> Revit 2024 + Rust clash
├── cli/                               # Rust Core CLI (bimpipe.exe — targets/doctor/up/guard/doc/pull/plan/apply/capture/export/clash/logs/watch/update)
│   ├── Cargo.toml
│   └── src/                           # main.rs, update.rs, clash.rs, bcf.rs, errors.rs, logs.rs, ir.rs, pipe.rs, export.rs, launch.rs
├── adapters/
│   ├── rhino/                         # Headless rhino3dm + mapping.yaml + zero-click rhinocode.exe Live Rhino 8/9 (bimpipe-rhino)
│   │   ├── bimpipe_rhino.py
│   │   ├── mapping.example.yaml
│   │   └── install.ps1
│   ├── py/                            # Python / CadQuery / build123d / trimesh parametric SDK (bimpipe_py)
│   │   ├── bimpipe_py/
│   │   ├── examples/parametric_pavilion.py
│   │   └── install.ps1
│   ├── blender/                       # Headless Blender 4.x/5.x roundtrip adapter (bimpipe-blender read/write/status)
│   │   ├── bimpipe_blender.py
│   │   ├── blender_worker.py
│   │   └── install.ps1
│   ├── sketchup/                      # Headless .skp (SketchUpAPI.dll C SDK) & Live SketchUp 2021-2026 Ruby bridge (bimpipe-sketchup)
│   │   ├── skp_capi.py
│   │   ├── bimpipe_sketchup.py
│   │   ├── ruby_bridge/
│   │   └── install.ps1
│   └── mesh/                          # Universal OBJ / STL (bin+ASCII) / GLB / glTF 2.0 / IFC (ifcopenshell) producer (bimpipe-import)
│       ├── bimpipe_import.py
│       └── install.ps1
├── filters/                           # Composable UNIX analysis, self-check & presentation filters (stdin -> stdout Scene IR)
│   ├── bimpipe_struct.py              # OpenSeesPy 3D FEA pre-check (deflections, utilization, deformed 3D curve)
│   ├── bimpipe_insolation.py          # 3D solar ray-casting insolation / SanPiN 1.2.3685-21 + 3D sun arc & rays
│   ├── bimpipe_agr.py                 # Moscow AGR / RUS_* / MSSK parameter readiness filter
│   ├── bimpipe_report.py              # Presentation exporter: 16:9 PNG (300 DPI), vector SVG, split assets & HTML (--passthrough)
│   ├── bimpipe_audit.py               # Deterministic 3D spatial/topology audit ('calipers' + --prev geometric diff)
│   ├── bimpipe_inspect.py             # VLM 6-view Set-of-Mark ([1]..[N]) PNG + visual Before/After --diff + JSON manifest
│   └── install.ps1
└── revit-daemon/                      # Multi-target C# Revit add-in (Revit 2024 net48 + Revit 2026 net8.0)
    ├── Bimpipe.RevitDaemon.csproj
    ├── BimpipeError.cs            # Agent-actionable exception classifier (code/retryable/hint/context.available)
    ├── BatchExporter.cs           # ProSheets-class batch PDF/DWG/PNG/CSV/IFC/NWC exporter + SHA-256 manifest + ZIP
    ├── ClashGeometryExtractor.cs  # Read-only world-space triangulated mesh + IfcGuid + RevitLinkInstance + JoinGeometry streaming extractor
    ├── GuardPolicy.cs             # --doc mismatch & persistent read-only protection (%LOCALAPPDATA%\bimpipe\guards.json)
    ├── InstanceRegistry.cs        # PID discovery + 5 MB x 3 rotating daemon.log & structured events.jsonl audit trail
    ├── ViewCapturer.cs            # Native View3D + SectionBox + ExportImage PNG capture (capture_views RPC)
    ├── install.ps1                # Build & install into %APPDATA%\Autodesk\Revit\Addins\{2024,2026}
    └── ping.ps1                   # Zero-dependency Named Pipe ping/info verification client
```

---

## Quick Verification Commands

### 1. Validate Scene IR v0.1 Schema & Examples
```powershell
python tests/validate_schema.py
```

### 2. Build & Install Revit Daemon (Revit 2024 & Revit 2026)
```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File revit-daemon/install.ps1
```

### 3. Build & Install Rust CLI (`bimpipe.exe`)
```powershell
cargo build --manifest-path cli/Cargo.toml --release
Copy-Item -Force cli/target/release/bimpipe.exe "$env:USERPROFILE\.cargo\bin\bimpipe.exe"
```

### 4. Common CLI Workflows
```powershell
bimpipe doctor
bimpipe targets
bimpipe up --revit 2024
bimpipe guard lock --doc-pattern "PROD_*"   # Protect production models from accidental writes
bimpipe --target 2024 --doc MyModel pull --catalog
Get-Content schema/examples/simple-box.ir.json -Raw | bimpipe --target 2024 --doc MyModel plan - --fallback-types
Get-Content schema/examples/simple-box.ir.json -Raw | bimpipe --target 2024 --doc MyModel apply - --fallback-types --prune
bimpipe --target 2024 pull --tracked-only --include-inserts --include-links --out pulled.ir.json
bimpipe-rhino live status                   # Zero-click Rhino 8/9 discovery via official rhinocode.exe
```

### 5. Agent 3D Self-Verification Loop (`bimpipe-audit` + `bimpipe-inspect` + `bimpipe capture`)
```powershell
# 1. Deterministic 3D calipers + 6-view Set-of-Mark visual diff before applying to Revit
bimpipe-rhino read concept.3dm --map mapping.yaml `
  | bimpipe-audit - --prev prev.ir.json --report audit.json --fail-on fail `
  | bimpipe-inspect - --diff prev.ir.json --out inspect_6view.png --manifest inspect.json --passthrough `
  | bimpipe --target 2024 apply - --fallback-types

# 2. Fast native Revit 3D screenshot (auto View3D + SectionBox around tracked elements)
bimpipe --target 2024 capture --out revit_3d.png --view iso3d --width 1600
```

### 6. Batch Documentation Export (`bimpipe export` — ProSheets-Class, Read-Only Safe)
```powershell
# Inspect View/Sheet Sets, DWG Setups, TitleBlock paper sizes, and printable views
bimpipe --target 2024 export --list

# Dry-run preview from YAML profile (resolves naming, folders, collisions — writes 0 files)
bimpipe --target 2024 --doc TowerA export --profile schema/examples/export-profile.example.yaml --plan

# Full release batch (PDF separate + combined album, DWG w/ auto .pcp cleanup, PNG/IFC/NWC, manifest + ZIP)
bimpipe --target 2024 --doc TowerA export --profile export.yaml

# One-liner without YAML
bimpipe --target 2024 export --kind sheets --where "Sheet Number~АР-*" --formats pdf,dwg --combine --zip --out D:\OUT\AR
```

### 7. Audit Logs & Structured Error Diagnostics (`bimpipe logs`)
```powershell
# Recent structured RPC + CLI events (%LOCALAPPDATA%\bimpipe\events.jsonl, 5 MB x 3 rotation)
bimpipe logs --tail 25
bimpipe logs --errors --since 1h --json
bimpipe logs --method apply --tail 10
bimpipe logs --daemon --tail 30              # Inspect raw Revit daemon.log
```

### 8. Multi-3D Producers (`bimpipe-py`, `bimpipe-blender`, `bimpipe-sketchup`, `bimpipe-import`)
```powershell
# Python parametric SDK (or build123d / CadQuery / trimesh via Scene.add_cad())
python adapters/py/examples/parametric_pavilion.py | bimpipe --target 2024 apply - --fallback-types

# Headless Blender 4.x/5.x roundtrip
bimpipe --target 2024 pull --tracked-only | bimpipe-blender write - --out context.blend
bimpipe-blender read concept.blend --level "Level 1" | bimpipe --target 2024 apply - --fallback-types

# Headless SketchUp (.skp via SketchUpAPI.dll, 0 GUI) & Live SketchUp 2021-2026 Ruby bridge
bimpipe-sketchup inspect concept.skp
bimpipe-sketchup read concept.skp --map mapping.yaml | bimpipe --target 2024 apply - --fallback-types
bimpipe --target 2024 pull --tracked-only | bimpipe-sketchup write - --out context.skp
bimpipe-sketchup up --file concept.skp
bimpipe --target 2024 pull --tracked-only | bimpipe-sketchup live push - --zoom
bimpipe-sketchup live pull | bimpipe --target 2024 apply - --fallback-types

# Universal OBJ / STL / GLB / glTF / IFC import
bimpipe-import inspect site_model.ifc
bimpipe-import read site_model.ifc | bimpipe --target 2024 apply - --fallback-types
bimpipe-import read furniture.glb --category OST_Furniture | bimpipe --target 2024 apply -
```

### 9. Ephemeral Micro-UI (`bimpipe-ui`) & Thin MCP Facade (`bimpipe-mcp`)
```powershell
# Launch an ephemeral local slider UI driving a parametric script + live Revit 2024
bimpipe-ui --schema ui/examples/pavilion_params.schema.json `
  --cmd "python ui/examples/pavilion_gen.py --params {params_file}" `
  --revit-target 2024 --doc MyModel --audit --out pavilion.params.json

# One-command install of the entire bimpipe suite (CLI, Daemon, adapters, filters, UI, MCP, SKILL)
powershell -NoProfile -ExecutionPolicy Bypass -File install-all.ps1
```

### 10. Multithreaded Rust 3D Clash Detection (`bimpipe clash` — `parry3d-f64` + `rstar` + `rayon` + BCF 2.1)
```powershell
# Live Revit + linked models (read-only safe under bimpipe guard lock!) -> BCF 2.1 + interactive HTML
bimpipe --target 2024 --doc TowerA clash --revit --matrix schema/examples/clash-matrix.example.yaml --bcf clashes.bcfzip --html clashes.html

# Live Revit with auto 3D SectionBox PNG snapshots embedded straight inside BCF 2.1
bimpipe --target 2024 --doc MyModel clash --revit --capture-dir clash_snaps --bcf clashes.bcfzip --html clashes.html --csv clashes.csv

# Cross-model offline IFC4 / Scene IR check (CI gate with exit code 2 on clashes)
bimpipe-import read AR.ifc --out ar.ir.json
bimpipe-import read KR.ifc --out kr.ir.json
bimpipe clash --set-a ar.ir.json --set-b kr.ir.json --clearance-mm 50 --bcf ar_vs_kr.bcfzip --fail-on-clash
```

### 11. Run Live E2E Smoke Tests
```powershell
python tests/live_revit_smoke.py 2024
python tests/live_inspect_smoke.py --out-dir "$env:TEMP\bimpipe_inspect_check" --revit-target 2024
python tests/live_export_smoke.py --out-dir "$env:TEMP\bimpipe_export_check" --revit-target 2024
python tests/live_observability_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
python tests/live_multi3d_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
python tests/live_dx_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
python tests/live_clash_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
python tests/live_sketchup_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
```
