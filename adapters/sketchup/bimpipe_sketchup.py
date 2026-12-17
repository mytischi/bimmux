"""bimpipe-sketchup: Headless (.skp via SketchUpAPI.dll) & Live SketchUp 2021-2026 UNIX adapter.

Subcommands:
  bimpipe-sketchup status
  bimpipe-sketchup inspect <model.skp>
  bimpipe-sketchup read <model.skp> [--map mapping.yaml] [--level "Level 1"] [--tag FILTER] [--out out.ir.json]
  bimpipe-sketchup write [in.ir.json|-] --out <context.skp>
  bimpipe-sketchup up [--file model.skp] [--timeout 60]
  bimpipe-sketchup live status [--pid PID]
  bimpipe-sketchup live pull [--pid PID] [--map mapping.yaml] [--level "Level 1"] [--tag FILTER] [--out out.ir.json]
  bimpipe-sketchup live push [in.ir.json|-] [--pid PID] [--prune] [--zoom]
  bimpipe-sketchup live capture --out <shot.png> [--pid PID] [--width 1400] [--height 900] [--iso]
  bimpipe-sketchup live exec "<ruby_code>" [--pid PID]

UNIX contract:
  - stdout receives ONLY valid JSON (Scene/BIM IR for read/pull, status/result JSON for other commands).
  - Diagnostics go to stderr.
"""

from __future__ import annotations

import argparse
import base64
import ctypes
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path
from typing import Any

# Ensure sibling skp_capi is importable regardless of cwd
_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from skp_capi import (  # noqa: E402
    SketchUpCApi,
    discover_sketchup_installs,
    element_to_mesh_mm,
    infer_category,
    inspect_skp,
    read_skp,
    resolve_element_color,
    resolve_sdk_dll,
    write_skp,
)


def _emit_json(obj: Any, out: str | None = None, pretty: bool = False) -> None:
    text = json.dumps(obj, ensure_ascii=False, indent=2 if (pretty or out) else None)
    if out and out != "-":
        p = Path(out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text + "\n", encoding="utf-8")
    else:
        if hasattr(sys.stdout, "reconfigure"):
            sys.stdout.reconfigure(encoding="utf-8")
        sys.stdout.write(text + "\n")
        sys.stdout.flush()


def _error_json(code: str, message: str, hint: str = "", retryable: bool = False, exit_code: int = 1) -> int:
    _emit_json({
        "ok": False,
        "exit_code": exit_code,
        "error": {
            "code": code,
            "message": message,
            "hint": hint,
            "retryable": retryable,
        },
    })
    return exit_code


def _load_mapping(path: str | None) -> dict[str, Any] | None:
    if not path:
        return None
    p = Path(path)
    raw = p.read_text(encoding="utf-8")
    if p.suffix.lower() in (".yaml", ".yml"):
        try:
            import yaml  # type: ignore
            return yaml.safe_load(raw) or {}
        except ImportError as exc:
            raise RuntimeError("PyYAML is required to load .yaml mapping files (pip install pyyaml).") from exc
    return json.loads(raw)


def _load_ir(path: str | None) -> dict[str, Any]:
    if not path or path == "-":
        raw = sys.stdin.read()
    else:
        raw = Path(path).read_text(encoding="utf-8-sig")
    if not raw.strip():
        raise ValueError("Empty Scene/BIM IR input.")
    return json.loads(raw)


# ---------------------------------------------------------------------------
# Live SketchUp Bridge Discovery & TCP JSON-RPC Client
# ---------------------------------------------------------------------------


def _discovery_dir() -> Path:
    local = os.environ.get("LOCALAPPDATA") or tempfile.gettempdir()
    return Path(local) / "bimpipe" / "sketchup"


