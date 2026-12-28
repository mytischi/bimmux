# Universal BIM-Ready CAD Modeling Contract for AI Agents

> How to author 3D geometry in **Rhino 8/9**, **Blender**, **SketchUp**, **CadQuery / build123d**, and **Python (`bimmux_py`)** so every element transfers into native **Autodesk Revit** BIM elements via `bimmux` cleanly, idempotently, and without manual rebuilding.

This file is the contract for single elements. For the whole job (sources, datum, questions to ask, checks, transfer to an
existing Revit file) read [building-modeling-workflow.md](building-modeling-workflow.md) first.

---

## Why This Contract Exists

Most CAD-to-BIM failures happen **before** Revit is ever touched: agents hand-extrude walls as triangulated meshes, export at UTM/survey coordinates `500 km` from `(0, 0, 0)`, emit random `uuid4` identifiers, or boolean-cut rectangular door holes out of solid slabs. Revit then rejects curves below `ShortCurveTolerance`, fails wall joins, or creates uneditable `DirectShape` blobs.

Follow the **5 Pillars** below at generation time and enforce them mechanically with `bimmux-audit --profile bim-ready --fail-on fail`.

---

## Pillar 1 — Structural Skeleton Primitives (Native First, Brep Last)

Model every building component using its **parametric driving primitive** (centerline, structural axis, planar boundary loop, or insertion point), **not** its finished 3D solid. Let Revit instantiate the native compound assembly, join miters, and cut hosted openings.

| Building Component | Canonical CAD / IR Primitive | Scene IR `kind` | Native Revit Result | NEVER Model As |
| --- | --- | --- | --- | --- |
| **Walls** | Clean 2D/3D centerline (`line` or `arc`) + optional closed vertical `profile` polygon | `wall` | Native `Wall` (`Wall.Create`) with compound layers & auto-joins | Hand-extruded rectangular boxes, meshes, or `DirectShape` (`OST_Walls`) |
| **Floors / Roofs / Ceilings** | Closed planar polygon: **CCW** outer `boundary`, **CW** inner `openings[]` | `floor`, `roof`, `ceiling` | Native `Floor` / `FootPrintRoof` / `Ceiling` with editable sketch | Raw triangulated slab meshes or extruded solids |
| **Columns** | Single vertical or slanted structural axis (`base_point` + `top_point` / `top_level`) | `column` | Native `FamilyInstance` (`StructuralColumn`) | Extruded cylinders or rectangular prisms |
| **Beams / Framing** | Single 3D structural axis (`curve`: `start` → `end`) | `beam` | Native `FamilyInstance` (`StructuralFraming`) | Extruded I-beam meshes or sweeps |
| **Doors / Windows** | Insertion point/block (`location`, `rotation_deg`) + `host_sync_key` | `family_instance` | Wall-hosted native `Door` / `Window` that auto-cuts host wall | Boolean-cut wall holes or unhosted floating meshes |
| **Furniture / Equipment / Fixtures** | Insertion point/block (`location`, `rotation_deg`, `level`) | `family_instance` | Native loadable `FamilyInstance` | Unreferenced raw mesh copies per instance |
| **Reusable Custom Form** | Clean BRep/mesh with `family_name` & `category` | `component_family` | Generated loadable `.rfa` family | Repeated copy-pasted `DirectShape` meshes |
| **Freeform / Sculptural / Mechanical** | Clean manifold BRep (`.3dm` `geometry_ref`) or watertight `mesh` | `direct_shape` | `DirectShape` (`OST_GenericModel`, `OST_Mass`, `OST_CurtainWallPanels`) | Never tag walls/floors/columns/beams as `direct_shape` |

**Rule of thumb:** Reserve `direct_shape` **strictly** for truly freeform sculptural, organic, double-curved facade, or bespoke mechanical geometry that has no native Revit family equivalent. Any `direct_shape` assigned a native structural/architectural category (`OST_Walls`, `OST_Floors`, `OST_Roofs`, `OST_Ceilings`, `OST_Columns`, `OST_StructuralColumns`, `OST_StructuralFraming`) triggers `DIRECT_SHAPE_OVERUSE`.

---

## Pillar 2 — Coordinate & Level Hygiene

