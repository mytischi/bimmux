"""bimpipe-ui: Zero-dependency Ephemeral Micro-UI generator replacing Grasshopper manual sliders.

Usage:
  bimpipe-ui --schema params.schema.json `
    --cmd "python gen.py --params {params_file}" `
    --revit-target 2024 --doc bimpipe_e2e_test `
    --apply-args "--fallback-types --prune" `
    --out params.saved.json

Launches a local {arch++} monochrome web UI with real-time sliders, 2D+3D isometric canvas preview,
live bimpipe-audit checks, dry-run `bimpipe plan`, idempotent `bimpipe apply`, native Revit 3D
`bimpipe capture`, and Git-ready `params.json` persistence.
"""

from __future__ import annotations

import argparse
import base64
import json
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

_PLACEHOLDER_RE = re.compile(r"\{([A-Za-z_][A-Za-z0-9_]*)\}")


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


def _extract_lite_geometry(ir_doc: dict[str, Any]) -> dict[str, Any]:
    """Convert Scene/BIM IR elements into compact segments/boxes for instant browser canvas preview."""
    items: list[dict[str, Any]] = []
    xs: list[float] = []
    ys: list[float] = []
    zs: list[float] = []

    def track(p: list[float]) -> list[float]:
        xs.append(float(p[0]))
        ys.append(float(p[1]))
        zs.append(float(p[2]))
        return [float(p[0]), float(p[1]), float(p[2])]

    for el in ir_doc.get("elements") or []:
        kind = el.get("kind", "other")
        sk = el.get("sync_key", "")
        segs: list[list[list[float]]] = []
        color = None
        for ann in reversed(el.get("annotations") or []):
            if isinstance(ann.get("color_rgb"), list) and len(ann["color_rgb"]) == 3:
                color = ann["color_rgb"]
                break

        if kind == "wall" and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                p0 = track(c["start"])
                p1 = track(c["end"])
                h = float(el.get("height") or 3000.0)
                q0 = track([p0[0], p0[1], p0[2] + h])
                q1 = track([p1[0], p1[1], p1[2] + h])
                segs.extend([[p0, p1], [q0, q1], [p0, q0], [p1, q1]])
        elif kind in ("floor", "roof", "ceiling", "toposolid") and el.get("boundary"):
            for seg in el["boundary"]:
                if seg.get("type") == "line":
                    segs.append([track(seg["start"]), track(seg["end"])])
        elif kind == "column" and el.get("base_point"):
            bp = track(el["base_point"])
            h = float(el.get("height") or 3000.0)
            tp = track([bp[0], bp[1], bp[2] + h])
            segs.append([bp, tp])
        elif kind in ("beam", "grid") and el.get("curve"):
            c = el["curve"]
            if c.get("type") == "line":
                segs.append([track(c["start"]), track(c["end"])])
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
        self.last_sync_keys: list[str] = []
        self._lock = threading.Lock()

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
            self.last_sync_keys = [el["sync_key"] for el in ir_doc.get("elements") or [] if el.get("sync_key")]
            kinds: dict[str, int] = {}
            for el in ir_doc.get("elements") or []:
                k = el.get("kind", "other")
                kinds[k] = kinds.get(k, 0) + 1
            audit = self._run_audit(ir_doc) if self.run_audit else None
            return {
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

    def run_revit_sync(self, mode: str, params: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            self.current_params.update(params)
            ir_doc, prod_ms = self._run_producer(self.current_params)
            self.last_ir = ir_doc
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
    --bg: #000000; --surface: #0a0a0a; --border: rgba(255,255,255,0.12);
    --fg: #f2f2f2; --muted: rgba(255,255,255,0.52); --accent: #f2f2f2;
    --ok: #4ade80; --warn: #fbbf24; --err: #fb7185; --cyan: #58d1ff;
  }
  html.light {
    --bg: #fcfcfc; --surface: #f4f4f5; --border: rgba(0,0,0,0.12);
    --fg: #171717; --muted: rgba(0,0,0,0.52); --accent: #171717;
    --ok: #15803d; --warn: #b45309; --err: #e11d48; --cyan: #0284c7;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body { background: var(--bg); color: var(--fg); font-family: 'Geist', system-ui, sans-serif; font-size: 13px; line-height: 1.45; }
  .mono { font-family: 'Geist Mono', ui-monospace, monospace; }
  header { display: flex; align-items: center; justify-content: space-between; padding: 14px 22px; border-bottom: 1px solid var(--border); }
  .brand { font-family: 'Geist Mono', monospace; font-weight: 500; font-size: 14px; letter-spacing: -0.02em; }
  .brand span { color: var(--muted); font-weight: 400; margin-left: 10px; }
  .header-meta { display: flex; gap: 10px; align-items: center; }
  .pill { font-family: 'Geist Mono', monospace; font-size: 11px; padding: 3px 8px; border: 1px solid var(--border); border-radius: 4px; color: var(--muted); }
  .layout { display: grid; grid-template-columns: 340px 1fr; min-height: calc(100vh - 51px); }
  @media (max-width: 900px) { .layout { grid-template-columns: 1fr; } }
  .sidebar { border-right: 1px solid var(--border); padding: 18px 20px; display: flex; flex-direction: column; gap: 14px; overflow-y: auto; }
  .main { padding: 18px 22px; display: flex; flex-direction: column; gap: 14px; }
  h1 { font-size: 16px; font-weight: 500; letter-spacing: -0.02em; }
  .desc { color: var(--muted); font-size: 12px; }
  .presets { display: flex; flex-wrap: wrap; gap: 6px; }
  .btn { background: transparent; color: var(--fg); border: 1px solid var(--border); border-radius: 5px; padding: 6px 11px; font-family: 'Geist Mono', monospace; font-size: 11.5px; cursor: pointer; transition: border-color .15s, background .15s; }
  .btn:hover { border-color: var(--fg); }
  .btn.primary { background: var(--fg); color: var(--bg); border-color: var(--fg); font-weight: 500; }
  .btn.primary:hover { opacity: 0.88; }
  .btn:disabled { opacity: 0.4; cursor: wait; }
  .controls { display: flex; flex-direction: column; gap: 12px; }
  .ctrl { display: flex; flex-direction: column; gap: 5px; }
  .ctrl-head { display: flex; justify-content: space-between; font-size: 12px; }
  .ctrl-val { font-family: 'Geist Mono', monospace; color: var(--fg); font-size: 12px; }
  input[type=range] { width: 100%; accent-color: var(--fg); cursor: pointer; }
  input[type=number], input[type=text], select {
    width: 100%; background: var(--surface); color: var(--fg); border: 1px solid var(--border);
    border-radius: 4px; padding: 5px 8px; font-family: 'Geist Mono', monospace; font-size: 12px;
  }
  .toolbar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between; }
  .toolbar-group { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .stage-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; }
  @media (max-width: 1100px) { .stage-grid { grid-template-columns: 1fr; } }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: 6px; overflow: hidden; display: flex; flex-direction: column; }
  .card-head { padding: 8px 12px; border-bottom: 1px solid var(--border); display: flex; justify-content: space-between; align-items: center; font-family: 'Geist Mono', monospace; font-size: 11px; color: var(--muted); }
  canvas { width: 100%; height: 340px; display: block; background: var(--bg); }
  .capture-box { min-height: 340px; display: flex; align-items: center; justify-content: center; background: var(--bg); padding: 8px; }
  .capture-box img { max-width: 100%; max-height: 340px; border-radius: 3px; }
  pre.console { background: var(--surface); border: 1px solid var(--border); border-radius: 6px; padding: 10px 12px; font-family: 'Geist Mono', monospace; font-size: 11.5px; max-height: 200px; overflow: auto; white-space: pre-wrap; color: var(--muted); }
  .badge { font-family: 'Geist Mono', monospace; font-size: 11px; padding: 2px 7px; border-radius: 3px; border: 1px solid var(--border); }
  .badge.ok { color: var(--ok); border-color: var(--ok); }
  .badge.warn { color: var(--warn); border-color: var(--warn); }
  .badge.err { color: var(--err); border-color: var(--err); }
