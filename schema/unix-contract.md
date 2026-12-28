# `bimmux` UNIX Stream Contract & Local RPC Protocol (v0.1)

This specification defines how producers (3D adapters / scripts), UNIX filters (structural FEA, insolation, AGR compliance), the `bimmux` CLI, and the `Bimmux.RevitDaemon` communicate reliably without bloating LLM context or crashing Revit.

---

## 1. UNIX Pipeline Contract (`stdin` / `stdout` / `stderr`)

Every `bimmux-*` command obeys strict UNIX filter semantics:

1. **`stdout` is machine-readable data only:**
   - Default for producers and filters: valid **Scene/BIM IR JSON** (`scene-ir.v0.1.json` through `scene-ir.v0.4.json`), or optional **NDJSON** (`--ndjson`) where line 1 is the header envelope (including `annotation_types` and `drawings` when present in v0.4) and subsequent lines are individual `element` objects.
   - Default for sink commands (`plan`, `apply`, `doctor`, `targets`): concise human-readable summary on TTY, or compact JSON when `--json` is passed (or when `stdout` is not a TTY).
2. **`stderr` is diagnostics/logs only:**
   - Human progress lines or structured JSON logs (`--log-format json`), never mixed into `stdout`.
3. **File & pipe symmetry:**
   - Every command accepts `[FILE | -]` (defaulting to `stdin` when piped) and `-o / --out <PATH>` (defaulting to `stdout`).
4. **Forward-compatible pass-through:**
   - Filters **must preserve** unknown top-level keys, unknown element fields, `extensions`, existing `parameters`, and prior `annotations[]` from earlier filters in the pipeline.
   - Filters only **append** to `element.annotations[]` and top-level `diagnostics[]`.

### Standard Exit Codes

| Code | Meaning | Typical Action by Agent / Script |
| --- | --- | --- |
| `0` | Success (no blocking errors; `plan` had zero drift when `--detailed-exitcode` is off) | Continue pipeline |
| `1` | Unexpected internal error / I/O failure | Inspect `stderr`, retry or report |
| `2` | Validation / schema / mapping / normative failure (or non-empty diff with `plan --detailed-exitcode`) | Fix IR, mapping, or model parameters |
| `3` | Target Revit daemon unreachable / no matching PID / Revit starting up | Run `bimmux up` or `bimmux doctor` |
| `4` | Revit API transaction failure / document read-only / modal dialog blocked | Inspect `warnings[]` & `errors[]` in JSON response |
| `5` | Partial apply (some elements created/updated, others failed or fell back to Mesh when `--strict` is set) | Inspect per-element `results[]` |

---

## 2. Deterministic Element Identity (`sync_key` & `content_hash`)

### `sync_key` Rules
- Required on every element, drawing view (`drawings.views[]`), and drawing item (`drawings.items[]`), unique across all three arrays in a document.
- Hierarchical, readable, ASCII (`^[A-Za-z0-9._:/-]+$`, max 200 chars):
  - Good: `level/L01`, `grid/A`, `core/wall/north_L01`, `facade/west/panel_04_12`, `massing/podium`
  - Bad: random UUIDs regenerated on each script run (breaks idempotency).
- **Pruning scope:** `bimmux apply --prune` only deletes Revit elements whose `ExtensibleStorage` `source_id` matches the incoming IR's `source.id` and whose `sync_key` is absent from the incoming IR. Manually modeled Revit elements (without `BimmuxTrackSchema`) and native Revit elements adopted into `bimmux` (`BimmuxOwnershipSchema` `origin_owner = "adopted_native"`) are **never** deleted by `--prune` (skipped adopted native elements are reported with a `PRUNE_SKIPPED_ADOPTED_NATIVE` warning; elements adopted before ownership tracking was added have no owner record and can still be pruned).

