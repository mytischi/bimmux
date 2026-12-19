"""bimmux-view: Standalone UNIX consumer CLI for interactive 3D WebGL viewing of Scene/BIM IR.

Usage:
  bimmux-view examples/mep-routing.ir.json
  bimmux-view examples/mep-clash-demo.ir.json --clash
  bimmux-view model_v2.ir.json --compare model_v1.ir.json
  cat model.ir.json | bimmux-view - --out preview.html --no-browser
  bimmux-view live.ir.json --watch --port 8765

Read-only viewer: serves zero mutation endpoints (GET only) or exports a self-contained HTML file.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import threading
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlencode, urlparse

# Support running as script (`python ui/bimmux_view.py`), module (`ui.bimmux_view`), or package import
try:
    from ui.viewer_engine import (
        VIEWER_SCHEMA_VERSION,
        find_bimmux_binary,
        ir_to_viewer_scene,
        render_viewer_html,
        run_clash_subprocess,
        run_pack_scene_subprocess,
    )
except ImportError:
    _THIS_DIR = str(Path(__file__).resolve().parent)
    if _THIS_DIR not in sys.path:
        sys.path.insert(0, _THIS_DIR)
    from viewer_engine import (
        VIEWER_SCHEMA_VERSION,
        find_bimmux_binary,
        ir_to_viewer_scene,
        render_viewer_html,
        run_clash_subprocess,
        run_pack_scene_subprocess,
    )


_LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})

CAMERA_VIEWS = (
    "iso",
    "iso_ne",
    "iso_nw",
    "iso_sw",
    "top",
    "plan",
    "bottom",
    "front",
    "south",
    "back",
    "north",
    "right",
    "east",
    "left",
    "west",
)

_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def parse_screenshot_size(raw: str) -> tuple[int, int]:
    """Parse 'WxH' screenshot dimensions (e.g. '1440x900'), validated within 320..3840."""
    text = (raw or "").strip().lower().replace("×", "x")
    parts = text.split("x")
    if len(parts) != 2:
        raise ValueError(f"Invalid --size {raw!r}; expected WxH (e.g. 1440x900).")
    w, h = int(parts[0]), int(parts[1])
    if not (320 <= w <= 3840 and 240 <= h <= 2160):
        raise ValueError(f"Screenshot --size {w}x{h} out of supported bounds (320..3840 x 240..2160).")
    return w, h


def find_headless_browser(browser_bin: str | Path | None = None) -> Path | None:
    """Locate a Chromium-compatible browser (Chrome, Edge, Chromium) for headless WebGL capture."""
    if browser_bin is not None:
        cand = Path(browser_bin)
        if cand.is_file():
            return cand
        resolved = shutil.which(str(browser_bin))
        return Path(resolved) if resolved else None

    env_override = os.environ.get("BIMMUX_BROWSER_BIN")
    if env_override:
        cand = Path(env_override)
        if cand.is_file():
            return cand
        resolved = shutil.which(env_override)
        if resolved:
            return Path(resolved)

    sys_name = platform.system().lower()
    candidates: list[Path] = []
    if sys_name == "windows":
        pf = os.environ.get("ProgramFiles", r"C:\Program Files")
        pf86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
        local_app = os.environ.get("LOCALAPPDATA", "")
        candidates.extend([
            Path(pf) / "Google" / "Chrome" / "Application" / "chrome.exe",
            Path(pf86) / "Google" / "Chrome" / "Application" / "chrome.exe",
            Path(pf86) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
            Path(pf) / "Microsoft" / "Edge" / "Application" / "msedge.exe",
        ])
        if local_app:
            candidates.append(Path(local_app) / "Google" / "Chrome" / "Application" / "chrome.exe")
            candidates.append(Path(local_app) / "Chromium" / "Application" / "chrome.exe")
    elif sys_name == "darwin":
        candidates.extend([
            Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            Path("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
            Path("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        ])

    for cand in candidates:
        if cand.is_file():
            return cand

    for exe_name in ("google-chrome", "google-chrome-stable", "chromium", "chromium-browser", "microsoft-edge", "chrome", "msedge"):
        resolved = shutil.which(exe_name)
        if resolved:
            return Path(resolved)
    return None


def capture_viewer_screenshot(
    store: ViewerSceneStore,
    out_path: str | Path,
    *,
    view: str = "iso",
    width: int = 1440,
    height: int = 900,
    ortho: bool = False,
    hide_ui: bool = False,
    theme: str = "dark",
    browser_bin: str | Path | None = None,
    timeout_s: int = 45,
    extra_query: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Spin up a temporary loopback viewer server and capture a real WebGL PNG via headless Chromium."""
    browser = find_headless_browser(browser_bin)
    if browser is None:
        raise FileNotFoundError(
            "No Chromium/Chrome/Edge browser found for --screenshot "
            "(install Chrome/Edge/Chromium or pass --browser-bin / BIMMUX_BROWSER_BIN)."
        )

    out = Path(out_path).resolve()
    out.parent.mkdir(parents=True, exist_ok=True)

    server = ThreadingHTTPServer(("127.0.0.1", 0), make_viewer_handler(store, watch_poll_ms=0))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    query_params: dict[str, str] = {"view": view}
    if view == "plan":
        query_params["plan"] = "1"
        query_params["ortho"] = "1"
    if hide_ui:
        query_params["ui"] = "0"
    if ortho:
        query_params["ortho"] = "1"
    if theme in ("light", "dark"):
        query_params["theme"] = theme
    if extra_query:
        for k, v in extra_query.items():
            if v is not None and str(v) != "":
                query_params[str(k)] = str(v)
    target_url = f"http://127.0.0.1:{port}/?{urlencode(query_params)}"

    try:
        with tempfile.TemporaryDirectory(prefix="bimmux_shot_") as prof_dir:
            cmd = [
                str(browser),
                "--headless=new",
                f"--user-data-dir={prof_dir}",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu-sandbox",
                "--enable-webgl",
                "--use-gl=angle",
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
                f"--window-size={width},{height}",
                "--virtual-time-budget=6000",
                f"--screenshot={out}",
                target_url,
            ]
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                shell=False,
                timeout=timeout_s,
                check=False,
            )
            if proc.returncode != 0 or not out.is_file():
                err_tail = (proc.stderr or proc.stdout or "").strip()[-400:]
                raise RuntimeError(
                    f"Headless browser screenshot failed (rc={proc.returncode}): {err_tail or 'output PNG not created'}"
                )
            head = out.read_bytes()[:8]
            if head != _PNG_SIGNATURE:
                raise RuntimeError(f"Captured file {out} is not a valid PNG image.")
            size_bytes = out.stat().st_size
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)

    payload, _, _ = store.snapshot()
    return {
        "ok": True,
        "mode": "screenshot",
        "out": str(out),
        "width": width,
        "height": height,
        "view": view,
        "ortho": bool(ortho),
        "hide_ui": bool(hide_ui),
        "theme": theme,
        "bytes": size_bytes,
        "browser": str(browser),
        "elements": len(payload["elements"]),
        "issues": payload["summary"]["issues"]["total"],
        "clashes": payload["clash_status"]["total"],
        "clash_errors": payload["clash_status"]["errors"],
        "default_mode": payload["default_mode"],
    }


