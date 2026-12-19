"""Pure-Python Scene/BIM IR v0.3 compiler helpers for bimmux-view (WebGL2 + metadata parity with Rust BPV1).

Zero external dependencies (Python standard library only).
Handles:
- `materials[]` (RGB + transparency/opacity)
- `system_types[]` (real compound thickness + exterior material + layer table)
- `family_definitions[]` (parametric box_extrusion + exact 3D AABB Void cuts, conditional `visible`,
  recursive `nested_instances[]`, 4-point `adaptive` quad slabs, `baked` mesh fallback, host-wall
  opening cuts, 3D MEP `connectors[]`, and transformed 2D Plan `symbols_2d[]`)
- IR v0.3 KPI & diagnostics summary for the viewer HUD.
"""

from __future__ import annotations

import math
from typing import Any


def _r4(val: float) -> float:
    rv = round(float(val), 4)
    return 0.0 if rv == 0.0 else rv


def _unwrap_num(val: Any) -> float | None:
    if isinstance(val, bool):
        return None
    if isinstance(val, (int, float)):
        f = float(val)
        return f if math.isfinite(f) else None
    if isinstance(val, dict) and "value" in val:
        inner = val.get("value")
        if isinstance(inner, (int, float)) and not isinstance(inner, bool):
            f = float(inner)
            if not math.isfinite(f):
                return None
            unit = str(val.get("unit") or "").lower()
            if unit == "m":
                return f * 1000.0
            if unit == "cm":
                return f * 10.0
            return f
    return None


def _unwrap_str(val: Any) -> str | None:
    if isinstance(val, str):
        return val
    if isinstance(val, dict) and isinstance(val.get("value"), str):
        return str(val["value"])
    return None


def _format_param_display(val: Any) -> str:
    if isinstance(val, dict) and "value" in val:
        inner = val.get("value")
        unit = str(val.get("unit") or "").strip()
        if isinstance(inner, float) and abs(inner - round(inner)) < 1e-6:
            s = str(int(round(inner)))
        else:
            s = str(inner)
        return f"{s} {unit}".strip() if unit else s
    if isinstance(val, float) and abs(val - round(val)) < 1e-6:
        return str(int(round(val)))
    return str(val)


def _find_ci(mapping: dict[str, Any], key: str) -> Any:
    if key in mapping:
        return mapping[key]
    kl = key.lower()
    for k, v in mapping.items():
        if k.lower() == kl:
            return v
    return None


# ---------------------------------------------------------------------------
# Formula & visibility expression evaluator (parity with Rust pack_scene_v03)
# ---------------------------------------------------------------------------


def _tokenize_formula(expr: str) -> list[tuple[str, Any]] | None:
    toks: list[tuple[str, Any]] = []
    i = 0
    n = len(expr)
    while i < n:
        c = expr[i]
        if c.isspace():
            i += 1
            continue
        if c in "+-*/(),":
            toks.append((c, c))
            i += 1
            continue
        start = i
        while i < n and expr[i] not in "+-*/(),":
            i += 1
        span = expr[start:i].strip()
        if not span:
            continue
        try:
            num = float(span)
            if not math.isfinite(num):
                return None
            toks.append(("NUM", num))
        except ValueError:
            toks.append(("ID", span))
    return toks


class _FormulaParser:
    def __init__(self, toks: list[tuple[str, Any]], vars_map: dict[str, float]) -> None:
        self.toks = toks
        self.pos = 0
        self.vars = vars_map

    def peek(self) -> tuple[str, Any] | None:
        return self.toks[self.pos] if self.pos < len(self.toks) else None

    def parse_expr(self) -> float:
        lhs = self.parse_term()
        while (t := self.peek()) is not None and t[0] in ("+", "-"):
            self.pos += 1
            rhs = self.parse_term()
            lhs = lhs + rhs if t[0] == "+" else lhs - rhs
        return lhs

    def parse_term(self) -> float:
        lhs = self.parse_unary()
        while (t := self.peek()) is not None and t[0] in ("*", "/"):
            self.pos += 1
            rhs = self.parse_unary()
            if t[0] == "*":
                lhs *= rhs
            else:
                if abs(rhs) < 1e-12:
                    raise ZeroDivisionError()
                lhs /= rhs
        return lhs

    def parse_unary(self) -> float:
        t = self.peek()
        if t is not None and t[0] == "+":
            self.pos += 1
            return self.parse_unary()
        if t is not None and t[0] == "-":
            self.pos += 1
            return -self.parse_unary()
        return self.parse_primary()

    def parse_primary(self) -> float:
        t = self.peek()
        if t is None:
            raise ValueError("EOF")
        if t[0] == "NUM":
            self.pos += 1
            return float(t[1])
        if t[0] == "(":
            self.pos += 1
            val = self.parse_expr()
            if self.peek() is None or self.peek()[0] != ")":  # type: ignore[index]
                raise ValueError("Missing )")
            self.pos += 1
            return val
        if t[0] == "ID":
            name = str(t[1])
            self.pos += 1
            if self.peek() is not None and self.peek()[0] == "(":  # type: ignore[index]
                self.pos += 1
                args: list[float] = []
                if self.peek() is not None and self.peek()[0] != ")":  # type: ignore[index]
                    args.append(self.parse_expr())
                    while self.peek() is not None and self.peek()[0] == ",":  # type: ignore[index]
                        self.pos += 1
                        args.append(self.parse_expr())
                if self.peek() is None or self.peek()[0] != ")":  # type: ignore[index]
                    raise ValueError("Missing )")
                self.pos += 1
                fn = name.lower()
                if fn == "min" and len(args) >= 2:
                    return min(args)
                if fn == "max" and len(args) >= 2:
                    return max(args)
                if fn == "abs" and len(args) == 1:
                    return abs(args[0])
                if fn == "sqrt" and len(args) == 1 and args[0] >= 0.0:
                    return math.sqrt(args[0])
                raise ValueError(f"Unknown fn {name}")
            val = _find_ci(self.vars, name)
            if val is None:
                raise KeyError(name)
            return float(val)
        raise ValueError(f"Unexpected token {t}")


def eval_formula(val: Any, vars_map: dict[str, float]) -> float | None:
    if val is None or isinstance(val, bool):
        return None
    if isinstance(val, (int, float)):
        f = float(val)
        return f if math.isfinite(f) else None
    s = str(val).strip()
    if not s:
        return None
    try:
        f = float(s)
        return f if math.isfinite(f) else None
    except ValueError:
        pass
    toks = _tokenize_formula(s)
    if not toks:
        return None
    try:
        parser = _FormulaParser(toks, vars_map)
        out = parser.parse_expr()
        if parser.pos != len(toks) or not math.isfinite(out):
            return None
        return out
    except Exception:
        return None


