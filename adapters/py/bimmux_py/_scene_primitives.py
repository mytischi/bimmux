"""Public Scene/BIM IR curve, loop, mesh, family, and MEP connector helpers for bimmux_py."""

from __future__ import annotations

import re
from typing import Any, Sequence

from ._scene_defaults import (
    _MEP_CONNECTOR_DOMAINS,
    _MEP_CONNECTOR_SHAPES,
    _MEP_FLOW_DIRECTIONS,
    _SYNC_KEY_RE,
)


def _num(v: float) -> float:
    r = round(float(v), 4)
    return 0.0 if r == 0.0 else r


def _pt3(p: Sequence[float]) -> list[float]:
    if len(p) == 2:
        return [_num(p[0]), _num(p[1]), 0.0]
    if len(p) >= 3:
        return [_num(p[0]), _num(p[1]), _num(p[2])]
    raise ValueError(f"Expected 2D or 3D point, got {p!r}")


def sanitize_sync_key(raw: str, prefix: str = "") -> str:
    """Convert arbitrary text (including spaces/Cyrillic/slashes) into a valid IR sync_key."""
    s = raw.strip().replace("\\", "/")
    s = re.sub(r"\s+", "_", s)
    s = re.sub(r"[^A-Za-z0-9._:/-]", "_", s)
    s = re.sub(r"_+", "_", s).strip("_/")
    if not s:
        s = "item"
    full = f"{prefix}{s}" if prefix else s
    if len(full) > 200:
        full = full[:200]
    return full


def line(start: Sequence[float], end: Sequence[float]) -> dict[str, Any]:
    return {"type": "line", "start": _pt3(start), "end": _pt3(end)}


def arc(start: Sequence[float], mid: Sequence[float], end: Sequence[float]) -> dict[str, Any]:
    return {"type": "arc", "start": _pt3(start), "mid": _pt3(mid), "end": _pt3(end)}


def nurbs(
    control_points: Sequence[Sequence[float]],
    knots: Sequence[float],
    degree: int = 3,
    weights: Sequence[float] | None = None,
) -> dict[str, Any]:
    c: dict[str, Any] = {
        "type": "nurbs",
        "degree": int(degree),
        "control_points": [_pt3(p) for p in control_points],
        "knots": [_num(k) for k in knots],
    }
    if weights is not None:
        c["weights"] = [_num(w) for w in weights]
    return c


def poly_loop(points: Sequence[Sequence[float]], z: float | None = None) -> list[dict[str, Any]]:
    """Build a closed CurveLoop of line segments from ordered polygon vertices."""
    pts: list[list[float]] = []
    for p in points:
        pt = _pt3(p)
        if z is not None:
            pt[2] = _num(z)
        pts.append(pt)
    if len(pts) >= 2 and pts[0] == pts[-1]:
        pts = pts[:-1]
    if len(pts) < 3:
        raise ValueError("poly_loop requires at least 3 distinct vertices.")
    segs: list[dict[str, Any]] = []
    n = len(pts)
    for i in range(n):
        segs.append(line(pts[i], pts[(i + 1) % n]))
    return segs


def rect_loop(
    x: float,
    y: float,
    width: float,
    depth: float,
    z: float = 0.0,
    ccw: bool = True,
) -> list[dict[str, Any]]:
    """Build a closed rectangular CurveLoop (CCW for outer slab boundary, CW for openings)."""
    pts = [
        (x, y, z),
        (x + width, y, z),
        (x + width, y + depth, z),
        (x, y + depth, z),
    ]
    if not ccw:
        pts.reverse()
    return poly_loop(pts)