def _pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    if os.name == "nt":
        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        k32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
        k32.OpenProcess.restype = ctypes.c_void_p
        k32.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
        k32.GetExitCodeProcess.restype = ctypes.c_int
        k32.CloseHandle.argtypes = [ctypes.c_void_p]
        k32.CloseHandle.restype = ctypes.c_int
        PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        handle = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, int(pid))
        if not handle:
            # Error 5 (ACCESS_DENIED) still means the process exists
            return ctypes.get_last_error() == 5
        try:
            exit_code = ctypes.c_uint32()
            ok = k32.GetExitCodeProcess(handle, ctypes.byref(exit_code))
            return bool(ok and exit_code.value == 259)  # STILL_ACTIVE
        finally:
            k32.CloseHandle(handle)
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def _rpc_call(
    port: int,
    method: str,
    params: dict[str, Any] | None = None,
    timeout: float = 30.0,
    token: str | None = None,
) -> dict[str, Any]:
    req_id = f"su-{os.getpid()}-{int(time.time() * 1000)}"
    req_obj: dict[str, Any] = {"id": req_id, "method": method, "params": params or {}}
    if token:
        req_obj["token"] = token
    payload = json.dumps(req_obj, ensure_ascii=False) + "\n"
    with socket.create_connection(("127.0.0.1", int(port)), timeout=timeout) as sock:
        sock.settimeout(timeout)
        sock.sendall(payload.encode("utf-8"))
        chunks: list[bytes] = []
        while True:
            data = sock.recv(65536)
            if not data:
                break
            chunks.append(data)
            if b"\n" in data:
                break
    raw = b"".join(chunks).decode("utf-8", errors="replace").strip()
    if not raw:
        raise RuntimeError(f"Empty response from SketchUp bridge on port {port}")
    first_line = raw.splitlines()[0]
    return json.loads(first_line)


def discover_live_instances(include_token: bool = False) -> list[dict[str, Any]]:
    ddir = _discovery_dir()
    if not ddir.exists():
        return []
    live: list[dict[str, Any]] = []
    for f in sorted(ddir.glob("*.json")):
        try:
            meta = json.loads(f.read_text(encoding="utf-8-sig"))
        except Exception:
            continue
        pid = int(meta.get("pid") or 0)
        port = int(meta.get("port") or 0)
        if port <= 0:
            continue
        raw_token = meta.get("token")
        token = str(raw_token) if raw_token else None
        t0 = time.perf_counter()
        try:
            pong = _rpc_call(port, "ping", {}, timeout=6.0, token=token)
            ping_ms = round((time.perf_counter() - t0) * 1000.0, 2)
            if pong.get("ok"):
                res = pong.get("result") or {}
                entry: dict[str, Any] = {
                    "alive": True,
                    "pid": int(res.get("pid") or pid),
                    "port": port,
                    "ping_ms": ping_ms,
                    "sketchup_version": res.get("sketchup_version") or meta.get("sketchup_version", ""),
                    "active_model": res.get("active_model") or meta.get("active_model", ""),
                    "model_path": res.get("model_path") or meta.get("model_path", ""),
                }
                if include_token and token:
                    entry["token"] = token
                live.append(entry)
                continue
        except Exception:
            pass
        if not _pid_alive(pid):
            try:
                f.unlink(missing_ok=True)
            except Exception:
                pass
    return live


def _select_live_target(pid: int | None) -> dict[str, Any]:
    live = discover_live_instances(include_token=True)
    if not live:
        raise ConnectionError(
            "No live SketchUp bimpipe_bridge instances found. Launch SketchUp via 'bimpipe-sketchup up' "
            "or install the bridge via adapters/sketchup/install.ps1 and restart SketchUp."
        )
    if pid is not None:
        for item in live:
            if item["pid"] == pid:
                return item
        raise ConnectionError(f"SketchUp PID {pid} not found among live bridges: {[x['pid'] for x in live]}")
    if len(live) > 1:
        raise ValueError(
            f"Multiple SketchUp instances running ({[x['pid'] for x in live]}); pass --pid <PID>."
        )
    return live[0]


