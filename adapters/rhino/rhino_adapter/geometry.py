"""Unit conversion, layer palette, geometry defaults, and rhino3dm curve/mesh/brep helpers."""

from __future__ import annotations

import hashlib
import json
import math
import re
from pathlib import Path
from typing import Any

try:
    import rhino3dm as r
except ImportError:
    r = None  # type: ignore[assignment]


UNIT_TO_MM: dict[str, float] = {
    "UnitSystem.Millimeters": 1.0,
    "UnitSystem.Centimeters": 10.0,
    "UnitSystem.Decimeters": 100.0,
    "UnitSystem.Meters": 1000.0,
    "UnitSystem.Inches": 25.4,
    "UnitSystem.Feet": 304.8,
    "UnitSystem.None": 1.0,
}

LAYER_COLORS: dict[str, tuple[int, int, int, int]] = {
    "BIMPIPE::Levels": (130, 130, 130, 255),
    "BIMPIPE::Grids": (180, 70, 70, 255),
    "BIMPIPE::Walls": (40, 40, 40, 255),
    "BIMPIPE::Floors": (70, 110, 160, 255),
    "BIMPIPE::Roofs": (150, 90, 60, 255),
    "BIMPIPE::Ceilings": (120, 150, 170, 255),
    "BIMPIPE::Columns": (234, 67, 53, 255),
    "BIMPIPE::Beams": (210, 120, 40, 255),
    "BIMPIPE::FamilyInstances": (76, 183, 130, 255),
    "BIMPIPE::DirectShapes": (130, 95, 220, 255),
    "BIMPIPE::Rooms": (80, 170, 210, 255),
    "BIMPIPE::MEP": (0, 165, 200, 255),
    "BIMPIPE::Analysis::Deformed": (234, 67, 53, 255),
    "BIMPIPE::Analysis::Insolation": (76, 183, 130, 255),
    "BIMPIPE::Analysis::SunPath": (245, 175, 45, 255),
    "BIMPIPE::Analysis::SunBlocked": (180, 80, 80, 255),
    "BIMPIPE::Analysis::Labels": (20, 20, 20, 255),
}

MEP_KIND_COLORS: dict[str, tuple[int, int, int]] = {
    "pipe": (59, 130, 246),
    "duct": (45, 212, 191),
    "cable_tray": (249, 115, 22),
    "conduit": (132, 204, 22),
    "mep_equipment": (217, 70, 239),
}

_EMBEDDED_GEOMETRY_DEFAULTS: dict[str, Any] = {
    "schema_version": "0.2",
    "wall_thickness_mm": 200.0,
    "wall_default_height_mm": 3000.0,
    "floor_thickness_mm": 200.0,
    "roof_thickness_mm": 200.0,
    "ceiling_thickness_mm": 100.0,
    "column_width_mm": 400.0,
    "column_depth_mm": 400.0,
    "column_default_height_mm": 3000.0,
    "beam_width_mm": 300.0,
    "beam_height_mm": 450.0,
    "pipe_diameter_mm": 100.0,
    "duct_width_mm": 400.0,
    "duct_height_mm": 250.0,
    "duct_diameter_mm": 315.0,
    "cable_tray_width_mm": 300.0,
    "cable_tray_height_mm": 100.0,
    "conduit_diameter_mm": 32.0,
    "mep_equipment_size_mm": [800.0, 600.0, 800.0],
    "short_segment_min_mm": 5.0,
    "loop_closure_max_gap_mm": 0.5,
    "large_coord_max_m": 500.0,
    "hard_clash_error_penetration_mm": 15.0,
    "flush_z_tolerance_mm": 2.0,
    "mep_node_connect_tolerance_mm": 50.0,
}