### Scene/BIM IR v0.4: 2D Drawings & Annotations
- **Strict superset of v0.3:** Top-level `annotation_types[]` (keyed by `(kind, name)`) and `drawings: { complete, views[], items[] }` require `"schema_version": "0.4"`. Including either key in a `0.1`–`0.3` document is an error (`DRAWING_REQUIRES_V04`, exit `2`). Producers emit `"0.4"` only when either key is present.
- **Separate from 3D `elements[]`:** Drawing view and item kinds (`floor_plan`, `ceiling_plan`, `section`, `elevation`, `detail`, `drafting`, `sheet`, `text_note`, `detail_line`, `filled_region`, `revision_cloud`, `tag`, `spot`, `dimension`, `viewport`, `annotation_symbol`) are forbidden inside `elements[]` (`DRAWING_KIND_IN_ELEMENTS`, exit `2`).
- **View-local 2D coordinates:** 2D coordinates are view-local in document `units`, except on a `sheet` where coordinates are always paper `mm`. Fields ending in `_mm` are always in `mm`. Angles are counter-clockwise degrees. Text line breaks use `\n`. Field absent preserves the existing value (or default on create); explicit `null` clears it.
- **Prune isolation (`<source.id>#drawings`):** Tracked drawing objects use tracking namespace `<source.id>#drawings` so applying a v0.1–v0.3 file with `--prune` never deletes drawing objects. An absent `drawings` key means "not transferred", never "delete". Drawing pruning requires `--prune`, `drawings.complete == true`, non-empty `source.id`, and zero drawing failures. Partial `--only` output always forces `drawings.complete = false`.
- **Hashing & 3D ETag:** Each entry in `drawings.views[]` and `drawings.items[]` receives a canonical `content_hash` via the same `compute_canonical_hash` rules. The document 3D geometry ETag (`compute_document_geom_etag`) ignores `drawings` and `annotation_types`, so a v0.4 document yields the exact same 3D ETag as an equivalent v0.3 document.

### Canonical `content_hash`
- Algorithm: `SHA-256` lowercase hex (64 chars) over canonical UTF-8 JSON (sorted object keys, no insignificant whitespace, floats rounded to `1e-4` in document units, `0.0` normalized from `-0.0`).
- **Included fields:** `kind`, semantic geometry (`curve`, `boundary`, `openings`, `elevation`, `base_point`, `location`, `adaptive_points`, `geometry_ref.sha256`, `mesh`), `level`, `top_level`, `height`, `offset`, `base_offset`, `top_offset`, `type_name`, `family_name`, `category`, `material`, `structural`, `flipped`, `location_line`, `rotation_deg`, `host_sync_key`, `name`, `parameters`.
- **Excluded by default:** `revit` (output metadata), `layer`, `extensions`, `annotations` (unless `write_parameters` is present or `--apply-annotations` is enabled), `content_hash` itself.

---

## 3. Out-of-Band Heavy Geometry Convention

Never push large BREPs or dense meshes through LLM tool arguments:
1. Producers write complex BREPs/meshes to `.bimmux/blobs/<sha256>.3dm` (or `.sat` / `.obj` / `.glb`) alongside the IR file.
2. Elements reference them via `geometry_ref: { "format": "3dm", "path": ".bimmux/blobs/<sha256>.3dm", "sha256": "..." }`.
3. `Bimmux.RevitDaemon` reads directly from the local filesystem using `Autodesk.Revit.DB.ShapeImporter` (with fallback to `TessellatedShapeBuilder` if `fallback_mesh` is present or BRep tessellation is needed).

---

## 4. Local RPC Transport (CLI ↔ `Bimmux.RevitDaemon`)

### Discovery Directory
`%LOCALAPPDATA%\bimmux\instances\<pid>.json`

Written on Revit `OnStartup`, updated on `ApplicationInitialized` / `DocumentOpened` / `DocumentClosed` / `DocumentSaved`, and deleted cleanly on `OnShutdown`. CLI also verifies PID liveness via OS process check to ignore stale files after a crash.

