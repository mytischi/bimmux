---
name: bimmux
description: >-
  Work with Autodesk Revit 2024-2026, BIMCraft (.bimc), Rhino 8/9, Blender, SketchUp 2021-2026,
  Python/build123d/CadQuery, OBJ/STL/GLB/IFC (pure-Rust via ifc-lite), native 3D self-verification
  (`bimmux audit`, `bimmux render`), multithreaded Rust 3D clash detection (BCF 2.1), interactive
  WebGPU/WebGL 3D Cockpit (`bimmux cockpit`), optional extras (FEA, solar insolation, regional AGR),
  and read-only batch export (PDF/DWG/IFC/NWC/PNG/CSV) via the `bimmux` CLI.
  Always use when syncing 3D geometry or parametric families to/from Revit, checking 3D clashes,
  verifying architectural geometry before apply, or batch-exporting Revit sheets and views.
---

# `bimmux` — BIM CLI Pipeline Skill

`bimmux` connects 3D/BIM tools, analysis filters, and Autodesk Revit through composable CLI tools (following the Unix philosophy) and a neutral **Scene/BIM IR v0.1 / v0.2 / v0.3 / v0.4** JSON stream:
- **v0.1:** architecture & structure primitives (including native `stair`, `ramp`, and `railing` with runs, landings, sloped paths, and stair/ramp-hosted edge railings), grids, levels, rooms, DirectShape.
- **v0.2:** native MEP (`pipe`, `duct`, `cable_tray`, `conduit`, `mep_equipment`) with connectors, auto-fittings, and obstacle-aware `route_mep_path()`.
- **v0.3:** reusable `materials`, compound `system_types`, decoupled `family_definitions` (Tier 1 library bind, Tier 2 native parametric `.rfa` with formulas, Void cuts, conditional visibility, flexing 2D swings & Flex Gate, Stage 3 nested/shared DAG, `<Family Type...>`, `host_face`, 4-point `adaptive`, MEP `connectors`, `provenance` guard) and lossless `UniqueId` round-trip.
- **v0.4:** 2D `drawings` (views: `floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `drafting`, `sheet`; items: `text_note`, `detail_line`, `filled_region`, `revision_cloud`, `tag`, `spot`, `dimension`, `viewport`, `annotation_symbol`) and top-level `annotation_types` (`text`, `line_pattern`, `line_style`, `fill_pattern`, `filled_region`). Opt-in via `bimmux pull --drawings`, `bimmux bimcraft read --drawings`, and `bimmux watch --drawings`; `drawings.complete: true` gates safe drawing pruning (including `bimmux bimcraft write --prune-drawings`).

Heavy geometry stays out-of-band on disk (`.bimc`, `.3dm`, `.blend`, `.ifc`, `.obj`, `.stl`, `.glb`) — **never paste large vertex arrays into LLM messages**.

---

## 1. Golden Safety & Startup Rules (ALWAYS FIRST)

1. **Discover targets before touching Revit:**
   ```powershell
   bimmux targets --json
   bimmux doctor --json
   ```
   - If no target is running, start Revit interactively (never via `Start-Process`):
     ```powershell
     bimmux up --revit 2026 --file "path\to\model.rvt" --json
     ```
   - **Always pass `--target <year|pid>` and `--doc <substring>`** on every mutating call. If >1 Revit runs without `--target`, CLI rejects safely with `AMBIGUOUS_TARGET` and lists all live PIDs.
2. **Protect production models with read-only guards:**
   ```powershell
   bimmux guard lock --doc-pattern "PROD_*"
   bimmux guard status
   ```
   Locked models reject `apply`/`doc save` with `READ_ONLY_GUARD`, while allowing `pull`, `plan`, `verify`, read-only `capture`, `export`, and `clash --revit`.
   `bimmux doctor` also shows the open document's Project Base Point X, Y, Z shift and rotation (`--json` and human output).
   - **Project write mode:** a `.bimmux/project.yaml` with a `target:` section blocks `apply`, `watch --apply`, `doc save` and MCP `bimmux_sync` apply with `READ_ONLY_GUARD` unless it says `target.mode: writable` (`bimmux project init` writes `read_only`). The CLI checks the nearest `project.yaml` above the IR file (the watched file) and above the current directory; `doc save` and piped IR use the current directory. Change the mode only when the user allows writing to Revit.
3. **PowerShell 5.1 pitfall:** Never use `>` to save IR JSON (writes UTF-16LE). Always pass `--out file.ir.json` or pipe `|`.

---

## 2. Core Workflow: `pull -> generate/edit -> audit -> plan -> apply -> capture`

### Step A — Inspect the Revit Project Catalog (Real Levels & Types)
```powershell
bimmux --target 2026 --doc MyModel pull --catalog --out catalog.json
bimmux --target 2026 --doc MyModel pull --categories MEP --out mep.ir.json
bimmux --target 2026 --doc MyModel pull --drawings --out model_with_drawings.ir.json
```
Always use real level and type names from `catalog.json` (or pass `--fallback-types` during concept massing).

A column with known sizes (`width_mm` + `depth_mm`, or a BIMCraft round column with `width_mm` as the diameter) or a stair whose type is missing gets its own Revit type with the exact section or waist:
- with `--fallback-types`, under the name from `type_name`;
- without `type_name`, always, under a name made from the size.

Without `--fallback-types` a named type must exist in the document. Own types from earlier runs count; if such a type has another section or waist, `apply` warns with the source `own_types`.

Site and circulation elements get own types in the same way:
- **Ramp** (`thickness`): a sloped floor whose type has the exact thickness. If the named type has another thickness, a type like `Ramp - 200mm (180)` appears next to it. A ramp with landings stays a shape.
- **Terrain** (`toposolid`, `thickness_mm` or `system_types[kind=toposolid]` with layers): a toposolid type with the same layers. `pull` returns points, openings, offset, split lines and thickness.
- **Site boundary** (`property_line`): `boundary` is the lower edge as `[x, y, z]` points on the terrain, or a closed loop of lines and arcs (no splines), `height` is 1000 mm by default. In Revit it is one vertical mesh strip without thickness (category Site, IFC class `IfcExternalSpatialElement`); `pull` returns it as `property_line`. `bimcraft read` lays the flat BIMCraft property line on the toposolids of the same model. In Python: `scene.add_property_line(sync_key, points, height=1000)`. `clash --revit` skips it.
- **Railing** (`system_types[kind=railing]` or inline `railing_type`): a railing type with its own rails, posts, balusters and glass panels. On a stair, `edge_inset_mm` (default 50) sets the distance from the edge. What Revit cannot repeat (rail end extensions, bends, a panel without post spacing) comes as one warning per type.

`bimmux verify` compares railings with the geometry of their type. On stairs Revit cuts the rail ends in another way, so `verify` can show about 10 mm and 1 % there.

With `--fallback-types`, other kinds still borrow the first type of the document: read the `type_resolver` warnings.

### Step B — Produce Scene/BIM IR v0.1–v0.4 from Any 3D/BIM Source
**Read before modeling a building or changing an existing Revit file:** [`docs/building-modeling-workflow.md`](../docs/building-modeling-workflow.md) (sources and datum, questions to ask once, checks after every conversion, partial transfer, existing Revit files).

Follow the CAD Modeling Guideline in [`docs/agent-cad-guideline.md`](../docs/agent-cad-guideline.md) (closed loops/solids, shared datum levels, flush joints, real catalog thicknesses, zero micro-segments or overlaps).

Installed copies bundle both files under `docs/` next to `SKILL.md` (canonical copies live in `%LOCALAPPDATA%\bimmux\app\docs\`).

| Source | Command | Notes |
| --- | --- | --- |
| **BIMCraft `.bimc` (read, write & watch)** | `bimmux bimcraft read house.bimc -o house.ir.json [--drawings] [--verify]` | Emits IR v0.3 by default with native `stair` (incl. landings), `ramp`, typed hosted/path `railing` (`system_types[kind=railing]` with rails, posts, balusters, panels, transitions & 50 mm edge inset), `toposolid`, and `shaft`-cut `floor`/`ceiling`/`roof`/`toposolid` elements, parametric families, nested/shared DAG, face/adaptive/MEP connectors & provenance (auto-applies `.bimmux/family-map.yaml` / `%BIMMUX_FAMILY_MAP%`). Pass `--drawings` to emit IR v0.4 with 2D `annotation_types[]` and `drawings` (`floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `drafting`, `sheet`, `text_note`, `detail_line`, `filled_region`, `revision_cloud`, `tag`, `spot`, `dimension`, `viewport`, `annotation_symbol`). Verify conversion geometry against BIMCraft's own GLB export via `--verify` (`--verify-glb ref.glb`, or auto-runs `bimcraft-cli` in a temp folder — set `BIMCRAFT_CLI` or pass `--bimcraft-cli <path>` when `bimcraft-cli` is not on `PATH`; checks counts by kind, per-element bbox within `--verify-bbox-tol-mm 1.0`, and closed-body volume within `--verify-vol-tol-pct 0.5`, reporting `bbox_only_matched` / `bbox_only_count` separately when volume is skipped on open meshes; supports `--json` and exits `2` on mismatch or missing reference geometry). Live sync on save: `bimmux watch house.bimc --apply --drawings --only "wall/*" --no-annotations --colors --target 2026 --emit-ir live.ir.json` (pass `--drawings` to include 2D drawings on `.bimc` changes, `--only` for partial sync, `--no-annotations` to skip parameter writes, `--colors` for view overrides; BIMCraft PyAddins also expose `drawings`, `no_annotations`, and `colors` toggles). Reverse round-trip: `bimmux bimcraft write out.bimc pulled.ir.json [--base house.bimc] [--prune-drawings]` preserves `stair`/`ramp`/`railing` (incl. railing types & host/side links)/`toposolid`, live `shaft` openings without doubling, 2D drawings (with surgical `--base` patching and sibling `.bimmux.json` identity sidecar; `--prune-drawings` removes sidecar-tracked drawing records absent from a complete IR v0.4 `drawings` payload), `bimmux_sync_key`, and `revit_unique_id`. It writes `annotations[].write_parameters` into element parameters (`--no-annotations` skips them), drops annotation colors and messages with one info diagnostic, and skips IR `area` elements with a warning (BIMCraft has no areas). |
| **Studio Family Map (`bimmux map`)** | `bimmux map init --target 2026 -o .bimmux/family-map.yaml` | Company-agnostic `family-map.v1.yaml` engine (init from live Revit, `--catalog`, `--dir` of `.rfa`/`.gsm`, or `--csv`). Supports `extends:` cascade, glob/range matchers, `param_map` (incl. `guid:<UUID>`), `computed_params`, `value_map`, `type_name_template`, `type_policy` (`match_only \| duplicate_missing \| sync_params`). Audit via `bimmux map check model.bimc --target 2026 --strict`. |
| **Python / `build123d` / `CadQuery`** | `python gen.py \| bimmux ...` | `from bimmux_py import Scene, rect_loop`; use `Scene.add_cad()` for OCCT/trimesh solids and `Scene.add_pipe()` / `add_duct()` / `add_cable_tray()` / `add_conduit()` / `add_mep_equipment()` / `route_mep_path()` for IR v0.2 MEP. |
| **Rhino `.3dm` (headless)** | `bimmux-rhino read model.3dm --map mapping.yaml` | No Rhino GUI required (`rhino3dm`). Auto-generate mapping via `bimmux-rhino init-map`. |
| **Live Rhino 8/9 (zero-click)** | `bimmux-rhino live pull --map mapping.yaml` | Uses official `rhinocode.exe` CLI (no plugins). Reverse push: `bimmux-rhino live push in.ir.json`. |
| **Blender 4.x/5.x (headless)** | `bimmux-blender read model.blend --level "Level 1"` | Reverse Revit context: `bimmux pull \| bimmux-blender write - --out ctx.blend`. |
| **SketchUp (`.skp` headless & live)** | `bimmux-sketchup read model.skp` / `live pull` | Headless via `SketchUpAPI.dll` (0 GUI) or live TCP Ruby bridge (`live push --zoom`, `live capture --iso`). |
| **OBJ / STL / GLB / IFC** | `bimmux import read file.ifc` | Native pure-Rust plugin (`bimmux-import.exe`, zero Python, `ifc-lite` for IFC2x3/IFC4/IFC4X3). Use `bimmux import inspect <file> [--level-tolerance-mm 1000]` first to inspect classes, `skipped_count`/`skipped_classes`, bbox, and grouped `elevation_anomalies` (`ELEMENT_OUTSIDE_LEVEL_BAND`, `ELEMENT_ABOVE_BUILDING`, `INSERT_OUTSIDE_HOST_WALL`) without bloating context (`read` also emits skipped-class diagnostics and a stderr summary). |