def _bridge_plugin_status() -> list[dict[str, Any]]:
    appdata = Path(os.environ.get("APPDATA") or "")
    out: list[dict[str, Any]] = []
    su_root = appdata / "SketchUp"
    if not su_root.exists():
        return out
    for ver_dir in sorted(su_root.glob("SketchUp *"), reverse=True):
        plugins = ver_dir / "SketchUp" / "Plugins"
        if plugins.exists():
            loader = plugins / "bimpipe_bridge.rb"
            main_rb = plugins / "bimpipe_bridge" / "main.rb"
            out.append({
                "version_dir": ver_dir.name,
                "plugins_dir": str(plugins),
                "installed": loader.exists() and main_rb.exists(),
            })
    return out


# ---------------------------------------------------------------------------
# Subcommand Handlers
# ---------------------------------------------------------------------------


def cmd_status(args: argparse.Namespace) -> int:
    installs = discover_sketchup_installs()
    sdk_ver = None
    sdk_path = None
    try:
        p = resolve_sdk_dll(args.sdk_dll)
        sdk_path = str(p)
        with SketchUpCApi(p) as api:
            sdk_ver = api.api_version()
    except Exception:
        pass
    live = discover_live_instances()
    plugins = _bridge_plugin_status()
    _emit_json({
        "ok": bool(installs or sdk_path),
        "sdk_dll": sdk_path,
        "sdk_api_version": sdk_ver,
        "installs": installs,
        "bridge_plugins": plugins,
        "live_instances": live,
    })
    return 0 if (installs or sdk_path) else 3


def cmd_inspect(args: argparse.Namespace) -> int:
    try:
        res = inspect_skp(Path(args.file), sdk_dll=Path(args.sdk_dll) if args.sdk_dll else None)
        _emit_json(res, out=args.out, pretty=True)
        return 0
    except Exception as exc:
        return _error_json("SKP_INSPECT_ERROR", str(exc), "Verify the .skp file path and SketchUpAPI.dll.")


def cmd_read(args: argparse.Namespace) -> int:
    try:
        mapping = _load_mapping(args.map)
        ir_doc = read_skp(
            Path(args.file),
            mapping=mapping,
            default_level=args.level,
            tag_filter=args.tag,
            source_id=args.source_id,
            sdk_dll=Path(args.sdk_dll) if args.sdk_dll else None,
        )
        _emit_json(ir_doc, out=args.out)
        return 0
    except Exception as exc:
        return _error_json("SKP_READ_ERROR", str(exc), "Verify the .skp file and --map YAML syntax.")


def cmd_write(args: argparse.Namespace) -> int:
    try:
        ir_doc = _load_ir(args.input)
        res = write_skp(ir_doc, Path(args.out), sdk_dll=Path(args.sdk_dll) if args.sdk_dll else None)
        _emit_json(res)
        return 0
    except Exception as exc:
        return _error_json("SKP_WRITE_ERROR", str(exc), "Check input Scene/BIM IR JSON and --out path.")