def is_loopback_host(host: str) -> bool:
    return host.strip().lower() in _LOOPBACK_HOSTS


def _is_bimcraft_path(source: str) -> bool:
    if source == "-":
        return False
    return Path(source).suffix.lower() in (".bimc", ".bimcraft")


def _read_ir_json(
    source: str,
    *,
    bimmux_bin: str | Path | None = None,
    family_map: str | Path | None = None,
) -> dict[str, Any]:
    if source == "-":
        raw = sys.stdin.read()
    elif _is_bimcraft_path(source):
        exe = find_bimmux_binary(bimmux_bin)
        if exe is None:
            raise FileNotFoundError(
                "bimmux CLI binary not found to read .bimc input (install bimmux or pass .ir.json)."
            )
        cmd = [str(exe), "bimcraft", "read", str(source)]
        if family_map:
            cmd.extend(["--map", str(family_map)])
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            shell=False,
            timeout=60,
            check=False,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"bimmux bimcraft read failed (rc={proc.returncode}): {(proc.stderr or proc.stdout).strip()[:400]}"
            )
        raw = proc.stdout
    else:
        raw = Path(source).read_text(encoding="utf-8")
    doc = json.loads(raw)
    if not isinstance(doc, dict):
        raise ValueError("IR input must be a JSON object.")
    return doc


