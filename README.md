# `bimmux`

> Local, agent-first, out-of-process **UNIX CLI bridge & composable pipeline** connecting 3D software (Rhino / `.3dm`, Blender, SketchUp / `.skp`, Python/CadQuery, OBJ/STL/GLB/IFC) and engineering/compliance filters with **Autodesk Revit**.

Part of the **`{arch++}`** ecosystem ([archplusplus.com/bimmux](https://archplusplus.com/bimmux/)).

---

## Quick Install (Windows x64 — 1 Command)

No Rust, `.NET SDK`, or `git` required. Run in PowerShell:

```powershell
irm https://raw.githubusercontent.com/mytischi/bimmux/main/install.ps1 | iex
```

What this installs automatically (no administrator rights needed):
- **`bimmux.exe`** (Rust Core CLI, `bimmux clash` 3D engine, `bimmux export` batch exporter) → `%LOCALAPPDATA%\bimmux\bin` (added to User `PATH`).
- **`Bimmux.RevitDaemon.dll`** + `.addin` manifest for detected **Revit 2024** (`net48`) and **Revit 2025–2026** (`net8.0-windows`).
- **`bimmux_bridge.rb`** auto-starting live Ruby daemon for detected **SketchUp 2021–2026**.
- **Python adapters, filters, Micro-UI & MCP shims** (`bimmux-rhino`, `bimmux-blender`, `bimmux-sketchup`, `bimmux-import`, `bimmux-struct`, `bimmux-insolation`, `bimmux-agr`, `bimmux-report`, `bimmux-audit`, `bimmux-inspect`, `bimmux-ui`, `bimmux-mcp`) when Python 3 is installed.
- **AI Agent Skill (`SKILL.md`)** → `%USERPROFILE%\.agents\skills\bimmux\SKILL.md`.

> Optional Python extras (only needed for specific adapters/filters):
> ```powershell
> pip install pyyaml jsonschema rhino3dm ifcopenshell shapely trimesh matplotlib
> ```
> **Updating an existing installation (1 command):**
> ```powershell
> bimmux update              # downloads latest release, verifies SHA-256, hot-swaps bimmux.exe + plugins
> bimmux update --check      # check for updates only (also cached 24h in `bimmux doctor`)
> bimmux update --from bimmux-windows-x64.zip  # offline / air-gapped office upgrade
> ```
> If Autodesk Revit is open during an update, the new `Bimmux.RevitDaemon.dll` is automatically staged (`.pending`) and activated the next time `bimmux up`, `bimmux doctor`, or `bimmux update --apply-pending` runs after Revit closes.
>
> To uninstall cleanly: `powershell -File "$env:LOCALAPPDATA\bimmux\app\uninstall.ps1"`.
> Offline ZIP bundles are also available on [GitHub Releases](https://github.com/mytischi/bimmux/releases/latest).

---

## Philosophy

```text
  [Rhino .3dm / Live] ──┐   ┌─► [bimmux-struct (FEA)]    ─┐   ┌─► [bimmux CLI (Rust)]
  [Blender / Python]  ──┼─► │   [bimmux-insolation]       ├─► │     doctor / up / pull / plan / apply
  [Ephemeral Micro-UI]──┘   └─► [bimmux-agr / clash]      ─┘   └─► [C# Revit Daemon (net48 + net8.0)]
                        Scene/BIM IR (JSON / NDJSON + out-of-band .3dm/.sat/.mesh)
```

- **UNIX composability:** Small single-purpose tools reading/writing neutral **Scene/BIM IR** via `stdin`/`stdout` or files.
- **Crash isolation & zero-click recovery:** Revit and 3D tools never share a process; the thin C# Revit Daemon auto-starts with Revit (`OnStartup` / `ApplicationInitialized`) and serves local Named Pipe JSON-RPC.
- **Idempotency (`pull` / `plan` / `apply`):** Stable `sync_key` ↔ Revit `UniqueId` tracking inside `ExtensibleStorage`.
- **Agent-first, no visual node graphs:** Logic lives in code/CLI; when manual tweaking is needed, an agent spins up a lightweight ephemeral web UI driving the same CLI.

---

## Directory Layout

```text
bimmux/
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
├── ui/                                # Ephemeral Micro-UI generator replacing Grasshopper manual sliders (bimmux-ui)
│   ├── bimmux_ui.py
│   ├── examples/                      # pavilion_params.schema.json + pavilion_gen.py
│   └── install.ps1
├── mcp/                               # Optional zero-dep 4-tool stdio MCP facade (bimmux-mcp)
│   ├── bimmux_mcp.py
│   └── install.ps1
├── schema/
│   ├── scene-ir.v0.1.json         # JSON Schema (Draft 2020-12) for Scene/BIM IR v0.1
│   ├── unix-contract.md           # Stream protocol, exit codes, sync_key/hash, RPC framing
│   ├── rir-command-matrix.md      # Reference matrix from mcneel/rhino.inside-revit -> bimmux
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
│   ├── live_inspect_smoke.py          # 5-step E2E test: bimmux-audit + bimmux-inspect (6-view SoM) + live Revit capture
│   ├── live_arc36_smoke.py            # 7-step E2E test: rhinocode.exe, --doc/guard, Wall Profile, Toposolid, CurtainGrid, .rfa, inserts/links
│   ├── live_export_smoke.py           # 5-step E2E test: ProSheets-class batch PDF/DWG/PNG/ZIP export under READ-ONLY guard
│   ├── live_observability_smoke.py    # 5-step E2E test: preflight SHORT_CURVE/UNCLOSED_LOOP, DOC_MISMATCH/READ_ONLY_GUARD, MISSING_TYPE/LEVEL available[], events.jsonl & bimmux logs
│   ├── live_multi3d_smoke.py          # 7-step E2E test: bimmux-py, build123d OCCT, Blender 5.x roundtrip, OBJ, binary STL, GLB, IFC4
│   ├── live_dx_smoke.py               # 3-step E2E test: SKILL.md, bimmux-ui (HTTP + live Revit apply/capture), bimmux-mcp (stdio JSON-RPC)
│   ├── live_clash_smoke.py            # 5-step E2E test: Rust parry3d-f64/rstar/rayon clash (IR, IFC4 IfcGuid, YAML matrix, live Revit read-only + BCF 2.1 PNG)
│   └── live_sketchup_smoke.py         # 5-step E2E test: Headless .skp (SketchUpAPI.dll) + Live SketchUp 2026 Ruby bridge <-> Revit 2024 + Rust clash
├── cli/                               # Rust Core CLI (bimmux.exe — targets/doctor/up/guard/doc/pull/plan/apply/capture/export/clash/logs/watch/update)
│   ├── Cargo.toml
│   └── src/                           # main.rs, update.rs, clash.rs, bcf.rs, errors.rs, logs.rs, ir.rs, pipe.rs, export.rs, launch.rs
├── adapters/
│   ├── rhino/                         # Headless rhino3dm + mapping.yaml + zero-click rhinocode.exe Live Rhino 8/9 (bimmux-rhino)
│   │   ├── bimmux_rhino.py
│   │   ├── mapping.example.yaml
│   │   └── install.ps1
│   ├── py/                            # Python / CadQuery / build123d / trimesh parametric SDK (bimmux_py)
│   │   ├── bimmux_py/
│   │   ├── examples/parametric_pavilion.py
│   │   └── install.ps1
│   ├── blender/                       # Headless Blender 4.x/5.x roundtrip adapter (bimmux-blender read/write/status)
│   │   ├── bimmux_blender.py
│   │   ├── blender_worker.py
│   │   └── install.ps1
│   ├── sketchup/                      # Headless .skp (SketchUpAPI.dll C SDK) & Live SketchUp 2021-2026 Ruby bridge (bimmux-sketchup)
│   │   ├── skp_capi.py
│   │   ├── bimmux_sketchup.py
│   │   ├── ruby_bridge/
│   │   └── install.ps1
│   └── mesh/                          # Universal OBJ / STL (bin+ASCII) / GLB / glTF 2.0 / IFC (ifcopenshell) producer (bimmux-import)
│       ├── bimmux_import.py
│       └── install.ps1
├── filters/                           # Composable UNIX analysis, self-check & presentation filters (stdin -> stdout Scene IR)
│   ├── bimmux_struct.py              # OpenSeesPy 3D FEA pre-check (deflections, utilization, deformed 3D curve)
│   ├── bimmux_insolation.py          # 3D solar ray-casting insolation / SanPiN 1.2.3685-21 + 3D sun arc & rays
│   ├── bimmux_agr.py                 # Moscow AGR / RUS_* / MSSK parameter readiness filter
│   ├── bimmux_report.py              # Presentation exporter: 16:9 PNG (300 DPI), vector SVG, split assets & HTML (--passthrough)
│   ├── bimmux_audit.py               # Deterministic 3D spatial/topology audit ('calipers' + --prev geometric diff)
│   ├── bimmux_inspect.py             # VLM 6-view Set-of-Mark ([1]..[N]) PNG + visual Before/After --diff + JSON manifest
│   └── install.ps1
└── revit-daemon/                      # Multi-target C# Revit add-in (Revit 2024 net48 + Revit 2026 net8.0)
    ├── Bimmux.RevitDaemon.csproj
    ├── BimmuxError.cs            # Agent-actionable exception classifier (code/retryable/hint/context.available)
    ├── BatchExporter.cs           # ProSheets-class batch PDF/DWG/PNG/CSV/IFC/NWC exporter + SHA-256 manifest + ZIP
    ├── ClashGeometryExtractor.cs  # Read-only world-space triangulated mesh + IfcGuid + RevitLinkInstance + JoinGeometry streaming extractor
    ├── GuardPolicy.cs             # --doc mismatch & persistent read-only protection (%LOCALAPPDATA%\bimmux\guards.json)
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

### 3. Build & Install Rust CLI (`bimmux.exe`)
```powershell
cargo build --manifest-path cli/Cargo.toml --release
Copy-Item -Force cli/target/release/bimmux.exe "$env:USERPROFILE\.cargo\bin\bimmux.exe"
```

### 4. Common CLI Workflows
```powershell
bimmux doctor
bimmux targets
bimmux up --revit 2024
bimmux guard lock --doc-pattern "PROD_*"   # Protect production models from accidental writes
bimmux --target 2024 --doc MyModel pull --catalog
Get-Content schema/examples/simple-box.ir.json -Raw | bimmux --target 2024 --doc MyModel plan - --fallback-types
Get-Content schema/examples/simple-box.ir.json -Raw | bimmux --target 2024 --doc MyModel apply - --fallback-types --prune
bimmux --target 2024 pull --tracked-only --include-inserts --include-links --out pulled.ir.json
bimmux-rhino live status                   # Zero-click Rhino 8/9 discovery via official rhinocode.exe
```

### 5. Agent 3D Self-Verification Loop (`bimmux-audit` + `bimmux-inspect` + `bimmux capture`)
```powershell
# 1. Deterministic 3D calipers + 6-view Set-of-Mark visual diff before applying to Revit
bimmux-rhino read concept.3dm --map mapping.yaml `
  | bimmux-audit - --prev prev.ir.json --report audit.json --fail-on fail `
  | bimmux-inspect - --diff prev.ir.json --out inspect_6view.png --manifest inspect.json --passthrough `
  | bimmux --target 2024 apply - --fallback-types

# 2. Fast native Revit 3D screenshot (auto View3D + SectionBox around tracked elements)
bimmux --target 2024 capture --out revit_3d.png --view iso3d --width 1600
```

### 6. Batch Documentation Export (`bimmux export` — ProSheets-Class, Read-Only Safe)
```powershell
# Inspect View/Sheet Sets, DWG Setups, TitleBlock paper sizes, and printable views
bimmux --target 2024 export --list

# Dry-run preview from YAML profile (resolves naming, folders, collisions — writes 0 files)
bimmux --target 2024 --doc TowerA export --profile schema/examples/export-profile.example.yaml --plan

# Full release batch (PDF separate + combined album, DWG w/ auto .pcp cleanup, PNG/IFC/NWC, manifest + ZIP)
bimmux --target 2024 --doc TowerA export --profile export.yaml

# One-liner without YAML
bimmux --target 2024 export --kind sheets --where "Sheet Number~АР-*" --formats pdf,dwg --combine --zip --out D:\OUT\AR
```

### 7. Audit Logs & Structured Error Diagnostics (`bimmux logs`)
```powershell
# Recent structured RPC + CLI events (%LOCALAPPDATA%\bimmux\events.jsonl, 5 MB x 3 rotation)
bimmux logs --tail 25
bimmux logs --errors --since 1h --json
bimmux logs --method apply --tail 10
bimmux logs --daemon --tail 30              # Inspect raw Revit daemon.log
```

### 8. Multi-3D Producers (`bimmux-py`, `bimmux-blender`, `bimmux-sketchup`, `bimmux-import`)
```powershell
# Python parametric SDK (or build123d / CadQuery / trimesh via Scene.add_cad())
python adapters/py/examples/parametric_pavilion.py | bimmux --target 2024 apply - --fallback-types

# Headless Blender 4.x/5.x roundtrip
bimmux --target 2024 pull --tracked-only | bimmux-blender write - --out context.blend
bimmux-blender read concept.blend --level "Level 1" | bimmux --target 2024 apply - --fallback-types

# Headless SketchUp (.skp via SketchUpAPI.dll, 0 GUI) & Live SketchUp 2021-2026 Ruby bridge
bimmux-sketchup inspect concept.skp
bimmux-sketchup read concept.skp --map mapping.yaml | bimmux --target 2024 apply - --fallback-types
bimmux --target 2024 pull --tracked-only | bimmux-sketchup write - --out context.skp
bimmux-sketchup up --file concept.skp
bimmux --target 2024 pull --tracked-only | bimmux-sketchup live push - --zoom
bimmux-sketchup live pull | bimmux --target 2024 apply - --fallback-types

# Universal OBJ / STL / GLB / glTF / IFC import
bimmux-import inspect site_model.ifc
bimmux-import read site_model.ifc | bimmux --target 2024 apply - --fallback-types
bimmux-import read furniture.glb --category OST_Furniture | bimmux --target 2024 apply -
```

### 9. Ephemeral Micro-UI (`bimmux-ui`) & Thin MCP Facade (`bimmux-mcp`)
```powershell
# Launch an ephemeral local slider UI driving a parametric script + live Revit 2024
bimmux-ui --schema ui/examples/pavilion_params.schema.json `
  --cmd "python ui/examples/pavilion_gen.py --params {params_file}" `
  --revit-target 2024 --doc MyModel --audit --out pavilion.params.json

# One-command install of the entire bimmux suite (CLI, Daemon, adapters, filters, UI, MCP, SKILL)
powershell -NoProfile -ExecutionPolicy Bypass -File install-all.ps1
```

### 10. Multithreaded Rust 3D Clash Detection (`bimmux clash` — `parry3d-f64` + `rstar` + `rayon` + BCF 2.1)
```powershell
# Live Revit + linked models (read-only safe under bimmux guard lock!) -> BCF 2.1 + interactive HTML
bimmux --target 2024 --doc TowerA clash --revit --matrix schema/examples/clash-matrix.example.yaml --bcf clashes.bcfzip --html clashes.html

# Live Revit with auto 3D SectionBox PNG snapshots embedded straight inside BCF 2.1
bimmux --target 2024 --doc MyModel clash --revit --capture-dir clash_snaps --bcf clashes.bcfzip --html clashes.html --csv clashes.csv

# Cross-model offline IFC4 / Scene IR check (CI gate with exit code 2 on clashes)
bimmux-import read AR.ifc --out ar.ir.json
bimmux-import read KR.ifc --out kr.ir.json
bimmux clash --set-a ar.ir.json --set-b kr.ir.json --clearance-mm 50 --bcf ar_vs_kr.bcfzip --fail-on-clash
```

### 11. Run Live E2E Smoke Tests
```powershell
python tests/live_revit_smoke.py 2024
python tests/live_inspect_smoke.py --out-dir "$env:TEMP\bimmux_inspect_check" --revit-target 2024
python tests/live_export_smoke.py --out-dir "$env:TEMP\bimmux_export_check" --revit-target 2024
python tests/live_observability_smoke.py --revit-target 2024 --doc bimmux_e2e_test
python tests/live_multi3d_smoke.py --revit-target 2024 --doc bimmux_e2e_test
python tests/live_dx_smoke.py --revit-target 2024 --doc bimmux_e2e_test
python tests/live_clash_smoke.py --revit-target 2024 --doc bimmux_e2e_test
python tests/live_sketchup_smoke.py --revit-target 2024 --doc bimmux_e2e_test
```