def cmd_up(args: argparse.Namespace) -> int:
    """Launch SketchUp visibly in the user's interactive desktop via Windows Task Scheduler."""
    existing = discover_live_instances(include_token=True)
    if existing and not args.allow_multiple:
        target = existing[0]
        if args.file:
            req_path = str(Path(args.file).resolve())
            cur_path = str(target.get("model_path") or "")
            if cur_path.lower() != req_path.lower():
                try:
                    _rpc_call(
                        target["port"],
                        "open_file",
                        {"path": req_path},
                        timeout=30.0,
                        token=target.get("token"),
                    )
                    refreshed = discover_live_instances()
                    target = next((x for x in refreshed if x["pid"] == target["pid"]), target)
                except Exception:
                    pass
        public_target = {k: v for k, v in target.items() if k != "token"}
        _emit_json({"ok": True, "status": "already_running", "target": public_target})
        return 0

    installs = discover_sketchup_installs()
    exe_path = args.sketchup_exe or next((x["exe"] for x in installs if x.get("exe")), "")
    if not exe_path or not Path(exe_path).exists():
        return _error_json(
            "SKETCHUP_NOT_FOUND",
            "No SketchUp.exe installation found.",
            "Install SketchUp 2021-2026 or pass --sketchup-exe <path>.",
            exit_code=3,
        )

    existing_pids = {x["pid"] for x in existing}
    task_name = f"BimpipeSketchUpLaunch_{uuid.uuid4().hex[:10]}"
    file_arg = str(Path(args.file).resolve()) if args.file else ""

    ps_script = """
$ErrorActionPreference = 'Stop'
$user = "$env:USERDOMAIN\\$env:USERNAME"
$taskName = $env:BIMPIPE_SU_TASK
$exe = $env:BIMPIPE_SU_EXE
$file = $env:BIMPIPE_SU_FILE
if (-not [string]::IsNullOrEmpty($file)) {
    $escaped = $file.Replace('"', '\\"')
    $action = New-ScheduledTaskAction -Execute $exe -Argument ('"' + $escaped + '"')
} else {
    $action = New-ScheduledTaskAction -Execute $exe
}
$principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0)
Register-ScheduledTask -TaskName $taskName -Action $action -Principal $principal -Settings $settings -Force | Out-Null
try {
    Start-ScheduledTask -TaskName $taskName
    Start-Sleep -Milliseconds 1200
} finally {
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue | Out-Null
}
"""
    encoded_ps = base64.b64encode(ps_script.encode("utf-16-le")).decode("ascii")
    child_env = os.environ.copy()
    child_env["BIMPIPE_SU_TASK"] = task_name
    child_env["BIMPIPE_SU_EXE"] = exe_path
    if file_arg:
        child_env["BIMPIPE_SU_FILE"] = file_arg
    else:
        child_env.pop("BIMPIPE_SU_FILE", None)

    proc = subprocess.run(
        ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-EncodedCommand", encoded_ps],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=child_env,
        timeout=30,
    )
    if proc.returncode != 0:
        return _error_json("SKETCHUP_LAUNCH_FAILED", proc.stderr.strip() or proc.stdout.strip(), exit_code=3)

    deadline = time.time() + float(args.timeout)
    while time.time() < deadline:
        live = discover_live_instances()
        for inst in live:
            if inst["pid"] not in existing_pids or args.file:
                _emit_json({"ok": True, "status": "started", "target": inst})
                return 0
        time.sleep(1.0)

    return _error_json(
        "SKETCHUP_BRIDGE_TIMEOUT",
        f"Timed out after {args.timeout}s waiting for SketchUp bimpipe_bridge to respond.",
        "Ensure bimpipe_bridge.rb is installed (adapters/sketchup/install.ps1) and dismiss any SketchUp Welcome/Template dialog.",
        retryable=True,
        exit_code=3,
    )


def _prepare_push_payload(ir_doc: dict[str, Any]) -> dict[str, Any]:
    """Pre-tessellate IR elements into triangle meshes + colors + attrs for fast Ruby fill_from_mesh."""
    scale = 1000.0 if str(ir_doc.get("units", "mm")).lower() == "m" else 1.0
    elements = ir_doc.get("elements") or []
    source_id = str((ir_doc.get("source") or {}).get("id", "bimpipe"))

    level_elevs: dict[str, float] = {}
    for el in elements:
        if str(el.get("kind", "")).lower() == "level":
            nm = str(el.get("name") or el.get("sync_key") or "")
            if nm and el.get("elevation") is not None:
                level_elevs[nm] = float(el["elevation"]) * scale

    items: list[dict[str, Any]] = []
    for el in elements:
        verts_mm, faces = element_to_mesh_mm(el, scale, level_elevs)
        if not verts_mm or not faces:
            continue
        sync_key = str(el.get("sync_key", f"el_{len(items)}"))
        kind = str(el.get("kind", "direct_shape"))
        tag_name = str(el.get("layer") or f"BIMPIPE::{kind.capitalize()}")
        rgb = list(resolve_element_color(el))
        revit_meta = el.get("revit") or {}
        items.append({
            "sync_key": sync_key,
            "name": str(el.get("name") or sync_key),
            "kind": kind,
            "category": str(el.get("category") or infer_category(tag_name, sync_key)),
            "level": str(el.get("level") or "Level 1"),
            "type_name": str(el.get("type_name") or ""),
            "tag": tag_name,
            "material": str(el.get("material") or f"bp_{kind}"),
            "color_rgb": rgb,
            "revit_unique_id": str(revit_meta.get("unique_id") or "") if isinstance(revit_meta, dict) else "",
            "parameters": el.get("parameters") or {},
            "vertices_mm": verts_mm,
            "faces": faces,
        })
    return {"source_id": source_id, "items": items}


