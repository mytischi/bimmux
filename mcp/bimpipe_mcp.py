"""bimpipe-mcp: Ultra-thin, zero-dependency stdio MCP facade over the bimpipe UNIX CLI.

Exposes only 4 compact tools without ever pushing raw geometry arrays through LLM context:
  1. bimpipe_status  — doctor + live targets + recent error logs in one call
  2. bimpipe_sync    — plan or apply an on-disk IR file or producer CLI command to Revit
  3. bimpipe_inspect — run bimpipe-audit / bimpipe-inspect (6-view SoM PNG) or Revit `bimpipe capture`
  4. bimpipe_export  — ProSheets-class batch PDF/DWG/PNG/CSV/IFC/NWC export (list/plan/run)

Protocol: MCP stdio JSON-RPC 2.0 (newline-delimited JSON per MCP 2024-11-05 / 2025-03-26).
"""

from __future__ import annotations

import json
import shlex
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

_FORBIDDEN_SHELL_PATTERNS: tuple[str, ...] = (
    "&&",
    "||",
    ";",
    "|",
    ">",
    "<",
    "`",
    "$(",
    "\n",
    "\r",
    "\x00",
)

SERVER_INFO = {"name": "bimpipe-mcp", "version": "0.1.0"}
PROTOCOL_VERSION = "2024-11-05"

TOOLS: list[dict[str, Any]] = [
    {
        "name": "bimpipe_status",
        "description": "Inspect live Revit targets, bimpipe doctor diagnostics, read-only guards, and recent audit error logs in one compact call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "error_tail": {"type": "integer", "default": 5, "description": "Number of recent error log entries to include."},
            },
        },
    },
    {
        "name": "bimpipe_sync",
        "description": "Run `bimpipe plan` or `bimpipe apply` against Revit using an on-disk Scene/BIM IR file OR a direct producer CLI command (keeps raw geometry out-of-band).",
        "inputSchema": {
            "type": "object",
            "required": ["mode"],
            "properties": {
                "mode": {"type": "string", "enum": ["plan", "apply"]},
                "ir_path": {"type": "string", "description": "Path to an existing Scene/BIM IR v0.1 JSON file on disk."},
                "producer_cmd": {"type": "string", "description": "Direct producer CLI command emitting Scene/BIM IR JSON on stdout (no shell operators; e.g. `python gen.py` or `bimpipe-rhino read a.3dm`)."},
                "target": {"type": "string", "description": "Revit target selector (e.g. '2024', '2026', 'pid:12345')."},
                "doc": {"type": "string", "description": "Required active Revit document substring/wildcard (--doc safety guard)."},
                "prune": {"type": "boolean", "default": False},
                "fallback_types": {"type": "boolean", "default": False},
                "colors": {"type": "boolean", "default": False},
            },
        },
    },
    {
        "name": "bimpipe_inspect",
        "description": "Self-verify 3D geometry via `bimpipe-audit`, 6-view Set-of-Mark `bimpipe-inspect`, or native Revit `bimpipe capture` PNG.",
        "inputSchema": {
            "type": "object",
            "required": ["mode"],
            "properties": {
                "mode": {"type": "string", "enum": ["audit", "inspect_6view", "revit_capture"]},
                "ir_path": {"type": "string", "description": "Scene/BIM IR file path (required for audit / inspect_6view)."},
                "prev_ir_path": {"type": "string", "description": "Optional previous IR file path for geometric/visual diff."},
                "out_png": {"type": "string", "description": "Output PNG file path (for inspect_6view or revit_capture)."},
                "target": {"type": "string", "description": "Revit target (for revit_capture)."},
                "doc": {"type": "string", "description": "Required Revit --doc (for revit_capture)."},
                "view": {"type": "string", "default": "iso3d", "description": "Revit capture view preset (iso3d, top, front, active, named)."},
                "sync_keys": {"type": "array", "items": {"type": "string"}, "description": "Optional sync_keys to frame with SectionBox."},
            },
        },
    },
    {
        "name": "bimpipe_export",
        "description": "ProSheets-class read-only-safe batch documentation export from Revit (PDF, DWG, PNG, CSV, IFC, NWC, ZIP).",
        "inputSchema": {
            "type": "object",
            "required": ["action"],
            "properties": {
                "action": {"type": "string", "enum": ["list", "plan", "run"]},
                "target": {"type": "string"},
                "doc": {"type": "string"},
                "profile_path": {"type": "string", "description": "Optional YAML/JSON export profile path."},
                "out_dir": {"type": "string", "description": "Output directory (required for plan/run unless set in profile)."},
                "formats": {"type": "string", "description": "Comma-separated formats: pdf,dwg,png,csv,ifc,nwc."},
                "kind": {"type": "string", "enum": ["sheets", "views", "schedules", "all"]},
                "combine": {"type": "boolean", "default": False},
                "zip": {"type": "boolean", "default": False},
            },
        },
    },
]


