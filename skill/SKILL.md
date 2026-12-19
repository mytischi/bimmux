---
name: bimmux
description: >-
  Work with Autodesk Revit, Rhino 8/9, Blender, SketchUp 2021-2026, Python/build123d/CadQuery,
  OBJ/STL/GLB/IFC, structural FEA, solar insolation, AGR compliance, 3D visual self-verification,
  multithreaded Rust 3D clash detection (BCF 2.1/HTML/CSV), ProSheets-class batch export (PDF/DWG/IFC/NWC/PNG/CSV),
  and ephemeral parametric micro-UIs via the `bimmux` UNIX CLI pipeline. Always use when syncing
  3D geometry to/from Revit, running parametric BIM workflows without Grasshopper, checking 3D
  clashes on Revit/IFC/IR models, verifying 3D architectural geometry before apply, batch-exporting
  Revit sheets/views, or spinning up a quick slider UI for manual architectural tuning.
---

# `bimmux` — Agent-First UNIX BIM Pipeline Skill

`bimmux` connects 3D tools, engineering filters, and Autodesk Revit through composable UNIX CLIs and a neutral **Scene/BIM IR v0.1 / v0.2** JSON stream (v0.2 adds native MEP primitives & connectors; shared offline geometry defaults live in `schema/geometry-defaults.json`). Heavy geometry stays out-of-band on disk (`.3dm`, `.blend`, `.ifc`, `.obj`, `.stl`, `.glb`) — **never paste large vertex arrays into LLM messages**.

---

## 1. Golden Safety & Startup Rules (ALWAYS FIRST)

1. **Discover targets before touching Revit:**
   ```powershell
   bimmux targets --json
   bimmux doctor --json
   ```
   - If no target is running, start Revit interactively (never via `Start-Process`):
     ```powershell
     bimmux up --revit 2024 --file "path\to\model.rvt" --json
     ```
   - **Always pass `--target <year|pid>` and `--doc <substring>`** on every mutating call. If >1 Revit runs without `--target`, CLI safely rejects with `AMBIGUOUS_TARGET` and lists all live PIDs.
2. **Protect production models with read-only guards:**
   ```powershell
   bimmux guard lock --doc-pattern "PROD_*"
   bimmux guard status
   ```
   Locked models reject `apply`/`doc save` with `READ_ONLY_GUARD`, while allowing `pull`, `plan`, read-only `capture`, `export`, and `clash --revit`.
3. **PowerShell 5.1 pitfall:** Never use `>` to save IR JSON (writes UTF-16LE). Always pass `--out file.ir.json` or pipe `|`.

---

## 2. Core Workflow: `pull -> generate/edit -> audit -> plan -> apply -> capture`

### Step A — Inspect the Revit Project Catalog (Real Levels & Types)
```powershell
bimmux --target 2024 --doc MyModel pull --catalog --out catalog.json
bimmux --target 2024 --doc MyModel pull --categories MEP --out mep.ir.json  # pull pipes, ducts, trays, conduits, equipment
```
Always use real level and type names from `catalog.json` (or pass `--fallback-types` during concept massing).

### Step B — Produce Scene/BIM IR v0.1 / v0.2 from Any 3D Source
Follow the **Universal BIM-Ready CAD Modeling Contract** in [`docs/agent-cad-guideline.md`](../docs/agent-cad-guideline.md) across Rhino, Blender, SketchUp, CadQuery, and `bimmux_py` (closed loops/solids, shared datum levels, flush joints, real catalog thicknesses, zero micro-segments or overlaps).