```json
{
  "schema_version": "0.1",
  "pid": 12345,
  "pipe_name": "bimmux-revit-12345",
  "revit_version": "2026",
  "revit_build": "26.4.0.0",
  "revit_name": "Autodesk Revit 2026",
  "daemon_version": "0.1.0",
  "started_at": "2026-12-14T01:55:00Z",
  "initialized": true,
  "active_document": "Project1.rvt",
  "open_documents": ["Project1.rvt"]
}
```

### Wire Framing (Windows Named Pipe `\\.\pipe\bimmux-revit-<pid>`)
- **Transport:** Bidirectional byte-stream Windows Named Pipe (`PipeDirection.InOut`, `PipeOptions.Asynchronous`), local user ACL only.
- **Framing:** Newline-delimited UTF-8 JSON (`\n` terminated, single line per request/response).
- **Request envelope:**
  ```json
  {"id":"1","method":"ping","params":{}}
  ```
- **Response envelope:**
  ```json
  {"id":"1","ok":true,"result":{...},"warnings":[],"latency_ms":1.4}
  ```
  Or on error (both daemon RPC and `bimmux --json` CLI errors emit structured agent-actionable envelopes):
  ```json
  {
    "ok": false,
    "exit_code": 4,
    "req_id": "cli-12345-1797249049160",
    "error": {
      "code": "MISSING_TYPE",
      "message": "WallType 'Wall_300' was not found in the active document.",
      "retryable": false,
      "hint": "Pass --fallback-types, update mapping.yaml, or pick one of context.available[] from 'bimmux pull --catalog'.",
      "context": { "kind": "wall", "requested": "Wall_300", "available": ["Generic - 200mm", "Exterior - Brick on Mtl. Stud"] }
    },
    "warnings": []
  }
  ```

### Daemon RPC Methods

| Method | Thread | Milestone | Purpose |
| --- | --- | --- | --- |
| `ping` | Pipe background thread (`< 2 ms`) | **M1 (`ARC-26`)** | Instant liveness check even if Revit UI thread is busy or on Home Screen. |
| `info` | UI thread (`ExternalEvent`) w/ Home Screen fallback | **M1 (`ARC-26`)** | Live Revit version, build, active document, open documents list, active view, `ui_thread_dispatched` status. |
| `catalog` | UI thread (`ExternalEvent`) | **M1 (`ARC-27`)** | Lists levels, wall/floor/roof types, loaded family symbols, project units & `Project Base Point`. |
| `pull` | UI thread (`ExternalEvent`) | **M1 (`ARC-27` / `ARC-36`)** | Exports tracked/filtered elements into Scene/BIM IR v0.1 (`--include-inserts`, `--include-links`). |
| `plan` | UI thread (`ExternalEvent`) | **M1 (`ARC-27`)** | Dry-run diff against `ExtensibleStorage` tracking + type/level preflight check. |
| `apply` | UI thread (`ExternalEvent` + `TransactionGroup` + `IFailuresPreprocessor`) | **M1 (`ARC-27`/`ARC-29`/`ARC-40`)** | Idempotent create/update/prune with per-element `error_code`/`hint`/`context.available` on partial failure. |
| `capture_views` | UI thread (`ExternalEvent`) | **M3 (`ARC-35`)** | Auto-creates/reuses `View3D` + tight `SectionBox` around `sync_keys[]` and exports PNG. |
| `export_catalog` / `batch_export` | UI thread (`ExternalEvent`, read-only safe) | **M3 (`ARC-38`)** | ProSheets-class batch PDF/DWG/PNG/CSV/IFC/NWC + SHA-256 `release_manifest.json` + `.zip`. |
| `pull_clash_geometry` | UI thread (`ExternalEvent`, read-only safe) | **M3 (`ARC-41`)** | Streams world-space triangulated meshes (host + `RevitLinkInstance` transforms), 22-char `IfcGuid` (`ExportUtils.GetExportId`), `HostId`, and `JoinGeometryUtils` pairs directly to a temp file for the Rust `parry3d-f64`/`rstar`/`rayon` clash engine. |

---

## 5. Observability, Audit Logging & Agent-Actionable Error Codes (`ARC-40`)

