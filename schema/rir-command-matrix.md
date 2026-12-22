# Rhino.Inside.Revit → `bimmux` Command & API Reference Matrix

Reference study of [`mcneel/rhino.inside-revit`](https://github.com/mcneel/rhino.inside-revit) (`src/RhinoInside.Revit.GH/Components/` and `src/RhinoInside.Revit/Convert/`) mapped into `bimmux` CLI commands, IR entities, and Revit API implementations.

> **Design rule:** RiR exposes ~300+ Grasshopper components because visual graphs require fine-grained nodes for every getter/setter and list operation. In an agent-first UNIX pipeline, **~18 core BIM operations** cover ~90% of architectural & engineering workflows; data wrangling belongs in Python/Rust/jq, not in the Revit bridge.

---

## 1. MVP Core (M1 — `ARC-26` .. `ARC-29`)

| # | RiR Reference Component(s) | `bimmux` Surface | Revit API Backing | Priority |
| --- | --- | --- | --- | --- |
| 1 | `Document.Identity`, `ActiveDocument` | RPC `ping`, `info`; CLI `targets`, `doctor` | `UIApplication`, `Application.Documents`, `ActiveUIDocument` | **M1 (`ARC-26`)** |
| 2 | `Document.Levels`, `Query Types`, `ProjectLocation` | RPC `catalog`; CLI `pull --catalog` | `FilteredElementCollector`, `BasePoint.GetProjectBasePoint`, `GetSurveyPoint` | **M1 (`ARC-27`)** |
| 3 | `Element Tracking` (`TrackingParamElementExtensions`) | `ExtensibleStorage` `BimmuxTrackSchema` + `plan` / `apply` | `Autodesk.Revit.DB.ExtensibleStorage.SchemaBuilder`, `Entity`, `Element.UniqueId` | **M1 (`ARC-27`)** |
| 4 | `Add Level` (`Datum/AddLevel.cs`) | IR `kind: "level"` | `Level.Create(doc, elevationFt)` | **M1 (`ARC-29`)** |
| 5 | `Add Grid` (`Datum/AddGrid.cs`) | IR `kind: "grid"` | `Grid.Create(doc, Line/Arc)` | **M1 (`ARC-29`)** |
| 6 | `Add Wall (Curve)` (`Build/AddWall-Curve.cs`) | IR `kind: "wall"` | `Wall.Create(doc, curve, wallTypeId, levelId, height, offset, flip, structural)` | **M1 (`ARC-29`)** |
| 7 | `Add Floor` (`Build/AddFloor.cs`) | IR `kind: "floor"` | `Floor.Create(doc, IList<CurveLoop>, floorTypeId, levelId)` | **M1 (`ARC-29`)** |
| 8 | `Add Roof` (`Build/AddRoof.cs`) | IR `kind: "roof"` | `doc.Create.NewFootPrintRoof(...)` | **M1 (`ARC-29`)** |
| 9 | `Add Ceiling` (`Build/AddCeiling.cs`) | IR `kind: "ceiling"` | `Ceiling.Create(doc, IList<CurveLoop>, ceilingTypeId, levelId)` | **M1 (`ARC-29`)** |
| 10 | `Add Column` (`Build/AddColumn.cs`) | IR `kind: "column"` | `doc.Create.NewFamilyInstance(pt, symbol, level, StructuralType.Column)` | **M1 (`ARC-29`)** |
| 11 | `Add Beam` (`Build/AddBeam.cs`) | IR `kind: "beam"` | `doc.Create.NewFamilyInstance(curve, symbol, level, StructuralType.Beam)` | **M1 (`ARC-29`)** |
| 12 | `Add Component (Location)` (`Family/AddComponent-Location.cs`) | IR `kind: "family_instance"` (`location`, optional `host_sync_key`) | `doc.Create.NewFamilyInstance(...)` | **M1 (`ARC-29`)** |
| 13 | `Add Component (Adaptive)` (`Family/AddComponent-Adaptive.cs`) | IR `kind: "family_instance"` (`adaptive_points[]`) | `AdaptiveComponentInstanceUtils.CreateAdaptiveComponentInstance` + placement points | **M1 (`ARC-29`)** |
| 14 | `Add Opening` (`Build/AddOpening.cs`) | IR `kind: "opening"` | `doc.Create.NewOpening(hostElement, curveArray, ...)` | **M1 (`ARC-29`)** |
| 15 | `Add DirectShape (Geometry)` (`DirectShape/AddDirectShape-Geometry.cs`) | IR `kind: "direct_shape"` (`geometry_ref` `.3dm`/`.sat` or inline `mesh`) | `Autodesk.Revit.DB.ShapeImporter.Convert` + `DirectShape.CreateElement` + `TessellatedShapeBuilder` fallback | **M1 (`ARC-29`)** |
| 16 | `Element Parameter` (`Element/Parameter.cs`) | IR `element.parameters{}` + `annotations[].write_parameters` | `Element.LookupParameter`, `Parameter.Set(...)`, `UnitUtils.ConvertToInternalUnits` | **M1 (`ARC-29`)** |
| 17 | `Query Elements`, `Element Geometry` | CLI `pull --categories ...` | `FilteredElementCollector`, `Element.get_Geometry(Options)` | **M1 (`ARC-27`)** |
| 18 | `GeometryEncoder` / `UnitConverter` (`Convert/Geometry/`) | `RevitDaemon/Convert/` | Feet ↔ `mm`/`m`, `Line`, `Arc`, `NurbSpline.CreateCurve`, `CurveLoop` orientation & tolerance checks | **M1 (`ARC-29`)** |

---

## 2. Phase 2 Extensions (M2 / M3 — `ARC-30` .. `ARC-32`)

| Domain | RiR Reference | `bimmux` Planned Capability | Target Milestone |
| --- | --- | --- | --- |
| **Rooms & Areas** | `Query Rooms`, `Room Boundary`, `Add Room` | `pull` rooms/areas + window openings for insolation/daylight/ТЭП checks (`kind: "room" \| "area"`) | M2 / M3 |
| **Curtain Systems & Mullions** | `CurtainGrid`, `CurtainPanel`, `CurtainMullion` | Wall `curtain` (grid lines, mullions, panels) + door/window `cell` with family hosting `curtain_panel`; adaptive panels via `family_instance` (`adaptive_points`) | M2 |
| **Visual Overrides / Feedback** | `Element View Override` | Apply `annotations[].color_rgb` to active view (`OverrideGraphicSettings`) so FEA/insolation/AGR failures highlight directly in Revit | M3 (`ARC-32`) |
| **New Family from Geometry** | `New Component Family` | `doc.Application.NewFamilyDocument(template)` + `FreeFormElement` / `ShapeImporter` → load `.rfa` into project | M2 |
| **Materials & Subcategories** | `Add Material`, `Element Material` | Material lookup/create by name + assignment to `DirectShape` / `Family` | M2 |
| **Views / Sheets / Export** | `Export IFC`, `Capture View` | `bimmux export --ifc` to chain directly into `agr-check` (`ARC-24`) | M3 |

---

## 3. Explicitly Excluded (Handled Outside the Revit Bridge)

The following RiR component groups are **intentionally NOT duplicated** in `bimmux` because UNIX composition + code handles them cleanly:
- **Grasshopper data-tree / list / filter plumbing** → handled natively in Python/Rust/jq/scripts.
- **Interactive viewport previews inside Revit** → handled by Rhino / Blender / ephemeral micro-UI (`ARC-33`).
- **Full low-level NURBS `BRepBuilder` repair engine** → delegated to Autodesk's built-in `ShapeImporter` (`.3dm` / `.sat`) + `rhino3dm` preprocessing + `TessellatedShapeBuilder` Mesh fallback.
