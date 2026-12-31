# Installation details and commands

The full list of options is in `bimmux --help` and `bimmux <command> --help`.

## Installation

What gets installed (no administrator rights needed):
- **`bimmux.exe`** (Rust Core CLI: Revit sync, `bimmux ping`, `bimmux info`, `bimmux clash`, `bimmux audit`, `bimmux verify`, `bimmux compare`, `bimmux zones`, `bimmux render`, `bimmux cockpit`, `bimmux pack-scene`, `bimmux metrics`, `bimmux map`, `bimmux export`, `bimmux mcp`, `bimmux update` + git-style `bimmux-<tool>` plugin dispatch) → `%LOCALAPPDATA%\bimmux\bin` (added to User `PATH`).
- **Native Rust plugins:** **`bimmux-bimcraft.exe`** (`.bimc` ↔ IR v0.3/v0.4) and **`bimmux-import.exe`** (OBJ/STL/GLB/glTF + pure-Rust IFC2x3/IFC4/IFC4X3 via `ifc-lite`).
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

## Common Workflows

### 1. Discovery, Guards, Idempotent Sync & Verification
```powershell
bimmux doctor
bimmux targets
bimmux up --revit 2026
bimmux --target 2026 ping --json
bimmux --target 2026 info --json
bimmux guard lock --doc-pattern "PROD_*"
bimmux --target 2026 --doc MyModel pull --catalog --out catalog.json
bimmux --target 2026 --doc MyModel pull --drawings --out model_drawings.ir.json
bimmux --target 2026 --doc MyModel plan model.ir.json --fallback-types --families existing
bimmux --target 2026 --doc MyModel apply model.ir.json --fallback-types --families existing --prune
bimmux --target 2026 --doc MyModel apply model.ir.json --shared-params shared_params.txt
bimmux --target 2026 --doc MyModel apply model.ir.json --only "wall_*" --batch-seconds 30
bimmux --target 2026 --doc MyModel apply model.ir.json --allow-lossy
bimmux --target 2026 --doc MyModel apply model.ir.json --keep-going
bimmux --target 2026 --doc MyModel plan model.ir.json --baseline baseline.ir.json --keep-existing-levels
bimmux --target 2026 --doc MyModel apply model.ir.json --baseline baseline.ir.json --keep-existing-levels --delete-keys wall/old_1
bimmux --target 2026 --doc MyModel verify model.ir.json --json
bimmux --target 2026 --doc MyModel verify --drawings --json
bimmux --target 2026 --doc MyModel verify --drawings model_drawings.ir.json --json
```
`bimmux ping` checks daemon liveness on a background thread without touching the Revit UI thread; `bimmux info` queries live open documents, active view, read-only guard state, and Project Base Point.

Live Revit 2D drawing QA (`bimmux verify --drawings`): read-only safe under `bimmux guard lock`, invokes the live Revit `drawing_qa` RPC (rules **R1–R8**) to check viewport bounds and overlap on sheets (`R1`), viewport title label bounds and overlap (`R2`), uncropped placed plan views (`R3`), 2D annotation collisions (`R4`), openings clipped by view crops (`R5`), tracked tag text drift (`R6`, also using IR `measured_text` when an IR file is passed), door swing hinge extraction (`R7`, using `--origin` or IR `coord_system.origin`), and callout head overlaps with walls/annotations (`R8`). Exits with code `2` whenever `errors > 0` or `passed` is `false`. Can run standalone without an IR file (`bimmux verify --drawings`) or combined with 3D geometry verification (`bimmux verify --drawings model_drawings.ir.json`).

#### Protecting a model from writes

Two independent locks reject writes with `READ_ONLY_GUARD` (exit code 4):
- `bimmux guard lock` locks documents, Revit processes or versions on this computer.
- `target.mode` in a project's `.bimmux/project.yaml` locks the whole workspace. When the file has a `target:` section, only `mode: writable` allows `apply`, `watch --apply`, `doc save` and MCP `bimmux_sync` apply. `bimmux project init` and Cockpit's "Save project.yaml" write `read_only`, so switch it once you want to send that project to Revit:

```yaml
target:
  mode: writable
```

The CLI checks the nearest `project.yaml` above the IR file (for `watch`, above the watched file) and above the current directory, and either one can block. `doc save` and IR piped through stdin have only the current directory. A project without a `target:` section is not restricted, and `plan`, `pull`, `verify`, `capture` and `export` always work.

