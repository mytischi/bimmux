"""Fluent Scene/BIM IR v0.1 builder & CadQuery / build123d / trimesh bridge.

Designed for AI-agent and computational design scripts:
    from bimpipe_py import Scene, rect_loop

    s = Scene("tower-concept", units="mm")
    s.add_level("level/L01", 0, name="Level 1")
    s.add_wall("core/wall/south", (0, 0, 0), (8000, 0, 0), level="Level 1", height=3600)
    s.add_floor("slab/L01", rect_loop(0, 0, 8000, 6000), level="Level 1")
    s.emit()  # -> stdout -> | bimpipe apply - --fallback-types
"""

from __future__ import annotations

import datetime as _dt
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Iterable, Sequence

_SYNC_KEY_RE = re.compile(r"^[A-Za-z0-9._:/-]+$")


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


class Scene:
    """Fluent Scene/BIM IR v0.1 container for Python parametric BIM scripts."""

    def __init__(
        self,
        source_id: str,
        units: str = "mm",
        origin: str = "project_base",
        tool: str = "bimpipe-py",
        file: str | None = None,
    ) -> None:
        if units not in ("mm", "m"):
            raise ValueError(f"Unsupported units '{units}'; expected 'mm' or 'm'.")
        self.units = units
        self.origin = origin
        self.source: dict[str, Any] = {
            "id": source_id,
            "tool": tool,
            "generated_at": _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        }
        if file:
            self.source["file"] = str(file)
        self.elements: list[dict[str, Any]] = []
        self.diagnostics: list[dict[str, Any]] = []
        self.extensions: dict[str, Any] = {}
        self._seen_keys: set[str] = set()

    def _add(self, elem: dict[str, Any]) -> dict[str, Any]:
        sk = str(elem["sync_key"])
        if not _SYNC_KEY_RE.match(sk) or len(sk) > 200:
            raise ValueError(
                f"Invalid sync_key '{sk}'. Must match ^[A-Za-z0-9._:/-]+$ (use sanitize_sync_key())."
            )
        if sk in self._seen_keys:
            raise ValueError(f"Duplicate sync_key '{sk}' in Scene '{self.source['id']}'.")
        self._seen_keys.add(sk)
        self.elements.append(elem)
        return elem

    def _attach_common(
        self,
        elem: dict[str, Any],
        name: str | None = None,
        layer: str | None = None,
        parameters: dict[str, Any] | None = None,
        annotations: list[dict[str, Any]] | None = None,
        extensions: dict[str, Any] | None = None,
    ) -> dict[str, Any]:
        if name is not None:
            elem["name"] = name
        if layer is not None:
            elem["layer"] = layer
        if parameters:
            elem["parameters"] = dict(parameters)
        if annotations:
            elem["annotations"] = list(annotations)
        if extensions:
            elem["extensions"] = dict(extensions)
        return self._add(elem)

    # ---- Datum elements ----

    def add_level(
        self,
        sync_key: str,
        elevation: float,
        name: str | None = None,
        create_view: bool = False,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "level",
            "elevation": _num(elevation),
            "create_view": bool(create_view),
        }
        self._attach_common(el, name=name, **common)
        return self

    def add_grid(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        name: str | None = None,
        curve: dict[str, Any] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "grid",
            "curve": curve if curve is not None else line(start, end),
        }
        self._attach_common(el, name=name, **common)
        return self

    # ---- Native BIM elements ----

    def add_wall(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        height: float = 3000.0,
        type_name: str | None = None,
        top_level: str | None = None,
        base_offset: float = 0.0,
        top_offset: float = 0.0,
        structural: bool = False,
        flipped: bool = False,
        location_line: str = "wall_centerline",
        curve: dict[str, Any] | None = None,
        curtain_u_offsets: Sequence[float] | None = None,
        curtain_v_offsets: Sequence[float] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "wall",
            "curve": curve if curve is not None else line(start, end),
            "level": level,
            "height": _num(height),
            "base_offset": _num(base_offset),
            "top_offset": _num(top_offset),
            "structural": bool(structural),
            "flipped": bool(flipped),
            "location_line": location_line,
        }
        if type_name:
            el["type_name"] = type_name
        if top_level is not None:
            el["top_level"] = top_level
        if curtain_u_offsets is not None:
            el["curtain_u_offsets"] = [_num(u) for u in curtain_u_offsets]
        if curtain_v_offsets is not None:
            el["curtain_v_offsets"] = [_num(v) for v in curtain_v_offsets]
        self._attach_common(el, **common)
        return self

    def add_wall_profile(
        self,
        sync_key: str,
        profile: list[dict[str, Any]],
        level: str,
        type_name: str | None = None,
        structural: bool = False,
        flipped: bool = False,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "wall",
            "profile": profile,
            "level": level,
            "structural": bool(structural),
            "flipped": bool(flipped),
        }
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_floor(
        self,
        sync_key: str,
        boundary: list[dict[str, Any]],
        level: str,
        openings: list[list[dict[str, Any]]] | None = None,
        type_name: str | None = None,
        offset: float = 0.0,
        structural: bool = False,
        kind: str = "floor",
        **common: Any,
    ) -> Scene:
        if kind not in ("floor", "roof", "ceiling"):
            raise ValueError(f"Unsupported slab kind '{kind}'.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": kind,
            "boundary": boundary,
            "level": level,
            "offset": _num(offset),
            "structural": bool(structural),
        }
        if openings:
            el["openings"] = openings
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_roof(self, sync_key: str, boundary: list[dict[str, Any]], level: str, **kwargs: Any) -> Scene:
        return self.add_floor(sync_key, boundary, level, kind="roof", **kwargs)

    def add_ceiling(self, sync_key: str, boundary: list[dict[str, Any]], level: str, **kwargs: Any) -> Scene:
        return self.add_floor(sync_key, boundary, level, kind="ceiling", **kwargs)

    def add_toposolid(
        self,
        sync_key: str,
        boundary: list[dict[str, Any]],
        level: str,
        points: Sequence[Sequence[float]] | None = None,
        sub_divisions: list[list[dict[str, Any]]] | None = None,
        type_name: str | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "toposolid",
            "boundary": boundary,
            "level": level,
        }
        if points:
            el["points"] = [_pt3(p) for p in points]
        if sub_divisions:
            el["sub_divisions"] = sub_divisions
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_column(
        self,
        sync_key: str,
        base_point: Sequence[float],
        level: str,
        height: float = 3000.0,
        top_level: str | None = None,
        top_point: Sequence[float] | None = None,
        rotation_deg: float = 0.0,
        family_name: str | None = None,
        type_name: str | None = None,
        structural: bool = True,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "column",
            "base_point": _pt3(base_point),
            "level": level,
            "height": _num(height),
            "rotation_deg": _num(rotation_deg),
            "structural": bool(structural),
        }
        if top_level is not None:
            el["top_level"] = top_level
        if top_point is not None:
            el["top_point"] = _pt3(top_point)
        if family_name:
            el["family_name"] = family_name
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_beam(
        self,
        sync_key: str,
        start: Sequence[float],
        end: Sequence[float],
        level: str,
        family_name: str | None = None,
        type_name: str | None = None,
        curve: dict[str, Any] | None = None,
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "beam",
            "curve": curve if curve is not None else line(start, end),
            "level": level,
        }
        if family_name:
            el["family_name"] = family_name
        if type_name:
            el["type_name"] = type_name
        self._attach_common(el, **common)
        return self

    def add_opening(
        self,
        sync_key: str,
        host_sync_key: str,
        boundary: list[dict[str, Any]],
        **common: Any,
    ) -> Scene:
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "opening",
            "host_sync_key": host_sync_key,
            "boundary": boundary,
        }
        self._attach_common(el, **common)
        return self

    def add_family_instance(
        self,
        sync_key: str,
        family_name: str,
        type_name: str,
        location: Sequence[float] | None = None,
        adaptive_points: Sequence[Sequence[float]] | None = None,
        level: str | None = None,
        host_sync_key: str | None = None,
        rotation_deg: float = 0.0,
        **common: Any,
    ) -> Scene:
        if location is None and not adaptive_points:
            raise ValueError("add_family_instance requires either location or adaptive_points.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "family_instance",
            "family_name": family_name,
            "type_name": type_name,
            "rotation_deg": _num(rotation_deg),
        }
        if location is not None:
            el["location"] = _pt3(location)
        if adaptive_points:
            el["adaptive_points"] = [_pt3(p) for p in adaptive_points]
        if level:
            el["level"] = level
        if host_sync_key:
            el["host_sync_key"] = host_sync_key
        self._attach_common(el, **common)
        return self

    def add_direct_shape(
        self,
        sync_key: str,
        category: str = "OST_GenericModel",
        mesh: dict[str, Any] | None = None,
        geometry_ref: dict[str, Any] | None = None,
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        if mesh is None and geometry_ref is None:
            raise ValueError("add_direct_shape requires either mesh or geometry_ref.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "direct_shape",
            "category": category,
        }
        if mesh is not None:
            el["mesh"] = mesh
        if geometry_ref is not None:
            el["geometry_ref"] = geometry_ref
        if material:
            el["material"] = material
        self._attach_common(el, **common)
        return self

    def add_component_family(
        self,
        sync_key: str,
        family_name: str,
        category: str = "OST_GenericModel",
        mesh: dict[str, Any] | None = None,
        geometry_ref: dict[str, Any] | None = None,
        type_name: str | None = None,
        level: str | None = None,
        location: Sequence[float] | None = None,
        rotation_deg: float = 0.0,
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        if mesh is None and geometry_ref is None:
            raise ValueError("add_component_family requires either mesh or geometry_ref.")
        el: dict[str, Any] = {
            "sync_key": sync_key,
            "kind": "component_family",
            "family_name": family_name,
            "category": category,
            "rotation_deg": _num(rotation_deg),
        }
        if mesh is not None:
            el["mesh"] = mesh
        if geometry_ref is not None:
            el["geometry_ref"] = geometry_ref
        if type_name:
            el["type_name"] = type_name
        if level:
            el["level"] = level
        if location is not None:
            el["location"] = _pt3(location)
        if material:
            el["material"] = material
        self._attach_common(el, **common)
        return self

    def add_cad(
        self,
        sync_key: str,
        cad_obj: Any,
        category: str = "OST_GenericModel",
        family_name: str | None = None,
        tolerance: float = 0.5,
        angular_tolerance: float = 0.2,
        scale: float = 1.0,
        offset: Sequence[float] = (0.0, 0.0, 0.0),
        material: str | None = None,
        **common: Any,
    ) -> Scene:
        """Tessellate a build123d Shape/Part, CadQuery Workplane/Shape, or trimesh.Trimesh directly into IR."""
        mesh = extract_mesh(
            cad_obj,
            tolerance=tolerance,
            angular_tolerance=angular_tolerance,
            scale=scale,
            offset=offset,
        )
        if family_name:
            return self.add_component_family(
                sync_key,
                family_name=family_name,
                category=category,
                mesh=mesh,
                material=material,
                **common,
            )
        return self.add_direct_shape(
            sync_key,
            category=category,
            mesh=mesh,
            material=material,
            **common,
        )

    def add_diagnostic(
        self,
        message: str,
        level: str = "info",
        code: str | None = None,
        metrics: dict[str, Any] | None = None,
        filter_name: str = "bimpipe-py",
    ) -> Scene:
        diag: dict[str, Any] = {
            "filter": filter_name,
            "level": level,
            "message": message,
        }
        if code:
            diag["code"] = code
        if metrics:
            diag["metrics"] = metrics
        self.diagnostics.append(diag)
        return self

    # ---- Serialization & CLI integration ----

    def to_dict(self) -> dict[str, Any]:
        doc: dict[str, Any] = {
            "schema_version": "0.1",
            "units": self.units,
            "coord_system": {"origin": self.origin},
            "source": dict(self.source),
            "elements": list(self.elements),
        }
        if self.diagnostics:
            doc["diagnostics"] = list(self.diagnostics)
        if self.extensions:
            doc["extensions"] = dict(self.extensions)
        return doc

    def to_json(self, indent: int | None = None) -> str:
        return json.dumps(self.to_dict(), ensure_ascii=False, indent=indent)

    def emit(self, out: str | Path | None = None, pretty: bool = False) -> None:
        """Write Scene IR JSON to stdout (UNIX pipe mode) or to a UTF-8 file."""
        text = self.to_json(indent=2 if (pretty or out is not None) else None)
        if out is None or str(out) == "-":
            if hasattr(sys.stdout, "reconfigure"):
                sys.stdout.reconfigure(encoding="utf-8")
            sys.stdout.write(text + "\n")
            sys.stdout.flush()
        else:
            p = Path(out)
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text(text + "\n", encoding="utf-8")

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> Scene:
        src = data.get("source") or {}
        cs = data.get("coord_system") or {}
        scene = cls(
            source_id=str(src.get("id") or "imported"),
            units=str(data.get("units") or "mm"),
            origin=str(cs.get("origin") or "project_base"),
            tool=str(src.get("tool") or "bimpipe-py"),
            file=src.get("file"),
        )
        scene.source.update(src)
        for el in data.get("elements") or []:
            scene._add(dict(el))
        scene.diagnostics = list(data.get("diagnostics") or [])
        scene.extensions = dict(data.get("extensions") or {})
        return scene

    @classmethod
    def load(cls, path: str | Path | None = None) -> Scene:
        if path is None or str(path) == "-":
            raw = sys.stdin.read()
        else:
            raw = Path(path).read_text(encoding="utf-8")
        return cls.from_dict(json.loads(raw))

    def _run_bimpipe(
        self,
        subcommand: str,
        target: str | None = None,
        doc: str | None = None,
        extra_args: Iterable[str] = (),
    ) -> tuple[int, dict[str, Any]]:
        cmd = ["bimpipe", "--json"]
        if target:
            cmd.extend(["--target", str(target)])
        if doc:
            cmd.extend(["--doc", str(doc)])
        cmd.extend([subcommand, "-"])
        cmd.extend(list(extra_args))
        proc = subprocess.run(
            cmd,
            input=self.to_json(),
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        out = proc.stdout.strip()
        payload = json.loads(out) if out else {"ok": False, "stderr": proc.stderr.strip()}
        return proc.returncode, payload

    def plan(
        self,
        target: str | None = None,
        doc: str | None = None,
        prune: bool = False,
        fallback_types: bool = False,
    ) -> tuple[int, dict[str, Any]]:
        extra: list[str] = []
        if prune:
            extra.append("--prune")
        if fallback_types:
            extra.append("--fallback-types")
        return self._run_bimpipe("plan", target=target, doc=doc, extra_args=extra)

    def apply(
        self,
        target: str | None = None,
        doc: str | None = None,
        prune: bool = False,
        fallback_types: bool = False,
        colors: bool = False,
    ) -> tuple[int, dict[str, Any]]:
        extra: list[str] = []
        if prune:
            extra.append("--prune")
        if fallback_types:
            extra.append("--fallback-types")
        if colors:
            extra.append("--colors")
        return self._run_bimpipe("apply", target=target, doc=doc, extra_args=extra)