</style>
</head>
<body>
<header>
  <div class="brand">{arch++} <span>/ bimpipe ephemeral micro-ui</span></div>
  <div class="header-meta">
    <span class="pill" id="meta-target">target: —</span>
    <span class="pill" id="meta-doc">doc: —</span>
    <button class="btn" id="theme-btn">light</button>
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
    <div style="margin-top:auto; display:flex; gap:8px; flex-wrap:wrap; padding-top:8px; border-top:1px solid var(--border);">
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
          <span>LIVE SCENE IR · ISO 3D</span>
          <label style="display:flex; gap:6px; align-items:center;">orbit <input type="range" id="orbit-slider" min="0" max="360" value="38" style="width:90px;"></label>
        </div>
        <canvas id="iso-canvas"></canvas>
      </div>
      <div class="card">
        <div class="card-head">
          <span>PLAN XY / REVIT 3D CAPTURE</span>
          <div style="display:flex; gap:6px;">
            <button class="btn" id="tab-plan" style="padding:2px 7px; font-size:10.5px;">Plan XY</button>
            <button class="btn" id="tab-revit" style="padding:2px 7px; font-size:10.5px;">Revit PNG</button>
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
let STATE = { schema: {}, params: {}, geom: null };
let debounceTimer = null;
let orbitDeg = 38;