def curtain_door_family(
    name: str,
    width: float,
    height: float,
    depth: float = 60.0,
    frame_material: str | None = None,
    glass_material: str | None = None,
    stile: float = 70.0,
    glass_thickness: float = 24.0,
) -> dict[str, Any]:
    """Glazed door leaf (mm) for one curtain wall cell: hinges at -X, opens to +Y, with its 90 degree swing in plan."""
    leaf = min(depth, 60.0) / 2.0
    g = glass_thickness / 2.0

    def box(form_id: str, x0: str, x1: str, z0: str, z1: str, half: float, material: str | None) -> dict[str, Any]:
        form: dict[str, Any] = {
            "id": form_id, "kind": "box_extrusion", "is_void": False,
            "x0": x0, "x1": x1, "y0": f"{-half:g}", "y1": f"{half:g}", "z0": z0, "z1": z1,
        }
        if material:
            form["material"] = material
        return form

    left, right = "-Width/2", "Width/2"
    in_l, in_r = f"-Width/2 + {stile:g}", f"Width/2 - {stile:g}"
    forms = [
        box("stile_hinge", left, in_l, "0", "Height", leaf, frame_material),
        box("stile_lock", in_r, right, "0", "Height", leaf, frame_material),
        box("rail_bottom", in_l, in_r, "0", f"{stile:g}", leaf, frame_material),
        box("rail_top", in_l, in_r, f"Height - {stile:g}", "Height", leaf, frame_material),
        box("glass", in_l, in_r, f"{stile:g}", f"Height - {stile:g}", g, glass_material),
    ]
    type_name = f"{width:g}x{height:g}"
    return {
        "key": sanitize_sync_key(name),
        "name": name,
        "category": "OST_Doors",
        "hosting": "curtain_panel",
        "parameters": [
            {"key": "Width", "name": "Width", "spec": "length", "scope": "type", "default": _num(width)},
            {"key": "Height", "name": "Height", "spec": "length", "scope": "type", "default": _num(height)},
        ],
        "types": [{"key": type_name, "name": type_name, "values": {"Width": _num(width), "Height": _num(height)}}],
        "parametric": {
            "forms": forms,
            "symbols_2d": [
                {"type": "line", "x0": left, "y0": "0", "x1": left, "y1": "Width"},
                {"type": "arc", "cx": left, "cy": "0", "radius": "Width", "start_deg": 0.0, "end_deg": 90.0},
            ],
        },
    }


def mep_connector(
    point: Sequence[float],
    *,
    id: str | None = None,
    direction: Sequence[float] | None = None,
    domain: str | None = None,
    shape: str | None = None,
    diameter_mm: float | None = None,
    width_mm: float | None = None,
    height_mm: float | None = None,
    flow_direction: str | None = None,
    connected_to: str | None = None,
) -> dict[str, Any]:
    """Build a Scene/BIM IR v0.2 MEP connector dictionary (#/$defs/mep_connector)."""
    conn: dict[str, Any] = {"point": _pt3(point)}
    if id is not None:
        cid = str(id)
        if not cid:
            raise ValueError("mep_connector 'id' must be non-empty when specified.")
        conn["id"] = cid
    if direction is not None:
        conn["direction"] = _pt3(direction)
    if domain is not None:
        dom = str(domain)
        if dom not in _MEP_CONNECTOR_DOMAINS:
            raise ValueError(
                f"Unsupported MEP connector domain '{dom}'; expected one of {sorted(_MEP_CONNECTOR_DOMAINS)}."
            )
        conn["domain"] = dom
    if shape is not None:
        shp = str(shape)
        if shp not in _MEP_CONNECTOR_SHAPES:
            raise ValueError(
                f"Unsupported MEP connector shape '{shp}'; expected one of {sorted(_MEP_CONNECTOR_SHAPES)}."
            )
        conn["shape"] = shp
    if diameter_mm is not None:
        d = _num(diameter_mm)
        if d <= 0.0:
            raise ValueError("mep_connector 'diameter_mm' must be > 0.")
        conn["diameter_mm"] = d
    if width_mm is not None:
        w = _num(width_mm)
        if w <= 0.0:
            raise ValueError("mep_connector 'width_mm' must be > 0.")
        conn["width_mm"] = w
    if height_mm is not None:
        h = _num(height_mm)
        if h <= 0.0:
            raise ValueError("mep_connector 'height_mm' must be > 0.")
        conn["height_mm"] = h
    if flow_direction is not None:
        fd = str(flow_direction)
        if fd not in _MEP_FLOW_DIRECTIONS:
            raise ValueError(
                f"Unsupported MEP flow_direction '{fd}'; expected one of {sorted(_MEP_FLOW_DIRECTIONS)}."
            )
        conn["flow_direction"] = fd
    if connected_to is not None:
        cto = str(connected_to)
        if not _SYNC_KEY_RE.match(cto) or len(cto) > 200:
            raise ValueError(f"Invalid connected_to sync_key '{cto}'.")
        conn["connected_to"] = cto
    return conn


