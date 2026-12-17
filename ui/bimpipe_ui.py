"""bimpipe-ui: Zero-dependency Ephemeral Micro-UI generator replacing Grasshopper manual sliders.

Usage:
  bimpipe-ui --schema params.schema.json `
    --cmd "python gen.py --params {params_file}" `
    --revit-target 2024 --doc bimpipe_e2e_test `
    --apply-args "--fallback-types --prune" `
    --out params.saved.json

Launches a local {arch++} monochrome web UI with real-time sliders, embedded interactive WebGL 3D
viewport (with wireframe fallback + standalone HTML export), live bimpipe-audit checks, dry-run
`bimpipe plan`, idempotent `bimpipe apply`, native Revit 3D `bimpipe capture`, and Git-ready
`params.json` persistence.
"""

from __future__ import annotations

import argparse
import base64
import json
import math
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlsplit

_UI_DIR = str(Path(__file__).resolve().parent)
if _UI_DIR not in sys.path:
    sys.path.insert(0, _UI_DIR)

try:
    import viewer_engine  # type: ignore[import-not-found]
    _HAS_VIEWER_ENGINE = True
except ImportError:
    viewer_engine = None  # type: ignore[assignment]
    _HAS_VIEWER_ENGINE = False

_PLACEHOLDER_RE = re.compile(r"\{([A-Za-z_][A-Za-z0-9_]*)\}")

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
    """Load shared offline geometry defaults from schema/geometry-defaults.json."""
    merged = dict(_EMBEDDED_GEOMETRY_DEFAULTS)
    defaults_path = path or (Path(__file__).resolve().parent.parent / "schema" / "geometry-defaults.json")
    try:
        if defaults_path.is_file():
            loaded = json.loads(defaults_path.read_text(encoding="utf-8"))
            if isinstance(loaded, dict):
                merged.update(loaded)
    except Exception:
        pass
    return merged


GEOMETRY_DEFAULTS: dict[str, Any] = load_geometry_defaults()

MEP_KIND_COLORS_RGB: dict[str, list[int]] = {
    "pipe": [59, 130, 246],
    "duct": [45, 212, 191],
    "cable_tray": [249, 115, 22],
    "conduit": [163, 230, 53],
    "mep_equipment": [244, 114, 182],
}


def _strip_outer_quotes(token: str) -> str:
    if len(token) >= 2 and token[0] == token[-1] and token[0] in ('"', "'"):
        return token[1:-1]
    if token.startswith("-") and "=" in token:
        flag, val = token.split("=", 1)
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
            return f"{flag}={val[1:-1]}"
    return token


def _parse_cmd_template(cmd_template: str) -> list[str]:
    if not cmd_template or not cmd_template.strip():
        raise ValueError("Producer command template must not be empty.")
    tokens = [_strip_outer_quotes(tok) for tok in shlex.split(cmd_template, posix=False)]
    if not tokens or not tokens[0]:
        raise ValueError("Producer command template parsed to an empty command.")
    if _PLACEHOLDER_RE.search(tokens[0]):
        raise ValueError("Executable token in --cmd must not contain dynamic parameter placeholders.")
    return tokens


def _default_params(schema: dict[str, Any]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for p in schema.get("params") or []:
        k = p["key"]
        if "default" in p:
            out[k] = p["default"]
        elif p.get("type") in ("slider", "number"):
            out[k] = p.get("min", 0)
        elif p.get("type") == "toggle":
            out[k] = False
        elif p.get("type") == "select":
            opts = p.get("options") or []
            out[k] = opts[0] if opts else ""
        else:
            out[k] = ""
    return out


def _box_wireframe_edges(
    cx: float,
    cy: float,
    z0: float,
    width: float,
    depth: float,
    height: float,
    rotation_deg: float = 0.0,
) -> list[list[list[float]]]:
    """Return 12 wireframe segments of a 3D box centered in XY around (cx, cy) with Z in [z0, z0 + height]."""
    hw = width * 0.5
    hd = depth * 0.5
    rad = math.radians(rotation_deg)
    ca, sa = math.cos(rad), math.sin(rad)
    local_xy = [(-hw, -hd), (hw, -hd), (hw, hd), (-hw, hd)]
    bot = [[cx + lx * ca - ly * sa, cy + lx * sa + ly * ca, z0] for lx, ly in local_xy]
    top = [[p[0], p[1], z0 + height] for p in bot]
    edges: list[list[list[float]]] = []
    for i in range(4):
        j = (i + 1) % 4
        edges.append([bot[i], bot[j]])
        edges.append([top[i], top[j]])
        edges.append([bot[i], top[i]])
    return edges


def _oriented_prism_edges(
    p0: list[float],
    p1: list[float],
    width: float,
    height: float,
    *,
    vertical_mode: str = "centered",
) -> list[list[list[float]]]:
    """Return 12 wireframe edges of a rectangular prism along 3D segment p0 -> p1.

    vertical_mode:
      - 'centered': cross-section centered on p0..p1 (MEP runs: pipes, ducts, cable trays, conduits)
      - 'up': bottom on p0..p1, extends +height in Z (walls)
      - 'down': top on p0..p1, extends -height in Z (beams)
    """
    dx, dy, dz = p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]
    seg_len = math.sqrt(dx * dx + dy * dy + dz * dz)
    if seg_len < 1e-9:
        return []
    horiz = math.hypot(dx, dy)
    if horiz > 1e-6:
        ux, uy, uz = -dy / horiz, dx / horiz, 0.0
        if vertical_mode == "centered":
            dirx, diry, dirz = dx / seg_len, dy / seg_len, dz / seg_len
            # cross(dir, u) gives upward perpendicular vector in the vertical plane of the run
            vx = diry * uz - dirz * uy
            vy = dirz * ux - dirx * uz
            vz = dirx * uy - diry * ux
            vlen = math.sqrt(vx * vx + vy * vy + vz * vz)
            if vlen > 1e-9:
                vx, vy, vz = vx / vlen, vy / vlen, vz / vlen
            else:
                vx, vy, vz = 0.0, 0.0, 1.0
        else:
            vx, vy, vz = 0.0, 0.0, 1.0
    else:
        # Vertical riser
        ux, uy, uz = 1.0, 0.0, 0.0
        vx, vy, vz = 0.0, 1.0, 0.0

    hw = width * 0.5
    if vertical_mode == "up":
        v_lo, v_hi = 0.0, height
    elif vertical_mode == "down":
        v_lo, v_hi = -height, 0.0
    else:
        v_lo, v_hi = -height * 0.5, height * 0.5

    offsets = [(-hw, v_lo), (hw, v_lo), (hw, v_hi), (-hw, v_hi)]

    def _ring(pt: list[float]) -> list[list[float]]:
        return [
            [pt[0] + ou * ux + ov * vx, pt[1] + ou * uy + ov * vy, pt[2] + ou * uz + ov * vz]
            for ou, ov in offsets
        ]

    r0 = _ring(p0)
    r1 = _ring(p1)
    edges: list[list[list[float]]] = []
    for i in range(4):
        j = (i + 1) % 4
        edges.append([r0[i], r0[j]])
        edges.append([r1[i], r1[j]])
        edges.append([r0[i], r1[i]])
    return edges