def cmd_live_status(args: argparse.Namespace) -> int:
    live = discover_live_instances()
    if args.pid is not None:
        live = [x for x in live if x["pid"] == args.pid]
    _emit_json({"ok": len(live) > 0, "count": len(live), "instances": live})
    return 0 if live else 3


def cmd_live_pull(args: argparse.Namespace) -> int:
    try:
        target = _select_live_target(args.pid)
        mapping = _load_mapping(args.map)
        tmp_path = Path(tempfile.gettempdir()) / f"bimpipe_su_pull_{os.getpid()}_{uuid.uuid4().hex[:8]}.json"
        try:
            resp = _rpc_call(
                target["port"],
                "pull",
                {
                    "out_file": str(tmp_path),
                    "default_level": args.level,
                    "tag_filter": args.tag or "",
                    "source_id": args.source_id or "",
                },
                timeout=60.0,
                token=target.get("token"),
            )
            if not resp.get("ok"):
                err = resp.get("error") or {}
                return _error_json(err.get("code", "SKETCHUP_PULL_ERROR"), err.get("message", str(resp)), exit_code=4)
            ir_doc = json.loads(tmp_path.read_text(encoding="utf-8-sig"))
        finally:
            tmp_path.unlink(missing_ok=True)

        # Apply optional mapping.yaml overrides client-side so rules stay identical to headless read
        if mapping:
            from skp_capi import match_mapping_rule
            for el in ir_doc.get("elements") or []:
                rule = match_mapping_rule(mapping, str(el.get("layer", "")), str(el.get("name", "")))
                if rule:
                    if rule.get("category"):
                        el["category"] = rule["category"]
                    if rule.get("level"):
                        el["level"] = rule["level"]
                    if rule.get("type_name"):
                        el["type_name"] = rule["type_name"]
                    if isinstance(rule.get("parameters"), dict):
                        el.setdefault("parameters", {}).update(rule["parameters"])

        _emit_json(ir_doc, out=args.out)
        return 0
    except ConnectionError as exc:
        return _error_json("SKETCHUP_UNREACHABLE", str(exc), "Run 'bimpipe-sketchup up'.", retryable=True, exit_code=3)
    except Exception as exc:
        return _error_json("SKETCHUP_PULL_ERROR", str(exc), exit_code=4)


def cmd_live_push(args: argparse.Namespace) -> int:
    try:
        target = _select_live_target(args.pid)
        ir_doc = _load_ir(args.input)
        payload = _prepare_push_payload(ir_doc)
        tmp_path = Path(tempfile.gettempdir()) / f"bimpipe_su_push_{os.getpid()}_{uuid.uuid4().hex[:8]}.json"
        tmp_path.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
        try:
            resp = _rpc_call(
                target["port"],
                "push",
                {
                    "payload_file": str(tmp_path),
                    "prune": bool(args.prune),
                    "zoom_extents": bool(args.zoom),
                },
                timeout=90.0,
                token=target.get("token"),
            )
        finally:
            tmp_path.unlink(missing_ok=True)
        if not resp.get("ok"):
            err = resp.get("error") or {}
            return _error_json(err.get("code", "SKETCHUP_PUSH_ERROR"), err.get("message", str(resp)), exit_code=4)
        _emit_json({"ok": True, "pid": target["pid"], "result": resp.get("result")})
        return 0
    except ConnectionError as exc:
        return _error_json("SKETCHUP_UNREACHABLE", str(exc), "Run 'bimpipe-sketchup up'.", retryable=True, exit_code=3)
    except Exception as exc:
        return _error_json("SKETCHUP_PUSH_ERROR", str(exc), exit_code=4)