def _strip_outer_quotes(token: str) -> str:
    if len(token) >= 2 and token[0] == token[-1] and token[0] in ('"', "'"):
        return token[1:-1]
    if token.startswith("-") and "=" in token:
        flag, val = token.split("=", 1)
        if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
            return f"{flag}={val[1:-1]}"
    return token


def _parse_safe_producer_cmd(prod_cmd: Any) -> tuple[list[str] | None, dict[str, Any] | None]:
    if not isinstance(prod_cmd, str) or not prod_cmd.strip():
        return None, {
            "ok": False,
            "error": {"code": "UNSAFE_PRODUCER_CMD", "message": "producer_cmd must be a non-empty command string."},
        }

    for pattern in _FORBIDDEN_SHELL_PATTERNS:
        if pattern in prod_cmd:
            return None, {
                "ok": False,
                "error": {
                    "code": "UNSAFE_PRODUCER_CMD",
                    "message": f"Shell operator or metacharacter {pattern!r} is forbidden in producer_cmd; pass a single direct executable and arguments.",
                },
            }

    try:
        raw_tokens = shlex.split(prod_cmd, posix=False)
    except ValueError as exc:
        return None, {
            "ok": False,
            "error": {"code": "UNSAFE_PRODUCER_CMD", "message": f"Failed to parse producer_cmd: {exc}"},
        }

    argv = [_strip_outer_quotes(tok) for tok in raw_tokens]
    if not argv or not argv[0]:
        return None, {
            "ok": False,
            "error": {"code": "UNSAFE_PRODUCER_CMD", "message": "producer_cmd parsed to an empty command."},
        }

    if any(tok == "&" for tok in argv):
        return None, {
            "ok": False,
            "error": {
                "code": "UNSAFE_PRODUCER_CMD",
                "message": "Shell operator '&' is forbidden in producer_cmd; pass a single direct executable and arguments.",
            },
        }

    resolved_exe = shutil.which(argv[0])
    if resolved_exe:
        argv[0] = resolved_exe
    elif not Path(argv[0]).is_file():
        return None, {
            "ok": False,
            "error": {
                "code": "PRODUCER_NOT_FOUND",
                "message": f"Producer executable not found on PATH: {argv[0]!r}",
            },
        }

    return argv, None


def _run_cli(cmd: list[str], stdin_text: str | None = None, timeout: int = 120) -> tuple[int, Any, str]:
    resolved = [shutil.which(cmd[0]) or cmd[0], *cmd[1:]]
    proc = subprocess.run(
        resolved,
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=timeout,
    )
    raw = proc.stdout.strip()
    try:
        parsed = json.loads(raw) if raw else {}
    except json.JSONDecodeError:
        parsed = {"raw_stdout": raw[:2000]}
    return proc.returncode, parsed, proc.stderr.strip()