def eval_visible(val: Any, vars_map: dict[str, float]) -> bool:
    if val is None:
        return True
    if isinstance(val, bool):
        return val
    s = str(val).strip()
    if not s or s.lower() == "true":
        return True
    if s.lower() == "false":
        return False
    for op in ("<=", ">=", "!=", "==", "<", ">"):
        idx = s.find(op)
        if idx != -1:
            a = eval_formula(s[:idx], vars_map)
            b = eval_formula(s[idx + len(op):], vars_map)
            if a is not None and b is not None:
                if op == "<=":
                    return a <= b + 1e-6
                if op == ">=":
                    return a >= b - 1e-6
                if op == "!=":
                    return abs(a - b) > 1e-6
                if op == "==":
                    return abs(a - b) <= 1e-6
                if op == "<":
                    return a < b - 1e-6
                if op == ">":
                    return a > b + 1e-6
    return True


def subtract_aabb_3d(
    s: tuple[float, float, float, float, float, float],
    v: tuple[float, float, float, float, float, float],
    eps: float = 0.5,
) -> list[tuple[float, float, float, float, float, float]]:
    """Exact 3D box-minus-box subtraction splitting a solid into up to 6 sub-boxes."""
    ix0, ix1 = max(s[0], v[0]), min(s[1], v[1])
    iy0, iy1 = max(s[2], v[2]), min(s[3], v[3])
    iz0, iz1 = max(s[4], v[4]), min(s[5], v[5])
    if ix1 <= ix0 + eps or iy1 <= iy0 + eps or iz1 <= iz0 + eps:
        return [s]
    out: list[tuple[float, float, float, float, float, float]] = []
    if ix0 > s[0] + eps:
        out.append((s[0], ix0, s[2], s[3], s[4], s[5]))
    if ix1 < s[1] - eps:
        out.append((ix1, s[1], s[2], s[3], s[4], s[5]))
    if iy0 > s[2] + eps:
        out.append((ix0, ix1, s[2], iy0, s[4], s[5]))
    if iy1 < s[3] - eps:
        out.append((ix0, ix1, iy1, s[3], s[4], s[5]))
    if iz0 > s[4] + eps:
        out.append((ix0, ix1, iy0, iy1, s[4], iz0))
    if iz1 < s[5] - eps:
        out.append((ix0, ix1, iy0, iy1, iz1, s[5]))
    return out


# ---------------------------------------------------------------------------
# Rigid 3D Frame + Geometry Primitives (mm -> meters)
# ---------------------------------------------------------------------------


class _Frame:
    __slots__ = ("origin", "ax", "ay", "az")

    def __init__(
        self,
        origin: tuple[float, float, float],
        ax: tuple[float, float, float],
        ay: tuple[float, float, float],
        az: tuple[float, float, float],
    ) -> None:
        self.origin = origin
        self.ax = ax
        self.ay = ay
        self.az = az

    @classmethod
    def from_pos_rot(
        cls, origin: tuple[float, float, float], rot_deg: float = 0.0, mirrored: bool = False
    ) -> _Frame:
        rad = math.radians(rot_deg)
        c, s = math.cos(rad), math.sin(rad)
        sx = -1.0 if mirrored else 1.0
        return cls(origin, (c * sx, s * sx, 0.0), (-s, c, 0.0), (0.0, 0.0, 1.0))

    def pt(self, x: float, y: float, z: float) -> tuple[float, float, float]:
        return (
            self.origin[0] + self.ax[0] * x + self.ay[0] * y + self.az[0] * z,
            self.origin[1] + self.ax[1] * x + self.ay[1] * y + self.az[1] * z,
            self.origin[2] + self.ax[2] * x + self.ay[2] * y + self.az[2] * z,
        )

    def dir(self, x: float, y: float, z: float) -> tuple[float, float, float]:
        return (
            self.ax[0] * x + self.ay[0] * y + self.az[0] * z,
            self.ax[1] * x + self.ay[1] * y + self.az[1] * z,
            self.ax[2] * x + self.ay[2] * y + self.az[2] * z,
        )

    def compose(self, child: _Frame) -> _Frame:
        return _Frame(
            self.pt(*child.origin),
            self.dir(*child.ax),
            self.dir(*child.ay),
            self.dir(*child.az),
        )

    def is_reflected(self) -> bool:
        cx = self.ax[1] * self.ay[2] - self.ax[2] * self.ay[1]
        cy = self.ax[2] * self.ay[0] - self.ax[0] * self.ay[2]
        cz = self.ax[0] * self.ay[1] - self.ax[1] * self.ay[0]
        return (cx * self.az[0] + cy * self.az[1] + cz * self.az[2]) < 0.0


def _box_mesh_in_frame(
    frame: _Frame,
    box_mm: tuple[float, float, float, float, float, float],
    rgb: list[int],
    opacity: float,
    role: str = "solid",
) -> dict[str, Any]:
    x0, x1, y0, y1, z0, z1 = box_mm
    corners = [
        (x0, y0, z0),
        (x1, y0, z0),
        (x1, y1, z0),
        (x0, y1, z0),
        (x0, y0, z1),
        (x1, y0, z1),
        (x1, y1, z1),
        (x0, y1, z1),
    ]
    verts: list[float] = []
    for cx, cy, cz in corners:
        wx, wy, wz = frame.pt(cx, cy, cz)
        verts.extend([_r4(wx * 0.001), _r4(wy * 0.001), _r4(wz * 0.001)])
    faces = [
        (0, 3, 2), (0, 2, 1),
        (4, 5, 6), (4, 6, 7),
        (0, 1, 5), (0, 5, 4),
        (1, 2, 6), (1, 6, 5),
        (2, 3, 7), (2, 7, 6),
        (3, 0, 4), (3, 4, 7),
    ]
    flip = frame.is_reflected()
    indices: list[int] = []
    for a, b, c in faces:
        if flip:
            indices.extend([a, c, b])
        else:
            indices.extend([a, b, c])
    return {
        "role": role,
        "opacity": _r4(opacity),
        "color_rgb": list(rgb),
        "vertices": verts,
        "indices": indices,
    }