`plan`, `apply`, and `watch` accept `--shared-params <file.txt>` (or `shared_params` in `.bimmux/project.yaml`) to bind missing parameters from a Revit shared parameter file. On curtain walls, `curtain.mullion_parameters`, `curtain.panel_parameters`, and `curtain.panel_parameters_by_type` (per panel or basic wall type name, overlaying `panel_parameters`) write instance parameters to every mullion and every panel (skipping doors/windows and own IR inserts), and `--shared-params` binds them to curtain wall mullions and panels as well.

Native family protection (`--families`) and lossy gate (`--allow-lossy`):
- `plan` and `apply` accept `--families <existing|new|replace>` (default `existing`):
  - `existing` (default): never overwrites an existing Revit family that lacks `bimmux` ownership provenance — even when the incoming `family_definition` is parametric. Reuses the native family as-is and emits a `NATIVE_FAMILY_GEOMETRY_DIFF` warning with `dx_mm`, `dy_mm`, `dz_mm`, and `origin_delta_mm` when dimensions or origin differ by more than 5 mm. Families owned by `bimmux` update normally, and missing families are created.
  - `new`: refuses to overwrite or reuse an unowned native family that shares the same name and emits `NATIVE_FAMILY_COLLISION`.
  - `replace`: explicit opt-in to replace even unowned existing native families (logged as `NATIVE_FAMILY_REPLACED` in both `plan` and `apply`).
- `plan` prints a `family_actions` table (`reuse_native`, `create_new`, `update_owned`, `replace_native`, `blocked_native`, instance count, and `bbox_diff_mm`) and a `Lossy:` summary line (RPC `lossy_summary`) grouped by reason whenever IR elements carry `lossy` or `extensions.lossy`.
- `apply` refuses **before the first Revit write or transaction** with `REVIT_LOSSY_BLOCKED` (exit code 2) if any targeted create/update element is marked `lossy`, unless `--allow-lossy` is explicitly passed.

Atomic rollback (default) vs partial commits (`--keep-going`):
- By default, `bimmux apply` is strictly atomic: if any element fails during creation/update or at transaction commit, the transaction rolls back completely (exit code `4`) and reports every failed element in `error.context.failed_elements` (`[{ sync_key, kind, code, message }]`) grouped by kind in human output.
- Pass `--keep-going` to commit valid elements while isolating failing elements (via per-element `SubTransaction` rollback and dependency-aware rollback-bisect replay on commit-time failures; dependents of a failed host or level are skipped with `HOST_FAILED`). When any element fails, `apply --keep-going` exits with code `5`, reports `partial_success: true` when at least one element succeeded, and lists every failure in `result.failed_elements`.

Diff-only sync against existing Revit models (`--baseline`, `--delete-keys`) and Copy/Monitor level protection (`--keep-existing-levels`):
- `plan` and `apply` accept `--baseline <file.ir.json>` (typically a prior `bimmux pull` snapshot of the existing Revit model) to match incoming elements by `revit.unique_id`, `revit.element_id`, `sync_key`, then spatial and type signature (within 10 mm) and classify them as `unchanged`, `changed`, `added`, or `removed`:
  - `unchanged` elements are skipped completely during `apply` without touching the Revit element or writing tracking metadata.
  - `changed` elements automatically adopt their matched `revit.unique_id` / `revit.element_id` in place (preserving tags, dimensions, and rooms), mutate only changed fields (fast in-place parameter update when only parameters or workset changed), and never clear omitted or lossy-simplified fields (`curtain.panels`, `curtain.mullion_types`, `parameters`, `workset`).
  - `removed` baseline elements are reported in `plan` (`baseline_diff`) and are never deleted during `apply` unless explicitly authorized by `sync_key` or `unique_id` via repeatable/CSV `--delete-keys <KEY>`.
- Copy/Monitored Revit levels are never moved silently: if an incoming IR `level` differs by more than 0.5 mm from an existing monitored Revit level, `plan` reports `MONITORED_LEVEL_PROTECTED` and `apply` skips moving its elevation.
- Pass `--keep-existing-levels` on `plan` and `apply` to keep all existing Revit level elevations (monitored and unmonitored) untouched and automatically compensate per-level Z deltas (`ir_level_elev_mm - revit_level_elev_mm`) into dependent wall (`base_offset`, `top_offset`), floor/ceiling/roof (`offset`), column (`base_offset`, `top_offset`), and hosted door/window (`sill_height`) offsets.