def _file_signature(path: Path | None) -> tuple[int, int] | None:
    if path is None:
        return None
    try:
        st = path.stat()
        return (st.st_mtime_ns, st.st_size)
    except OSError:
        return None


def _compute_etag(payload_bytes: bytes) -> str:
    return f'"{hashlib.sha256(payload_bytes).hexdigest()[:16]}"'


class ViewerSceneStore:
    """Thread-safe read-only scene store with optional file watching and in-memory live clash checks."""

    def __init__(
        self,
        initial_doc: dict[str, Any],
        *,
        input_path: Path | None = None,
        compare_path: Path | None = None,
        compare_doc: dict[str, Any] | None = None,
        base_path: Path | None = None,
        base_doc: dict[str, Any] | None = None,
        auto_clash: bool = False,
        no_joint_exclusions: bool = False,
        bimmux_bin: str | Path | None = None,
        family_map: str | Path | None = None,
        title: str | None = None,
        default_mode: str | None = None,
        watch: bool = False,
    ) -> None:
        self._lock = threading.Lock()
        self.input_path = input_path
        self.compare_path = compare_path
        self.compare_doc = compare_doc
        self.base_path = base_path
        self.base_doc = base_doc
        self.auto_clash = bool(auto_clash)
        self.no_joint_exclusions = bool(no_joint_exclusions)
        self.bimmux_bin = bimmux_bin
        self.family_map = family_map
        self.title = title
        self.default_mode = default_mode
        self.watch = watch and input_path is not None

        self._raw_doc: dict[str, Any] = initial_doc
        self._clash_report: dict[str, Any] | None = None
        if self.auto_clash:
            self._clash_report = run_clash_subprocess(
                initial_doc,
                base_doc=base_doc,
                no_joint_exclusions=self.no_joint_exclusions,
                bimmux_bin=self.bimmux_bin,
            )

        self._last_sig: tuple[
            tuple[int, int] | None,
            tuple[int, int] | None,
            tuple[int, int] | None,
        ] = (
            _file_signature(input_path),
            _file_signature(compare_path),
            _file_signature(base_path),
        )
        self._payload: dict[str, Any] = {}
        self._payload_bytes: bytes = b"{}"
        self._etag: str = '""'
        self._bpv_cache: dict[tuple[str, bool], bytes] = {}
        self._compile_locked(initial_doc, compare_doc, clash_report=self._clash_report)

    def _compile_locked(
        self,
        doc: dict[str, Any],
        comp_doc: dict[str, Any] | None,
        *,
        clash_report: dict[str, Any] | None = None,
    ) -> None:
        mode_arg = None if (not self.default_mode or self.default_mode == "auto") else self.default_mode
        scene = ir_to_viewer_scene(
            doc,
            compare_doc=comp_doc,
            clash_report=clash_report,
            title=self.title,
            default_mode=mode_arg,
        )
        raw_bytes = json.dumps(scene, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        etag = _compute_etag(raw_bytes)
        scene["_etag"] = etag
        self._raw_doc = doc
        self._payload = scene
        self._payload_bytes = json.dumps(scene, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
        self._etag = etag
        self._bpv_cache.clear()

    def maybe_reload(self) -> None:
        if not self.watch or self.input_path is None:
            return
        cur_sig = (
            _file_signature(self.input_path),
            _file_signature(self.compare_path),
            _file_signature(self.base_path),
        )
        if cur_sig == self._last_sig:
            return
        try:
            doc = _read_ir_json(str(self.input_path), bimmux_bin=self.bimmux_bin, family_map=self.family_map)
            comp = (
                _read_ir_json(str(self.compare_path), bimmux_bin=self.bimmux_bin, family_map=self.family_map)
                if self.compare_path is not None
                else self.compare_doc
            )
            base = (
                _read_ir_json(str(self.base_path), bimmux_bin=self.bimmux_bin, family_map=self.family_map)
                if self.base_path is not None
                else self.base_doc
            )
        except Exception:
            # File may be mid-write by producer; keep serving previous valid scene
            return

        new_clash_report: dict[str, Any] | None = None
        if self.auto_clash:
            try:
                new_clash_report = run_clash_subprocess(
                    doc,
                    base_doc=base,
                    no_joint_exclusions=self.no_joint_exclusions,
                    bimmux_bin=self.bimmux_bin,
                )
            except Exception:
                new_clash_report = None

        with self._lock:
            self.compare_doc = comp
            self.base_doc = base
            self._clash_report = new_clash_report
            self._compile_locked(doc, comp, clash_report=new_clash_report)
            self._last_sig = cur_sig

    def run_live_clash(
        self,
        *,
        no_joint_exclusions: bool | None = None,
    ) -> tuple[dict[str, Any], bytes, str]:
        """Run `bimmux clash` in memory on current IR, cache the report, and return updated scene."""
        self.maybe_reload()
        with self._lock:
            raw_doc = self._raw_doc
            base_doc = self.base_doc
            use_no_joints = (
                self.no_joint_exclusions
                if no_joint_exclusions is None
                else bool(no_joint_exclusions)
            )

        report = run_clash_subprocess(
            raw_doc,
            base_doc=base_doc,
            no_joint_exclusions=use_no_joints,
            bimmux_bin=self.bimmux_bin,
        )

        with self._lock:
            self._clash_report = report
            self._compile_locked(self._raw_doc, self.compare_doc, clash_report=report)
            return self._payload, self._payload_bytes, self._etag

    def reset_live_clash(self) -> tuple[dict[str, Any], bytes, str]:
        """Clear cached live clash overlay purely in memory and return recompiled scene."""
        self.maybe_reload()
        with self._lock:
            self._clash_report = None
            self._compile_locked(self._raw_doc, self.compare_doc, clash_report=None)
            return self._payload, self._payload_bytes, self._etag

    def snapshot(self) -> tuple[dict[str, Any], bytes, str]:
        self.maybe_reload()
        with self._lock:
            return self._payload, self._payload_bytes, self._etag

    def snapshot_binary(self, *, y_up: bool = False) -> tuple[bytes, str]:
        """Return cached zero-copy BPV1 binary scene bytes compiled by Rust `bimmux pack-scene`."""
        self.maybe_reload()
        with self._lock:
            etag = self._etag
            cache_key = (etag, bool(y_up))
            cached = self._bpv_cache.get(cache_key)
            if cached is not None:
                return cached, etag
            raw_doc = self._raw_doc

        bpv_bytes = run_pack_scene_subprocess(
            raw_doc,
            y_up=bool(y_up),
            bimmux_bin=self.bimmux_bin,
        )
        with self._lock:
            if self._etag == etag:
                self._bpv_cache[(etag, bool(y_up))] = bpv_bytes
            return bpv_bytes, etag


_WEBGPU_BUNDLE_PATH = Path(__file__).resolve().parent / "webgpu" / "dist" / "bimmux-webgpu.js"


def make_viewer_handler(store: ViewerSceneStore, *, watch_poll_ms: int = 0) -> type[BaseHTTPRequestHandler]:
    class ViewerHandler(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:  # quiet stdout
            return

        def _send_bytes(
            self,
            data: bytes,
            content_type: str,
            status: int = HTTPStatus.OK,
            extra_headers: dict[str, str] | None = None,
        ) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Cache-Control", "no-store")
            if extra_headers:
                for k, v in extra_headers.items():
                    self.send_header(k, v)
            self.end_headers()
            self.wfile.write(data)

        def _send_json(self, obj: Any, status: int = HTTPStatus.OK, extra_headers: dict[str, str] | None = None) -> None:
            body = json.dumps(obj, ensure_ascii=False).encode("utf-8")
            self._send_bytes(body, "application/json; charset=utf-8", status=status, extra_headers=extra_headers)

        def do_GET(self) -> None:
            parsed = urlparse(self.path)
            path = parsed.path
            qs = parse_qs(parsed.query)

            if path == "/":
                payload, _, _ = store.snapshot()
                embedded = qs.get("embedded", ["0"])[0] == "1"
                has_webgpu_bundle = _WEBGPU_BUNDLE_PATH.is_file()
                html_doc = render_viewer_html(
                    scene_payload=None,
                    api_url="/api/scene",
                    bin_api_url="/api/scene.bin",
                    webgpu_asset_url="/assets/bimmux-webgpu.js" if has_webgpu_bundle else None,
                    clash_api_url="/api/clash",
                    watch_poll_ms=watch_poll_ms,
                    title=payload.get("title"),
                    embedded_mode=embedded,
                )
                self._send_bytes(html_doc.encode("utf-8"), "text/html; charset=utf-8")
                return

            if path == "/assets/bimmux-webgpu.js":
                if not _WEBGPU_BUNDLE_PATH.is_file():
                    self._send_json(
                        {"ok": False, "error": {"code": "WEBGPU_BUNDLE_NOT_FOUND", "message": "WebGPU bundle not built (run npm run build in ui/webgpu)."}},
                        status=HTTPStatus.NOT_FOUND,
                    )
                    return
                self._send_bytes(_WEBGPU_BUNDLE_PATH.read_bytes(), "application/javascript; charset=utf-8")
                return

            if path == "/api/scene":
                _, body, etag = store.snapshot()
                inm = (self.headers.get("If-None-Match") or "").strip()
                q_etag = (qs.get("etag", [""])[0] or "").strip()
                if inm and inm == etag:
                    self.send_response(HTTPStatus.NOT_MODIFIED)
                    self.send_header("ETag", etag)
                    self.end_headers()
                    return
                if q_etag and q_etag == etag:
                    self._send_json({"unchanged": True, "_etag": etag}, extra_headers={"ETag": etag})
                    return
                self._send_bytes(body, "application/json; charset=utf-8", extra_headers={"ETag": etag})
                return

            if path == "/api/scene.bin":
                y_up = qs.get("yup", ["0"])[0].strip().lower() in ("1", "true", "yes")
                _, _, cur_etag = store.snapshot()
                inm = (self.headers.get("If-None-Match") or "").strip()
                q_etag = (qs.get("etag", [""])[0] or "").strip()
                if (inm and inm == cur_etag) or (q_etag and q_etag == cur_etag):
                    self.send_response(HTTPStatus.NOT_MODIFIED)
                    self.send_header("ETag", cur_etag)
                    self.end_headers()
                    return
                try:
                    bpv_bytes, etag = store.snapshot_binary(y_up=y_up)
                except FileNotFoundError as ex:
                    self._send_json(
                        {"ok": False, "error": {"code": "BIMMUX_BINARY_NOT_FOUND", "message": str(ex)}},
                        status=HTTPStatus.NOT_IMPLEMENTED,
                    )
                    return
                except Exception as ex:
                    self._send_json(
                        {"ok": False, "error": {"code": "PACK_SCENE_ERROR", "message": str(ex)}},
                        status=HTTPStatus.INTERNAL_SERVER_ERROR,
                    )
                    return
                self._send_bytes(
                    bpv_bytes,
                    "application/octet-stream",
                    extra_headers={
                        "ETag": etag,
                        "X-Bimmux-Format": "BPV1",
                        "X-Bimmux-Up": "y" if y_up else "z",
                    },
                )
                return

            if path == "/api/clash":
                reset_flag = qs.get("reset", ["0"])[0].strip().lower() in ("1", "true", "yes")
                if reset_flag:
                    _, body, etag = store.reset_live_clash()
                    self._send_bytes(body, "application/json; charset=utf-8", extra_headers={"ETag": etag})
                    return
                no_joints_opt: bool | None = None
                if "no_joint_exclusions" in qs:
                    no_joints_opt = qs["no_joint_exclusions"][0].strip().lower() in ("1", "true", "yes")
                try:
                    _, body, etag = store.run_live_clash(no_joint_exclusions=no_joints_opt)
                except Exception as ex:
                    self._send_json(
                        {"ok": False, "error": {"code": "CLASH_ERROR", "message": str(ex)}},
                        status=HTTPStatus.INTERNAL_SERVER_ERROR,
                    )
                    return
                self._send_bytes(body, "application/json; charset=utf-8", extra_headers={"ETag": etag})
                return

            if path == "/api/health":
                payload, _, etag = store.snapshot()
                self._send_json({
                    "ok": True,
                    "viewer_schema_version": VIEWER_SCHEMA_VERSION,
                    "binary_endpoint": "/api/scene.bin",
                    "webgpu_bundle": _WEBGPU_BUNDLE_PATH.is_file(),
                    "elements": len(payload.get("elements") or []),
                    "clash_checked": bool((payload.get("clash_status") or {}).get("checked")),
                    "etag": etag,
                })
                return

            self._send_json({"ok": False, "error": {"code": "NOT_FOUND", "message": "Not found"}}, status=HTTPStatus.NOT_FOUND)

        def _reject_mutation(self) -> None:
            self._send_json(
                {"ok": False, "error": {"code": "READ_ONLY", "message": "bimmux-view is strictly read-only (GET only)."}},
                status=HTTPStatus.METHOD_NOT_ALLOWED,
            )

        def do_POST(self) -> None:
            self._reject_mutation()

        def do_PUT(self) -> None:
            self._reject_mutation()

        def do_DELETE(self) -> None:
            self._reject_mutation()

        def do_PATCH(self) -> None:
            self._reject_mutation()

    return ViewerHandler


def build_arg_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="bimmux-view",
        description="Interactive WebGPU/WebGL 3D viewer and offline HTML exporter for bimmux Scene/BIM IR v0.1–v0.3 and BIMCraft .bimc.",
    )
    ap.add_argument("input", help="Path to Scene/BIM IR JSON, BIMCraft .bimc file, or '-' to read IR from stdin")
    ap.add_argument("--map", dest="family_map", default=None, help="Optional family-map.v1.yaml profile when opening .bimc")
    ap.add_argument("--compare", default=None, help="Optional baseline IR JSON or .bimc file for 3D visual diff")
    ap.add_argument(
        "--clash",
        action="store_true",
        help="Run bimmux clash automatically at startup against the input IR (and --base if supplied)",
    )
    ap.add_argument(
        "--base",
        default=None,
        help="Optional frozen base IR JSON scene for incremental clash checking (--clash and live /api/clash)",
    )
    ap.add_argument(
        "--no-joint-exclusions",
        action="store_true",
        help="Disable smart construction/MEP joint exclusions when running clash checks",
    )
    ap.add_argument("--out", default=None, help="Write self-contained offline HTML file instead of serving HTTP")
    ap.add_argument(
        "--screenshot",
        default=None,
        help="Capture a headless WebGL PNG screenshot of the 3D scene and exit (requires Chrome/Edge/Chromium)",
    )
    ap.add_argument(
        "--view",
        default="iso",
        choices=list(CAMERA_VIEWS),
        help="Camera preset for --screenshot (default: iso; supports top/plan, front/south, back/north, right/east, left/west)",
    )
    ap.add_argument("--size", default="1440x900", help="Screenshot viewport WxH in pixels (default: 1440x900)")
    ap.add_argument("--ortho", action="store_true", help="Use orthographic projection for --screenshot")
    ap.add_argument("--hide-ui", action="store_true", help="Hide HUD panels in --screenshot for a clean viewport render")
    ap.add_argument(
        "--theme",
        default="dark",
        choices=["dark", "light"],
        help="Color theme for --screenshot (default: dark)",
    )
    ap.add_argument("--browser-bin", default=None, help="Optional path to Chrome/Edge/Chromium executable for --screenshot")
    ap.add_argument("--title", default=None, help="Custom viewer title")
    ap.add_argument(
        "--mode",
        default="auto",
        choices=["auto", "kind", "annotations", "diff", "level"],
        help="Initial 3D color mode (default: auto)",
    )
    ap.add_argument("--watch", action="store_true", help="Auto-reload browser view when input file changes on disk")
    ap.add_argument("--host", default="127.0.0.1", help="HTTP bind host (default: 127.0.0.1)")
    ap.add_argument(
        "--allow-lan",
        action="store_true",
        help="Explicit opt-in to bind a non-loopback host (e.g. 0.0.0.0) for read-only team LAN viewing",
    )
    ap.add_argument("--port", type=int, default=0, help="HTTP port (0 = auto-pick free port)")
    ap.add_argument("--no-browser", action="store_true", help="Do not auto-open the system browser")
    return ap


def main(argv: list[str] | None = None) -> int:
    ap = build_arg_parser()
    args = ap.parse_args(argv)

    # Read-only HTTP bind safety guard (only checked when serving HTTP, or always if non-loopback host specified)
    bind_host = args.host.strip()
    if not args.out and not args.screenshot and not is_loopback_host(bind_host) and not args.allow_lan:
        sys.stderr.write(
            json.dumps({
                "ok": False,
                "error": {
                    "code": "UNSAFE_BIND_HOST",
                    "message": (
                        f"Refusing to bind non-loopback host {args.host!r} without --allow-lan; "
                        "use 127.0.0.1/localhost or pass --allow-lan for read-only team viewing."
                    ),
                },
            }) + "\n"
        )
        return 2

    try:
        ir_doc = _read_ir_json(args.input, family_map=args.family_map)
        compare_doc = _read_ir_json(args.compare, family_map=args.family_map) if args.compare else None
        base_doc = _read_ir_json(args.base, family_map=args.family_map) if args.base else None
    except Exception as ex:
        sys.stderr.write(
            json.dumps({"ok": False, "error": {"code": "INPUT_ERROR", "message": str(ex)}}) + "\n"
        )
        return 1

    mode_arg = None if args.mode == "auto" else args.mode

    # Self-contained offline HTML export mode
    if args.out:
        clash_report: dict[str, Any] | None = None
        if args.clash:
            try:
                clash_report = run_clash_subprocess(
                    ir_doc,
                    base_doc=base_doc,
                    no_joint_exclusions=bool(args.no_joint_exclusions),
                )
            except Exception as ex:
                sys.stderr.write(
                    json.dumps({"ok": False, "error": {"code": "CLASH_ERROR", "message": str(ex)}}) + "\n"
                )
                return 1

        scene = ir_to_viewer_scene(
            ir_doc,
            compare_doc=compare_doc,
            clash_report=clash_report,
            title=args.title,
            default_mode=mode_arg,
        )
        html_str = render_viewer_html(scene, title=args.title)
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(html_str, encoding="utf-8")
        resolved = out_path.resolve()

        sys.stdout.write(
            json.dumps({
                "ok": True,
                "mode": "html",
                "out": str(resolved),
                "elements": len(scene["elements"]),
                "issues": scene["summary"]["issues"]["total"],
                "clashes": scene["clash_status"]["total"],
                "clash_errors": scene["clash_status"]["errors"],
                "default_mode": scene["default_mode"],
            }) + "\n"
        )
        sys.stdout.flush()

        if not args.no_browser:
            webbrowser.open(resolved.as_uri())
        return 0

    # Headless WebGL PNG screenshot mode (for agent visual QA & automated renders)
    if args.screenshot:
        try:
            shot_w, shot_h = parse_screenshot_size(args.size)
        except ValueError as ex:
            sys.stderr.write(
                json.dumps({"ok": False, "error": {"code": "INVALID_ARGUMENT", "message": str(ex)}}) + "\n"
            )
            return 2

        try:
            store = ViewerSceneStore(
                ir_doc,
                compare_doc=compare_doc,
                base_doc=base_doc,
                auto_clash=bool(args.clash),
                no_joint_exclusions=bool(args.no_joint_exclusions),
                family_map=args.family_map,
                title=args.title,
                default_mode=args.mode,
                watch=False,
            )
        except Exception as ex:
            sys.stderr.write(
                json.dumps({"ok": False, "error": {"code": "CLASH_ERROR", "message": str(ex)}}) + "\n"
            )
            return 1

        try:
            meta = capture_viewer_screenshot(
                store,
                args.screenshot,
                view=args.view,
                width=shot_w,
                height=shot_h,
                ortho=bool(args.ortho),
                hide_ui=bool(args.hide_ui),
                theme=args.theme,
                browser_bin=args.browser_bin,
            )
        except FileNotFoundError as ex:
            sys.stderr.write(
                json.dumps({"ok": False, "error": {"code": "BROWSER_NOT_FOUND", "message": str(ex)}}) + "\n"
            )
            return 1
        except Exception as ex:
            sys.stderr.write(
                json.dumps({"ok": False, "error": {"code": "SCREENSHOT_ERROR", "message": str(ex)}}) + "\n"
            )
            return 1

        sys.stdout.write(json.dumps(meta) + "\n")
        sys.stdout.flush()
        return 0

    # Live read-only HTTP server mode
    input_path = None if args.input == "-" else Path(args.input)
    compare_path = Path(args.compare) if args.compare else None
    base_path = Path(args.base) if args.base else None
    watch_poll_ms = 1000 if (args.watch and input_path is not None) else 0

    try:
        store = ViewerSceneStore(
            ir_doc,
            input_path=input_path,
            compare_path=compare_path,
            compare_doc=compare_doc,
            base_path=base_path,
            base_doc=base_doc,
            auto_clash=bool(args.clash),
            no_joint_exclusions=bool(args.no_joint_exclusions),
            family_map=args.family_map,
            title=args.title,
            default_mode=args.mode,
            watch=bool(args.watch and input_path is not None),
        )
    except Exception as ex:
        sys.stderr.write(
            json.dumps({"ok": False, "error": {"code": "CLASH_ERROR", "message": str(ex)}}) + "\n"
        )
        return 1

    server = ThreadingHTTPServer((bind_host, args.port), make_viewer_handler(store, watch_poll_ms=watch_poll_ms))
    actual_port = server.server_address[1]
    display_host = "127.0.0.1" if bind_host == "0.0.0.0" else bind_host
    url = f"http://{display_host}:{actual_port}/"
    payload, _, _ = store.snapshot()

    sys.stdout.write(
        json.dumps({
            "ok": True,
            "mode": "server",
            "url": url,
            "host": bind_host,
            "port": actual_port,
            "watch": bool(watch_poll_ms > 0),
            "elements": len(payload["elements"]),
            "clash_checked": payload["clash_status"]["checked"],
            "clashes": payload["clash_status"]["total"],
            "default_mode": payload["default_mode"],
        }) + "\n"
    )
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