def load_geometry_defaults(path: Path | None = None) -> dict[str, Any]:
    """Load shared offline geometry defaults from schema/geometry-defaults.json with fallback."""
    merged = dict(_EMBEDDED_GEOMETRY_DEFAULTS)
    defaults_path = path or (Path(__file__).resolve().parents[3] / "schema" / "geometry-defaults.json")
    try:
        if defaults_path.is_file():
            loaded = json.loads(defaults_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                merged.update(loaded)
    except Exception:
        pass
    return merged


GEOMETRY_DEFAULTS: dict[str, Any] = load_geometry_defaults()


def _require_rhino3dm() -> Any:
    if r is None:
        raise ImportError("rhino3dm is required for .3dm geometry operations (pip install rhino3dm).")
    return r


def slugify(text: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._:/-]+", "_", text.strip())
    cleaned = re.sub(r"_+", "_", cleaned).strip("_")
    return cleaned or "obj"


def unit_scale_factor(model_units: Any, target_units: str) -> float:
    mm_per_src = UNIT_TO_MM.get(str(model_units), 1.0)
    mm_per_dst = 1000.0 if target_units == "m" else 1.0
    return mm_per_src / mm_per_dst


def pt3(p: Any, scale: float) -> list[float]:
    return [round(p.X * scale, 4), round(p.Y * scale, 4), round(p.Z * scale, 4)]


def geom_category_tag(geom: Any) -> str:
    rh = _require_rhino3dm()
    if isinstance(geom, rh.LineCurve):
        return "line"
    if isinstance(geom, rh.ArcCurve):
        return "arc"
    if isinstance(geom, rh.PolylineCurve):
        return "polyline"
    if isinstance(geom, rh.PolyCurve):
        return "polycurve"
    if isinstance(geom, rh.NurbsCurve):
        return "nurbs"
    if isinstance(geom, rh.Curve):
        return "curve"
    if isinstance(geom, rh.Point):
        return "point"
    if isinstance(geom, rh.InstanceReferenceGeometry):
        return "block"
    if isinstance(geom, (rh.Brep, rh.Extrusion, rh.SubD, rh.Surface)):
        return "brep"
    if isinstance(geom, rh.Mesh):
        return "mesh"
    return type(geom).__name__.lower()


def extract_user_text(attrs: Any) -> dict[str, str]:
    out: dict[str, str] = {}
    pairs = attrs.GetUserStrings()
    if pairs:
        for pair in pairs:
            if len(pair) >= 2:
                out[str(pair[0])] = str(pair[1])
    return out


def curve_to_ir_segments(curve: Any, scale: float) -> list[dict[str, Any]]:
    """Convert any rhino3dm Curve into one or more Scene/BIM IR curve dicts."""
    rh = _require_rhino3dm()
    if isinstance(curve, rh.LineCurve):
        return [{"type": "line", "start": pt3(curve.PointAtStart, scale), "end": pt3(curve.PointAtEnd, scale)}]

    if isinstance(curve, rh.ArcCurve):
        arc = curve.Arc
        return [
            {
                "type": "arc",
                "start": pt3(arc.StartPoint, scale),
                "mid": pt3(arc.MidPoint, scale),
                "end": pt3(arc.EndPoint, scale),
            }
        ]

    if isinstance(curve, rh.PolylineCurve):
        segs: list[dict[str, Any]] = []
        n = curve.PointCount
        for i in range(n - 1):
            p0 = curve.Point(i)
            p1 = curve.Point(i + 1)
            if p0.DistanceTo(p1) > 1e-6:
                segs.append({"type": "line", "start": pt3(p0, scale), "end": pt3(p1, scale)})
        return segs

    if isinstance(curve, rh.PolyCurve):
        segs = []
        for i in range(curve.SegmentCount):
            seg = curve.SegmentCurve(i)
            if seg is not None:
                segs.extend(curve_to_ir_segments(seg, scale))
        return segs

    nc = curve if isinstance(curve, rh.NurbsCurve) else curve.ToNurbsCurve()
    if nc is None:
        return [{"type": "line", "start": pt3(curve.PointAtStart, scale), "end": pt3(curve.PointAtEnd, scale)}]

    # Linear degree-1 NURBS -> clean line/polyline segments
    if nc.Degree == 1:
        segs = []
        pts = [nc.Points[i].Location for i in range(len(nc.Points))]
        for i in range(len(pts) - 1):
            if pts[i].DistanceTo(pts[i + 1]) > 1e-6:
                segs.append({"type": "line", "start": pt3(pts[i], scale), "end": pt3(pts[i + 1], scale)})
        return segs

    ctrl_pts = []
    weights = []
    for i in range(len(nc.Points)):
        cp = nc.Points[i]
        ctrl_pts.append(pt3(cp.Location, scale))
        weights.append(round(float(cp.Weight), 6))

    raw_knots = [round(float(nc.Knots[i]), 6) for i in range(len(nc.Knots))]
    # Rhino uses N + degree - 1 knots; Revit NurbSpline.CreateCurve expects N + degree + 1 clamped knots
    expected_revit = len(ctrl_pts) + nc.Degree + 1
    if len(raw_knots) == expected_revit - 2 and len(raw_knots) >= 2:
        knots = [raw_knots[0], *raw_knots, raw_knots[-1]]
    else:
        knots = raw_knots

    return [
        {
            "type": "nurbs",
            "degree": int(nc.Degree),
            "control_points": ctrl_pts,
            "weights": weights,
            "knots": knots,
        }
    ]


def mesh_to_ir(mesh: Any, scale: float) -> dict[str, Any]:
    verts = [pt3(mesh.Vertices[i], scale) for i in range(len(mesh.Vertices))]
    faces: list[list[int]] = []
    for i in range(len(mesh.Faces)):
        f = mesh.Faces[i]
        a, b, c, d = int(f[0]), int(f[1]), int(f[2]), int(f[3])
        if c == d:
            faces.append([a, b, c])
        else:
            faces.append([a, b, c, d])
    return {"vertices": verts, "faces": faces}


def brep_to_blob_and_fallback(
    geom: Any,
    model_units: Any,
    target_units: str,
    scale: float,
    blobs_dir: Path,
    obj_id: str,
) -> dict[str, Any]:
    """Export a single Brep/Extrusion/SubD into a content-addressed .3dm blob for Revit ShapeImporter."""
    rh = _require_rhino3dm()
    blobs_dir.mkdir(parents=True, exist_ok=True)
    sub = rh.File3dm()
    sub.Settings.ModelUnitSystem = rh.UnitSystem.Meters if target_units == "m" else rh.UnitSystem.Millimeters

    scaled_geom = geom.Duplicate()
    if abs(scale - 1.0) > 1e-9:
        scaled_geom.Transform(rh.Transform.Scale(rh.Point3d(0, 0, 0), scale))

    if isinstance(scaled_geom, rh.Brep):
        sub.Objects.AddBrep(scaled_geom)
    elif isinstance(scaled_geom, rh.Extrusion):
        sub.Objects.AddExtrusion(scaled_geom)
    elif isinstance(scaled_geom, rh.SubD):
        sub.Objects.AddSubD(scaled_geom)
    elif isinstance(scaled_geom, rh.Surface):
        sub.Objects.AddSurface(scaled_geom)

    tmp_path = blobs_dir / f".tmp_{obj_id}.3dm"
    sub.Write(str(tmp_path), 7)
    raw = tmp_path.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    final_path = blobs_dir / f"{digest}.3dm"
    if not final_path.exists():
        tmp_path.replace(final_path)
    else:
        tmp_path.unlink(missing_ok=True)

    geom_ref: dict[str, Any] = {
        "format": "3dm",
        "path": str(final_path.resolve()),
        "sha256": digest,
        "object_id": obj_id,
    }

    # Try extracting any cached display/render mesh from Brep faces as automatic fallback_mesh
    brep = geom if isinstance(geom, rh.Brep) else (geom.ToBrep(True) if hasattr(geom, "ToBrep") else None)
    if brep is not None and hasattr(brep, "Faces"):
        all_verts: list[list[float]] = []
        all_faces: list[list[int]] = []
        for i in range(len(brep.Faces)):
            try:
                m = brep.Faces[i].GetMesh(rh.MeshType.Any)
            except Exception:
                m = None
            if m is None or len(m.Vertices) == 0 or len(m.Faces) == 0:
                continue
            base = len(all_verts)
            for vi in range(len(m.Vertices)):
                all_verts.append(pt3(m.Vertices[vi], scale))
            for fi in range(len(m.Faces)):
                f = m.Faces[fi]
                a, b, c, d = int(f[0]), int(f[1]), int(f[2]), int(f[3])
                if c == d:
                    all_faces.append([base + a, base + b, base + c])
                else:
                    all_faces.append([base + a, base + b, base + c, base + d])
        if len(all_verts) >= 3 and len(all_faces) >= 1:
            geom_ref["fallback_mesh"] = {"vertices": all_verts, "faces": all_faces}

    return geom_ref


def ir_curve_to_rhino(seg: dict[str, Any]) -> Any:
    rh = _require_rhino3dm()
    ctype = (seg.get("type") or "").lower()
    if ctype == "line":
        s, e = seg["start"], seg["end"]
        return rh.LineCurve(rh.Point3d(s[0], s[1], s[2]), rh.Point3d(e[0], e[1], e[2]))
    if ctype == "arc":
        s, m, e = seg["start"], seg["mid"], seg["end"]
        return rh.ArcCurve(rh.Arc(rh.Point3d(s[0], s[1], s[2]), rh.Point3d(m[0], m[1], m[2]), rh.Point3d(e[0], e[1], e[2])))
    if ctype == "nurbs":
        pts = [rh.Point3d(p[0], p[1], p[2]) for p in seg["control_points"]]
        return rh.NurbsCurve.Create(False, int(seg.get("degree", 3)), pts)
    return None


def box_mesh_rhino(
    base_center: list[float],
    size: tuple[float, float, float],
    rotation_deg: float = 0.0,
) -> Any:
    """Create a rhino3dm Mesh box centered in XY around base_center with Z in [z0, z0 + height]."""
    rh = _require_rhino3dm()
    cx, cy, z0 = float(base_center[0]), float(base_center[1]), float(base_center[2])
    hw, hd, h = float(size[0]) * 0.5, float(size[1]) * 0.5, float(size[2])
    rad = math.radians(float(rotation_deg or 0.0))
    ca, sa = math.cos(rad), math.sin(rad)

    local_xy = [(-hw, -hd), (hw, -hd), (hw, hd), (-hw, hd)]
    m = rh.Mesh()
    for z in (z0, z0 + h):
        for lx, ly in local_xy:
            wx = cx + lx * ca - ly * sa
            wy = cy + lx * sa + ly * ca
            m.Vertices.Add(wx, wy, z)
    m.Faces.AddFace(0, 3, 2, 1)  # bottom
    m.Faces.AddFace(4, 5, 6, 7)  # top
    m.Faces.AddFace(0, 1, 5, 4)  # front
    m.Faces.AddFace(1, 2, 6, 5)  # right
    m.Faces.AddFace(2, 3, 7, 6)  # back
    m.Faces.AddFace(3, 0, 4, 7)  # left
    m.Normals.ComputeNormals()
    return m


def loop_bbox_xy(loop: list[dict[str, Any]]) -> tuple[float, float, float, float, float]:
    xs, ys, zs = [], [], []
    for seg in loop:
        for k in ("start", "mid", "end"):
            if k in seg:
                xs.append(seg[k][0])
                ys.append(seg[k][1])
                zs.append(seg[k][2])
        for cp in seg.get("control_points", []):
            xs.append(cp[0])
            ys.append(cp[1])
            zs.append(cp[2])
    return min(xs), min(ys), max(xs), max(ys), (sum(zs) / len(zs) if zs else 0.0)


def bbox_contains(outer: tuple[float, float, float, float, float], inner: tuple[float, float, float, float, float]) -> bool:
    return (
        abs(outer[4] - inner[4]) < 150.0
        and outer[0] < inner[0]
        and outer[1] < inner[1]
        and outer[2] > inner[2]
        and outer[3] > inner[3]
    )