def box_mesh(
    origin: Sequence[float] = (0.0, 0.0, 0.0),
    size: Sequence[float] = (1000.0, 1000.0, 1000.0),
) -> dict[str, Any]:
    """Generate a closed triangulated 3D box mesh (12 triangles, 8 vertices) for DirectShape / ComponentFamily."""
    ox, oy, oz = _pt3(origin)
    sx, sy, sz = _pt3(size)
    verts = [
        [_num(ox), _num(oy), _num(oz)],
        [_num(ox + sx), _num(oy), _num(oz)],
        [_num(ox + sx), _num(oy + sy), _num(oz)],
        [_num(ox), _num(oy + sy), _num(oz)],
        [_num(ox), _num(oy), _num(oz + sz)],
        [_num(ox + sx), _num(oy), _num(oz + sz)],
        [_num(ox + sx), _num(oy + sy), _num(oz + sz)],
        [_num(ox), _num(oy + sy), _num(oz + sz)],
    ]
    faces = [
        [0, 2, 1], [0, 3, 2],  # bottom (-Z)
        [4, 5, 6], [4, 6, 7],  # top (+Z)
        [0, 1, 5], [0, 5, 4],  # front (-Y)
        [2, 3, 7], [2, 7, 6],  # back (+Y)
        [1, 2, 6], [1, 6, 5],  # right (+X)
        [3, 0, 4], [3, 4, 7],  # left (-X)
    ]
    return {"vertices": verts, "faces": faces}


def _vec3_to_list(v: Any, scale: float = 1.0, offset: Sequence[float] = (0.0, 0.0, 0.0)) -> list[float]:
    if hasattr(v, "X") and hasattr(v, "Y") and hasattr(v, "Z"):
        x, y, z = float(v.X), float(v.Y), float(v.Z)
    elif hasattr(v, "x") and hasattr(v, "y") and hasattr(v, "z"):
        x, y, z = float(v.x), float(v.y), float(v.z)
    else:
        x, y, z = float(v[0]), float(v[1]), float(v[2])
    return [
        _num(x * scale + offset[0]),
        _num(y * scale + offset[1]),
        _num(z * scale + offset[2]),
    ]


def extract_mesh(
    obj: Any,
    tolerance: float = 0.5,
    angular_tolerance: float = 0.2,
    scale: float = 1.0,
    offset: Sequence[float] = (0.0, 0.0, 0.0),
) -> dict[str, Any]:
    """Extract an IR inline_mesh {vertices, faces} from build123d, CadQuery, trimesh, or (verts, faces)."""
    # 1. Already an inline_mesh dict
    if isinstance(obj, dict) and "vertices" in obj and "faces" in obj:
        verts = [_vec3_to_list(v, scale, offset) for v in obj["vertices"]]
        faces = [[int(i) for i in f] for f in obj["faces"]]
        return {"vertices": verts, "faces": faces}

    # 2. Tuple (vertices, faces)
    if isinstance(obj, tuple) and len(obj) == 2:
        raw_v, raw_f = obj
        verts = [_vec3_to_list(v, scale, offset) for v in raw_v]
        faces = [[int(i) for i in f] for f in raw_f]
        return {"vertices": verts, "faces": faces}

    # 3. trimesh.Trimesh (vertices/faces are array properties, not BRep methods like build123d/CadQuery!)
    if (
        hasattr(obj, "vertices")
        and hasattr(obj, "faces")
        and not callable(obj.vertices)
        and not callable(obj.faces)
    ):
        verts = [_vec3_to_list(v, scale, offset) for v in obj.vertices]
        faces = [[int(i) for i in f] for f in obj.faces]
        return {"vertices": verts, "faces": faces}

    # 4. CadQuery Workplane (.val() -> Shape) or build123d BuildPart (.part -> Shape)
    target = obj
    if hasattr(target, "part") and callable(getattr(getattr(target, "part"), "tessellate", None)):
        target = target.part
    elif hasattr(target, "val") and callable(target.val):
        try:
            target = target.val()
        except Exception:
            pass

    # 5. OCCT-backed Shape (build123d Shape/Part/Compound or CadQuery Shape)
    if hasattr(target, "tessellate") and callable(target.tessellate):
        try:
            raw_v, raw_f = target.tessellate(tolerance, angular_tolerance)
        except TypeError:
            raw_v, raw_f = target.tessellate(tolerance)
        verts = [_vec3_to_list(v, scale, offset) for v in raw_v]
        faces = [[int(i) for i in f] for f in raw_f]
        if len(verts) < 3 or len(faces) < 1:
            raise ValueError("Tessellation returned empty mesh (< 3 vertices or 0 faces).")
        return {"vertices": verts, "faces": faces}

    raise TypeError(
        f"Unsupported 3D object type '{type(obj).__name__}'. "
        "Expected build123d Shape/Part, CadQuery Workplane/Shape, trimesh.Trimesh, (verts, faces), or inline_mesh dict."
    )
