"""bimpipe-view: Standalone UNIX consumer CLI for interactive 3D WebGL viewing of Scene/BIM IR.

Usage:
  bimpipe-view examples/mep-routing.ir.json
  bimpipe-view examples/mep-clash-demo.ir.json --clash
  bimpipe-view model_v2.ir.json --compare model_v1.ir.json
  cat model.ir.json | bimpipe-view - --out preview.html --no-browser
  bimpipe-view live.ir.json --watch --port 8765

Read-only viewer: serves zero mutation endpoints (GET only) or exports a self-contained HTML file.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
import threading
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import parse_qs, urlparse

# Support running as script (`python ui/bimpipe_view.py`), module (`ui.bimpipe_view`), or package import
try:
    from ui.viewer_engine import (
        VIEWER_SCHEMA_VERSION,
        ir_to_viewer_scene,
        render_viewer_html,
        run_clash_subprocess,
    )
except ImportError:
    _THIS_DIR = str(Path(__file__).resolve().parent)
    if _THIS_DIR not in sys.path:
        sys.path.insert(0, _THIS_DIR)
    from viewer_engine import (
        VIEWER_SCHEMA_VERSION,
        ir_to_viewer_scene,
        render_viewer_html,
        run_clash_subprocess,
    )


_LOOPBACK_HOSTS = frozenset({"127.0.0.1", "localhost", "::1"})


def is_loopback_host(host: str) -> bool:
    return host.strip().lower() in _LOOPBACK_HOSTS


def _read_ir_json(source: str) -> dict[str, Any]:
    if source == "-":
        raw = sys.stdin.read()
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
        bimpipe_bin: str | Path | None = None,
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
        self.bimpipe_bin = bimpipe_bin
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
                bimpipe_bin=self.bimpipe_bin,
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
            doc = _read_ir_json(str(self.input_path))
            comp = _read_ir_json(str(self.compare_path)) if self.compare_path is not None else self.compare_doc
            base = _read_ir_json(str(self.base_path)) if self.base_path is not None else self.base_doc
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
                    bimpipe_bin=self.bimpipe_bin,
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
        """Run `bimpipe clash` in memory on current IR, cache the report, and return updated scene."""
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
            bimpipe_bin=self.bimpipe_bin,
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
                html_doc = render_viewer_html(
                    scene_payload=None,
                    api_url="/api/scene",
                    clash_api_url="/api/clash",
                    watch_poll_ms=watch_poll_ms,
                    title=payload.get("title"),
                    embedded_mode=embedded,
                )
                self._send_bytes(html_doc.encode("utf-8"), "text/html; charset=utf-8")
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
                    "elements": len(payload.get("elements") or []),
                    "clash_checked": bool((payload.get("clash_status") or {}).get("checked")),
                    "etag": etag,
                })
                return

            self._send_json({"ok": False, "error": {"code": "NOT_FOUND", "message": "Not found"}}, status=HTTPStatus.NOT_FOUND)

        def _reject_mutation(self) -> None:
            self._send_json(
                {"ok": False, "error": {"code": "READ_ONLY", "message": "bimpipe-view is strictly read-only (GET only)."}},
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
        prog="bimpipe-view",
        description="Interactive WebGL 3D viewer and offline HTML exporter for bimpipe Scene/BIM IR v0.1/v0.2.",
    )
    ap.add_argument("input", help="Path to Scene/BIM IR JSON file, or '-' to read from stdin")
    ap.add_argument("--compare", default=None, help="Optional baseline IR JSON file for 3D visual diff")
    ap.add_argument(
        "--clash",
        action="store_true",
        help="Run bimpipe clash automatically at startup against the input IR (and --base if supplied)",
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
    if not args.out and not is_loopback_host(bind_host) and not args.allow_lan:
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
        ir_doc = _read_ir_json(args.input)
        compare_doc = _read_ir_json(args.compare) if args.compare else None
        base_doc = _read_ir_json(args.base) if args.base else None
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