def _inline_mesh_in_frame(
    frame: _Frame,
    raw_mesh: dict[str, Any],
    rgb: list[int],
    opacity: float,
    role: str = "solid",
) -> dict[str, Any] | None:
    raw_verts = raw_mesh.get("vertices") or []
    raw_faces = raw_mesh.get("faces") or []
    if len(raw_verts) < 3 or not raw_faces:
        return None
    verts: list[float] = []
    for v in raw_verts:
        wx, wy, wz = frame.pt(float(v[0]), float(v[1]), float(v[2]))
        verts.extend([_r4(wx * 0.001), _r4(wy * 0.001), _r4(wz * 0.001)])
    flip = frame.is_reflected()
    nv = len(raw_verts)
    indices: list[int] = []
    for f in raw_faces:
        if len(f) < 3:
            continue
        i0 = int(f[0])
        for k in range(1, len(f) - 1):
            i1, i2 = int(f[k]), int(f[k + 1])
            if 0 <= i0 < nv and 0 <= i1 < nv and 0 <= i2 < nv:
                if flip:
                    indices.extend([i0, i2, i1])
                else:
                    indices.extend([i0, i1, i2])
    if len(indices) < 3:
        return None
    return {
        "role": role,
        "opacity": _r4(opacity),
        "color_rgb": list(rgb),
        "vertices": verts,
        "indices": indices,
    }


def _cylinder_mesh_world_mm(
    p0: tuple[float, float, float],
    p1: tuple[float, float, float],
    radius_mm: float,
    rgb: list[int],
    opacity: float,
    role: str = "connector",
    segments: int = 10,
) -> dict[str, Any] | None:
    dx, dy, dz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
    length = math.sqrt(dx * dx + dy * dy + dz * dz)
    if length < 1e-3 or radius_mm <= 1e-3:
        return None
    d = (dx / length, dy / length, dz / length)
    ref = (0.0, 0.0, 1.0) if abs(d[2]) < 0.9 else (1.0, 0.0, 0.0)
    ux = ref[1] * d[2] - ref[2] * d[1]
    uy = ref[2] * d[0] - ref[0] * d[2]
    uz = ref[0] * d[1] - ref[1] * d[0]
    ul = math.sqrt(ux * ux + uy * uy + uz * uz)
    if ul < 1e-9:
        return None
    u = (ux / ul, uy / ul, uz / ul)
    v = (d[1] * u[2] - d[2] * u[1], d[2] * u[0] - d[0] * u[2], d[0] * u[1] - d[1] * u[0])

    pts: list[tuple[float, float, float]] = []
    for end_pt in (p0, p1):
        for i in range(segments):
            ang = 2.0 * math.pi * i / segments
            ca, sa = math.cos(ang), math.sin(ang)
            pts.append((
                end_pt[0] + (u[0] * ca + v[0] * sa) * radius_mm,
                end_pt[1] + (u[1] * ca + v[1] * sa) * radius_mm,
                end_pt[2] + (u[2] * ca + v[2] * sa) * radius_mm,
            ))
    c0, c1 = len(pts), len(pts) + 1
    pts.append(p0)
    pts.append(p1)

    verts: list[float] = []
    for px, py, pz in pts:
        verts.extend([_r4(px * 0.001), _r4(py * 0.001), _r4(pz * 0.001)])
    indices: list[int] = []
    for i in range(segments):
        j = (i + 1) % segments
        a0, b0 = i, j
        a1, b1 = segments + i, segments + j
        indices.extend([a0, b0, b1, a0, b1, a1, c0, b0, a0, c1, a1, b1])
    return {
        "role": role,
        "opacity": _r4(opacity),
        "color_rgb": list(rgb),
        "vertices": verts,
        "indices": indices,
    }


def _adaptive_quad_slab_mesh(
    pts_mm: list[tuple[float, float, float]],
    thickness_mm: float,
    rgb: list[int],
    opacity: float,
) -> dict[str, Any] | None:
    n = len(pts_mm)
    if n < 3:
        return None
    a, b, c = pts_mm[0], pts_mm[1], pts_mm[2]
    ab = (b[0] - a[0], b[1] - a[1], b[2] - a[2])
    ac = (c[0] - a[0], c[1] - a[1], c[2] - a[2])
    nx = ab[1] * ac[2] - ab[2] * ac[1]
    ny = ab[2] * ac[0] - ab[0] * ac[2]
    nz = ab[0] * ac[1] - ab[1] * ac[0]
    nl = math.sqrt(nx * nx + ny * ny + nz * nz)
    if nl < 1e-6:
        return None
    nx, ny, nz = nx / nl, ny / nl, nz / nl
    if nz < 0.0:
        nx, ny, nz = -nx, -ny, -nz
    ht = thickness_mm * 0.5
    verts: list[float] = []
    for sign in (-1.0, 1.0):
        for px, py, pz in pts_mm:
            verts.extend([
                _r4((px + sign * nx * ht) * 0.001),
                _r4((py + sign * ny * ht) * 0.001),
                _r4((pz + sign * nz * ht) * 0.001),
            ])
    indices: list[int] = []
    for i in range(1, n - 1):
        indices.extend([0, i + 1, i])
        indices.extend([n, n + i, n + i + 1])
    for i in range(n):
        j = (i + 1) % n
        indices.extend([i, j, n + j, i, n + j, n + i])
    return {
        "role": "solid",
        "opacity": _r4(opacity),
        "color_rgb": list(rgb),
        "vertices": verts,
        "indices": indices,
    }


# ---------------------------------------------------------------------------
# IR v0.3 Scene Context & Compilation Helpers
# ---------------------------------------------------------------------------


def classify_family_tier(fdef: dict[str, Any], el: dict[str, Any] | None = None) -> str:
    prov = fdef.get("provenance") if isinstance(fdef.get("provenance"), dict) else {}
    if prov.get("has_mesh_only"):
        return "provenance_guard"
    if fdef.get("adaptive") or (el and el.get("adaptive_points")):
        return "adaptive"
    resolve = fdef.get("resolve") if isinstance(fdef.get("resolve"), dict) else {}
    if resolve.get("target_family") or resolve.get("library_path"):
        return "tier1_library"
    pforms = ((fdef.get("parametric") or {}).get("forms") or []) if isinstance(fdef.get("parametric"), dict) else []
    if pforms:
        return "tier2_parametric"
    if isinstance(fdef.get("baked"), dict) and fdef["baked"]:
        return "tier3_baked"
    return "parametric"