def cmd_live_capture(args: argparse.Namespace) -> int:
    try:
        target = _select_live_target(args.pid)
        out_path = Path(args.out).resolve()
        out_path.parent.mkdir(parents=True, exist_ok=True)
        resp = _rpc_call(
            target["port"],
            "capture",
            {
                "out_path": str(out_path),
                "width": int(args.width),
                "height": int(args.height),
                "iso": bool(args.iso),
            },
            timeout=30.0,
            token=target.get("token"),
        )
        if not resp.get("ok"):
            err = resp.get("error") or {}
            return _error_json(err.get("code", "SKETCHUP_CAPTURE_ERROR"), err.get("message", str(resp)), exit_code=4)
        _emit_json({"ok": True, "pid": target["pid"], "result": resp.get("result")})
        return 0
    except ConnectionError as exc:
        return _error_json("SKETCHUP_UNREACHABLE", str(exc), "Run 'bimpipe-sketchup up'.", retryable=True, exit_code=3)
    except Exception as exc:
        return _error_json("SKETCHUP_CAPTURE_ERROR", str(exc), exit_code=4)


def cmd_live_exec(args: argparse.Namespace) -> int:
    try:
        target = _select_live_target(args.pid)
        code = Path(args.file).read_text(encoding="utf-8-sig") if args.file else (args.code or "")
        if not code.strip():
            return _error_json("EMPTY_CODE", "Provide Ruby code or --file <script.rb>.", exit_code=2)
        resp = _rpc_call(target["port"], "exec", {"code": code}, timeout=60.0, token=target.get("token"))
        if not resp.get("ok"):
            err = resp.get("error") or {}
            return _error_json(err.get("code", "SKETCHUP_EXEC_ERROR"), err.get("message", str(resp)), exit_code=4)
        _emit_json({"ok": True, "pid": target["pid"], "result": resp.get("result")})
        return 0
    except ConnectionError as exc:
        return _error_json("SKETCHUP_UNREACHABLE", str(exc), "Run 'bimpipe-sketchup up'.", retryable=True, exit_code=3)
    except Exception as exc:
        return _error_json("SKETCHUP_EXEC_ERROR", str(exc), exit_code=4)