| Source | Command | Notes |
| --- | --- | --- |
| **Python / `build123d` / `CadQuery`** | `python gen.py \| bimmux ...` | `from bimmux_py import Scene, rect_loop`; use `Scene.add_cad()` for OCCT/trimesh solids and `Scene.add_pipe()` / `add_duct()` / `add_cable_tray()` / `add_conduit()` / `add_mep_equipment()` / `route_mep_path()` for IR v0.2 MEP (auto-upgrades `schema_version` to `"0.2"`). |
| **Rhino `.3dm` (headless)** | `bimmux-rhino read model.3dm --map mapping.yaml` | No Rhino GUI required (`rhino3dm`). Auto-generate mapping via `bimmux-rhino init-map`. |
| **Live Rhino 8/9 (zero-click)** | `bimmux-rhino live pull --map mapping.yaml` | Uses official `rhinocode.exe` CLI (no plugins). Reverse push: `bimmux-rhino live push in.ir.json`. |
| **Blender 4.x/5.x (headless)** | `bimmux-blender read model.blend --level "Level 1"` | Reverse Revit context: `bimmux pull \| bimmux-blender write - --out ctx.blend`. |
| **SketchUp (`.skp` headless & live)** | `bimmux-sketchup read model.skp` / `live pull` | Headless via `SketchUpAPI.dll` (0 GUI) or live TCP Ruby bridge (`live push --zoom`, `live capture --iso`). |
| **OBJ / STL / GLB / IFC** | `bimmux-import read file.ifc` | Use `bimmux-import inspect <file>` first to see classes/bbox without bloating context. |

### Step C — Two-Loop Agent Verification Workflow BEFORE `apply`

#### Loop 1 — Instant Incremental Spawn Guardrail (`< 5 ms`)
Validate every newly generated element immediately against a frozen base IR model and Revit catalog so bad geometry fails fast and rolls back before polluting the scene:
```python
from bimmux_py import Scene, GuardrailError

s = Scene(
    "floor-02",
    units="mm",
    guardrail=True,
    base_scene="frozen.ir.json",
    catalog="catalog.json",
    strict_guardrail=True,
)
# Automatically blocks SHORT_SEGMENT (<5mm), UNCLOSED_LOOP, DUPLICATE_OVERLAP, and CLASH_3D (>15mm),
# warns on FLOATING_ELEMENT, rolls back rejected elements, and excludes valid construction joints
# (wall L/T-joints, beam end-bearings, hosted inserts, flush Z contacts, and MEP elbows/tees/nozzles).
# Shared geometry fallbacks & thresholds come from schema/geometry-defaults.json (load_geometry_defaults()).

# Obstacle-aware MEP routing (auto-drops under hanging beams / jogs laterally around columns):
s.route_mep_path("mep/duct/supply", [(1000, 2000, 3150), (9000, 2000, 3150)], kind="duct", level="Level 1")
```
For exact Rust triangle-mesh incremental verification of a generated patch against a frozen base model:
```powershell
python gen_patch.py | bimmux clash --base frozen.ir.json --incremental - --catalog catalog.json --fail-on-clash --json
```
*(Smart construction joint exclusions are on by default; pass `--no-joint-exclusions` to inspect every geometric contact.)*

#### Loop 2 — Floor/Section Stage Gate (Before `bimmux apply`)
```powershell
python gen.py `
  | bimmux-audit - --profile bim-ready --prev prev.ir.json --report audit.json --fail-on fail `
  | bimmux-inspect - --diff prev.ir.json --out inspect_6view.png --manifest inspect.json --passthrough `
  | bimmux --target 2024 --doc MyModel plan - --fallback-types --json
bimmux clash out.ir.json --catalog catalog.json --fail-on-clash --json
```
- `bimmux-audit --profile bim-ready` catches `FLOATING_ELEMENT`, `Z_GAP_TO_SLAB`, `WALL_CORNER_GAP`, `DUPLICATE_OVERLAP`, `CLASH_3D`, `CLEAR_HEIGHT` deterministically (`exit 2` on fail).
- `bimmux clash --fail-on-clash` verifies zero hard 3D clashes across the complete floor/section.
- `bimmux-inspect` renders a 6-view Set-of-Mark (`[1]..[N]`) PNG + Before/After `--diff` so you can visually verify geometry with 1 image read before `bimmux apply`.

### Step D — Optional Engineering & Compliance Filters (Composable Pipes)
```powershell
bimmux-rhino read concept.3dm --map mapping.yaml `
  | bimmux-struct - --live-load 2.0 `
  | bimmux-insolation - --lat 55.75 --date 2026-04-22 `
  | bimmux-agr - --strict `
  | bimmux-report - --png board.png --svg board.svg --passthrough `
  | bimmux --target 2024 --doc MyModel apply - --fallback-types --colors --prune --json
```