const KIND_COLORS_DARK = { wall: "#ededed", floor: "#58d1ff", roof: "#c084fc", column: "#fbbf24", beam: "#4ade80", direct_shape: "#a3a3a3" };
const KIND_COLORS_LIGHT = { wall: "#171717", floor: "#0284c7", roof: "#7e22ce", column: "#b45309", beam: "#15803d", direct_shape: "#525252" };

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
  ctx.fillStyle = dark ? "#000000" : "#fcfcfc";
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

function redrawAll() { drawViewport("iso-canvas", "iso"); drawViewport("plan-canvas", "plan"); }

async function refreshPreview() {
  try {
    const res = await api("/api/preview", { params: STATE.params });
    if (!res.ok) { setConsole("Preview error: " + JSON.stringify(res, null, 2)); return; }
    STATE.geom = res.geometry_lite;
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

  renderControls();
  await refreshPreview();
}

document.getElementById("orbit-slider").addEventListener("input", (e) => { orbitDeg = Number(e.target.value); drawViewport("iso-canvas", "iso"); });
document.getElementById("theme-btn").addEventListener("click", (e) => {
  const isLight = document.documentElement.classList.toggle("light");
  e.target.textContent = isLight ? "dark" : "light";
  redrawAll();
});
document.getElementById("tab-plan").addEventListener("click", () => {
  document.getElementById("plan-canvas").style.display = "block";
  document.getElementById("revit-box").style.display = "none";
  drawViewport("plan-canvas", "plan");
});
document.getElementById("tab-revit").addEventListener("click", () => {
  document.getElementById("plan-canvas").style.display = "none";
  document.getElementById("revit-box").style.display = "flex";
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

        def do_GET(self) -> None:
            if self.path == "/" or self.path.startswith("/?"):
                body = _HTML_PAGE.encode("utf-8")
                self.send_response(HTTPStatus.OK)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            elif self.path == "/api/state":
                self._send_json({
                    "ok": True,
                    "schema": ctx.schema,
                    "params": ctx.current_params,
                    "revit_target": ctx.revit_target,
                    "doc": ctx.doc,
                    "out_path": str(ctx.out_path),
                })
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
                body = self._read_body()
                if self.path == "/api/preview":
                    self._send_json(ctx.preview(body.get("params") or {}))
                elif self.path == "/api/plan":
                    self._send_json(ctx.run_revit_sync("plan", body.get("params") or {}))
                elif self.path == "/api/apply":
                    self._send_json(ctx.run_revit_sync("apply", body.get("params") or {}))
                elif self.path == "/api/capture":
                    self._send_json(ctx.capture_revit(str(body.get("view") or "iso3d"), int(body.get("width") or 1200)))
                elif self.path == "/api/save":
                    self._send_json(ctx.save_params(body.get("params") or {}))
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