# ---------------------------------------------------------------------------
# Argument Parser
# ---------------------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="bimpipe-sketchup",
        description="Headless (.skp via SketchUpAPI.dll) & Live SketchUp 2021-2026 adapter for bimpipe.",
    )
    ap.add_argument("--sdk-dll", default=None, help="Explicit path to SketchUpAPI.dll")
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_st = sub.add_parser("status", help="Show SketchUp installs, C SDK version, bridge plugins, and live instances.")
    p_st.set_defaults(func=cmd_status)

    p_in = sub.add_parser("inspect", help="Headlessly inspect a .skp file (groups, components, tags, materials).")
    p_in.add_argument("file", help="Path to .skp file")
    p_in.add_argument("-o", "--out", default=None, help="Optional output JSON path")
    p_in.set_defaults(func=cmd_inspect)

    p_rd = sub.add_parser("read", help="Headlessly read a .skp file into Scene/BIM IR v0.1 JSON.")
    p_rd.add_argument("file", help="Path to .skp file")
    p_rd.add_argument("--map", default=None, help="Optional mapping.yaml / mapping.json")
    p_rd.add_argument("--level", default="Level 1", help="Default Revit level name (default: Level 1)")
    p_rd.add_argument("--tag", default=None, help="Optional tag/layer filter substring or wildcard")
    p_rd.add_argument("--source-id", default=None, help="Override Scene IR source.id")
    p_rd.add_argument("-o", "--out", default=None, help="Output IR JSON path (default: stdout)")
    p_rd.set_defaults(func=cmd_read)

    p_wr = sub.add_parser("write", help="Headlessly write Scene/BIM IR v0.1 (file or stdin) into a native .skp file.")
    p_wr.add_argument("input", nargs="?", default="-", help="Scene/BIM IR JSON file or '-' for stdin")
    p_wr.add_argument("-o", "--out", required=True, help="Output .skp file path")
    p_wr.set_defaults(func=cmd_write)

    p_up = sub.add_parser("up", help="Launch SketchUp interactively via Task Scheduler and wait for live bridge.")
    p_up.add_argument("--file", default=None, help="Optional .skp file to open")
    p_up.add_argument("--sketchup-exe", default=None, help="Explicit path to SketchUp.exe")
    p_up.add_argument("--timeout", type=int, default=60, help="Seconds to wait for bridge readiness (default: 60)")
    p_up.add_argument("--allow-multiple", action="store_true", help="Start a new instance even if one is running")
    p_up.set_defaults(func=cmd_up)

    p_live = sub.add_parser("live", help="Interact with a live running SketchUp session via bimpipe_bridge.rb.")
    lsub = p_live.add_subparsers(dest="live_cmd", required=True)

    p_ls = lsub.add_parser("status", help="List and ping live SketchUp bimpipe_bridge sessions.")
    p_ls.add_argument("--pid", type=int, default=None)
    p_ls.set_defaults(func=cmd_live_status)

    p_lp = lsub.add_parser("pull", help="Pull active SketchUp model into Scene/BIM IR v0.1.")
    p_lp.add_argument("--pid", type=int, default=None)
    p_lp.add_argument("--map", default=None)
    p_lp.add_argument("--level", default="Level 1")
    p_lp.add_argument("--tag", default=None)
    p_lp.add_argument("--source-id", default=None)
    p_lp.add_argument("-o", "--out", default=None)
    p_lp.set_defaults(func=cmd_live_pull)

    p_lpu = lsub.add_parser("push", help="Idempotently push Scene/BIM IR v0.1 into active SketchUp model.")
    p_lpu.add_argument("input", nargs="?", default="-", help="Scene/BIM IR JSON file or '-' for stdin")
    p_lpu.add_argument("--pid", type=int, default=None)
    p_lpu.add_argument("--prune", action="store_true", help="Delete stale groups matching source.id absent from IR")
    p_lpu.add_argument("--zoom", action="store_true", help="Zoom extents after push")
    p_lpu.set_defaults(func=cmd_live_push)

    p_lc = lsub.add_parser("capture", help="Capture viewport PNG screenshot from live SketchUp.")
    p_lc.add_argument("-o", "--out", required=True, help="Output PNG path")
    p_lc.add_argument("--pid", type=int, default=None)
    p_lc.add_argument("--width", type=int, default=1400)
    p_lc.add_argument("--height", type=int, default=900)
    p_lc.add_argument("--iso", action="store_true", help="Set isometric perspective camera framing all geometry")
    p_lc.set_defaults(func=cmd_live_capture)

    p_le = lsub.add_parser("exec", help="Execute a Ruby snippet in live SketchUp (wrapped in one Undo step).")
    p_le.add_argument("code", nargs="?", default=None, help="Ruby code string")
    p_le.add_argument("--file", default=None, help="Optional .rb script file")
    p_le.add_argument("--pid", type=int, default=None)
    p_le.set_defaults(func=cmd_live_exec)

    return ap


def main(argv: list[str] | None = None) -> int:
    ap = build_parser()
    args = ap.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