### Step E — Native Revit 3D Verification Screenshot
```powershell
bimmux --target 2024 --doc MyModel capture --out revit_3d.png --view iso3d --width 1600
```
Pass `--sync-keys key1,key2` to frame a tight `SectionBox` around just-modified elements.

---

## 3. Multithreaded Rust 3D Clash Detection (`bimmux clash`)

Exact triangle-mesh clash engine (`parry3d-f64` + `rstar` + `rayon`) detecting **Hard** (penetration > `tolerance_mm`, flush contacts ignored), **Containment** (3-ray parity), **Clearance**, and **Duplicate** clashes with 3D spatial clustering (`CL-001`..), automatic exclusion of Revit `JoinGeometry`/`HostId` pairs, and standard **BCF 2.1 (`.bcfzip`)** / **HTML** / **CSV** export:

```powershell
# Live Revit + linked models (100% read-only safe under bimmux guard lock!)
bimmux --target 2024 --doc MyModel clash --revit --matrix schema/examples/clash-matrix.example.yaml --bcf clashes.bcfzip --html clashes.html --json

# Live Revit with native 3D SectionBox PNG snapshots embedded into BCF 2.1 (requires unlocked doc)
bimmux --target 2024 --doc MyModel clash --revit --capture-dir snaps --bcf clashes.bcfzip --json

# Offline cross-model IR / IFC4 clash gate (exits 2 if any clash found)
bimmux clash --set-a ar.ir.json --set-b kr.ir.json --clearance-mm 50 --bcf ar_vs_kr.bcfzip --fail-on-clash --json

# Fast incremental clash check of a patch stream against a frozen base IR (excludes valid joints unless --no-joint-exclusions)
python gen_patch.py | bimmux clash --base frozen.ir.json --incremental - --fail-on-clash --json

# UNIX filter pipeline: annotate colliding elements with RGB + write_parameters, emit BCF, and pass IR through to apply
python gen_mep.py | bimmux clash --filter --bcf out.bcf | bimmux --target 2024 --doc MyModel apply --colors -
```

---

## 4. Batch Export & `bimplot` Interop (Read-Only Safe)