### Log Files & Rotation (`%LOCALAPPDATA%\bimmux\`)
- **`events.jsonl`** (rotated at **5 MB × 3** backups: `.1`, `.2`, `.3`): Structured NDJSON audit trail combining every non-ping-ok Revit daemon RPC (`source: "revit-daemon"`, with `req_id`, `pid`, `revit_version`, `method`, `doc`, `ok`, `error_code`, `retryable`, `latency_ms`, `warnings_count`, `summary`, `failed_keys[]`, `warnings_sample[]`) and every client-side CLI error (`source: "cli"`, e.g. `SHORT_CURVE`, `UNCLOSED_LOOP`, `AMBIGUOUS_TARGET`, `DAEMON_UNREACHABLE`).
- **`daemon.log`** (rotated at **5 MB × 3**): Process lifecycle, `ExternalEvent` dispatch, and unhandled Revit exception traces.
- **Query CLI:** `bimmux logs [--tail 40] [--errors] [--method <m>] [--since 1h] [--daemon] [--clear] [--json]`.

### Standard Structured Error Codes

| Code | Exit | Retryable | Trigger & Agent Recovery |
| --- | --- | --- | --- |
| `SHORT_CURVE` | `2` | `false` | Curve length `< 1 mm` (caught instantly client-side in `ir.rs` & server-side in `GeometryConverter.cs`); returns `context.path` + `length_mm`. |
| `UNCLOSED_LOOP` | `2` | `false` | Boundary/profile loop end-to-start gap `> 5 mm`; returns `context.path` + `gap_mm`. |
| `DRAWING_REQUIRES_V04` | `2` | `false` | Top-level `drawings` or `annotation_types` appeared in a `0.1`–`0.3` document; set `"schema_version": "0.4"`. |
| `DRAWING_KIND_IN_ELEMENTS` | `2` | `false` | A 2D drawing view or item `kind` appeared inside `elements[]`; move it into `drawings.views[]` or `drawings.items[]`. |
| `INVALID_DRAWING` | `2` | `false` | Malformed drawing object, non-finite number, parent view cycle, short 2D curve (`< 1 mm`), open region loop (`> 5 mm`), invalid section line/range, or blank/oversized text (`> 4000` chars). |
| `DRAWING_VIEW_MISSING` | `2` | `false` | A drawing view or item references an unknown `view_key`, `parent_view_key`, `host_view_key`, or `sheet_key`. |
| `DRAWING_TYPE_MISSING` | `2` | `false` | A drawing item or annotation type references an undefined entry in `annotation_types[]`. |
| `DRAWING_UNSUPPORTED` | `5` | `false` | A valid v0.4 drawing kind is not yet supported by the target executor; fails per item and disables drawing pruning. |
| `AMBIGUOUS_TARGET` | `2` | `false` | Multiple live Revit daemons running without `--target`; returns `context.targets[]` with PID/year/doc. |
| `DAEMON_UNREACHABLE` / `PIPE_ERROR` | `3` | `true` | No live daemon or pipe dropped; run `bimmux up --revit <year>` or `bimmux targets`. |
| `REVIT_UI_TIMEOUT` / `REVIT_EVENT_REJECTED` | `3` | `true` | Revit modal dialog open or UI thread busy; dismiss modal dialog and retry. |
| `DOC_MISMATCH` | `4` | `false` | `--doc <pattern>` does not match active Revit document; returns `context.active_document`. |
| `READ_ONLY_GUARD` | `4` | `false` | Target document/PID/version locked in `guards.json`; switch target or run `bimmux guard unlock`. |
| `MISSING_LEVEL` / `MISSING_TYPE` | `4` / `5` | `false` | Requested level or Revit type missing; returns `context.available[]` (up to 15 real model names) + concrete `hint`. |
| `MAX_PATH_EXCEEDED` | `4` | `false` | Output path exceeds Windows `260`-char limit on `.NET 4.8` (Revit 2024); shorten `--out` or naming template. |