Revit's internal geometry kernel stores coordinates in decimal feet and degrades sharply beyond its **20-mile (`~32 km`) precision radius**; even at several kilometers, float jitter breaks loop closure, wall miters, and ray/mesh clash accuracy.

1. **Explicit canonical units:** Author in **millimeters (`units: "mm"`)** (recommended for architecture/BIM) or canonical SI **meters (`units: "m"`)** in Scene/BIM IR v0.1. Never mix units or rely on implicit scene scaling.
2. **Stay near Project Base Point `(0, 0, 0)`:** Keep the entire building footprint centered near `(0, 0, 0)` and **strictly `< 500 m` from the origin** (enforced as a hard `fail` by `LARGE_COORDINATES`).
   - If the site uses real-world survey / UTM / Moscow-MGG coordinates, store the translation and true-north rotation in `coord_system` (`origin: "project_base"`, `offset: [dx, dy, dz]`, `rotation_deg`), **never** bake `500,000 m` offsets into raw vertices.
3. **Declare datums FIRST:** Emit every `level` and `grid` element at the top of `elements[]` before any wall, slab, column, beam, or insert references them. Every `level` and `top_level` string must match a declared `kind: "level"` element (`MISSING_LEVEL_DECLARATION`).
4. **Snap elevations cleanly (`ΔZ = 0`):**
   - Wall curves, column `base_point`, and slab `boundary` vertices must sit at the exact Z elevation of their declared `level` (`ΔZ = 0`).
   - Use explicit `base_offset`, `top_offset`, or `offset` **only** when a physical step (e.g., recessed wet zone `-50 mm` or parapet `+1200 mm`) is intentional; floating curves with `base_offset == 0` fail `FLOATING_ELEMENT`.

---

## Pillar 3 — Semantic Identity & Type Binding at Birth

Idempotent sync (`bimmux plan` / `bimmux apply --prune`) tracks elements across edits via Revit `ExtensibleStorage` keyed on `sync_key`. Identity and Revit type binding must be assigned **when the geometry is created**, never guessed post-hoc.

### 1. Deterministic Hierarchical `sync_key`

- Pattern: `^[A-Za-z0-9._:/-]+$` (ASCII, max 200 chars), structured as `<discipline>/<level>/<kind>/<semantic_slot>`:
  - **Good:** `level/L01`, `grid/A`, `arch/L1/wall/core_north`, `str/L2/col/A-1`, `arch/L1/door/D01`, `facade/west/panel_04_12`
  - **Forbidden (`NON_DETERMINISTIC_KEY`):**
    - Random UUIDs / hex GUIDs (`uuid4()`, `550e8400-e29b-41d4-a716-446655440000`, 32-char hex hashes) — regenerated on every run, breaking idempotency and causing churn/deletions under `--prune`.
    - Generic CAD auto-names (`obj_1`, `mesh_0`, `Box.001`, `Cube.002`, `Solid_1`, `Group_3`, `Unnamed_1`, `Default_1`).

### 2. Query the Target Revit Catalog FIRST

Never invent Revit type or family names from memory. Always pull the live catalog from the target Revit template before generating geometry:

```powershell
bimmux --target 2024 --doc MyModel pull --catalog --out catalog.json
```

Read real `levels[]`, `wall_types[]`, `floor_types[]`, `roof_types[]`, and `family_symbols[]` from `catalog.json` and bind concrete `type_name` (and `family_name` for `column`, `beam`, `family_instance`) on every native element (`MISSING_TYPE_NAME`).

### 3. Per-CAD Metadata Binding Conventions

Attach BIM metadata directly inside each authoring tool so `bimmux` adapters emit clean, typed IR automatically:

#### Rhino 8/9 (`bimmux-rhino read` / `bimmux-rhino live pull`)
- **Layer hierarchy:** `<DISCIPLINE>::<LEVEL>::<KIND>` (e.g. `ARCH::L1::WALL`, `ARCH::L1::FLOOR`, `STR::L2::COL`, `STR::L2::BEAM`, `DATUM::LEVEL`, `DATUM::GRID`).
- **Object `UserText` keys:**
  - Canonical contract keys: `bimmux.sync_key`, `bimmux.kind`, `bimmux.type_name`, `bimmux.family_name`, `bimmux.level`, `bimmux.host_sync_key`
  - Current `bimmux-rhino` adapter native keys (also accepted via `mapping.yaml` `match.user_text`): `bimmux_sync_key`, `bimmux_kind`, `bimmux_type`, `bimmux_family`, `bimmux_level`, `bimmux_top_level`, `bimmux_height`, `bimmux_param:<RevitParamName>`