def handle_tool(name: str, args: dict[str, Any]) -> dict[str, Any]:
    if name == "bimpipe_status":
        tail = int(args.get("error_tail", 5))
        rc_d, doc_res, _ = _run_cli(["bimpipe", "--json", "doctor"])
        _, logs_res, _ = _run_cli(["bimpipe", "--json", "logs", "--errors", "--tail", str(tail)])
        return {"ok": rc_d == 0, "doctor": doc_res, "recent_errors": logs_res.get("entries", [])}

    if name == "bimpipe_sync":
        mode = str(args["mode"])
        ir_path = args.get("ir_path")
        prod_cmd = args.get("producer_cmd")
        stdin_ir: str | None = None
        if prod_cmd:
            argv, parse_err = _parse_safe_producer_cmd(prod_cmd)
            if parse_err is not None or argv is None:
                return parse_err or {"ok": False, "error": {"code": "UNSAFE_PRODUCER_CMD", "message": "Invalid producer_cmd."}}
            p = subprocess.run(
                argv,
                shell=False,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=90,
            )
            if p.returncode != 0:
                return {"ok": False, "error": {"code": "PRODUCER_FAILED", "message": p.stderr.strip() or p.stdout.strip()}}
            stdin_ir = p.stdout
            input_arg = "-"
        elif ir_path:
            input_arg = str(ir_path)
        else:
            return {"ok": False, "error": {"code": "INVALID_PARAMS", "message": "Pass either ir_path or producer_cmd."}}

        cmd = ["bimpipe", "--json"]
        if args.get("target"):
            cmd.extend(["--target", str(args["target"])])
        if args.get("doc"):
            cmd.extend(["--doc", str(args["doc"])])
        cmd.extend([mode, input_arg])
        if args.get("prune"):
            cmd.append("--prune")
        if args.get("fallback_types"):
            cmd.append("--fallback-types")
        if mode == "apply" and args.get("colors"):
            cmd.append("--colors")
        rc, res, err = _run_cli(cmd, stdin_text=stdin_ir)
        out: dict[str, Any] = {"exit_code": rc, "response": res}
        if rc == 5:
            out["partial_apply"] = True
        if err:
            out["stderr"] = err
        return out

    if name == "bimpipe_inspect":
        mode = str(args["mode"])
        if mode == "revit_capture":
            out_png = str(args.get("out_png") or (Path(tempfile.gettempdir()) / "bimpipe_mcp_capture.png"))
            cmd = ["bimpipe", "--json"]
            if args.get("target"):
                cmd.extend(["--target", str(args["target"])])
            if args.get("doc"):
                cmd.extend(["--doc", str(args["doc"])])
            cmd.extend(["capture", "--out", out_png, "--view", str(args.get("view") or "iso3d")])
            if args.get("sync_keys"):
                cmd.extend(["--sync-keys", ",".join(str(k) for k in args["sync_keys"])])
            rc, res, err = _run_cli(cmd)
            return {"exit_code": rc, "out_png": out_png, "response": res, "stderr": err}

        ir_path = args.get("ir_path")
        if not ir_path:
            return {"ok": False, "error": {"code": "INVALID_PARAMS", "message": "ir_path is required for audit/inspect_6view."}}

        if mode == "audit":
            with tempfile.TemporaryDirectory(prefix="bimpipe_mcp_aud_") as tmp:
                rep = Path(tmp) / "audit.json"
                cmd = ["bimpipe-audit", str(ir_path), "--report", str(rep)]
                if args.get("prev_ir_path"):
                    cmd.extend(["--prev", str(args["prev_ir_path"])])
                rc, _, err = _run_cli(cmd)
                report = json.loads(rep.read_text(encoding="utf-8")) if rep.exists() else {"stderr": err}
                return {"exit_code": rc, "audit": report}

        # inspect_6view
        out_png = str(args.get("out_png") or (Path(tempfile.gettempdir()) / "bimpipe_mcp_6view.png"))
        manifest = str(Path(out_png).with_suffix(".json"))
        cmd = ["bimpipe-inspect", str(ir_path), "--out", out_png, "--manifest", manifest]
        if args.get("prev_ir_path"):
            cmd.extend(["--diff", str(args["prev_ir_path"])])
        rc, _, err = _run_cli(cmd)
        man = json.loads(Path(manifest).read_text(encoding="utf-8")) if Path(manifest).exists() else {}
        return {"exit_code": rc, "out_png": out_png, "manifest_path": manifest, "summary": man.get("summary"), "stderr": err}

    if name == "bimpipe_export":
        action = str(args["action"])
        cmd = ["bimpipe", "--json"]
        if args.get("target"):
            cmd.extend(["--target", str(args["target"])])
        if args.get("doc"):
            cmd.extend(["--doc", str(args["doc"])])
        cmd.append("export")
        if action == "list":
            cmd.append("--list")
        else:
            if action == "plan":
                cmd.append("--plan")
            if args.get("profile_path"):
                cmd.extend(["--profile", str(args["profile_path"])])
            if args.get("out_dir"):
                cmd.extend(["--out", str(args["out_dir"])])
            if args.get("formats"):
                cmd.extend(["--formats", str(args["formats"])])
            if args.get("kind"):
                cmd.extend(["--kind", str(args["kind"])])
            if args.get("combine"):
                cmd.append("--combine")
            if args.get("zip"):
                cmd.append("--zip")
        rc, res, err = _run_cli(cmd, timeout=300)
        return {"exit_code": rc, "response": res, "stderr": err} if err else {"exit_code": rc, "response": res}

    return {"ok": False, "error": {"code": "UNKNOWN_TOOL", "message": f"Unknown tool '{name}'"}}


def dispatch(req: dict[str, Any]) -> dict[str, Any] | None:
    req_id = req.get("id")
    method = req.get("method", "")
    params = req.get("params") or {}

    if method == "notifications/initialized":
        return None
    if method == "initialize":
        return {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {}},
                "serverInfo": SERVER_INFO,
            },
        }
    if method == "ping":
        return {"jsonrpc": "2.0", "id": req_id, "result": {}}
    if method == "tools/list":
        return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": TOOLS}}
    if method == "tools/call":
        tool_name = str(params.get("name") or "")
        tool_args = params.get("arguments") or {}
        try:
            payload = handle_tool(tool_name, tool_args)
            # Exit code 5 = partial apply (per schema/unix-contract.md): intentionally kept
            # non-fatal (isError=False) with partial_apply=True so callers inspect per-element
            # failures in response.result.results[] instead of blindly retrying applied mutations.
            is_err = bool(payload.get("ok") is False or (payload.get("exit_code", 0) not in (0, 5)))
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps(payload, ensure_ascii=False)}],
                    "isError": is_err,
                },
            }
        except Exception as ex:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "content": [{"type": "text", "text": json.dumps({"ok": False, "error": str(ex)})}],
                    "isError": True,
                },
            }
    if req_id is None:
        return None
    return {
        "jsonrpc": "2.0",
        "id": req_id,
        "error": {"code": -32601, "message": f"Method not found: {method}"},
    }


def main() -> int:
    if hasattr(sys.stdin, "reconfigure"):
        sys.stdin.reconfigure(encoding="utf-8")
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")

    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError:
            continue
        resp = dispatch(req)
        if resp is not None:
            sys.stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