Checks such as `bimmux clash --filter` attach `annotations[]` to elements:
- `apply` writes `annotations[].write_parameters` into Revit parameters. `--no-annotations` skips them. Use the same option on `plan`, otherwise it reports these values as changes.
- `apply --colors` colors elements in the active view (lines and solid fill) by `annotations[].color_rgb`. If an element has several annotations, the most severe one wins. Halftone, transparency and line weights stay as you set them. The next `apply --colors` in the same view removes colors that are no longer in the IR; with `--only` it touches only the matching elements. Sheets and schedules cannot show colors: `apply` then warns with `VIEW_OVERRIDES_NOT_ALLOWED`.

Parameter values: a bare number uses the document `units` for lengths, m2 for areas, m3 for volumes, and degrees for angles. To be explicit, write `{"value": 50, "unit": "mm"}`. A plain number written as text (`"12.5"`) is accepted. IR files pulled by version 0.8.7 or older hold angle parameters as bare radians, so pull them again before applying.

`pull` always writes `project_info`. Remove it before you apply a pulled IR to another document: it overwrites the project name, number, client, and address there.

Own Revit types & verification: without `--fallback-types`, a named type must exist in the document (otherwise `apply` fails with `MISSING_TYPE`; own types from earlier runs count). With `--fallback-types`, `bimmux` builds an own Revit type instead of borrowing an unrelated shape for columns with known sizes, stairs, toposolids (`thickness_mm` or `system_types[kind=toposolid]` with layers), and straight ramps (`thickness`; ramps with landings stay a shape). Railings build an own Revit type (rails, posts, balusters, and glass panels) when the IR defines `system_types[kind=railing]` or an inline `railing_type`. `bimmux verify` compares the live Revit model against the source IR, including triangulated `toposolid` meshes and typed railing geometry.

### 2. BIMCraft ↔ Revit Parametric Families, Studio Mapping & Live Watch
```powershell
# Generate a company-agnostic family mapping profile from your Revit template or .rfa/.gsm library
bimmux map init --target 2026 --out .bimmux/family-map.yaml
bimmux map init --dir D:\Studio\RevitFamilies --out .bimmux/family-map.yaml

# Audit coverage against live Revit (checks loaded families, parameters & type_policy)
bimmux map check house.bimc --target 2026 --strict

# Convert .bimc -> Scene/BIM IR v0.3/v0.4 (auto-applies .bimmux/family-map.yaml cascade) and apply to Revit
bimmux bimcraft read house.bimc -o house.ir.json
bimmux bimcraft read house.bimc --drawings -o house_drawings.ir.json
bimmux --target 2026 --doc MyModel apply house.ir.json --fallback-types

# Optional: verify conversion geometry against BIMCraft's GLB (requires bimcraft-cli or --verify-glb;
# without a reference GLB the IR file is still written, but the command exits with code 2)
bimmux bimcraft read house.bimc -o house.ir.json --verify

# Live watch: save in BIMCraft -> auto-sync Revit (+ 2D drawings & apply filters) + update live IR for Cockpit
bimmux watch house.bimc --apply --target 2026 --emit-ir live.ir.json --fallback-types
bimmux watch house.bimc --apply --drawings --only "wall/*" --no-annotations --colors --target 2026 --fallback-types

# Pull back from Revit into a BIMCraft .bimc project preserving sync_key & UniqueId
bimmux --target 2026 --doc MyModel pull --origin internal -o pulled.ir.json
bimmux bimcraft write updated.bimc pulled.ir.json --base house.bimc
bimmux bimcraft write updated.bimc pulled.ir.json --no-annotations
```
`bimmux watch` accepts `--drawings` (forwards `--drawings` to `bimmux-bimcraft read` for `.bimc` files), repeatable `--only <mask>`, `--no-annotations`, and `--colors` (with `--apply`), matching `bimmux apply`. The bundled BIMCraft PyAddins (`Sync to Revit - bimmux.py` and `Pull from Revit - bimmux.py`) also expose `drawings`, `no_annotations`, and `colors` options. `bimmux bimcraft write` puts `annotations[].write_parameters` into BIMCraft element parameters; `--no-annotations` skips them. Annotation colors and messages have no place in a `.bimc` file and are reported in one note. BIMCraft has no area element, so IR `area` elements are skipped with a warning.