- **Geometry:** Put wall/beam/grid centerlines as clean `LineCurve`/`ArcCurve` objects, slabs as closed planar polylines, columns as `Point` or vertical axis curves, and inserts as `InstanceReferenceGeometry` (Blocks).

#### Blender 4.x/5.x (`bimmux-blender read`)
- **Collection hierarchy:** Organize by discipline/level/kind (e.g. `ARCH_L1_Walls`, `ARCH_L1_Floors`, `STR_L2_Columns`, `STR_L2_Beams`).
- **Object Custom Properties (`bimmux_*`):**
  - `bimmux_sync_key` (e.g. `arch/L1/wall/core_north`)
  - `bimmux_kind` (`wall`, `floor`, `roof`, `ceiling`, `beam`, `grid`, `component_family`, `direct_shape`)
  - `bimmux_level`, `bimmux_type`, `bimmux_family`, `bimmux_category`, `bimmux_height`, `bimmux_host_sync_key`
- **Geometry:** Author walls, beams, grids, and slab boundaries as Blender `CURVE` objects (not extruded `MESH` cubes). Reserve `MESH` objects strictly for `component_family` or sculptural `direct_shape`.

#### SketchUp 2021–2026 (`bimmux-sketchup read` / `bimmux-sketchup live pull`)
- **Tags / Layers:** Semantic tags such as `ARCH-L1-Wall`, `ARCH-L1-Floor`, `STR-L2-Column`, `ARCH-L1-Furniture` (never leave geometry on `Untagged` / loose faces).
- **Entity `AttributeDictionary("bimmux")` on every `Group` or `ComponentInstance`:**
  - `sync_key`, `kind`, `type_name`, `family_name`, `level`, `category`, `host_sync_key`, `parameters_json`
- **Geometry:** Wrap every semantic element in a named `Group` or `ComponentInstance` with clean axis/origin placement; avoid loose ungrouped faces or deeply nested anonymous groups.

#### CadQuery / build123d / Python (`bimmux_py`)
- **Emit Scene/BIM IR directly via `bimmux_py.Scene`** — do **not** export parametric walls or slabs as `.step`/`.stl` meshes!
- Use `add_level()`, `add_grid()`, `add_wall()`, `add_wall_profile()`, `add_floor()`, `add_roof()`, `add_ceiling()`, `add_column()`, `add_beam()`, `add_family_instance()` with explicit `sync_key`, `type_name`, `family_name`, `level`, `top_level`, and `host_sync_key`.
- Reserve `Scene.add_cad(sync_key, cad_obj, category="OST_GenericModel", ...)` strictly for genuine CadQuery / build123d OCCT BRep forms (custom sculptural canopies, ornamental joints, bespoke mechanical parts).

```python
from bimmux_py import Scene, rect_loop

s = Scene("arch-building-a", units="mm")
s.add_level("level/L01", 0, name="L01")
s.add_level("level/L02", 3600, name="L02")
s.add_grid("grid/A", (0, -1000, 0), (0, 9000, 0), name="A")

s.add_wall(
    "arch/L1/wall/core_north",
    (0, 8000, 0),
    (12000, 8000, 0),
    level="L01",
    top_level="L02",
    type_name="Generic - 200mm",
    structural=True,
)
s.add_floor(
    "arch/L2/floor/main",
    rect_loop(0, 0, 12000, 8000, z=3600, ccw=True),
    level="L02",
    openings=[rect_loop(4500, 2500, 3000, 3000, z=3600, ccw=False)],
    type_name="Generic - 250mm",
    structural=True,
)
s.add_column(
    "str/L1/col/A-1",
    (6000, 4000, 0),
    level="L01",
    top_level="L02",
    family_name="Concrete-Rectangular-Column",
    type_name="400 x 400mm",
)
s.add_family_instance(
    "arch/L1/door/D01",
    family_name="M_Single-Flush",
    type_name="0915 x 2134mm",
    location=(6000, 8000, 0),
    level="L01",
    host_sync_key="arch/L1/wall/core_north",
)
s.emit()
```