```powershell
bimmux --target 2024 --doc MyModel export --list --json
bimmux --target 2024 --doc MyModel export --profile export.yaml --plan --json
bimmux --target 2024 --doc MyModel export --profile export.yaml --json
```
Supports `pdf` (separate + `--combine` / `--combine-by`), `dwg` (auto `.pcp` cleanup), `png`/`jpg`/`tiff`, `csv` schedules, `ifc` (`IFC4`/`IFC2x3`), `nwc`, SHA-256 `release_manifest.json`, and `--zip`. Works even under `bimmux guard lock`.
For desktop GUI export or Excel-free native `XLSX`/`MD` schedules, share presets conforming to `schema/export-preset.v0.1.json` (e.g. `export-preset.v1.yaml` in `%LOCALAPPDATA%\bimmux\presets\` or `<project>\.bimplot\presets\`) — `bimmux export` and `bimplot` interoperate cleanly over the same schema and Named Pipe.

---

## 5. MCP Wrapper (`bimmux-mcp`)

For MCP-only hosts without shell access, run the thin stdio MCP server `bimmux-mcp`, which exposes 4 compact tools without pushing raw geometry arrays through LLM context:
- `bimmux_status` — `bimmux doctor` + recent error logs (`bimmux logs --errors`) in one call
- `bimmux_sync` — `bimmux plan` / `bimmux apply` from an on-disk IR file (`ir_path`) or direct producer command (`producer_cmd`, executed with `shell=False`, no shell operators)
- `bimmux_inspect` — `bimmux-audit`, 6-view Set-of-Mark `bimmux-inspect`, or native Revit `bimmux capture`
- `bimmux_export` — read-only-safe batch `bimmux export` (`list`, `plan`, `run`)

For other operations (`pull`, `clash`, `guard`, `up`, or shell pipelines), prefer direct CLI pipes whenever shell execution is available.

---

## 6. Interactive WebGL 3D Viewer (`bimmux-view`) & Ephemeral Micro-UI (`bimmux-ui`)

### `bimmux-view` — Interactive WebGL 3D Viewer & 3D Diff
Inspect any Scene/BIM IR v0.1/v0.2 stream interactively in the browser (orbit/pan/zoom, section clipping, clash & MEP visualization, 3D diff) or export a single-file offline HTML snapshot:

```powershell
# Live pipe review (inspect clash-annotated IR straight from stdin)
python gen.py | bimmux clash --base frame.ir.json --filter - | bimmux-view -

# Visual 3D diff before apply (added / modified / removed elements)
bimmux-view curr.ir.json --compare prev.ir.json

# Standalone offline HTML snapshot for sharing (zero external server required)
bimmux-view model.ir.json --out preview.html --no-browser

# Live file watching during agent iterations + optional team LAN preview
bimmux-view model.ir.json --watch
bimmux-view model.ir.json --watch --allow-lan
```

### `bimmux-ui` — Ephemeral Micro-UI (When the Architect Wants Manual Sliders)

Instead of building a fragile Grasshopper graph, spin up a task-specific local slider UI that drives your exact parametric Python script + `bimmux plan`/`apply`/`capture`, then commits the final `params.json` to Git:

```powershell
bimmux-ui --schema params.schema.json `
  --cmd "python gen.py --params {params_file}" `
  --revit-target 2024 --doc MyModel `
  --apply-args "--fallback-types --prune" `
  --out params.saved.json
```
The user adjusts sliders in the browser with an embedded interactive WebGL 3D viewport (plus Wireframe fallback, full-screen `Open 3D`, one-click standalone `Export HTML`, Plan XY, audit badges, and live Revit `Plan`/`Apply`/`3D Capture`), and saves `params.saved.json` when happy.

---

## 7. Self-Recovery Error Loop & Audit Logs

Every CLI failure (`--json`) emits a structured envelope:
```json
{
  "ok": false,
  "exit_code": 4,
  "req_id": "cli-12345-1797250000000",
  "error": {
    "code": "MISSING_TYPE",
    "message": "WallType 'Wall_300' not found.",
    "retryable": false,
    "hint": "Pass --fallback-types or choose from context.available[].",
    "context": { "available": ["Generic - 200mm", "..."] }
  }
}
```

| Exit Code | Meaning | Agent Recovery |
| --- | --- | --- |
| `0` | Success | Continue |
| `2` | Client pre-flight error (`SHORT_CURVE`, `UNCLOSED_LOOP`, `AMBIGUOUS_TARGET`, `INVALID_GEOMETRY`), `audit --fail-on`, or `clash --fail-on-clash` | Fix exact JSONPath `error.context.path`, add `--target`, or resolve reported clash IDs — do NOT retry blindly |
| `3` | `DAEMON_UNREACHABLE` / `REVIT_UI_TIMEOUT` (`retryable: true`) | Run `bimmux up` or dismiss blocking Revit modal dialog, then retry |
| `4` | `DOC_MISMATCH`, `READ_ONLY_GUARD`, `MISSING_LEVEL`, `MISSING_TYPE`, `MAX_PATH_EXCEEDED` | Follow `error.hint` verbatim (e.g. pick from `context.available[]`, shorten path, or unlock guard) |
| `5` | Partial `apply` | Inspect `result.results[]` items where `action == "failed"` — each carries `error_code`, `hint`, and `context.available[]` |

Investigate history across CLI + Revit Daemon in one command:
```powershell
bimmux logs --errors --since 1h --json
bimmux logs --method apply --tail 10 --json
bimmux logs --daemon --tail 30
```

---

## 8. Updating `bimmux`

```powershell
bimmux update --check --json      # check GitHub Releases for a newer version
bimmux update --json              # self-update CLI, Revit/SketchUp plugins, Python shims & SKILL.md (SHA-256 verified)
bimmux update --apply-pending     # activate staged Revit daemon DLLs after closing Revit
```
`bimmux doctor` also performs a non-intrusive 24h-cached version check (disable via `BIMMUX_NO_UPDATE_CHECK=1`).