2D drawings and annotation types (Scene/BIM IR v0.4): pass `--drawings` to `bimmux pull`, `bimmux bimcraft read`, or `bimmux watch` to include top-level `annotation_types[]` (`text`, `line_pattern`, `line_style`, `fill_pattern`, `filled_region`) and `drawings` (views: `floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `drafting`, `sheet`; items: `text_note`, `detail_line`, `filled_region`, `revision_cloud`, `tag`, `spot`, `dimension`, `viewport`, `annotation_symbol`). Drawings are tracked under `<source.id>#drawings`, adopted primary plans are never renamed, re-cropped, or pruned, sheets with untracked viewports or annotations are never pruned, and drawing pruning (`bimmux apply --prune` or `bimmux bimcraft write --prune-drawings`) runs only when `drawings.complete` is `true` and zero drawing items failed.

When running `bimmux bimcraft read --verify` without `--verify-glb`, `bimmux-bimcraft` looks for `bimcraft-cli` in `--bimcraft-cli`, then in the `BIMCRAFT_CLI` environment variable, then on `PATH`. Curtain wall user parameters whose names start with `mullion__`, `panel__`, or `panel__<type>__` are mapped to `curtain.mullion_parameters`, `curtain.panel_parameters`, and `curtain.panel_parameters_by_type` without the prefix, and restored with those prefixes on `bimmux bimcraft write`. BIMCraft allows only letters, digits, `_`, and spaces in a parameter name, so in `<type>` write `plus` for `+`, `minus` for `-`, and `_` for any other character.

### 3. Interactive 3D Cockpit (`bimmux cockpit`) & Headless Agent Render (`bimmux render`)
```powershell
# Open any IR / .bimc / IFC file (or piped stdin) in bimmux-cockpit (reuses running instance)
bimmux cockpit curr.ir.json --watch
python gen.py | bimmux clash --filter - | bimmux cockpit -

# Headless zero-Python PNG render for agents & CI (iso / top / plan / front / back / left / right)
bimmux render curr.ir.json --compare prev.ir.json --clash --view iso --size 1600x1000 --out preview.png

# Deterministic Rust 3D & 2D drawing audit + headless render + Revit screenshot
bimmux-rhino read concept.3dm --map mapping.yaml `
  | bimmux audit - --profile bim-ready --level-tolerance-mm 1000 --prev prev.ir.json --fail-on fail `
  | bimmux --target 2026 apply - --fallback-types
bimmux audit model_drawings.ir.json --report-only --fail-on fail
bimmux --target 2026 capture --out revit_3d.png --view iso3d --width 1600

# Derive IPMS 1 (gross exterior) & IPMS 2 (net interior) storey area zones from walls, slabs, and shafts
bimmux zones derive house.bimc --filter --gross-scheme "IPMS 1 Gross" --net-scheme "IPMS 2 Net" --out house_zones.ir.json

# Compare any two models across .bimc, IFC, GLB/glTF, OBJ/STL, Scene IR, and live Revit
bimmux compare house.bimc model.ifc --shift-tolerance-mm 5 --volume-tolerance-pct 5 --json
bimmux compare model_a.ir.json revit:2026 --doc MyModel --only wall --only window
```
`bimmux compare` auto-detects each side (`.bimc`, `.ifc`, `.glb`/`.gltf`, `.obj`, `.stl`, `.json`/`.ndjson`, `-`, or `revit[:<target>]` with `--doc`/`--source-doc`/`--target-doc`), pairs elements by GUID, `sync_key`, then spatial proximity within `--match-radius-mm` (default `15000`), detects `missing`, `extra`, `shifted`, `volume_changed`, and `class_changed`, and buckets identical shift vectors per kind into concise `shifted_groups`. Filter kinds with repeatable `--only` or `--ignore-kind`. Exits `0` when models match within tolerances and `2` when any difference is found.

`bimmux audit` also detects grouped elevation and host-wall insert anomalies (`ELEMENT_OUTSIDE_LEVEL_BAND`, `ELEMENT_ABOVE_BUILDING`, `INSERT_OUTSIDE_HOST_WALL`, tunable via `--level-tolerance-mm`, default `1000 mm`) and emits structured `elevation_anomalies` in the JSON report (also run automatically on IFC files by `bimmux import inspect <file> [--level-tolerance-mm 1000]`).

When an IR v0.4 file contains `drawings`, `bimmux audit` also runs deterministic pure-geometry 2D drawing layout checks (**B1**, **B2**, **B8**): viewport sheet bounds, missing scale, uncropped placed plans, and pairwise viewport overlap (**B1**); opaque paint-order viewport occlusion (**B2**); and long sheet titles, empty filled-region foreground hatch patterns, and pairwise 2D annotation overlap (**B8**).

`bimmux zones derive` generates closed `kind: "area"` polygons with shaft/void openings (pass `--only-gross`, `--only-net`, or `--above-grade-only` to narrow output, and `--filter` to append zones onto the input IR).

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

Optional `formats.ifc` keys in an export preset:
- `configuration`: path to a JSON setup saved from Revit's IFC export dialog. Relative paths resolve from the preset folder.
- `property_sets`: path to a Revit user-defined property sets text file. Wins over the path inside `configuration`.
- `options`: map of `name: value` pairs passed to `IFCExportOptions.AddOption`. Wins over both `configuration` and `property_sets`.
- `version`: IFC schema version (default `IFC4`). Wins over `configuration` when set.

```yaml
out_dir: "./out"
formats:
  ifc:
    configuration: "./ifc-setup.json"
    property_sets: "./user-psets.txt"
    version: IFC4
    options:
      ExportBaseQuantities: true
```

Missing or unreadable files, or a property sets file with no `PropertySet:` line, fail with exit code 2 before export starts. After export, `bimmux` warns if none of the requested property set names appear in the IFC file. `--plan` prints the resolved configuration and property sets paths.

Revit writes elements of the class `IfcExternalSpatialElement` (site boundaries) to the IFC4 Reference View as `IfcBuildingElementProxy` and skips their property sets. `bimmux export` puts the class and the sets back; all other elements keep exactly the sets of your file.

### 6. MCP Server (`bimmux mcp`)
For hosts without a shell. Exposes 4 compact tools (`bimmux_status`, `bimmux_sync`, `bimmux_inspect`, `bimmux_export`) without pushing raw geometry arrays through LLM context:

- **`bimmux_sync`** runs `plan` or `apply` from an IR or `.bimc` file (`ir_path`, with `drawings: true` to include IR v0.4 drawings from `.bimc`) or a producer command (`producer_cmd`). Supports `only`, `prune`, `fallback_types`, `no_annotations`, `colors`, `batch_seconds`, `timeout_ms`, and `shared_params`:

```json
{ "mode": "apply", "ir_path": "model.ir.json", "target": "2026", "doc": "MyModel", "only": ["wall/*"], "no_annotations": true, "batch_seconds": 30, "timeout_ms": 120000 }
```
`doc` is required for `apply`, `only` works like `--only`, and `target.mode` in `.bimmux/project.yaml` applies as above (with `producer_cmd`, to the server's current directory).

- **`bimmux_inspect`** covers read-only verification and analysis across 10 modes:
  - `audit` (`profile: "standard" | "bim-ready"`, `fail_on`, `prev_ir_path`)
  - `render` (headless PNG with `view`, `section`, `plan_cut`, `crop`, `show_zones`, `clash`, `size`, `theme`, `ortho`)
  - `inspect_6view` and `revit_capture`
  - `pull` (`catalog: true` or out-of-band IR/drawings written to `out_path` with `drawings`, `categories`, `tracked_only`, `include_links`, `quantities`, `origin`)
  - `clash` (offline `ir_path`, `set_a`/`set_b`, incremental `base_ir_path`, live `revit: true`, `gaps`, `bcf_path`/`html_path`/`csv_path`)
  - `verify` (3D geometry verification and/or standalone live `drawing_qa` RPC R1–R8 via `drawings: true`, `origin`, `bbox_tol_mm`, `volume_tol_pct`, `no_materials`, `timeout_ms`)
  - `metrics` (`preset`, `prev_ir_path`, `source_scope`, `only`, `no_keys`, `fail_on`)
  - `zones` (`bimmux zones derive` written out-of-band to `out_path` with `filter`, `gross_scheme`, `net_scheme`, `only_gross`, `only_net`, `above_grade_only`)
  - `guard` (read-only `bimmux guard status`)

### 7. Multi-3D Adapters, Optional IDS 1.0 Check & Logs
```powershell
python adapters/py/examples/parametric_pavilion.py | bimmux --target 2026 apply - --fallback-types
bimmux-blender read concept.blend --level "Level 1" | bimmux --target 2026 apply - --fallback-types
bimmux-sketchup read concept.skp --map mapping.yaml | bimmux --target 2026 apply - --fallback-types
bimmux-import read site_model.ifc | bimmux --target 2026 apply - --fallback-types

# Optional IDS 1.0 check (extras/agr; legacy --rules/--enrich/--stage were removed)
python extras/agr/bimmux_agr.py model.ir.json --ids requirements.ids --report agr_report.json --fail-on fail

bimmux logs --errors --since 1h --json
bimmux logs --daemon --tail 30
```