---

## Pillar 4 — Revit API Topological Constraints

Respect these hard geometric tolerances so Revit API creation (`Wall.Create`, `Floor.Create`, `NewFamilyInstance`) succeeds on the first pass:

1. **Minimum segment length `>= 5 mm` (`0.005 m`):**
   - Every curve, beam/column/grid axis, polygon edge, opening edge, and vertical wall `profile` edge must be `>= 5 mm` (comfortably above Revit's `ShortCurveTolerance` of `~0.8 mm` / `1/32"`).
   - Micro-fillets, duplicate vertices, or tiny boolean slivers `< 5 mm` immediately fail `SHORT_SEGMENT`.
2. **Closed loop endpoint gap `< 0.5 mm` (`0.0005 m`):**
   - Head-to-tail endpoints in `boundary`, `openings[]`, and `profile` loops must match within `< 0.5 mm`.
   - Outer loops must be **CCW** in plan, inner `openings[]` must be **CW**, strictly inside the parent boundary, and free of self-intersections (`SLAB_GEOMETRY`).
3. **Clean wall joints (L-corners & T-junctions):**
   - Wall centerlines must meet cleanly **axis-to-axis** at L-corners and T-junctions (`gap == 0`) so Revit auto-miters walls cleanly.
   - Avoid corner micro-gaps (`15–450 mm`, flagged by `WALL_CORNER_GAP`), overlapping parallel walls (`DUPLICATE_OVERLAP`), and unsplit X-crossing axes (split intersecting partitions cleanly at the junction node).
4. **Hosted openings — NEVER manual boolean wall cuts:**
   - Place doors and windows as `family_instance` elements with `host_sync_key` pointing to an existing wall in `elements[]` (or `kind: "opening"` with `host_sync_key` for bare architectural wall openings).
   - Never manually subtract rectangular boxes from wall solids. Broken or missing `host_sync_key` triggers `UNHOSTED_INSERT`.

---

## Pillar 5 — Two-Loop Agent Verification Workflow

Never generate an entire multi-story building blindly and dump it into Revit in one shot. Use a **two-loop verification discipline**:

### Loop 1 — Instant Spawn Guardrail (`< 5 ms` per element)

Validate every generated element incrementally against the frozen model while authoring, catching spatial clashes and degenerate geometry immediately at spawn time:

- **In Python (`bimmux_py`):**
  ```python
  from bimmux_py import Scene

  frozen = Scene.load("frozen_structure.ir.json")
  s = Scene(
      "arch-L2-interiors",
      units="mm",
      guardrail=True,
      base_scene=frozen,
      strict_guardrail=True,
  )
  # Every add_wall / add_column / add_beam validates incrementally (< 5 ms)
  ```
- **In any CAD / CLI producer:**
  ```powershell
  python emit_next_element.py | bimmux clash --base frozen.ir.json --incremental - --fail-on-clash --json
  ```

### Loop 2 — Floor / Section Stage Gate (Before `bimmux apply`)

Before synchronizing any completed floor, core, or zone to Revit, run the full deterministic + visual stage gate:

```powershell
# 1. Strict BIM-ready CAD contract + 3D spatial/topology audit (exit 2 on fail)
python gen_floor.py --out floor_L2.ir.json
bimmux-audit floor_L2.ir.json --profile bim-ready --report audit_L2.json --fail-on fail

# 2. Exact multithreaded Rust 3D triangle-mesh clash gate (exit 2 on clash)
bimmux clash --set-a floor_L2.ir.json --set-b structure.ir.json --fail-on-clash --json

# 3. 6-view Set-of-Mark visual verification (+ Before/After --diff)
bimmux-inspect floor_L2.ir.json --diff floor_L2_prev.ir.json --out inspect_L2.png --manifest inspect_L2.json

# 4. Dry-run plan -> idempotent apply -> native Revit 3D verification screenshot
bimmux --target 2024 --doc MyModel plan floor_L2.ir.json --json
bimmux --target 2024 --doc MyModel apply floor_L2.ir.json --json
bimmux --target 2024 --doc MyModel capture --out revit_L2.png --view iso3d
```

Add `--prune` only when the file holds **everything** of its `source.id`. `--prune` deletes tracked elements of that source
that are missing from the file, so one floor of a larger model would delete the other floors.

For final delivery / zero-warning sign-off, tighten step 1 to `--fail-on warn`.

---

## Audit Rule Code Reference (`--profile bim-ready`)

Running `bimmux-audit --profile bim-ready` executes all `standard` 3D spatial/topology checks **plus** the 7 BIM-ready contract rules below. Every defect emits a structured JSON entry with `code`, `status`, exact JSONPath `path`, `location` (when derivable), `metrics`, and an actionable `hint`.

| Rule Code | Severity | Threshold / Trigger | JSONPath Target | Fix Pattern |
| --- | --- | --- | --- | --- |
| `LARGE_COORDINATES` | `fail` | Any coordinate, point, vertex, or `bbox` corner (`start`, `end`, `center`, `base`/`base_point`, `top`/`top_point`, `location`, `boundary`, `openings`, `profile`, `mesh.vertices`, `bbox`) with XY or 3D distance `> 500.0 m` from `(0, 0, 0)` | `$.elements[i].<geom_path>` | Translate geometry near Project Base Point `(0, 0, 0)` within `< 500 m`; put survey/GIS offset in `coord_system.offset`. |
| `NON_DETERMINISTIC_KEY` | `warn` | `sync_key` matches UUID/GUID (`8-4-4-4-12` hex) or 32-char hex string, OR generic CAD auto-name (`obj_1`, `mesh_0`, `Box.001`, `Cube.002`, `solid_1`, `unnamed_1`, `default-1`, etc.) | `$.elements[i].sync_key` | Replace with a stable hierarchical key such as `arch/L1/wall/north_01` or `str/L2/col/A-1`. |
| `SHORT_SEGMENT` | `fail` | Any curve/axis (`wall`, `beam`, `grid`, `arc`, `nurbs`, `column` `base`→`top`) or edge of `boundary`, `openings[*]`, `profile`, `polyline`/`points` with length `< 5.0 mm` (`0.005 m`) | `$.elements[i].curve` / `$.elements[i].boundary[j]` / `$.elements[i].openings[k][j]` | Remove degenerate vertices/micro-slivers or increase segment length to `>= 5 mm`. |
| `MISSING_LEVEL_DECLARATION` | `warn` | Element specifies `level` or `top_level` whose name/key is not declared by any `kind: "level"` element in `elements[]` | `$.elements[i].level` or `$.elements[i].top_level` | Declare the `kind: "level"` element first in `elements[]` with matching `name` (or `sync_key`). |
| `DIRECT_SHAPE_OVERUSE` | `warn` | `kind: "direct_shape"` with native architectural/structural `category` (`OST_Walls`, `OST_Floors`, `OST_Roofs`, `OST_Ceilings`, `OST_Columns`, `OST_StructuralColumns`, `OST_StructuralFraming`, or readable aliases `Walls`, `Floors`, `Roofs`, `Ceilings`, `Columns`, `Structural Columns`, `Structural Framing`) | `$.elements[i].category` | Remodel as native parametric `kind` (`wall`, `floor`, `roof`, `ceiling`, `column`, `beam`); reserve `direct_shape` for freeform forms. |
| `UNHOSTED_INSERT` | `fail` / `warn` | **`fail`:** element sets `host_sync_key` that does not exist in `elements[*].sync_key`. **`warn`:** `kind: "family_instance"` has no `host_sync_key` and matches a door/window (`OST_Doors`, `OST_Windows`, `door`, `window`, `двер`, `окн`) | `$.elements[i].host_sync_key` | Declare the target host wall in `elements[]` and bind its exact `sync_key` to `host_sync_key`. |
| `MISSING_TYPE_NAME` | `warn` | Native element (`wall`, `floor`, `roof`, `ceiling`, `column`, `beam`, `family_instance`) missing non-empty `type_name`; or `column` / `beam` / `family_instance` missing non-empty `family_name` | `$.elements[i].type_name` or `$.elements[i].family_name` | Query `bimmux pull --catalog` and bind concrete `type_name` / `family_name` from the target Revit project. |

### Inherited `standard` Spatial & Topology Rules

These rules run under both `--profile standard` (default) and `--profile bim-ready`:

| Rule Code | Severity | Meaning |
| --- | --- | --- |
| `FLOATING_ELEMENT` | `fail` | Wall/column base Z deviates `> 50 mm` from its declared level (with `base_offset == 0`), or beam has neither end supported. |
| `SLAB_GEOMETRY` | `fail` | Slab boundary/opening loop unclosed (`gap > 5 mm`), self-intersecting, or opening falls outside parent slab. |
| `DUPLICATE_OVERLAP` | `fail` | Two walls or two columns overlap within `< 150 mm` / `< 200 mm`. |
| `WALL_CORNER_GAP` | `warn` | Wall endpoints stop `15–450 mm` short of closing a corner or T-junction. |
| `Z_GAP_TO_SLAB` | `warn` | Wall top stops `20–1200 mm` below an overhead slab. |
| `CLASH_3D` | `warn` | Wall top protrudes `> 150 mm` above an overhead slab. |
| `CLEAR_HEIGHT` | `warn` | Wall height is `< 2400 mm`. |
| `TINY_ELEMENT` | `warn` | Wall length is `< 100 mm`. |

---

## Scene/BIM IR v0.3 Parametric Family Forms (`family_definitions[].parametric.forms`)

Reusable loadable families (`family_definitions[]`) in `schema/scene-ir.v0.3.json` support three native Tier-2 `parametric_form` kinds, each with an optional triangulated `fallback_mesh` and `is_void` flag (`cuts_form_ids`):

- **`box_extrusion`**: axis-aligned parametric prism (`x0`, `x1`, `y0`, `y1`, `z0`, `z1` as numbers or formulas).
- **`polygon_extrusion`**: arbitrary closed outer contour `profile` (plus optional `holes`) extruded from `from` to `to` along `plane` (`xy`: `(u, v, w)`, `xz`: `(u, -w, v)`, `yz`: `(w, u, v)`).
- **`blend`**: loft/transition between two parallel closed contours at distinct offsets `from` (base) and `to` (top) along `plane` (`xy`, `xz`, `yz`):
  - Exact curve loops `bottom_curves` and `top_curves` (`$defs/sketch_curve_2d`):
    - `{"type": "line", "start": [u0, v0], "end": [u1, v1]}`
    - `{"type": "arc", "start": [u0, v0], "end": [u1, v1], "turn_deg": deg}` (or `"mid": [um, vm]`)
    - `{"type": "circle", "center": [cu, cv], "radius": r}`
    - `{"type": "elliptical_arc", "center": [cu, cv], "rx": rx, "ry": ry, "rotation_deg": 0, "start_deg": a0, "end_deg": a1}`
  - Polygon shorthand `bottom_profile` / `top_profile` (`[[u, v], ...]`) is also accepted when contours consist solely of straight segments.
  - In `revit-daemon`, `blend` compiles to native `FamilyCreate.NewBlend` with the base loop on the `from` plane and the top loop on the parallel `to` plane (full circles/ellipses are automatically split into two bound halves). In `bimmux-geom` (Cockpit, `render`, `clash`, `audit`) and `bimmux-bimcraft` (`fallback_mesh`, `baked`), `blend` is triangulated directly with outward normals — including loops with unequal segment counts.
  - Unsupported authoring forms (e.g. `sweep`, `swept_blend`, `revolve`, `twist`) emit explicit `warn` diagnostics rather than silent omissions or bounding-box substitutions.
- **`symbols_2d`**: 2D plan symbolic curves (`line`, `arc`, `circle`, `dot`) with optional `subcategory` and conditional `visible` expressions. `bimmux-geom` evaluates `parametric.symbols_2d` per instance (falling back to static top-level `symbols_2d`), and `revit-daemon` emits bounded `SymbolicCurve`s (splitting `circle`, full 360° `arc`, and `dot` into two 180° arcs) with `IS_VISIBLE_PARAM` binding. In BIMCraft authoring, `subcategory`/`style` are mapped and polylines are split into `line` segments, while unsupported BIMCraft plan symbol kinds (`text`, `dot`, `fill`) still emit explicit `warn` diagnostics.