class V03Context:
    def __init__(
        self,
        ir_doc: dict[str, Any],
        to_m: float,
        levels_z_m: dict[str, float],
        default_wall_thick_mm: float = 200.0,
    ) -> None:
        self.to_mm = to_m * 1000.0
        self.schema_version = str(ir_doc.get("schema_version") or "0.1")
        self.materials: dict[str, dict[str, Any]] = {}
        self.system_types: dict[tuple[str, str], dict[str, Any]] = {}
        self.family_defs: dict[str, dict[str, Any]] = {}
        self.family_defs_list: list[dict[str, Any]] = []
        self.host_walls: dict[str, dict[str, Any]] = {}
        self.wall_openings: dict[str, list[dict[str, float]]] = {}

        # 1. Materials
        for m in ir_doc.get("materials") or []:
            if not isinstance(m, dict) or not m.get("name"):
                continue
            name = str(m["name"]).strip()
            raw_rgb = m.get("color_rgb")
            if isinstance(raw_rgb, list) and len(raw_rgb) >= 3:
                rgb = [max(0, min(255, int(raw_rgb[k]))) for k in range(3)]
            else:
                rgb = [186, 192, 200]
            transp = float(m.get("transparency") or 0.0)
            opacity = (1.0 - transp / 100.0) if transp > 1.0 else (1.0 - transp if transp > 0.0 else 1.0)
            nl = name.lower()
            if "glass" in nl or "glaz" in nl or "стекл" in nl:
                opacity = min(opacity, 0.42)
            opacity = max(0.18, min(1.0, opacity))
            self.materials[nl] = {
                "name": name,
                "color_rgb": rgb,
                "opacity": _r4(opacity),
                "transparency": transp,
                "density_kg_m3": m.get("density_kg_m3"),
            }

        # 2. Compound System Types
        for st in ir_doc.get("system_types") or []:
            if not isinstance(st, dict):
                continue
            k = str(st.get("kind") or "").lower()
            n = str(st.get("name") or "").strip()
            if not k or not n:
                continue
            raw_layers = st.get("layers") if isinstance(st.get("layers"), list) else []
            layers_norm: list[dict[str, Any]] = []
            layer_sum = 0.0
            for lay in raw_layers:
                if not isinstance(lay, dict):
                    continue
                lt = float(lay.get("thickness_mm") or 0.0)
                layer_sum += lt
                mname = str(lay.get("material") or "").strip()
                m_info = self.materials.get(mname.lower())
                layers_norm.append({
                    "function": str(lay.get("function") or "structure"),
                    "material": mname,
                    "thickness_mm": round(lt, 1),
                    "color_rgb": list(m_info["color_rgb"]) if m_info else [176, 184, 196],
                })
            thick_mm = float(st.get("thickness_mm") or 0.0)
            if thick_mm <= 1.0:
                thick_mm = layer_sum
            ext_mat = layers_norm[0]["material"] if layers_norm else ""
            self.system_types[(k, n.lower())] = {
                "kind": k,
                "name": n,
                "thickness_mm": round(thick_mm, 1),
                "layers": layers_norm,
                "ext_material": ext_mat,
            }

        # 3. Decoupled Family Definitions
        for fd in ir_doc.get("family_definitions") or []:
            if not isinstance(fd, dict):
                continue
            self.family_defs_list.append(fd)
            if fd.get("key"):
                self.family_defs[str(fd["key"]).strip().lower()] = fd
            if fd.get("name"):
                self.family_defs.setdefault(str(fd["name"]).strip().lower(), fd)

        # 4. Host Walls (for wall-hosted doors, windows, face-hosted sconces & opening cutouts)
        elements = ir_doc.get("elements") or []
        for el in elements:
            if not isinstance(el, dict) or str(el.get("kind") or "").lower() != "wall":
                continue
            sk = str(el.get("sync_key") or "").strip()
            curve = el.get("curve")
            if not sk or not isinstance(curve, dict):
                continue
            st_pt, en_pt = curve.get("start"), curve.get("end")
            if not (isinstance(st_pt, list) and isinstance(en_pt, list) and len(st_pt) >= 3 and len(en_pt) >= 3):
                continue
            p0 = [float(st_pt[k]) * self.to_mm for k in range(3)]
            p1 = [float(en_pt[k]) * self.to_mm for k in range(3)]
            lvl_k = str(el.get("level") or "").lower()
            base_off = float(el.get("base_offset") or 0.0) * self.to_mm
            if lvl_k in levels_z_m:
                target_z = levels_z_m[lvl_k] * 1000.0 + base_off
                if abs(p0[2]) < 1e-3 and abs(p1[2]) < 1e-3 or abs(base_off) > 1e-3:
                    p0[2] = target_z
                    p1[2] = target_z
            else:
                p0[2] += base_off
                p1[2] += base_off
            dx, dy = p1[0] - p0[0], p1[1] - p0[1]
            length = math.hypot(dx, dy)
            if length < 5.0:
                continue
            tname = str(el.get("type_name") or "").strip().lower()
            st_info = self.system_types.get(("wall", tname))
            thick_mm = float(el.get("thickness_mm") or (st_info["thickness_mm"] if st_info else default_wall_thick_mm))
            h_mm = float(el["height"]) * self.to_mm if el.get("height") is not None else 3000.0
            dir_xy = (dx / length, dy / length)
            left_n = (-dir_xy[1], dir_xy[0])
            self.host_walls[sk.lower()] = {
                "p0": tuple(p0),
                "dir_xy": dir_xy,
                "left_normal_xy": left_n,
                "len_mm": length,
                "thickness_mm": thick_mm,
                "height_mm": h_mm,
            }

        # 5. Collect wall opening cutouts from hosted doors & windows
        for el in elements:
            if not isinstance(el, dict):
                continue
            kind = str(el.get("kind") or "").lower()
            if kind not in ("family_instance", "door", "window") or el.get("host_face"):
                continue
            host_sk = str(el.get("host_sync_key") or "").strip().lower()
            if not host_sk or host_sk not in self.host_walls:
                continue
            wall = self.host_walls[host_sk]
            fdef = self.lookup_fdef(el)
            is_opening = kind in ("door", "window") or (
                fdef is not None
                and (
                    str(fdef.get("hosting") or "").lower() == "wall_opening"
                    or str(fdef.get("category") or "").lower() in ("ost_doors", "ost_windows")
                )
            )
            if not is_opening or not isinstance(el.get("location"), list):
                continue
            loc = [float(el["location"][k]) * self.to_mm for k in range(3)]
            num_vars, _ = self.build_param_env(fdef, el, wall["thickness_mm"]) if fdef else ({}, {})
            w = float(_find_ci(num_vars, "Width") or el.get("width_mm") or 900.0)
            h = float(_find_ci(num_vars, "Height") or el.get("height_mm") or 2100.0)
            sill = float(el["sill_height"]) * self.to_mm if el.get("sill_height") is not None else max(0.0, loc[2] - wall["p0"][2])
            u = (loc[0] - wall["p0"][0]) * wall["dir_xy"][0] + (loc[1] - wall["p0"][1]) * wall["dir_xy"][1]
            u0, u1 = max(0.0, u - w * 0.5), min(wall["len_mm"], u + w * 0.5)
            z0, z1 = max(0.0, sill), min(wall["height_mm"], sill + h)
            if u1 - u0 > 50.0 and z1 - z0 > 50.0:
                self.wall_openings.setdefault(host_sk, []).append(
                    {"u_min": u0, "u_max": u1, "z_min": z0, "z_max": z1}
                )

    def lookup_fdef(self, el: dict[str, Any]) -> dict[str, Any] | None:
        for field in ("family_ref", "family_name"):
            val = el.get(field)
            if isinstance(val, str) and val.strip():
                hit = self.family_defs.get(val.strip().lower())
                if hit is not None:
                    return hit
        return None

    def lookup_system_type(self, kind: str, type_name: str) -> dict[str, Any] | None:
        return self.system_types.get((kind.lower(), type_name.strip().lower()))

    def lookup_material(self, name: str) -> dict[str, Any] | None:
        return self.materials.get(name.strip().lower())

    def build_param_env(
        self,
        fdef: dict[str, Any],
        el: dict[str, Any],
        host_wall_thick_mm: float | None = None,
    ) -> tuple[dict[str, float], dict[str, str]]:
        num_vars: dict[str, float] = {
            "Wall Thickness": host_wall_thick_mm if host_wall_thick_mm is not None else 200.0,
            "Wall_Thickness": host_wall_thick_mm if host_wall_thick_mm is not None else 200.0,
        }
        str_vars: dict[str, str] = {}
        for p in fdef.get("parameters") or []:
            if not isinstance(p, dict) or not p.get("name"):
                continue
            pname = str(p["name"])
            dval = p.get("default")
            n = _unwrap_num(dval)
            if n is not None:
                num_vars[pname] = n
            else:
                s = _unwrap_str(dval)
                if s is not None:
                    str_vars[pname] = s

        want_type = str(el.get("type_ref") or el.get("type_name") or "").strip()
        types = fdef.get("types") if isinstance(fdef.get("types"), list) else []
        matched = None
        for t in types:
            if not isinstance(t, dict):
                continue
            tk, tn = str(t.get("key") or ""), str(t.get("name") or "")
            if want_type and (tk.lower() == want_type.lower() or tn.lower() == want_type.lower()):
                matched = t
                break
        if matched is None and types and isinstance(types[0], dict):
            matched = types[0]
        if matched is not None and isinstance(matched.get("values"), dict):
            for k, v in matched["values"].items():
                n = _unwrap_num(v)
                if n is not None:
                    num_vars[k] = n
                else:
                    s = _unwrap_str(v)
                    if s is not None:
                        str_vars[k] = s

        if isinstance(el.get("parameters"), dict):
            for k, v in el["parameters"].items():
                n = _unwrap_num(v)
                if n is not None:
                    num_vars[k] = n
                else:
                    s = _unwrap_str(v)
                    if s is not None:
                        str_vars[k] = s

        return num_vars, str_vars

    def _resolve_form_style(
        self,
        form: dict[str, Any],
        str_vars: dict[str, str],
        fallback_rgb: list[int],
        fallback_opacity: float,
    ) -> tuple[list[int], float]:
        mat_name: str | None = None
        mp = form.get("material_param")
        if isinstance(mp, str) and mp:
            found = _find_ci(str_vars, mp)
            if isinstance(found, str):
                mat_name = found
        if not mat_name and isinstance(form.get("material"), str):
            mat_name = str(form["material"])
        subcat = str(form.get("subcategory") or "").lower()

        if mat_name:
            m_info = self.lookup_material(mat_name)
            if m_info:
                return list(m_info["color_rgb"]), float(m_info["opacity"])
            ml = mat_name.lower()
            if "glass" in ml or "glaz" in ml or "стекл" in ml:
                return [120, 194, 236], 0.38
            if "wood" in ml or "oak" in ml or "timber" in ml or "дерев" in ml:
                return [182, 134, 88], 1.0
            if "metal" in ml or "steel" in ml or "chrome" in ml or "alum" in ml:
                return [184, 192, 202], 1.0
            if "fabric" in ml or "textile" in ml:
                return [222, 218, 210], 1.0

        if subcat == "glass":
            return [120, 194, 236], 0.38
        if subcat == "frame":
            return [162, 124, 88], 1.0
        if subcat == "panel":
            return [196, 152, 108], 1.0
        return list(fallback_rgb), fallback_opacity

    def build_wall_meshes_with_openings(
        self,
        sync_key: str,
        rgb: list[int],
        opacity: float,
    ) -> list[dict[str, Any]] | None:
        sk_l = sync_key.strip().lower()
        wall = self.host_walls.get(sk_l)
        ops = self.wall_openings.get(sk_l)
        if not wall or not ops:
            return None
        ht = wall["thickness_mm"] * 0.5
        boxes: list[tuple[float, float, float, float, float, float]] = [
            (0.0, wall["len_mm"], -ht, ht, 0.0, wall["height_mm"])
        ]
        for op in ops:
            vbox = (op["u_min"], op["u_max"], -ht - 50.0, ht + 50.0, op["z_min"], op["z_max"])
            nxt: list[tuple[float, float, float, float, float, float]] = []
            for b in boxes:
                nxt.extend(subtract_aabb_3d(b, vbox))
            boxes = nxt
        frame = _Frame(
            wall["p0"],
            (wall["dir_xy"][0], wall["dir_xy"][1], 0.0),
            (wall["left_normal_xy"][0], wall["left_normal_xy"][1], 0.0),
            (0.0, 0.0, 1.0),
        )
        return [_box_mesh_in_frame(frame, b, rgb, opacity, role="solid") for b in boxes]

    def _compute_instance_frame(self, el: dict[str, Any], lvl_z_m: float) -> tuple[_Frame | None, dict[str, Any] | None]:
        host_sk = str(el.get("host_sync_key") or "").strip().lower()
        host_wall = self.host_walls.get(host_sk) if host_sk else None
        mirrored = bool(el.get("mirrored"))
        hf = el.get("host_face") if isinstance(el.get("host_face"), dict) else None

        if host_wall and hf:
            is_ext = str(hf.get("face") or "exterior").lower() != "interior"
            out_n = host_wall["left_normal_xy"] if is_ext else (-host_wall["left_normal_xy"][0], -host_wall["left_normal_xy"][1])
            ht = host_wall["thickness_mm"] * 0.5
            uv = hf.get("uv")
            if isinstance(uv, list) and len(uv) >= 2:
                u = float(uv[0]) * self.to_mm
                v = float(uv[1]) * self.to_mm
                origin = (
                    host_wall["p0"][0] + host_wall["dir_xy"][0] * u + out_n[0] * ht,
                    host_wall["p0"][1] + host_wall["dir_xy"][1] * u + out_n[1] * ht,
                    host_wall["p0"][2] + v,
                )
            elif isinstance(el.get("location"), list):
                loc = [float(el["location"][k]) * self.to_mm for k in range(3)]
                z0 = lvl_z_m * 1000.0 if abs(loc[2]) < 1e-3 else loc[2]
                origin = (loc[0] + out_n[0] * ht, loc[1] + out_n[1] * ht, z0)
            else:
                origin = host_wall["p0"]
            ax = (-host_wall["dir_xy"][0], -host_wall["dir_xy"][1], 0.0) if is_ext else (host_wall["dir_xy"][0], host_wall["dir_xy"][1], 0.0)
            return _Frame(origin, ax, (0.0, 0.0, 1.0), (out_n[0], out_n[1], 0.0)), host_wall

        if host_wall and isinstance(el.get("location"), list):
            loc = [float(el["location"][k]) * self.to_mm for k in range(3)]
            sill = float(el["sill_height"]) * self.to_mm if el.get("sill_height") is not None else max(0.0, loc[2] - host_wall["p0"][2])
            origin = (loc[0], loc[1], host_wall["p0"][2] + sill)
            sx = -1.0 if mirrored else 1.0
            return _Frame(
                origin,
                (host_wall["dir_xy"][0] * sx, host_wall["dir_xy"][1] * sx, 0.0),
                (host_wall["left_normal_xy"][0], host_wall["left_normal_xy"][1], 0.0),
                (0.0, 0.0, 1.0),
            ), host_wall

        if isinstance(el.get("location"), list):
            loc = [float(el["location"][k]) * self.to_mm for k in range(3)]
            z0 = lvl_z_m * 1000.0 if (abs(loc[2]) < 1e-3 and abs(lvl_z_m) > 1e-3) else loc[2]
            rot = float(el.get("rotation_deg") or 0.0)
            return _Frame.from_pos_rot((loc[0], loc[1], z0), rot, mirrored), None

        return None, host_wall

    def compile_family_instance(
        self,
        el: dict[str, Any],
        lvl_z_m: float,
        fallback_rgb: list[int],
        fallback_opacity: float,
    ) -> dict[str, Any] | None:
        fdef = self.lookup_fdef(el)
        if fdef is None:
            return None

        meshes: list[dict[str, Any]] = []
        symbols_2d_world: list[dict[str, Any]] = []
        nested_children: list[dict[str, Any]] = []
        extra_connectors: list[dict[str, Any]] = []
        dimensions: dict[str, Any] = {}

        tier = classify_family_tier(fdef, el)
        resolve_raw = fdef.get("resolve") if isinstance(fdef.get("resolve"), dict) else {}
        resolve_meta = {
            k: resolve_raw[k]
            for k in ("map_id", "map_source", "target_family", "target_type", "type_policy", "library_path", "policy")
            if resolve_raw.get(k) is not None
        }

        # Adaptive component family (4-point slab)
        if isinstance(el.get("adaptive_points"), list) and len(el["adaptive_points"]) >= 3:
            apts_mm = [
                (float(p[0]) * self.to_mm, float(p[1]) * self.to_mm, float(p[2]) * self.to_mm)
                for p in el["adaptive_points"]
                if isinstance(p, list) and len(p) >= 3
            ]
            if len(apts_mm) >= 3:
                rgb, op = list(fallback_rgb), fallback_opacity
                thick_mm = 36.0
                aforms = ((fdef.get("adaptive") or {}).get("forms") or []) if isinstance(fdef.get("adaptive"), dict) else []
                if aforms and isinstance(aforms[0], dict):
                    rgb, op = self._resolve_form_style(aforms[0], {}, fallback_rgb, fallback_opacity)
                    if aforms[0].get("distance"):
                        try:
                            thick_mm = max(8.0, abs(float(aforms[0]["distance"])))
                        except (TypeError, ValueError):
                            pass
                slab = _adaptive_quad_slab_mesh(apts_mm, thick_mm, rgb, op)
                if slab:
                    meshes.append(slab)
                for pt in apts_mm:
                    meshes.append(
                        _box_mesh_in_frame(
                            _Frame.from_pos_rot(pt),
                            (-28.0, 28.0, -28.0, 28.0, -28.0, 28.0),
                            [100, 116, 139],
                            0.95,
                        )
                    )
                dimensions["adaptive_points"] = len(apts_mm)
                return {
                    "meshes": meshes,
                    "symbols_2d_world": [],
                    "nested_children": [],
                    "connectors": [],
                    "dimensions": dimensions,
                    "color_rgb": rgb,
                    "opacity": op,
                    "family_tier": tier,
                    "family_category": str(fdef.get("category") or ""),
                    "hosting": str(fdef.get("hosting") or "adaptive"),
                    "resolve_meta": resolve_meta,
                    "type_parameters": {},
                }

        frame, host_wall = self._compute_instance_frame(el, lvl_z_m)
        if frame is None:
            return None

        num_vars, str_vars = self.build_param_env(fdef, el, host_wall["thickness_mm"] if host_wall else None)
        type_hint = str(el.get("type_ref") or el.get("type_name") or "")

        # Extract human-friendly type parameters for Inspector
        type_params_display: dict[str, str] = {}
        for p in fdef.get("parameters") or []:
            if isinstance(p, dict) and p.get("name"):
                pn = str(p["name"])
                if pn in num_vars:
                    unit = "mm" if str(p.get("spec") or "length").lower() == "length" else ""
                    v = num_vars[pn]
                    vs = str(int(round(v))) if abs(v - round(v)) < 1e-6 else f"{v:.2f}"
                    type_params_display[pn] = f"{vs} {unit}".strip()
                elif pn in str_vars:
                    type_params_display[pn] = str_vars[pn]
                elif p.get("default") is not None:
                    type_params_display[pn] = _format_param_display(p["default"])

        for dim_k, p_k in (("width_mm", "Width"), ("depth_mm", "Depth"), ("height_mm", "Height")):
            v = _find_ci(num_vars, p_k)
            if v is not None:
                dimensions[dim_k] = round(float(v), 1)
        if el.get("sill_height") is not None:
            dimensions["sill_mm"] = round(float(el["sill_height"]) * self.to_mm, 1)

        self._build_fdef_recursive(
            fdef, num_vars, str_vars, type_hint, frame,
            fallback_rgb, fallback_opacity,
            meshes, nested_children, extra_connectors, depth=0,
        )

        # Transform native 2D Plan symbols (`symbols_2d`: door swings, arcs, lines)
        plan_z_mm = max(lvl_z_m * 1000.0, frame.origin[2]) + 25.0
        for sym in fdef.get("symbols_2d") or []:
            if not isinstance(sym, dict):
                continue
            stype = str(sym.get("type") or "").lower()
            subcat = str(sym.get("subcategory") or "Opening")
            if stype == "line" and isinstance(sym.get("start"), list) and isinstance(sym.get("end"), list):
                s_xy = (eval_formula(sym["start"][0], num_vars), eval_formula(sym["start"][1], num_vars))
                e_xy = (eval_formula(sym["end"][0], num_vars), eval_formula(sym["end"][1], num_vars))
                if None not in s_xy and None not in e_xy:
                    w0 = frame.pt(float(s_xy[0]), float(s_xy[1]), 0.0)  # type: ignore[arg-type]
                    w1 = frame.pt(float(e_xy[0]), float(e_xy[1]), 0.0)  # type: ignore[arg-type]
                    symbols_2d_world.append({
                        "kind": "line",
                        "subcategory": subcat,
                        "points": [
                            [_r4(w0[0] * 0.001), _r4(w0[1] * 0.001), _r4(plan_z_mm * 0.001)],
                            [_r4(w1[0] * 0.001), _r4(w1[1] * 0.001), _r4(plan_z_mm * 0.001)],
                        ],
                    })
            elif stype == "arc" and isinstance(sym.get("center"), list):
                cx = eval_formula(sym["center"][0], num_vars)
                cy = eval_formula(sym["center"][1], num_vars)
                rad = eval_formula(sym.get("radius"), num_vars)
                a0 = eval_formula(sym.get("start_deg"), num_vars)
                a1 = eval_formula(sym.get("end_deg"), num_vars)
                if None not in (cx, cy, rad, a0, a1) and float(rad) > 1.0:  # type: ignore[arg-type]
                    segs = 18
                    arc_pts: list[list[float]] = []
                    for i in range(segs + 1):
                        ang = math.radians(float(a0) + (float(a1) - float(a0)) * (i / segs))  # type: ignore[arg-type]
                        lx = float(cx) + float(rad) * math.cos(ang)  # type: ignore[arg-type]
                        ly = float(cy) + float(rad) * math.sin(ang)  # type: ignore[arg-type]
                        wp = frame.pt(lx, ly, 0.0)
                        arc_pts.append([_r4(wp[0] * 0.001), _r4(wp[1] * 0.001), _r4(plan_z_mm * 0.001)])
                    symbols_2d_world.append({"kind": "arc", "subcategory": subcat, "points": arc_pts})

        dom_rgb = list(meshes[0]["color_rgb"]) if meshes and meshes[0].get("color_rgb") else list(fallback_rgb)
        dom_op = float(meshes[0]["opacity"]) if meshes and meshes[0].get("opacity") is not None else fallback_opacity

        return {
            "meshes": meshes,
            "symbols_2d_world": symbols_2d_world,
            "nested_children": nested_children,
            "connectors": extra_connectors,
            "dimensions": dimensions,
            "color_rgb": dom_rgb,
            "opacity": dom_op,
            "family_tier": tier,
            "family_category": str(fdef.get("category") or ""),
            "hosting": str(fdef.get("hosting") or "level"),
            "resolve_meta": resolve_meta,
            "type_parameters": type_params_display,
        }

    def _build_fdef_recursive(
        self,
        fdef: dict[str, Any],
        num_vars: dict[str, float],
        str_vars: dict[str, str],
        type_hint: str,
        world_frame: _Frame,
        fallback_rgb: list[int],
        fallback_opacity: float,
        out_meshes: list[dict[str, Any]],
        out_nested: list[dict[str, Any]],
        out_connectors: list[dict[str, Any]],
        depth: int,
    ) -> None:
        if depth > 4:
            return
        before_len = len(out_meshes)

        pforms = ((fdef.get("parametric") or {}).get("forms") or []) if isinstance(fdef.get("parametric"), dict) else []
        if pforms:
            voids: list[tuple[list[str], tuple[float, float, float, float, float, float]]] = []
            for f in pforms:
                if not isinstance(f, dict) or not f.get("is_void") or not eval_visible(f.get("visible"), num_vars):
                    continue
                vals = [eval_formula(f.get(k), num_vars) for k in ("x0", "x1", "y0", "y1", "z0", "z1")]
                if all(v is not None for v in vals):
                    x0, x1, y0, y1, z0, z1 = [float(v) for v in vals]  # type: ignore[arg-type]
                    targets = [str(t) for t in (f.get("cuts_form_ids") or [])]
                    voids.append((targets, (min(x0, x1), max(x0, x1), min(y0, y1), max(y0, y1), min(z0, z1), max(z0, z1))))

            for f in pforms:
                if not isinstance(f, dict) or f.get("is_void") or not eval_visible(f.get("visible"), num_vars):
                    continue
                fid = str(f.get("id") or "")
                rgb, op = self._resolve_form_style(f, str_vars, fallback_rgb, fallback_opacity)
                vals = [eval_formula(f.get(k), num_vars) for k in ("x0", "x1", "y0", "y1", "z0", "z1")]
                if all(v is not None for v in vals):
                    x0, x1, y0, y1, z0, z1 = [float(v) for v in vals]  # type: ignore[arg-type]
                    bx = (min(x0, x1), max(x0, x1), min(y0, y1), max(y0, y1), min(z0, z1), max(z0, z1))
                    if bx[1] - bx[0] > 0.5 and bx[3] - bx[2] > 0.5 and bx[5] - bx[4] > 0.5:
                        boxes = [bx]
                        for targets, vbox in voids:
                            if not targets or (fid and fid in targets):
                                nxt: list[tuple[float, float, float, float, float, float]] = []
                                for b in boxes:
                                    nxt.extend(subtract_aabb_3d(b, vbox))
                                boxes = nxt
                        for b in boxes:
                            out_meshes.append(_box_mesh_in_frame(world_frame, b, rgb, op, role="solid"))
                        continue
                if isinstance(f.get("fallback_mesh"), dict):
                    im = _inline_mesh_in_frame(world_frame, f["fallback_mesh"], rgb, op)
                    if im:
                        out_meshes.append(im)

        # Fallback to `baked` meshes
        if len(out_meshes) == before_len and isinstance(fdef.get("baked"), dict):
            baked_obj = fdef["baked"]
            entry = None
            for bk, bv in baked_obj.items():
                if type_hint and bk.lower() == type_hint.lower():
                    entry = bv
                    break
            if entry is None:
                entry = baked_obj.get("default") or (next(iter(baked_obj.values())) if baked_obj else None)
            if entry is not None:
                items = entry if isinstance(entry, list) else (entry.get("solids") if isinstance(entry, dict) and isinstance(entry.get("solids"), list) else [entry])
                for item in items:
                    if not isinstance(item, dict):
                        continue
                    rgb, op = self._resolve_form_style(item, str_vars, fallback_rgb, fallback_opacity)
                    src_m = item.get("mesh") if isinstance(item.get("mesh"), dict) else item
                    im = _inline_mesh_in_frame(world_frame, src_m, rgb, op)
                    if im:
                        out_meshes.append(im)

        # Recursive `nested_instances[]`
        for ni in fdef.get("nested_instances") or []:
            if not isinstance(ni, dict) or not eval_visible(ni.get("visible"), num_vars):
                continue
            child_fd = None
            for fld in ("family_ref", "family_name"):
                val = ni.get(fld)
                if isinstance(val, str) and val.strip():
                    child_fd = self.family_defs.get(val.strip().lower())
                    if child_fd:
                        break
            cx = eval_formula(ni.get("x"), num_vars) or 0.0
            cy = eval_formula(ni.get("y"), num_vars) or 0.0
            cz = eval_formula(ni.get("z"), num_vars) or 0.0
            cang = eval_formula(ni.get("angle_deg"), num_vars) or 0.0
            child_type = str(
                (_find_ci(str_vars, str(ni["label_param"])) if ni.get("label_param") else None)
                or ni.get("type_name")
                or ""
            )
            evaluated_bindings: dict[str, Any] = {}
            if child_fd:
                c_nums, c_strs = self.build_param_env(child_fd, {"type_name": child_type}, None)
                for k, expr_val in (ni.get("params") or {}).items():
                    ev = eval_formula(expr_val, num_vars)
                    if ev is not None:
                        c_nums[k] = ev
                        evaluated_bindings[k] = f"{int(round(ev)) if abs(ev - round(ev)) < 1e-6 else round(ev, 1)} mm"
                    elif isinstance(expr_val, str):
                        pv = _find_ci(str_vars, expr_val)
                        c_strs[k] = str(pv if pv is not None else expr_val)
                        evaluated_bindings[k] = c_strs[k]
                child_world = world_frame.compose(_Frame.from_pos_rot((cx, cy, cz), cang, False))
                self._build_fdef_recursive(
                    child_fd, c_nums, c_strs, child_type, child_world,
                    fallback_rgb, fallback_opacity,
                    out_meshes, out_nested, out_connectors, depth + 1,
                )
            out_nested.append({
                "id": str(ni.get("id") or f"nested_{len(out_nested) + 1}"),
                "family_name": str(ni.get("family_name") or (child_fd.get("name") if child_fd else "")),
                "type_name": child_type,
                "shared": bool(ni.get("shared") or (child_fd.get("shared") if child_fd else False)),
                "label_param": str(ni.get("label_param") or ""),
                "params": evaluated_bindings,
                "depth": depth + 1,
            })

        # 3D MEP connectors defined on family_definition
        for idx_c, conn in enumerate(fdef.get("connectors") or []):
            if not isinstance(conn, dict) or not isinstance(conn.get("at"), list):
                continue
            at = [float(conn["at"][k]) for k in range(3)]
            raw_dir = conn.get("direction") if isinstance(conn.get("direction"), list) else [0.0, 0.0, 1.0]
            dv = [float(raw_dir[k]) for k in range(3)]
            dl = math.sqrt(dv[0] ** 2 + dv[1] ** 2 + dv[2] ** 2)
            du = (dv[0] / dl, dv[1] / dl, dv[2] / dl) if dl > 1e-6 else (0.0, 0.0, 1.0)
            p0 = world_frame.pt(at[0], at[1], at[2])
            p1 = world_frame.pt(at[0] + du[0] * 65.0, at[1] + du[1] * 65.0, at[2] + du[2] * 65.0)
            wd = world_frame.dir(*du)
            ckind = str(conn.get("kind") or "pipe").lower()
            cdom = str(conn.get("domain") or ckind).lower()
            if "power" in ckind or "electr" in ckind or "electr" in cdom:
                crgb = [250, 204, 21]
            elif "duct" in ckind or "hvac" in cdom:
                crgb = [52, 211, 153]
            else:
                crgb = [56, 189, 248]
            size = float(conn.get("size") or conn.get("diameter_mm") or 28.0)
            rad = max(16.0, min(48.0, size * 0.65))
            cyl = _cylinder_mesh_world_mm(p0, p1, rad, crgb, 0.96, role="connector")
            if cyl:
                out_meshes.append(cyl)
            out_connectors.append({
                "id": str(conn.get("name") or f"conn_{idx_c + 1}"),
                "kind": ckind,
                "domain": str(conn.get("domain") or conn.get("system") or ckind),
                "flow_direction": str(conn.get("flow") or ""),
                "diameter_mm": round(size, 1) if conn.get("size") or conn.get("diameter_mm") else None,
                "voltage": conn.get("voltage"),
                "load_va": conn.get("load_va"),
                "point_m": [_r4(p0[0] * 0.001), _r4(p0[1] * 0.001), _r4(p0[2] * 0.001)],
                "tip_m": [_r4(p1[0] * 0.001), _r4(p1[1] * 0.001), _r4(p1[2] * 0.001)],
                "direction": [_r4(wd[0]), _r4(wd[1]), _r4(wd[2])],
                "color_rgb": crgb,
                "connected_to": None,
            })

    def build_v03_summary(self, ir_doc: dict[str, Any], compiled_elements: list[dict[str, Any]]) -> dict[str, Any]:
        tiers: dict[str, int] = {}
        nested_total = 0
        conns_total = 0
        sym2d_total = 0
        for cel in compiled_elements:
            t = cel.get("family_tier")
            if t:
                tiers[t] = tiers.get(t, 0) + 1
            nested_total += len(cel.get("nested_children") or [])
            conns_total += len(cel.get("connectors") or [])
            sym2d_total += len(cel.get("symbols_2d_world") or [])

        suppressed_nested = 0
        skipped_non_model = 0
        for diag in ir_doc.get("diagnostics") or []:
            if not isinstance(diag, dict):
                continue
            metrics = diag.get("metrics") if isinstance(diag.get("metrics"), dict) else {}
            if metrics.get("skipped_nested_elements"):
                suppressed_nested += int(metrics["skipped_nested_elements"])
            if metrics.get("skipped"):
                skipped_non_model += int(metrics["skipped"])

        fam_summaries: list[dict[str, Any]] = []
        for fd in self.family_defs_list:
            fam_summaries.append({
                "key": str(fd.get("key") or ""),
                "name": str(fd.get("name") or ""),
                "category": str(fd.get("category") or ""),
                "hosting": str(fd.get("hosting") or "level"),
                "tier": classify_family_tier(fd),
                "shared": bool(fd.get("shared")),
                "types_count": len(fd.get("types") or []),
                "nested_count": len(fd.get("nested_instances") or []),
                "connectors_count": len(fd.get("connectors") or []),
                "symbols_2d_count": len(fd.get("symbols_2d") or []),
            })

        return {
            "schema_version": self.schema_version,
            "materials_count": len(self.materials),
            "system_types_count": len(self.system_types),
            "family_definitions_count": len(self.family_defs_list),
            "nested_instances_count": nested_total,
            "connectors_count": conns_total,
            "symbols_2d_count": sym2d_total,
            "suppressed_nested_elements": suppressed_nested,
            "skipped_non_model": skipped_non_model,
            "family_tiers": tiers,
            "families": fam_summaries,
        }