def _extract_lite_geometry(ir_doc: dict[str, Any]) -> dict[str, Any]:
    """Convert Scene/BIM IR v0.1/v0.2 elements into compact segments/boxes for instant browser canvas preview."""
    items: list[dict[str, Any]] = []
    xs: list[float] = []
    ys: list[float] = []
    zs: list[float] = []

    units = str(ir_doc.get("units") or "mm").lower()
    mm_to_doc = 0.001 if units == "m" else 1.0
    gd = GEOMETRY_DEFAULTS

    def track(p: list[float]) -> list[float]:
        fx, fy, fz = float(p[0]), float(p[1]), float(p[2])
        xs.append(fx)
        ys.append(fy)
        zs.append(fz)
        return [fx, fy, fz]

    def track_edges(edges: list[list[list[float]]]) -> list[list[list[float]]]:
        return [[track(a), track(b)] for a, b in edges]

    levels_z: dict[str, float] = {}
    for el in ir_doc.get("elements") or []:
        if str(el.get("kind") or "").lower() == "level" and el.get("elevation") is not None:
            z_val = float(el["elevation"])
            if el.get("name"):
                levels_z[str(el["name"]).lower()] = z_val
            if el.get("sync_key"):
                levels_z[str(el["sync_key"]).lower()] = z_val

    for el in ir_doc.get("elements") or []:
        kind = str(el.get("kind") or "other").lower()
        sk = el.get("sync_key", "")
        segs: list[list[list[float]]] = []
        color = None
        for ann in reversed(el.get("annotations") or []):
            if isinstance(ann.get("color_rgb"), list) and len(ann["color_rgb"]) == 3:
                color = ann["color_rgb"]
                break
        if color is None and kind in MEP_KIND_COLORS_RGB:
            color = list(MEP_KIND_COLORS_RGB[kind])

        if kind == "wall" and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                p0 = [float(v) for v in c["start"]]
                p1 = [float(v) for v in c["end"]]
                top_k = str(el.get("top_level") or "").lower()
                if el.get("height") is not None:
                    h = float(el["height"])
                elif top_k in levels_z and levels_z[top_k] > p0[2]:
                    h = levels_z[top_k] - p0[2]
                else:
                    h = float(gd["wall_default_height_mm"]) * mm_to_doc
                w = float(gd["wall_thickness_mm"]) * mm_to_doc
                segs.extend(track_edges(_oriented_prism_edges(p0, p1, w, h, vertical_mode="up")))
        elif kind in ("floor", "roof", "ceiling", "toposolid") and el.get("boundary"):
            thick_key = {
                "floor": "floor_thickness_mm",
                "roof": "roof_thickness_mm",
                "ceiling": "ceiling_thickness_mm",
            }.get(kind, "floor_thickness_mm")
            thick = float(gd[thick_key]) * mm_to_doc
            for seg in el["boundary"]:
                if isinstance(seg, dict) and seg.get("type") == "line":
                    a = track(seg["start"])
                    b = track(seg["end"])
                    segs.append([a, b])
                    a_bot = track([a[0], a[1], a[2] - thick])
                    b_bot = track([b[0], b[1], b[2] - thick])
                    segs.append([a_bot, b_bot])
        elif kind == "column" and el.get("base_point"):
            bp = [float(v) for v in el["base_point"]]
            top_k = str(el.get("top_level") or "").lower()
            if el.get("height") is not None:
                h = float(el["height"])
            elif top_k in levels_z and levels_z[top_k] > bp[2]:
                h = levels_z[top_k] - bp[2]
            else:
                h = float(gd["column_default_height_mm"]) * mm_to_doc
            cw = float(gd["column_width_mm"]) * mm_to_doc
            cd = float(gd["column_depth_mm"]) * mm_to_doc
            rot = float(el.get("rotation_deg") or 0.0)
            segs.extend(track_edges(_box_wireframe_edges(bp[0], bp[1], bp[2], cw, cd, h, rotation_deg=rot)))
        elif kind == "beam" and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                p0 = [float(v) for v in c["start"]]
                p1 = [float(v) for v in c["end"]]
                bw = float(gd["beam_width_mm"]) * mm_to_doc
                bh = float(gd["beam_height_mm"]) * mm_to_doc
                segs.extend(track_edges(_oriented_prism_edges(p0, p1, bw, bh, vertical_mode="down")))
        elif kind == "grid" and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                segs.append([track(c["start"]), track(c["end"])])
        elif kind in ("pipe", "duct", "cable_tray", "conduit") and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                p0 = [float(v) for v in c["start"]]
                p1 = [float(v) for v in c["end"]]
                insul = float(el.get("insulation_mm") or 0.0) * 2.0
                if kind == "pipe":
                    d = (float(el.get("diameter_mm") or gd["pipe_diameter_mm"]) + insul) * mm_to_doc
                    w, h = d, d
                elif kind == "conduit":
                    d = float(el.get("diameter_mm") or gd["conduit_diameter_mm"]) * mm_to_doc
                    w, h = d, d
                elif kind == "duct":
                    if str(el.get("shape") or "rectangular").lower() == "round":
                        d = (float(el.get("diameter_mm") or gd["duct_diameter_mm"]) + insul) * mm_to_doc
                        w, h = d, d
                    else:
                        w = (float(el.get("width_mm") or gd["duct_width_mm"]) + insul) * mm_to_doc
                        h = (float(el.get("height_mm") or gd["duct_height_mm"]) + insul) * mm_to_doc
                else:  # cable_tray
                    w = float(el.get("width_mm") or gd["cable_tray_width_mm"]) * mm_to_doc
                    h = float(el.get("height_mm") or gd["cable_tray_height_mm"]) * mm_to_doc
                segs.append([track(p0), track(p1)])
                segs.extend(track_edges(_oriented_prism_edges(p0, p1, w, h, vertical_mode="centered")))
        elif kind == "mep_equipment" and el.get("location"):
            loc = [float(v) for v in el["location"]]
            def_w, def_d, def_h = gd["mep_equipment_size_mm"]
            w = float(el.get("width_mm") or def_w) * mm_to_doc
            d = float(el.get("depth_mm") or def_d) * mm_to_doc
            h = float(el.get("height_mm") or def_h) * mm_to_doc
            rot = float(el.get("rotation_deg") or 0.0)
            segs.extend(track_edges(_box_wireframe_edges(loc[0], loc[1], loc[2], w, d, h, rotation_deg=rot)))
        elif kind in ("direct_shape", "component_family") and el.get("mesh"):
            m = el["mesh"]
            verts = m.get("vertices") or []
            faces = m.get("faces") or []
            # Subsample wireframe edges if very dense (> 400 faces) so browser stays 60fps
            step = max(1, len(faces) // 350)
            for fi in range(0, len(faces), step):
                f = faces[fi]
                for ei in range(len(f)):
                    a, b = f[ei], f[(ei + 1) % len(f)]
                    if 0 <= a < len(verts) and 0 <= b < len(verts):
                        segs.append([track(verts[a]), track(verts[b])])

        if segs:
            items.append({"sync_key": sk, "kind": kind, "color": color, "segments": segs})

    bbox = (
        {"min": [min(xs), min(ys), min(zs)], "max": [max(xs), max(ys), max(zs)]}
        if xs
        else {"min": [0, 0, 0], "max": [1000, 1000, 1000]}
    )
    return {"units": ir_doc.get("units", "mm"), "bbox": bbox, "items": items}


class MicroUiContext:
    def __init__(
        self,
        schema: dict[str, Any],
        cmd_template: str,
        revit_target: str | None,
        doc: str | None,
        apply_args: list[str],
        out_path: Path,
        run_audit: bool,
    ) -> None:
        self.schema = schema
        self.cmd_template = cmd_template
        self._cmd_tokens = _parse_cmd_template(cmd_template)
        self.revit_target = revit_target
        self.doc = doc
        self.apply_args = apply_args
        self.out_path = out_path
        self.run_audit = run_audit
        self.current_params: dict[str, Any] = _default_params(schema)
        if out_path.exists():
            try:
                saved = json.loads(out_path.read_text(encoding="utf-8"))
                if isinstance(saved, dict):
                    self.current_params.update(saved)
            except Exception:
                pass
        self.last_ir: dict[str, Any] | None = None
        self.last_ir_doc: dict[str, Any] | None = None
        self.last_viewer_scene: dict[str, Any] | None = None
        self.last_sync_keys: list[str] = []
        self._lock = threading.Lock()

    def _build_viewer_scene(self, ir_doc: dict[str, Any]) -> dict[str, Any] | None:
        if not _HAS_VIEWER_ENGINE or viewer_engine is None:
            return None
        return viewer_engine.ir_to_viewer_scene(
            ir_doc,
            title=self.schema.get("title") or None,
        )

    def _render_producer_argv(self, params: dict[str, Any], params_file: Path) -> list[str]:
        fmt_map: dict[str, Any] = dict(params)
        fmt_map["params_file"] = str(params_file)

        def _replace(match: re.Match[str]) -> str:
            key = match.group(1)
            if key not in fmt_map:
                raise ValueError(f"Unknown parameter placeholder '{{{key}}}' in --cmd template.")
            val = fmt_map[key]
            if not isinstance(val, (str, int, float, bool)):
                raise ValueError(f"Parameter '{key}' must be a scalar value when interpolated into --cmd.")
            rendered_val = str(val)
            if any(ch in rendered_val for ch in ("\x00", "\r", "\n")):
                raise ValueError(f"Parameter '{key}' contains forbidden control characters.")
            return rendered_val

        exe = shutil.which(self._cmd_tokens[0]) or self._cmd_tokens[0]
        argv = [exe]
        for tok in self._cmd_tokens[1:]:
            argv.append(_PLACEHOLDER_RE.sub(_replace, tok))
        return argv

    def _run_producer(self, params: dict[str, Any]) -> tuple[dict[str, Any], float]:
        t0 = time.perf_counter()
        with tempfile.TemporaryDirectory(prefix="bimpipe_ui_") as tmp:
            pfile = Path(tmp) / "params.json"
            pfile.write_text(json.dumps(params, ensure_ascii=False, indent=2), encoding="utf-8")
            argv = self._render_producer_argv(params, pfile)
            proc = subprocess.run(
                argv,
                shell=False,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=60,
            )
            ms = round((time.perf_counter() - t0) * 1000.0, 1)
            if proc.returncode != 0:
                raise RuntimeError(f"Producer exited {proc.returncode}: {proc.stderr.strip() or proc.stdout.strip()}")
            ir_doc = json.loads(proc.stdout.strip())
            return ir_doc, ms

    def _run_audit(self, ir_doc: dict[str, Any]) -> dict[str, Any] | None:
        exe = shutil.which("bimpipe-audit")
        if not exe:
            return None
        with tempfile.TemporaryDirectory(prefix="bimpipe_ui_aud_") as tmp:
            rep = Path(tmp) / "audit.json"
            proc = subprocess.run(
                [exe, "-", "--report", str(rep)],
                input=json.dumps(ir_doc, ensure_ascii=False),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=30,
            )
            if rep.exists():
                return json.loads(rep.read_text(encoding="utf-8"))
            return {"status": "error", "stderr": proc.stderr.strip()}

    def preview(self, params: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            self.current_params.update(params)
            ir_doc, ms = self._run_producer(self.current_params)
            self.last_ir = ir_doc
            self.last_ir_doc = ir_doc
            viewer_scene = self._build_viewer_scene(ir_doc)
            self.last_viewer_scene = viewer_scene
            self.last_sync_keys = [el["sync_key"] for el in ir_doc.get("elements") or [] if el.get("sync_key")]
            kinds: dict[str, int] = {}
            for el in ir_doc.get("elements") or []:
                k = el.get("kind", "other")
                kinds[k] = kinds.get(k, 0) + 1
            audit = self._run_audit(ir_doc) if self.run_audit else None
            payload: dict[str, Any] = {
                "ok": True,
                "latency_ms": ms,
                "params": dict(self.current_params),
                "summary": {
                    "source_id": (ir_doc.get("source") or {}).get("id", ""),
                    "elements": len(ir_doc.get("elements") or []),
                    "kinds": kinds,
                },
                "geometry_lite": _extract_lite_geometry(ir_doc),
                "audit": audit,
            }
            if viewer_scene is not None:
                payload["viewer_scene"] = viewer_scene
            return payload

    def build_standalone_viewer_html(self) -> str:
        if not _HAS_VIEWER_ENGINE or viewer_engine is None:
            raise RuntimeError("WebGL viewer engine (viewer_engine.py) is not available.")
        if self.last_viewer_scene is None:
            self.preview({})
        with self._lock:
            scene = self.last_viewer_scene
        return viewer_engine.render_viewer_html(
            scene,
            title=self.schema.get("title") or "bimpipe 3D Preview",
            embedded_mode=False,
        )

    def export_viewer_html(self, out_path: Path | None = None) -> dict[str, Any]:
        html = self.build_standalone_viewer_html()
        with self._lock:
            dest = (
                Path(out_path)
                if out_path is not None
                else self.out_path.parent / f"{self.out_path.stem}.preview.html"
            )
            dest.parent.mkdir(parents=True, exist_ok=True)
            raw = html.encode("utf-8")
            dest.write_bytes(raw)
            return {"ok": True, "path": str(dest.resolve()), "bytes": len(raw)}

    def run_revit_sync(self, mode: str, params: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            self.current_params.update(params)
            ir_doc, prod_ms = self._run_producer(self.current_params)
            self.last_ir = ir_doc
            self.last_ir_doc = ir_doc
            self.last_viewer_scene = self._build_viewer_scene(ir_doc)
            self.last_sync_keys = [el["sync_key"] for el in ir_doc.get("elements") or [] if el.get("sync_key")]

            bimpipe_exe = shutil.which("bimpipe") or "bimpipe"
            cmd = [bimpipe_exe, "--json"]
            if self.revit_target:
                cmd.extend(["--target", self.revit_target])
            if self.doc:
                cmd.extend(["--doc", self.doc])
            cmd.extend([mode, "-"])
            cmd.extend(self.apply_args)

            proc = subprocess.run(
                cmd,
                input=json.dumps(ir_doc, ensure_ascii=False),
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=120,
            )
            raw = proc.stdout.strip()
            resp = json.loads(raw) if raw else {"ok": False, "error": {"code": "EMPTY_OUTPUT", "message": proc.stderr.strip()}}
            return {
                "ok": proc.returncode == 0 and bool(resp.get("ok")),
                "exit_code": proc.returncode,
                "producer_ms": prod_ms,
                "revit": resp,
            }

    def capture_revit(self, view: str = "iso3d", width: int = 1200) -> dict[str, Any]:
        with self._lock:
            bimpipe_exe = shutil.which("bimpipe") or "bimpipe"
            with tempfile.TemporaryDirectory(prefix="bimpipe_ui_cap_") as tmp:
                png_path = Path(tmp) / "capture.png"
                cmd = [bimpipe_exe, "--json"]
                if self.revit_target:
                    cmd.extend(["--target", self.revit_target])
                if self.doc:
                    cmd.extend(["--doc", self.doc])
                cmd.extend(["capture", "--out", str(png_path), "--view", view, "--width", str(width)])
                if self.last_sync_keys:
                    cmd.extend(["--sync-keys", ",".join(self.last_sync_keys[:60])])
                proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60)
                raw = proc.stdout.strip()
                resp = json.loads(raw) if raw else {"ok": False, "error": {"message": proc.stderr.strip()}}
                if proc.returncode != 0 or not png_path.exists():
                    return {"ok": False, "exit_code": proc.returncode, "revit": resp}
                b64 = base64.b64encode(png_path.read_bytes()).decode("ascii")
                return {
                    "ok": True,
                    "revit": resp,
                    "data_url": f"data:image/png;base64,{b64}",
                }

    def save_params(self, params: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            self.current_params.update(params)
            self.out_path.parent.mkdir(parents=True, exist_ok=True)
            self.out_path.write_text(
                json.dumps(self.current_params, ensure_ascii=False, indent=2) + "\n",
                encoding="utf-8",
            )
            return {"ok": True, "path": str(self.out_path.resolve()), "params": dict(self.current_params)}


_HTML_PAGE = r"""<!DOCTYPE html>
<html lang="en" class="dark">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1.0" />
<title>bimpipe — Ephemeral Micro-UI</title>
<link rel="preconnect" href="https://fonts.googleapis.com" />
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin />
<link href="https://fonts.googleapis.com/css2?family=Geist:wght@300;400;500;600&family=Geist+Mono:wght@400;500&display=swap" rel="stylesheet" />
<style>
  :root {
    --r-sm: 6px; --r-md: 8px;
    --bg: #08090a; --surface: #0e0f12; --surface-2: #15171b;
    --border: rgba(255,255,255,0.08); --border-strong: rgba(255,255,255,0.16);
    --hover: rgba(255,255,255,0.06); --active: rgba(255,255,255,0.10);
    --fg: #f7f8f8; --fg-2: #d0d6e0; --muted: #8a8f98; --accent: #f7f8f8;
    --highlight: #EA4335; --ok: #22c55e; --warn: #f59e0b; --err: #EA4335; --cyan: #38bdf8;
    color-scheme: dark;
  }
  html.light {
    --bg: #f5f6f8; --surface: #ffffff; --surface-2: #eceef2;
    --border: rgba(0,0,0,0.09); --border-strong: rgba(0,0,0,0.18);
    --hover: rgba(0,0,0,0.045); --active: rgba(0,0,0,0.08);
    --fg: #141518; --fg-2: #3c414a; --muted: #6e7480; --accent: #141518;
    --highlight: #EA4335; --ok: #16a34a; --warn: #d97706; --err: #EA4335; --cyan: #0284c7;
    color-scheme: light;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { background: var(--bg); color: var(--fg); font-family: 'Geist', -apple-system, BlinkMacSystemFont, system-ui, sans-serif; font-size: 13px; line-height: 1.45; -webkit-font-smoothing: antialiased; }
  .mono { font-family: 'Geist Mono', ui-monospace, monospace; font-variant-numeric: tabular-nums; }
  header { display: flex; align-items: center; justify-content: space-between; gap: 16px; padding: 12px 22px; border-bottom: 1px solid var(--border); background: var(--surface); }
  .brand { display: inline-flex; align-items: center; gap: 8px; font-family: 'Geist Mono', monospace; font-weight: 500; font-size: 13.5px; letter-spacing: -0.02em; color: var(--fg); transition: color .14s ease; }
  .brand:hover { color: var(--highlight); }
  .brand-glyph { width: 18px; height: 18px; flex: 0 0 18px; display: block; }
  .brand span { color: var(--muted); font-weight: 400; font-size: 12px; }
  .header-meta { display: flex; gap: 10px; align-items: center; }
  .v-sep { width: 1px; height: 12px; background: var(--border-strong); flex-shrink: 0; }
  .pill { font-family: 'Geist Mono', monospace; font-size: 11px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .hdr-btn { appearance: none; border: none; background: transparent; color: var(--muted); display: inline-flex; align-items: center; gap: 6px; padding: 4px 6px; border-radius: var(--r-sm); font-family: 'Geist Mono', monospace; font-size: 11px; cursor: pointer; transition: color .14s ease, background .14s ease; }
  .hdr-btn:hover { color: var(--highlight); background: var(--hover); }
  .theme-svg { width: 14px; height: 14px; }
  html.dark [data-theme-icon="moon"] { display: none; }
  html.dark [data-theme-icon="sun"] { display: block; }
  html.light [data-theme-icon="moon"] { display: block; }
  html.light [data-theme-icon="sun"] { display: none; }
  .layout { display: grid; grid-template-columns: 336px 1fr; min-height: calc(100vh - 49px); }
  @media (max-width: 900px) { .layout { grid-template-columns: 1fr; } }
  .sidebar { background: var(--surface); border-right: 1px solid var(--border); padding: 18px 20px; display: flex; flex-direction: column; gap: 14px; overflow-y: auto; }
  .main { padding: 18px 22px; display: flex; flex-direction: column; gap: 14px; }
  h1 { font-size: 15.5px; font-weight: 500; letter-spacing: -0.02em; color: var(--fg); }
  .desc { color: var(--muted); font-size: 12px; margin-top: 3px; }
  .presets { display: flex; flex-wrap: wrap; gap: 6px; }
  .btn { background: var(--surface-2); color: var(--fg-2); border: 1px solid var(--border); border-radius: var(--r-sm); padding: 6px 11px; font-family: 'Geist Mono', monospace; font-size: 11.5px; cursor: pointer; transition: border-color .14s ease, background .14s ease, color .14s ease; }
  .btn:hover { border-color: var(--border-strong); color: var(--fg); background: var(--hover); }
  .btn.primary { background: var(--fg); color: var(--bg); border-color: var(--fg); font-weight: 500; }
  .btn.primary:hover { opacity: 0.9; background: var(--fg); color: var(--bg); }
  .btn.active { border-color: var(--border-strong); color: var(--fg); background: var(--active); }
  .btn.head-link { background: transparent; border: none; padding: 3px 7px; font-size: 10.5px; color: var(--muted); text-decoration: none; border-radius: var(--r-sm); }
  .btn.head-link:hover { color: var(--highlight); background: var(--hover); }
  .btn.head-link.active { color: var(--fg); background: var(--active); }
  .btn:disabled { opacity: 0.4; cursor: wait; }
  .controls { display: flex; flex-direction: column; gap: 13px; }
  .ctrl { display: flex; flex-direction: column; gap: 6px; }
  .ctrl-head { display: flex; justify-content: space-between; font-size: 12px; color: var(--fg-2); }
  .ctrl-val { font-family: 'Geist Mono', monospace; font-variant-numeric: tabular-nums; color: var(--fg); font-size: 11.5px; }
  input[type=range] { -webkit-appearance: none; appearance: none; width: 100%; height: 4px; border-radius: 99px; background: var(--surface-2); outline: none; cursor: pointer; }
  input[type=range]::-webkit-slider-thumb { -webkit-appearance: none; appearance: none; width: 13px; height: 13px; border-radius: 50%; background: var(--fg); border: 1.5px solid var(--bg); cursor: pointer; transition: background .12s ease; }
  input[type=range]::-webkit-slider-thumb:hover { background: var(--highlight); }
  input[type=number], input[type=text], select {
    width: 100%; background: var(--surface-2); color: var(--fg); border: 1px solid var(--border);
    border-radius: var(--r-sm); padding: 6px 9px; font-family: 'Geist Mono', monospace; font-size: 12px; outline: none;
  }
  input[type=number]:focus, input[type=text]:focus, select:focus { border-color: var(--border-strong); }
  .toolbar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between; }
  .toolbar-group { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .stage-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  @media (max-width: 1100px) { .stage-grid { grid-template-columns: 1fr; } }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: var(--r-md); overflow: hidden; display: flex; flex-direction: column; box-shadow: inset 0 1px 0 rgba(255,255,255,0.03); }
  .card-head { padding: 8px 12px; border-bottom: 1px solid var(--border); display: flex; justify-content: space-between; align-items: center; gap: 8px; flex-wrap: wrap; font-family: 'Geist Mono', monospace; font-size: 10.5px; letter-spacing: 0.03em; color: var(--muted); }
  canvas { width: 100%; height: 440px; display: block; background: var(--bg); }
  .capture-box { min-height: 440px; display: flex; align-items: center; justify-content: center; background: var(--bg); padding: 8px; }
  .capture-box img { max-width: 100%; max-height: 440px; border-radius: var(--r-sm); }
  pre.console { background: var(--surface); border: 1px solid var(--border); border-radius: var(--r-md); padding: 10px 12px; font-family: 'Geist Mono', monospace; font-size: 11.5px; max-height: 200px; overflow: auto; white-space: pre-wrap; color: var(--muted); }
  .badge { font-family: 'Geist Mono', monospace; font-variant-numeric: tabular-nums; font-size: 11px; padding: 3px 8px; border-radius: var(--r-sm); border: 1px solid var(--border); background: var(--surface); color: var(--fg-2); }
  .badge.ok { color: var(--ok); border-color: rgba(34,197,94,0.35); }
  .badge.warn { color: var(--warn); border-color: rgba(245,158,11,0.35); }
  .badge.err { color: var(--err); border-color: rgba(234,67,53,0.40); }
</style>
</head>
<body>
<header>
  <div class="brand">
    <svg class="brand-glyph" viewBox="0 0 64 64" fill="none" stroke="currentColor" stroke-width="4.2" stroke-linecap="square" stroke-linejoin="miter" aria-hidden="true">
      <path d="M16 14 H12 V28 L8 32 L12 36 V50 H16" />
      <path d="M21 32 H31 M26 27 V37" />
      <path d="M35 32 H45 M40 27 V37" />
      <path d="M48 14 H52 V28 L56 32 L52 36 V50 H48" />
    </svg>
    bimpipe <span>/ ephemeral micro-ui</span>
  </div>
  <div class="header-meta">
    <span class="pill" id="meta-target">target: —</span>
    <span class="v-sep" aria-hidden="true"></span>
    <span class="pill" id="meta-doc">doc: —</span>
    <span class="v-sep" aria-hidden="true"></span>
    <button type="button" class="hdr-btn" id="theme-btn" aria-label="Switch theme">
      <svg data-theme-icon="moon" class="theme-svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d="M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z" />
      </svg>
      <svg data-theme-icon="sun" class="theme-svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <circle cx="12" cy="12" r="4" />
        <path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M6.34 17.66l-1.41 1.41M19.07 4.93l-1.41 1.41" />
      </svg>
      <span id="theme-label">light</span>
    </button>
  </div>
</header>
<div class="layout">
  <aside class="sidebar">
    <div>
      <h1 id="ui-title">Loading…</h1>
      <p class="desc" id="ui-desc"></p>
    </div>
    <div class="presets" id="presets-box"></div>
    <div class="controls" id="controls-box"></div>
    <div style="margin-top:auto; display:flex; gap:8px; flex-wrap:wrap; padding-top:10px; border-top:1px solid var(--border);">
      <button class="btn" id="save-btn">Save params.json</button>
      <span class="mono" id="save-status" style="font-size:11px; color:var(--muted); align-self:center;"></span>
    </div>
  </aside>
  <main class="main">
    <div class="toolbar">
      <div class="toolbar-group">
        <button class="btn" id="plan-btn">Dry-Run Plan</button>
        <button class="btn primary" id="apply-btn">Apply to Revit</button>
        <button class="btn" id="cap-btn">Capture Revit 3D</button>
      </div>
      <div class="toolbar-group">
        <span class="badge" id="summary-badge">elements: —</span>
        <span class="badge" id="audit-badge" style="display:none;">audit: —</span>
      </div>
    </div>

    <div class="stage-grid">
      <div class="card">
        <div class="card-head">
          <span id="stage-3d-title">LIVE SCENE IR · WEBGL 3D</span>
          <div style="display:flex; gap:4px; align-items:center; flex-wrap:wrap;">
            <label id="orbit-wrap" style="display:none; gap:6px; align-items:center;">orbit <input type="range" id="orbit-slider" min="0" max="360" value="38" style="width:80px;"></label>
            <button class="btn head-link active" id="tab-webgl">3D WebGL</button>
            <button class="btn head-link" id="tab-wire">Wireframe</button>
            <a class="btn head-link" id="open-3d-btn" href="/viewer" target="_blank" rel="noopener">Open 3D</a>
            <a class="btn head-link" id="export-html-btn" href="/viewer/download" download="bimpipe-preview.html">Export HTML</a>
          </div>
        </div>
        <iframe id="webgl-frame" src="/viewer?embedded=1" style="width:100%; height:440px; border:0; display:block; background:var(--bg);"></iframe>
        <canvas id="iso-canvas" style="display:none;"></canvas>
      </div>
      <div class="card">
        <div class="card-head">
          <span>PLAN XY / REVIT 3D CAPTURE</span>
          <div style="display:flex; gap:4px;">
            <button class="btn head-link active" id="tab-plan">Plan XY</button>
            <button class="btn head-link" id="tab-revit">Revit PNG</button>
          </div>
        </div>
        <canvas id="plan-canvas"></canvas>
        <div class="capture-box" id="revit-box" style="display:none;">
          <span class="mono" style="color:var(--muted); font-size:11.5px;">Click "Capture Revit 3D" to pull a live View3D PNG from Revit.</span>
        </div>
      </div>
    </div>

    <pre class="console" id="console-out">Ready.</pre>
  </main>
</div>

<script>
let STATE = { schema: {}, params: {}, geom: null, viewerScene: null, view3dMode: "webgl" };
let debounceTimer = null;
let orbitDeg = 38;

function currentTheme() {
  return document.documentElement.classList.contains("light") ? "light" : "dark";
}

function postToViewer(msg) {
  const frame = document.getElementById("webgl-frame");
  if (frame && frame.contentWindow) {
    try {
      frame.contentWindow.postMessage(msg, window.location.origin);
    } catch (_e) {}
  }
}

function syncViewerFrame() {
  postToViewer({ type: "bimpipe:theme", theme: currentTheme() });
  if (STATE.viewerScene) {
    postToViewer({ type: "bimpipe:scene", payload: STATE.viewerScene });
  }
}

function set3DMode(mode) {
  STATE.view3dMode = mode;
  const isWebgl = mode === "webgl";
  const frame = document.getElementById("webgl-frame");
  const iso = document.getElementById("iso-canvas");
  const orbitWrap = document.getElementById("orbit-wrap");
  const titleEl = document.getElementById("stage-3d-title");
  const btnWebgl = document.getElementById("tab-webgl");
  const btnWire = document.getElementById("tab-wire");
  if (frame) frame.style.display = isWebgl ? "block" : "none";
  if (iso) iso.style.display = isWebgl ? "none" : "block";
  if (orbitWrap) orbitWrap.style.display = isWebgl ? "none" : "flex";
  if (titleEl) titleEl.textContent = isWebgl ? "LIVE SCENE IR · WEBGL 3D" : "LIVE SCENE IR · ISO WIREFRAME";
  if (btnWebgl) btnWebgl.classList.toggle("active", isWebgl);
  if (btnWire) btnWire.classList.toggle("active", !isWebgl);
  if (isWebgl) {
    syncViewerFrame();
  } else {
    drawViewport("iso-canvas", "iso");
  }
}

const KIND_COLORS_DARK = { wall: "#ededed", floor: "#58d1ff", roof: "#c084fc", ceiling: "#94a3b8", column: "#fbbf24", beam: "#4ade80", direct_shape: "#a3a3a3", pipe: "#3b82f6", duct: "#2dd4bf", cable_tray: "#f97316", conduit: "#a3e635", mep_equipment: "#f472b6" };
const KIND_COLORS_LIGHT = { wall: "#171717", floor: "#0284c7", roof: "#7e22ce", ceiling: "#64748b", column: "#b45309", beam: "#15803d", direct_shape: "#525252", pipe: "#2563eb", duct: "#0d9488", cable_tray: "#ea580c", conduit: "#65a30d", mep_equipment: "#db2777" };

function setConsole(text) { document.getElementById("console-out").textContent = text; }

async function api(path, body) {
  const res = await fetch(path, {
    method: body ? "POST" : "GET",
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  return res.json();
}

function drawViewport(canvasId, mode) {
  const canvas = document.getElementById(canvasId);
  if (!canvas || !STATE.geom) return;
  const rect = canvas.getBoundingClientRect();
  if (rect.width < 10 || rect.height < 10) return;
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  canvas.width = Math.floor(rect.width * dpr);
  canvas.height = Math.floor(rect.height * dpr);
  const ctx = canvas.getContext("2d");
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const dark = !document.documentElement.classList.contains("light");
  ctx.fillStyle = dark ? "#08090a" : "#f5f6f8";
  ctx.fillRect(0, 0, rect.width, rect.height);

  const bb = STATE.geom.bbox;
  const cx = (bb.min[0] + bb.max[0]) * 0.5;
  const cy = (bb.min[1] + bb.max[1]) * 0.5;
  const cz = (bb.min[2] + bb.max[2]) * 0.5;
  const az = (orbitDeg * Math.PI) / 180;
  const el = (28 * Math.PI) / 180;
  const ca = Math.cos(az), sa = Math.sin(az), ce = Math.cos(el), se = Math.sin(el);

  function proj(p) {
    const x = p[0] - cx, y = p[1] - cy, z = p[2] - cz;
    if (mode === "plan") return [x, -y];
    const rx = x * ca - y * sa;
    const ry = x * sa + y * ca;
    return [rx, -(ry * se + z * ce)];
  }

  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
  for (const it of STATE.geom.items) {
    for (const seg of it.segments) {
      for (const p of seg) {
        const q = proj(p);
        if (q[0] < minX) minX = q[0]; if (q[0] > maxX) maxX = q[0];
        if (q[1] < minY) minY = q[1]; if (q[1] > maxY) maxY = q[1];
      }
    }
  }
  const pad = 28;
  const spanX = Math.max(1, maxX - minX), spanY = Math.max(1, maxY - minY);
  const scale = Math.min((rect.width - pad * 2) / spanX, (rect.height - pad * 2) / spanY);
  const ox = rect.width * 0.5 - ((minX + maxX) * 0.5) * scale;
  const oy = rect.height * 0.5 - ((minY + maxY) * 0.5) * scale;

  const pal = dark ? KIND_COLORS_DARK : KIND_COLORS_LIGHT;
  ctx.lineWidth = 1.15;
  for (const it of STATE.geom.items) {
    ctx.strokeStyle = it.color ? `rgb(${it.color[0]},${it.color[1]},${it.color[2]})` : (pal[it.kind] || pal.direct_shape);
    ctx.beginPath();
    for (const seg of it.segments) {
      const a = proj(seg[0]), b = proj(seg[1]);
      ctx.moveTo(ox + a[0] * scale, oy + a[1] * scale);
      ctx.lineTo(ox + b[0] * scale, oy + b[1] * scale);
    }
    ctx.stroke();
  }

  const dx = Math.round(bb.max[0] - bb.min[0]), dy = Math.round(bb.max[1] - bb.min[1]), dz = Math.round(bb.max[2] - bb.min[2]);
  ctx.fillStyle = dark ? "rgba(255,255,255,0.45)" : "rgba(0,0,0,0.45)";
  ctx.font = "11px 'Geist Mono', monospace";
  ctx.fillText(`bbox ${dx} × ${dy} × ${dz} ${STATE.geom.units}`, 10, rect.height - 10);
}

function redrawAll() {
  if (STATE.view3dMode === "wireframe") drawViewport("iso-canvas", "iso");
  drawViewport("plan-canvas", "plan");
}

async function refreshPreview() {
  try {
    const res = await api("/api/preview", { params: STATE.params });
    if (!res.ok) { setConsole("Preview error: " + JSON.stringify(res, null, 2)); return; }
    STATE.geom = res.geometry_lite;
    if (res.viewer_scene) {
      STATE.viewerScene = res.viewer_scene;
      postToViewer({ type: "bimpipe:scene", payload: res.viewer_scene });
    }
    redrawAll();
    const s = res.summary;
    document.getElementById("summary-badge").textContent = `elements: ${s.elements} (${res.latency_ms} ms)`;
    const ab = document.getElementById("audit-badge");
    if (res.audit) {
      ab.style.display = "";
      const fails = (res.audit.summary && res.audit.summary.fail) || 0;
      const warns = (res.audit.summary && res.audit.summary.warn) || 0;
      ab.textContent = fails > 0 ? `audit: ${fails} fail` : (warns > 0 ? `audit: ${warns} warn` : "audit: PASS");
      ab.className = "badge " + (fails > 0 ? "err" : (warns > 0 ? "warn" : "ok"));
    }
  } catch (e) { setConsole("Preview request failed: " + e); }
}

function schedulePreview() { clearTimeout(debounceTimer); debounceTimer = setTimeout(refreshPreview, 90); }

function renderControls() {
  const box = document.getElementById("controls-box");
  box.innerHTML = "";
  for (const p of (STATE.schema.params || [])) {
    const wrap = document.createElement("div");
    wrap.className = "ctrl";
    const head = document.createElement("div");
    head.className = "ctrl-head";
    const unit = p.unit ? " " + p.unit : "";
    head.innerHTML = `<span>${p.label || p.key}</span><span class="ctrl-val" id="val-${p.key}">${STATE.params[p.key]}${unit}</span>`;
    wrap.appendChild(head);

    if (p.type === "slider") {
      const inp = document.createElement("input");
      inp.type = "range"; inp.min = p.min; inp.max = p.max; inp.step = p.step || 1; inp.value = STATE.params[p.key];
      inp.addEventListener("input", () => {
        STATE.params[p.key] = Number(inp.value);
        document.getElementById("val-" + p.key).textContent = inp.value + unit;
        schedulePreview();
      });
      wrap.appendChild(inp);
    } else if (p.type === "select") {
      const sel = document.createElement("select");
      for (const opt of (p.options || [])) {
        const o = document.createElement("option"); o.value = opt; o.textContent = opt;
        if (String(STATE.params[p.key]) === String(opt)) o.selected = true;
        sel.appendChild(o);
      }
      sel.addEventListener("change", () => {
        STATE.params[p.key] = sel.value;
        document.getElementById("val-" + p.key).textContent = sel.value + unit;
        schedulePreview();
      });
      wrap.appendChild(sel);
    } else if (p.type === "toggle") {
      const chk = document.createElement("input");
      chk.type = "checkbox"; chk.checked = Boolean(STATE.params[p.key]);
      chk.addEventListener("change", () => {
        STATE.params[p.key] = chk.checked;
        document.getElementById("val-" + p.key).textContent = String(chk.checked);
        schedulePreview();
      });
      wrap.appendChild(chk);
    } else {
      const inp = document.createElement("input");
      inp.type = p.type === "number" ? "number" : "text";
      if (p.step) inp.step = p.step;
      inp.value = STATE.params[p.key];
      inp.addEventListener("input", () => {
        STATE.params[p.key] = p.type === "number" ? Number(inp.value) : inp.value;
        document.getElementById("val-" + p.key).textContent = inp.value + unit;
        schedulePreview();
      });
      wrap.appendChild(inp);
    }
    box.appendChild(wrap);
  }
}

async function init() {
  const st = await api("/api/state");
  STATE.schema = st.schema || {};
  STATE.params = st.params || {};
  document.getElementById("ui-title").textContent = STATE.schema.title || "bimpipe Micro-UI";
  document.getElementById("ui-desc").textContent = STATE.schema.description || "";
  document.getElementById("meta-target").textContent = "target: " + (st.revit_target || "auto");
  document.getElementById("meta-doc").textContent = "doc: " + (st.doc || "any");

  const pbox = document.getElementById("presets-box");
  for (const pr of (STATE.schema.presets || [])) {
    const b = document.createElement("button");
    b.className = "btn"; b.textContent = pr.name;
    b.addEventListener("click", () => { Object.assign(STATE.params, pr.values); renderControls(); refreshPreview(); });
    pbox.appendChild(b);
  }

  if (st.has_webgl_viewer === false) {
    set3DMode("wireframe");
  }
  renderControls();
  await refreshPreview();
}

const webglFrameEl = document.getElementById("webgl-frame");
if (webglFrameEl) {
  webglFrameEl.addEventListener("load", () => { syncViewerFrame(); });
}
document.getElementById("tab-webgl").addEventListener("click", () => set3DMode("webgl"));
document.getElementById("tab-wire").addEventListener("click", () => set3DMode("wireframe"));
document.getElementById("orbit-slider").addEventListener("input", (e) => { orbitDeg = Number(e.target.value); drawViewport("iso-canvas", "iso"); });
document.getElementById("theme-btn").addEventListener("click", () => {
  const isLight = document.documentElement.classList.toggle("light");
  document.documentElement.classList.toggle("dark", !isLight);
  const lbl = document.getElementById("theme-label");
  if (lbl) lbl.textContent = isLight ? "dark" : "light";
  postToViewer({ type: "bimpipe:theme", theme: isLight ? "light" : "dark" });
  redrawAll();
});
document.getElementById("tab-plan").addEventListener("click", () => {
  document.getElementById("plan-canvas").style.display = "block";
  document.getElementById("revit-box").style.display = "none";
  document.getElementById("tab-plan").classList.add("active");
  document.getElementById("tab-revit").classList.remove("active");
  drawViewport("plan-canvas", "plan");
});
document.getElementById("tab-revit").addEventListener("click", () => {
  document.getElementById("plan-canvas").style.display = "none";
  document.getElementById("revit-box").style.display = "flex";
  document.getElementById("tab-plan").classList.remove("active");
  document.getElementById("tab-revit").classList.add("active");
});
document.getElementById("plan-btn").addEventListener("click", async (e) => {
  e.target.disabled = true; setConsole("Running bimpipe plan...");
  const r = await api("/api/plan", { params: STATE.params });
  setConsole(JSON.stringify(r, null, 2)); e.target.disabled = false;
});
document.getElementById("apply-btn").addEventListener("click", async (e) => {
  e.target.disabled = true; setConsole("Applying idempotently to Revit...");
  const r = await api("/api/apply", { params: STATE.params });
  setConsole(JSON.stringify(r, null, 2)); e.target.disabled = false;
});
document.getElementById("cap-btn").addEventListener("click", async (e) => {
  e.target.disabled = true; setConsole("Capturing native Revit 3D view...");
  const r = await api("/api/capture", { view: "iso3d", width: 1200 });
  if (r.ok && r.data_url) {
    document.getElementById("plan-canvas").style.display = "none";
    const rb = document.getElementById("revit-box");
    rb.style.display = "flex";
    rb.innerHTML = `<img src="${r.data_url}" alt="Revit 3D capture" />`;
    setConsole("Captured Revit 3D view: " + JSON.stringify(r.revit.result || r.revit, null, 2));
  } else { setConsole("Capture failed: " + JSON.stringify(r, null, 2)); }
  e.target.disabled = false;
});
document.getElementById("save-btn").addEventListener("click", async () => {
  const r = await api("/api/save", { params: STATE.params });
  document.getElementById("save-status").textContent = r.ok ? "saved -> " + r.path : "save failed";
  setConsole(JSON.stringify(r, null, 2));
});
window.addEventListener("resize", redrawAll);
init();
</script>
</body>
</html>
"""


def make_handler(ctx: MicroUiContext) -> type[BaseHTTPRequestHandler]:
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:  # quiet stdout
            return

        def _send_json(self, obj: Any, status: int = 200) -> None:
            body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def _read_body(self) -> dict[str, Any]:
            n = int(self.headers.get("Content-Length", "0") or "0")
            if n <= 0:
                return {}
            return json.loads(self.rfile.read(n).decode("utf-8"))

        def _send_html(self, html: str, status: int = HTTPStatus.OK, *, download_name: str | None = None) -> None:
            body = html.encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            if download_name:
                self.send_header("Content-Disposition", f'attachment; filename="{download_name}"')
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self) -> None:
            parsed = urlsplit(self.path)
            path = parsed.path
            if path == "/":
                self._send_html(_HTML_PAGE)
            elif path == "/api/state":
                self._send_json({
                    "ok": True,
                    "schema": ctx.schema,
                    "params": ctx.current_params,
                    "revit_target": ctx.revit_target,
                    "doc": ctx.doc,
                    "out_path": str(ctx.out_path),
                    "has_webgl_viewer": _HAS_VIEWER_ENGINE,
                })
            elif path == "/viewer":
                if not _HAS_VIEWER_ENGINE or viewer_engine is None:
                    self._send_html(
                        "<!DOCTYPE html><html><body><p>WebGL viewer engine (viewer_engine.py) is not available.</p></body></html>",
                        status=HTTPStatus.SERVICE_UNAVAILABLE,
                    )
                    return
                qs = parse_qs(parsed.query)
                embedded = any(v.lower() in ("1", "true", "yes") for v in qs.get("embedded", []))
                with ctx._lock:
                    scene = ctx.last_viewer_scene
                html = viewer_engine.render_viewer_html(
                    scene,
                    api_url="/api/viewer-scene",
                    embedded_mode=embedded,
                    title=ctx.schema.get("title") or "bimpipe 3D Viewer",
                )
                self._send_html(html)
            elif path == "/viewer/download":
                try:
                    html = ctx.build_standalone_viewer_html()
                    self._send_html(html, download_name="bimpipe-preview.html")
                except Exception as ex:
                    self._send_json({"ok": False, "error": {"code": "VIEWER_EXPORT_ERROR", "message": str(ex)}}, status=500)
            elif path == "/api/viewer-scene":
                with ctx._lock:
                    scene = ctx.last_viewer_scene
                if scene is not None:
                    self._send_json(scene)
                else:
                    self._send_json({"ok": False, "error": "No scene rendered yet"})
            else:
                self._send_json({"ok": False, "error": "Not found"}, status=404)

        def _check_local_origin(self) -> tuple[bool, str]:
            port = self.server.server_address[1]
            allowed_hosts = {f"127.0.0.1:{port}", f"localhost:{port}"}
            host = (self.headers.get("Host") or "").strip().lower()
            if host not in allowed_hosts:
                return False, f"Invalid Host header: {host!r}"

            origin = self.headers.get("Origin")
            if origin is not None:
                allowed_origins = {f"http://127.0.0.1:{port}", f"http://localhost:{port}"}
                if origin.strip().lower() not in allowed_origins:
                    return False, f"Cross-origin request rejected: {origin!r}"
            return True, ""

        def do_POST(self) -> None:
            ok_origin, reason = self._check_local_origin()
            if not ok_origin:
                self._send_json(
                    {"ok": False, "error": {"code": "FORBIDDEN_ORIGIN", "message": reason}},
                    status=HTTPStatus.FORBIDDEN,
                )
                return
            try:
                path = urlsplit(self.path).path
                body = self._read_body()
                if path == "/api/preview":
                    self._send_json(ctx.preview(body.get("params") or {}))
                elif path == "/api/plan":
                    self._send_json(ctx.run_revit_sync("plan", body.get("params") or {}))
                elif path == "/api/apply":
                    self._send_json(ctx.run_revit_sync("apply", body.get("params") or {}))
                elif path == "/api/capture":
                    self._send_json(ctx.capture_revit(str(body.get("view") or "iso3d"), int(body.get("width") or 1200)))
                elif path == "/api/save":
                    self._send_json(ctx.save_params(body.get("params") or {}))
                elif path == "/api/export-html":
                    self._send_json(ctx.export_viewer_html())
                else:
                    self._send_json({"ok": False, "error": "Not found"}, status=404)
            except Exception as ex:
                self._send_json({"ok": False, "error": {"code": "UI_ERROR", "message": str(ex)}}, status=500)

    return Handler


def main() -> int:
    ap = argparse.ArgumentParser(
        prog="bimpipe-ui",
        description="Ephemeral local slider Micro-UI for bimpipe parametric scripts (replaces Grasshopper sliders).",
    )
    ap.add_argument("--schema", required=True, help="Path to parameter schema JSON")
    ap.add_argument("--cmd", required=True, help="Producer shell command (supports {params_file} and {param_key} tokens)")
    ap.add_argument("--revit-target", default=None, help="Optional Revit target year/pid for Plan/Apply/Capture")
    ap.add_argument("--doc", default=None, help="Optional --doc guard pattern for Revit safety")
    ap.add_argument("--apply-args", default="--fallback-types --prune", help="Extra flags passed to bimpipe plan/apply")
    ap.add_argument("--out", default="params.saved.json", help="Destination path for Save params.json")
    ap.add_argument("--host", default="127.0.0.1", help="Local loopback bind address (127.0.0.1 or localhost)")
    ap.add_argument("--port", type=int, default=0, help="HTTP port (0 = auto-pick free port)")
    ap.add_argument("--audit", action="store_true", help="Run bimpipe-audit on every slider update")
    ap.add_argument("--no-browser", action="store_true", help="Do not auto-open the system browser")
    args = ap.parse_args()

    bind_host = args.host.strip().lower()
    if bind_host not in ("127.0.0.1", "localhost"):
        sys.stderr.write(
            json.dumps({
                "ok": False,
                "error": {
                    "code": "UNSAFE_BIND_HOST",
                    "message": f"Refusing to bind non-loopback host {args.host!r}; use 127.0.0.1 or localhost.",
                },
            }) + "\n"
        )
        return 2

    schema = json.loads(Path(args.schema).read_text(encoding="utf-8"))
    ctx = MicroUiContext(
        schema=schema,
        cmd_template=args.cmd,
        revit_target=args.revit_target,
        doc=args.doc,
        apply_args=shlex.split(args.apply_args) if args.apply_args else [],
        out_path=Path(args.out),
        run_audit=args.audit,
    )

    server = ThreadingHTTPServer((bind_host, args.port), make_handler(ctx))
    actual_port = server.server_address[1]
    url = f"http://{bind_host}:{actual_port}/"
    # Print compact machine-readable ready JSON line on stdout
    sys.stdout.write(json.dumps({"ok": True, "url": url, "port": actual_port, "out": str(ctx.out_path.resolve())}) + "\n")
    sys.stdout.flush()

    if not args.no_browser:
        webbrowser.open(url)

    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