### Step C — Two-Loop Agent Verification BEFORE `apply`

#### Loop 1 — Instant Incremental Spawn Guardrail (`< 5 ms`)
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
# Blocks SHORT_SEGMENT (<5mm), UNCLOSED_LOOP, DUPLICATE_OVERLAP, CLASH_3D (>15mm),
# warns on FLOATING_ELEMENT, rolls back rejected elements, and excludes valid joints.
# Obstacle-aware MEP routing:
s.route_mep_path("mep/duct/supply", [(1000, 2000, 3150), (9000, 2000, 3150)], kind="duct", level="Level 1")
```
Exact Rust triangle-mesh incremental verification against a frozen base model:
```powershell
python gen_patch.py | bimmux clash --base frozen.ir.json --incremental - --catalog catalog.json --fail-on-clash --json
```

#### Loop 2 — Floor/Section Stage Gate (Before `bimmux apply`)
```powershell
python gen.py `
  | bimmux audit - --profile bim-ready --prev prev.ir.json --report audit.json --fail-on fail `
  | bimmux --target 2026 --doc MyModel plan - --fallback-types --families existing --json
bimmux render out.ir.json --compare prev.ir.json --clash --view iso --size 1600x1000 --out preview_iso.png
bimmux clash out.ir.json --catalog catalog.json --fail-on-clash --json
```
- `bimmux audit --profile bim-ready [--level-tolerance-mm 1000]` (native Rust, zero Python) catches `FLOATING_ELEMENT`, `Z_GAP_TO_SLAB`, `WALL_CORNER_GAP`, `DUPLICATE_OVERLAP`, `CLASH_3D`, `CLEAR_HEIGHT`, grouped elevation & host-wall insert anomalies (`ELEMENT_OUTSIDE_LEVEL_BAND`, `ELEMENT_ABOVE_BUILDING`, `INSERT_OUTSIDE_HOST_WALL`, also emitted under `elevation_anomalies` in the audit report), and on IR v0.4 `drawings` also checks 2D layout & annotation rules (`B1`: viewport sheet bounds/overlap/missing scale/uncropped plan; `B2`: opaque viewport occlusion; `B8`: long sheet titles, empty filled-region hatches, and 2D annotation overlaps) (`exit 2` on fail).
- `bimmux render` (synchronous headless Chromium + WebGPU/Three.js, zero Python, zero Revit) renders any angle (`iso`, `top`/`plan`, `front`, `back`, `left`, `right`), orthographic vertical sections (`--section x=<mm>|y=<mm>` with optional `:+`/`:-` look direction; defaults: `x=<mm>` looks `+X` keeping `X >= mm`, `y=<mm>` looks `+Y` keeping `Y >= mm`), horizontal plan cuts (`--plan-cut <mm>`, looks `-Z` keeping `Z <= mm`), and close-up `--crop u0,v0,u1,v1` (2D in section/plan plane) or `x0,y0,z0,x1,y1,z1` (3D box), with filled material cut caps, `--compare` 3D-diff, and `--clash` overlay so you visually verify geometry before `bimmux apply`.

### Step D — Optional Opt-In Extras (`extras/*`, not installed in core by default)
```powershell
bimmux-rhino read concept.3dm --map mapping.yaml `
  | python extras/struct/bimmux_struct.py - --load-kn-m2 8.0 `
  | python extras/insolation/bimmux_insolation.py - --lat 55.75 --date 04-22 `
  | python extras/agr/bimmux_agr.py - --ids requirements.ids --fail-on fail `
  | python extras/report/bimmux_report.py - --png board.png --svg board.svg --passthrough `
  | bimmux --target 2026 --doc MyModel apply - --fallback-types --colors --prune --timeout-ms 300000 --json
```
`extras/agr/bimmux_agr.py` checks IR elements against one or more official buildingSMART IDS 1.0 files (`--ids`, repeatable). Pass `--set KEY=VALUE` to fill empty constant parameters and `--report out.json` to save a JSON report. Facets or entities that IR cannot answer are reported as not checked.
Large models are applied in parts:
- `--batch-seconds <s>` (default `30`) commits about every `<s>` seconds. If an apply is interrupted, repeat the same command: it continues from the last committed part without duplicates. `0` applies everything in one transaction. Progress of every part (families prepared and loaded, elements in the model) goes to stderr, also with `--json`. If parts stop adding anything, the command ends with `APPLY_STALLED`: report it, do not repeat the command blindly.
- `--timeout-ms <ms>` (default `120000`) is the wait for one part, not for the whole apply.
- **Atomic rollback (default) vs `--keep-going`:** by default, `bimmux apply` rolls back atomically on any element failure (exit `4`) and lists every failed element (`sync_key`, `kind`, `code`, `message`) in `error.context.failed_elements`. Pass `--keep-going` to commit all valid elements while isolating failing elements (rolling back failed `SubTransaction`s, bisecting and replaying around commit-time rollbacks, and marking dependents of failed hosts with `HOST_FAILED`), returning `result.failed_elements`, `partial_success: true` when valid elements landed, and exit code `5`:
  ```powershell
  bimmux --target 2026 --doc MyModel apply model.ir.json --keep-going --json
  ```

Partial transfer (`--only`):
- `plan` and `apply` accept repeatable `--only <sync_key glob>` masks (e.g. `--only "wall/floor2/*" --only "door/D*"`) to sync a subset of an IR file.
- Required dependencies (host walls, inserts of chosen walls, levels, system types, materials, families and nested families) are included automatically; unchanged host walls remain `noop`.
- `plan --only` shows the exact actions `apply --only` will run and lists added dependencies separately.
- With `--prune`, `--only` deletes only orphaned tracked elements whose `sync_key` matches a mask, never other elements. An `--only` mask with no matches returns `ONLY_NO_MATCHES` (exit `2`). Works with `--batch-seconds` and resume.

Annotations (`annotations[]` from clash, audit and other filters):
- `apply` writes `annotations[].write_parameters` into Revit parameters. Pass `--no-annotations` to skip them, and pass it to `plan` as well: `plan --no-annotations` after `apply --no-annotations` reports no changes.
- `apply --colors` colors elements in the active view by `color_rgb` of the most severe annotation (`critical`/`fatal`/`error`/`fail` > `warn` > `info` > `ok`; the first one on ties). Halftone, transparency and line weights set by the user stay. The next `apply --colors` in that view removes colors that are no longer in the IR (with `--only`, just inside the filter). To clear all colors, apply the IR without `color_rgb` with `--colors`.
- `VIEW_OVERRIDES_NOT_ALLOWED` in `warnings` means that the active view (a sheet or a schedule) cannot show colors: open a plan, section or 3D view and repeat.

Shared parameters (`--shared-params`) and project information (`project_info`):
- `plan`, `apply`, and `watch` accept `--shared-params <file.txt>` (or `shared_params` in `.bimmux/project.yaml`; the flag wins) to bind missing shared parameters from a Revit shared parameter file.
- `plan --shared-params` lists the parameters and categories that `apply` will bind without changing the model.
- Existing bindings keep their kind and categories. Only parameters present in the file are created.
- Top-level `project_info.parameters` writes project-level parameters to Revit `ProjectInformation` (skipped with `--only`). `pull` always writes `project_info`: before you apply a pulled IR to another document, remove `project_info` from it, or it overwrites the project name, number, client, and address there.
- Bare numbers: lengths use the document `units`, areas are m2, volumes are m3, angles are degrees. IR files pulled by version 0.8.7 or older hold angle parameters as bare radians: pull them again before you apply them.

Levels, grids, Copy/Monitor protection, and Project Base Point:
- An untracked level or grid with the same name is adopted. A level tracked under another `sync_key` of the same `source.id` with the same name and elevation is adopted and re-keyed cleanly (`LEVEL_NAME_CONFLICT` stays for other sources or different elevations). `--prune` never deletes an element adopted or updated under a new key in the same run (including across batched apply parts and resume).
- Copy/Monitored Revit levels are protected automatically: when an incoming IR `level` differs by more than 0.5 mm from a monitored Revit level, `plan` emits `MONITORED_LEVEL_PROTECTED` and `apply` skips moving the level's elevation.
- Pass `--keep-existing-levels` on `plan` and `apply` to keep all existing Revit level elevations untouched (monitored and unmonitored) and automatically compensate per-level Z deltas into dependent wall (`base_offset`, `top_offset`), floor/ceiling/roof (`offset`), column (`base_offset`, `top_offset`), and hosted door/window (`sill_height`) offsets while reporting `kept_levels` deltas in the summary.
- When the document's Project Base Point has a non-zero shift or rotation, `plan` and `apply` warn with `PROJECT_BASE_POINT_SHIFTED` and name the input IR's `origin` (`internal` vs `project_base`). `plan` also warns with `LEVEL_ELEVATION_CONSTANT_SHIFT` when IR levels differ from same-named Revit levels by a constant value. Zero shift produces no extra messages.

`--prune` never deletes loaded families or native Revit elements adopted into bimmux (`origin_owner = adopted_native`): adopted native elements missing from the file are kept and reported with a `PRUNE_SKIPPED_ADOPTED_NATIVE` warning (elements adopted before ownership tracking was added have no owner record and can still be deleted). Without `--only`, `--prune` deletes every other tracked element of the same `source.id` that is missing from the file: **never use `--prune` without `--only` on a partial IR** (one floor, a few changed elements).

Native family protection (`--families`) and lossy simplification gate (`--allow-lossy`):
- `plan` and `apply` accept `--families <existing|new|replace>` (default `existing`):
  - `existing` (default): reuses any existing Revit family without bimmux ownership provenance as-is (never regenerates or reloads `.rfa`, even for parametric incoming `family_definitions`), compares existing vs incoming bounding box/origin, and warns with `NATIVE_FAMILY_GEOMETRY_DIFF` (`dx_mm`, `dy_mm`, `dz_mm`, `origin_delta_mm`) if delta > 5 mm. Bimmux-owned families update normally; missing families are created.
  - `new`: skips/blocks any unowned native family name collision with `NATIVE_FAMILY_COLLISION` instead of overwriting or reusing it.
  - `replace`: explicit opt-in to overwrite even unowned existing native families (logged with `NATIVE_FAMILY_REPLACED` in `plan` and `apply`).
- `plan` emits a `family_actions` table (`reuse_native`, `create_new`, `update_owned`, `replace_native`, `blocked_native`, `instance_count`, `bbox_diff_mm`) and a `Lossy:` summary line (`lossy_summary`, grouped by reason) whenever elements carry `lossy` or `extensions.lossy`.
- `apply` blocks **before the first Revit write/transaction** with `REVIT_LOSSY_BLOCKED` (exit `2`) when any targeted create/update element is marked `lossy`, unless `--allow-lossy` is explicitly passed:
  ```powershell
  bimmux --target 2026 --doc MyModel plan model.ir.json --families existing
  bimmux --target 2026 --doc MyModel apply model.ir.json --families existing --allow-lossy
  ```

Diff-only sync against existing Revit models (`--baseline`, `--delete-keys`, `--keep-existing-levels`):
- Pull a snapshot of the existing Revit model (`bimmux pull --out baseline.ir.json`) and pass `--baseline baseline.ir.json` to `plan` and `apply`:
  - Matches incoming elements against the baseline in priority order (`revit.unique_id` -> `revit.element_id` -> `sync_key` -> spatial + semantic type signature within 10 mm) and classifies them as `unchanged`, `changed`, `added`, or `removed`.
  - `unchanged` elements are skipped completely without touching Revit or writing ExtensibleStorage.
  - `changed` elements adopt their matched Revit element in place (preserving tags, dimensions, and rooms), update only changed fields (fast parameter-only updates when geometry is untouched), and preserve omitted or lossy-simplified fields (`curtain.panels`, `curtain.mullion_types`, `parameters`, `workset`).
  - `removed` baseline elements are reported in `plan` (`baseline_diff`) and are never deleted unless their `sync_key` or `unique_id` is explicitly passed in `--delete-keys <KEY>` (repeatable or comma-separated).
  ```powershell
  bimmux --target 2026 --doc MyModel plan model.ir.json --baseline baseline.ir.json --keep-existing-levels
  bimmux --target 2026 --doc MyModel apply model.ir.json --baseline baseline.ir.json --keep-existing-levels --delete-keys wall/old_1
  ```

**Storefronts with doors.** Model a storefront as a curtain wall and put each door in a cell of its grid, not as one big family:
- Python: `scene.add_storefront(sync_key, start, end, level, columns, rows, doors=[{"column": 1, "row": 0, "hinge": "start", "swing": "left"}], mullion_parameters={...}, panel_parameters={...}, panel_parameters_by_type={...})`. `columns` and `rows` are cell sizes between mullion axes.
- BIMCraft: draw a curtain wall and place the door or window in it; `bimmux-bimcraft` writes the grid and cells to IR v0.3. Wall user parameters starting with `mullion__`, `panel__`, or `panel__<type>__` map to `curtain.mullion_parameters`, `curtain.panel_parameters`, and `curtain.panel_parameters_by_type` without the prefix (and round-trip back on `bimcraft write`); in `<type>` write `plus` for `+`, `minus` for `-`, and `_` for any other character except letters, digits, and spaces.
- IR: wall `curtain` (with optional `mullion_parameters`, `panel_parameters`, and per-type `panel_parameters_by_type` overlaying `panel_parameters` on non-insert panels; `--shared-params` binds them automatically), door/window instance `cell`, family `hosting: "curtain_panel"`. The cell sets the door size.

### Step E — Post-Apply Geometry & Live Drawing QA Verification (`bimmux verify`) & Revit Screenshot
```powershell
bimmux --target 2026 --doc MyModel verify model.ir.json --json
bimmux --target 2026 --doc MyModel verify model.ir.json --bbox-tol-mm 1.0 --volume-tol-pct 0.5
bimmux --target 2026 --doc MyModel verify --drawings --json
bimmux --target 2026 --doc MyModel verify --drawings model_drawings.ir.json --origin project_base --json
bimmux --target 2026 --doc MyModel capture --out revit_3d.png --view iso3d --width 1600
bimmux compare house.bimc model.ifc --shift-tolerance-mm 5 --volume-tolerance-pct 5 --json
bimmux compare model.ir.json revit:2026 --doc MyModel --only wall --only window
```
- `bimmux compare <source> <target>` compares any two models across `.bimc`, `.ifc`, `.glb`/`.gltf`, `.obj`, `.stl`, `.json`/`.ndjson`, and live Revit (`revit` or `revit:<target>`, with `--doc` / `--source-doc` / `--target-doc`). Pairs by GUID, then `sync_key`, then proximity within `--match-radius-mm` (default `15000`, preferring same normalized kind), detects `missing`, `extra`, `shifted`, `volume_changed`, and `class_changed`, and groups identical shift vectors per kind into `shifted_groups`. Filter with repeatable `--only` / `--ignore-kind`. Exits `0` when matching within tolerances, `2` on any difference.
- `bimmux verify` is read-only (works under `bimmux guard lock`). It matches live Revit elements against the IR by `sync_key` and checks project-coordinate bounding box (default `--bbox-tol-mm 1.0`, accounting for shifted Project Base Point), volume (default `--volume-tol-pct 0.5`, supporting wall joins, hosted openings, curtain walls/panels, and sum or union of joined bodies), materials (disable with `--no-materials`), and presence (missing in Revit or empty body). Non-solid kinds (`level`, `grid`, `room`, `area`) and library families whose geometry the IR does not know are listed in `skipped` and never counted as matching. Exits `2` on any mismatch.
- `bimmux verify --drawings` invokes the live Revit `drawing_qa` RPC (rules **R1–R8**, read-only safe under `bimmux guard lock`): viewport bounds & overlap (`R1`), viewport title label bounds & overlap (`R2`), uncropped placed plan views (`R3`), 2D annotation overlaps (`R4`), crop-clipped doors/windows (`R5`), tracked tag text drift (`R6`, also checking IR `measured_text` when an IR file is passed), door swing hinge extraction (`R7`, using `--origin` or IR `coord_system.origin`), and callout head overlaps with walls/annotations (`R8`). Omit the positional IR path for fast standalone live drawing QA, or pass an IR file to combine 3D verification and live `drawing_qa`. Exits `2` whenever `errors > 0` or `passed` is `false`.
- `bimmux capture` takes a native Revit 3D PNG screenshot; pass `--sync-keys key1,key2` to frame a tight `SectionBox` around just-modified elements.

---

## 3. Rust 3D Clash Detection (`bimmux clash`)

Exact triangle-mesh clash engine (`parry3d-f64` + `rstar` + `rayon`) detecting **Hard**, **Containment**, **Clearance**, and **Duplicate** clashes with 3D spatial clustering (`CL-001`..), automatic exclusion of Revit `JoinGeometry`/`HostId` pairs, and standard **BCF 2.1 (`.bcfzip`)** / **HTML** / **CSV** export:

```powershell
# Live Revit + linked models (read-only safe under bimmux guard lock)
bimmux --target 2026 --doc MyModel clash --revit --matrix schema/examples/clash-matrix.example.yaml --bcf clashes.bcfzip --html clashes.html --json

# Live Revit with native 3D SectionBox PNG snapshots embedded into BCF 2.1
bimmux --target 2026 --doc MyModel clash --revit --capture-dir snaps --bcf clashes.bcfzip --json

# Offline cross-model IR / IFC4 clash gate (exits 2 if any clash found)
bimmux clash --set-a ar.ir.json --set-b kr.ir.json --clearance-mm 50 --bcf ar_vs_kr.bcfzip --fail-on-clash --json

# Exact 3D gap search on IR / .ifc / .bimc geometry (top of walls/columns/curtain walls to slab above, wall-to-wall, wall-to-column, frame-to-opening; reports `gaps_status: "not_checked"` when 0 eligible pairs/roles exist, and exits 2 with `--fail-on-clash`)
bimmux clash model.ir.json --gaps --min-gap-mm 2 --max-gap-mm 400 --json
bimmux clash model.ifc --gaps --ignore-gaps ignore-gaps.yaml --fail-on-clash --json

# Pipe filter: annotate colliding elements with RGB + write_parameters, emit BCF, and pass IR through to apply
python gen_mep.py | bimmux clash --filter --bcf out.bcf | bimmux --target 2026 --doc MyModel apply --colors -
```

---

## 4. Batch Export & `bimplot` Interop (Read-Only Safe)

```powershell
bimmux --target 2026 --doc MyModel export --list --json
bimmux --target 2026 --doc MyModel export --profile export.yaml --plan --json
bimmux --target 2026 --doc MyModel export --profile export.yaml --json
```
Supports `pdf` (separate + `--combine` / `--combine-by`), `dwg` (auto `.pcp` cleanup), `png`/`jpg`/`tiff`, `csv` schedules, `ifc` (`IFC4`/`IFC2x3`), `nwc`, SHA-256 `release_manifest.json`, and `--zip`. Works under `bimmux guard lock` and shares `schema/export-preset.v0.1.json` with `bimplot`.

Optional `formats.ifc` preset keys let IFC export include custom parameters:
- `configuration`: path to a Revit IFC export setup JSON file (relative to the preset folder).
- `property_sets`: path to a user-defined property sets `.txt` file. Wins over `configuration`.
- `options`: map of `name: value` pairs passed to `AddOption`. Wins over both.
- `version`: IFC schema version (default `IFC4`). Wins over `configuration`.

```yaml
out_dir: "./out"
formats:
  ifc:
    configuration: "./ifc-setup.json"
    property_sets: "./user-psets.txt"
    options:
      ExportBaseQuantities: true
```

Missing files or a property sets file without `PropertySet:` lines fail with exit code 2 before export starts. `--plan` shows which configuration and property sets files will be used. After export, `bimmux` warns if none of the requested set names appear in the IFC file.

Revit writes elements of the class `IfcExternalSpatialElement` (site boundaries) to the IFC4 Reference View as `IfcBuildingElementProxy` and skips their property sets. `bimmux export` puts the class and the sets back.

---

## 5. Interactive 3D Cockpit (`bimmux cockpit`) & Headless Render (`bimmux render`)

Interactive 3D inspection (WebGPU `@ifc-lite/renderer/core` over binary `BPV1` with local Three.js WebGL2 fallback, Hierarchy Tree, 26-region ViewCube, draggable 3D Section Box, Parametric Lenses, magnetic-snap measurements, 3D-diff, Clash & Audit panels) lives exclusively in **`bimmux-cockpit`**. Headless visual snapshots for agents use synchronous **`bimmux render`**:

```powershell
# Open file or live pipe directly in bimmux-cockpit (focuses running instance or launches desktop app)
bimmux cockpit curr.ir.json --watch
python gen.py | bimmux clash --base frame.ir.json --filter - | bimmux cockpit -

# Headless zero-Python PNG render (for agents & CI, no Revit or Cockpit UI needed)
bimmux render curr.ir.json --compare prev.ir.json --clash --view iso --size 1600x1000 --out diff.png
bimmux render curr.ir.json --view plan --theme light --out plan.png
bimmux render curr.ir.json --section y=3000 --crop 0,0,8000,4500 --out section_y.png
bimmux render curr.ir.json --plan-cut 1500 --out plan_cut.png

# Compiled viewer scene JSON / binary BPV1 (for custom tools & tests)
bimmux pack-scene curr.ir.json --scene-json --compare prev.ir.json
bimmux pack-scene curr.ir.json --y-up -o scene.bpv1

# Headless multi-project Cockpit LAN server (browser UI on tablet/team machine)
bimmux-cockpit --headless --lan --port 7777

# Scoped metrics on federated multi-source IR (avoids AR+KR slab doubling; supports `by: source` and `where.source`)
bimmux metrics federated.ir.json --source-scope ar --json

# Reload `.bimmux/dashboard.yaml` in a running Cockpit window and return computed metric values/errors as JSON
bimmux cockpit --reload --json
bimmux cockpit --reload path/to/model.ifc --json
```

### Custom Metrics & TEP Dashboards in Cockpit (`.bimmux/dashboard.yaml`)

Custom architectural metrics (e.g., **СПП в ГНС**, **Общая площадь**, apartment mix, parking count, glazing ratio) are defined declaratively in `<model_dir>/.bimmux/dashboard.yaml` (`schema: bimmux.dashboard/1`). Cockpit **always watches** `.bimmux/dashboard.yaml` and `.bimmux/project.yaml` on every open tab (even when model `--watch` is off and even if `.bimmux/` is created after opening) and recomputes metrics in-process in milliseconds; custom metrics are automatically promoted to the top highlights row in the Metrics panel.

**Recommended 3-step workflow for adding metrics to Cockpit:**
1. **Inspect real zone/room metadata first** (never guess parameter names):
   - **Revit (`OST_Rooms` + `OST_Areas`):** `bimmux --target 2026 --doc MyModel pull --categories Rooms,Areas --out zones.ir.json` — pulls `kind: "room"` / `"area"`, `area_scheme` (`parameters.AreaScheme`), `AreaType`, `Department`, `Occupancy`, `RUS_*`, `МССК`, and all Shared/Project parameters.
   - **IFC (`IfcSpace` + `IfcZone` + `Qto_*`):** `bimmux import read model.ifc --classes IfcSpace --out spaces.ir.json` — maps `IfcSpace` to `kind: "room"` with `type_name` / `parameters.ObjectType`, `parameters.PredefinedType`, `parameters.IfcZone` (from `IfcZone` via `IfcRelAssignsToGroup`, comma-joined when multi-zone), `parameters.IfcZoneType`, `PsetName.PropName`, and numeric `Qto_*` quantities accessible as both `Qto_SpaceBaseQuantities.GrossFloorArea` and short alias `GrossFloorArea` / `NetFloorArea`.
2. **Write `<model_or_project_dir>/.bimmux/dashboard.yaml` (or a reusable local preset `<bimmux_data_dir>/presets/<slug>.dashboard.yaml`, overridable via `BIMMUX_PRESETS_DIR`):**
   - **Base preset & composition:** `preset: iso-9836 | envelope | volumes | qa | none | user:<slug>`, optional `extends: [envelope, user:<slug>, ./shared.dashboard.yaml]`, `hide: [<metric_id>]` (applied after formulas so hidden helpers still evaluate), and `order: [<metric_id>]`.
   - **Metric IDs:** lowercase `[a-z0-9_.]+` only (no `-`, since formulas parse `-` as subtraction).
   - **Aggregates (`agg`):** `sum | count | avg | min | max | distinct`.
   - **Quantities (`of`):** `area_plan | area_elevation_gross | area_elevation_net | area_surface | opening_area | volume | length | height | count | storey_envelope_gross | storey_envelope_net | param:<Name> | qto:<QtyName>`, or an ordered fallback list (`of: [param:RUS_Area, area_plan, storey_envelope_gross]`) that picks the first populated quantity per element (or falls back to derived IPMS 1/2 storey contours when no explicit zone elements match) and exposes `resolved_of` / `source_label` (displayed as a subtle muted caption in Cockpit). IFC Psets also expose short unprefixed aliases like `param:RUS_Area`.
   - **Deriving `kind: "area"` zones from walls, slabs & shafts:** `bimmux zones derive model.bimc --filter --gross-scheme "IPMS 1 Gross" --net-scheme "IPMS 2 Net" --out with_zones.ir.json` generates closed `kind: "area"` polygons with `openings` holes ready for Cockpit 3D inspection and `bimmux apply` to Revit. **Always visually inspect derived zone contours** overlaid on walls/shafts (`bimmux render with_zones.ir.json --plan-cut <Z> --show-zones --out plan.png` or Cockpit highlight) before applying to Revit or reporting areas.
   - **Filters (`where`):** case-insensitive glob (`*`, `?`) or list of globs (OR) on `source`, `kind`, `category`, `class`, `type_name`, `name`, `layer`, `level`, `storey`, `structural`, `above_grade` (`true | false`, inferred from basement params or level elevation), `params: { <Key>: <glob|list> }`, plus **`not:`** (alias `exclude:`) accepting a single matcher object or an OR-list of matchers to exclude elements.
   - **Grouping (`by`):** `storey | level | source | kind | class | category | type_name | layer | param:<Name>`.
   - **Reduction factor (`coeff_param`):** multiplies each element's numeric value by a numeric parameter (default `1.0`, e.g., `0.5` for loggias, `0.3` for balconies).
   - **Formulas (`formula`):** arithmetic over other metric IDs (`+ - * / ()`), e.g. `100 * glazing_area / facade_area`.
   - **Thresholds & opt-in KPI gating:** optional `min`, `max`, `warn_below`, `warn_above` plus CLI `--prev prev.ir.json --fail-on fail` (works for areas, parking stall counts via `agg: count`, unit counts, WWR, etc.). **Strictly opt-in:** only enable target bounds or `--fail-on` when the user explicitly asks to monitor/enforce those KPIs during design. (External `run:` commands require CLI `--exec` and are intentionally disabled inside Cockpit.)
   - **Spatial audit (`bimmux audit`):** automatically checks `ROOM_UNENCLOSED`, `ROOM_NO_FLOOR_BELOW`, and `AREA_SCHEME_OVERLAP` alongside clash/gap/BIM-ready rules.
   - **Federated multi-building projects:** declare multiple `.bimc` / `.ifc` / `.ir.json` sources in `.bimmux/project.yaml` (`sources: [{id, path, base_offset?, watch: true}]`) to inspect combined or per-building metrics via `--source-scope` and Cockpit's Scope selector.
3. **Verify live values immediately:** Cockpit watches both ancestor `.bimmux/dashboard.yaml` files and the local presets folder and hot-reloads metrics in-process within ~200 ms without touching 3D geometry; or run `bimmux cockpit --reload --json` (offline: `bimmux metrics model.ifc --json` or `bimmux metrics model.ir.json --preset user:<slug> --json`).

```yaml
schema: bimmux.dashboard/1
preset: iso-9836
metrics:
  # IFC example: sum GrossFloorArea of IfcSpace elements assigned to an IfcZone matching "*СПП*"
  spp_gns:
    label: "СПП в ГНС"
    agg: sum
    of: qto:GrossFloorArea # or `area_plan` for Revit OST_Areas (with kind: area + params.AreaScheme: "*СПП*")
    where:
      kind: room
      params:
        IfcZone: "*СПП*"
    by: storey
    unit: m2

  # Exclude basement & shafts via `not:` (list = OR across exclusions) and apply reduction factor
  total_area:
    label: "Общая площадь"
    agg: sum
    of: area_plan
    where:
      kind: room
      not:
        - level: "*Подвал*"
        - name: ["*Шахта*", "*Тех*"]
    coeff_param: "ADSK_Коэффициент площади"
    by: storey
    unit: m2
```

---

## 6. Native Rust MCP Server (`bimmux mcp`)

For MCP-only hosts without shell access, `bimmux mcp` (zero Python, built into `bimmux.exe`) exposes 4 compact tools without pushing raw geometry arrays through LLM context:
- `bimmux_status` — `bimmux doctor` + read-only guards + recent error logs (`bimmux logs --errors`)
- `bimmux_sync` — `bimmux plan` / `bimmux apply` from an on-disk IR or `.bimc` file (`ir_path`, with `drawings: true` to read IR v0.4 drawings from `.bimc`) or `producer_cmd` (`shell=False`). Supports `only`, `prune`, `fallback_types`, `no_annotations`, `colors`, `batch_seconds`, `timeout_ms`, and `shared_params`. `mode: "apply"` requires `doc` and obeys `target.mode` in `.bimmux/project.yaml`
- `bimmux_inspect` — unified read-only inspection hub with 10 modes:
  - `audit` (`profile: "standard" | "bim-ready"`, `fail_on`, `prev_ir_path`)
  - `render` (headless PNG with `view`, `section`, `plan_cut`, `crop`, `show_zones`, `clash`, `size`, `theme`, `ortho`, `prev_ir_path`)
  - `inspect_6view` (optional `extras/inspect`) and `revit_capture` (native Revit `bimmux capture`)
  - `pull` (`catalog: true` or out-of-band IR/drawings written to `out_path` with `drawings`, `categories`, `tracked_only`, `include_links`, `quantities`, `origin`)
  - `clash` (offline `ir_path`, cross-model `set_a`/`set_b`, incremental `base_ir_path`, live `revit: true`, `gaps`, `bcf_path`/`html_path`/`csv_path`)
  - `verify` (3D geometry verification against Revit and/or live `drawing_qa` RPC R1–R8 via `drawings: true` with optional `origin`, `bbox_tol_mm`, `volume_tol_pct`, `no_materials`, `timeout_ms`)
  - `metrics` (`preset`, `prev_ir_path`, `source_scope`, `only`, `no_keys`, `fail_on`)
  - `zones` (IPMS 1/2 `bimmux zones derive` written out-of-band to `out_path` with `filter`, `gross_scheme`, `net_scheme`, `only_gross`, `only_net`, `above_grade_only`)
  - `guard` (read-only `bimmux guard status`)
- `bimmux_export` — read-only-safe batch `bimmux export` (`list`, `plan`, `run`)

Prefer direct CLI pipes whenever shell execution is available.

---

## 7. Self-Recovery Error Loop & Audit Logs

Every CLI failure (`--json`) emits a structured envelope (`code`, `message`, `retryable`, `hint`, `context.available[]`):

| Exit Code | Meaning | Agent Recovery |
| --- | --- | --- |
| `0` | Success | Continue |
| `2` | Client pre-flight error (`SHORT_CURVE`, `UNCLOSED_LOOP`, `AMBIGUOUS_TARGET`, `INVALID_GEOMETRY`, `ONLY_NO_MATCHES`), `verify` mismatch, `compare` diff, `audit --fail-on`, or `clash --fail-on-clash` | Fix exact JSONPath `error.context.path`, add `--target`, check `--only` mask, or resolve reported mismatches/clashes |
| `3` | `DAEMON_UNREACHABLE` / `REVIT_UI_TIMEOUT` (`retryable: true`) | Run `bimmux up` or dismiss blocking Revit modal dialog, then retry |
| `4` | `DOC_MISMATCH`, `READ_ONLY_GUARD`, `MISSING_LEVEL`, `MISSING_TYPE`, `MAX_PATH_EXCEEDED` | Follow `error.hint` verbatim (pick from `context.available[]`, shorten path, unlock the guard or change `target.mode` with the user's permission) |
| `5` | Partial `apply` (`--keep-going` or drawing failure) | Inspect `result.failed_elements[]` (or `result.results[]` where `action == "failed"`) |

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
`bimmux doctor` also runs a 24h-cached version check (disable via `BIMMUX_NO_UPDATE_CHECK=1`).
