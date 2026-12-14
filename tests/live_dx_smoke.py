"""Live E2E smoke test for ARC-33: Agent Skill, Ephemeral Micro-UI (bimpipe-ui), and Thin MCP Facade (bimpipe-mcp).

Verifies live against Revit 2024:
  1. SKILL.md structure & installed skill copy.
  2. Ephemeral Micro-UI (`bimpipe-ui`): GET /, GET /api/state, POST /api/preview (+ bimpipe-audit),
     POST /api/plan, POST /api/apply (live Revit 2024), POST /api/capture (base64 PNG), POST /api/save (`params.saved.json`).
  3. Thin MCP Facade (`bimpipe-mcp`): stdio JSON-RPC 2.0 `initialize`, `tools/list` (4 tools),
     `bimpipe_status`, `bimpipe_sync(mode=plan)` confirming 0 drift, and `bimpipe_export(action=list)`.

Usage:
  python tests/live_dx_smoke.py --revit-target 2024 --doc bimpipe_e2e_test
"""

from __future__ import annotations

import argparse
import base64
import json
import shutil
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]


def http_json(url: str, body: dict[str, Any] | None = None, timeout: int = 90) -> dict[str, Any]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(
        url,
        data=data,
        headers={"Content-Type": "application/json"} if data is not None else {},
        method="POST" if data is not None else "GET",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def main() -> int:
    ap = argparse.ArgumentParser(description="Live E2E test for ARC-33 DX (SKILL.md, bimpipe-ui, bimpipe-mcp).")
    ap.add_argument("--revit-target", default="2024")
    ap.add_argument("--doc", default="bimpipe_e2e_test")
    args = ap.parse_args()

    target = args.revit_target
    doc = args.doc
    passed = 0
    total = 3

    # ------------------------------------------------------------------
    # 1. Agent Skill SKILL.md
    # ------------------------------------------------------------------
    print("[1/3] Checking Agent Skill SKILL.md...")
    skill_md = REPO_ROOT / "skill" / "SKILL.md"
    text = skill_md.read_text(encoding="utf-8")
    assert text.startswith("---\nname: bimpipe\n"), "SKILL.md missing valid frontmatter"
    for token in ("bimpipe targets", "bimpipe-audit", "bimpipe-ui", "bimpipe logs", "export --list"):
        assert token in text, f"SKILL.md missing section for '{token}'"
    print(f"      PASS: SKILL.md verified ({len(text)} chars)")
    passed += 1

    with tempfile.TemporaryDirectory(prefix="bimpipe_arc33_") as tmp:
        work = Path(tmp)
        saved_params = work / "params.saved.json"
        schema_path = REPO_ROOT / "ui" / "examples" / "pavilion_params.schema.json"
        gen_path = REPO_ROOT / "ui" / "examples" / "pavilion_gen.py"
        producer_cmd = f'python "{gen_path}" --params {{params_file}}'

        # ------------------------------------------------------------------
        # 2. Ephemeral Micro-UI (`bimpipe-ui`) full live Revit 2024 flow
        # ------------------------------------------------------------------
        print("[2/3] Testing Ephemeral Micro-UI (`bimpipe-ui`) live HTTP + Revit 2024...")
        ui_exe = shutil.which("bimpipe-ui") or "bimpipe-ui"
        proc = subprocess.Popen(
            [
                ui_exe,
                "--schema", str(schema_path),
                "--cmd", producer_cmd,
                "--revit-target", target,
                "--doc", doc,
                "--apply-args", "--fallback-types --prune",
                "--out", str(saved_params),
                "--port", "0",
                "--audit",
                "--no-browser",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        try:
            assert proc.stdout is not None
            ready_line = proc.stdout.readline().strip()
            assert ready_line, "bimpipe-ui did not emit ready JSON line"
            ready = json.loads(ready_line)
            assert ready.get("ok") is True and ready.get("url"), f"Bad ready payload: {ready}"
            base = ready["url"].rstrip("/")

            # GET /
            with urllib.request.urlopen(base + "/", timeout=10) as r:
                html = r.read().decode("utf-8")
                assert r.status == 200 and "bimpipe ephemeral micro-ui" in html

            # GET /api/state
            st = http_json(base + "/api/state")
            assert st.get("ok") is True and len(st["schema"]["params"]) == 8

            # POST /api/preview (with tweaked sliders & audit)
            tweaked = {
                "span_x": 9500,
                "span_y": 6500,
                "height": 3800,
                "canopy_wave": 600,
                "col_inset": 450,
                "offset_x": 28000,
                "offset_y": 22000,
                "level": "Level 1",
            }
            prev = http_json(base + "/api/preview", {"params": tweaked})
            assert prev.get("ok") is True, f"preview failed: {prev}"
            assert prev["summary"]["elements"] == 11
            assert len(prev["geometry_lite"]["items"]) >= 9
            assert prev.get("audit") is not None, "Expected bimpipe-audit result in preview"

            # POST /api/plan
            pl = http_json(base + "/api/plan", {"params": tweaked})
            assert pl.get("ok") is True and pl["revit"]["ok"] is True, f"plan failed: {pl}"

            # POST /api/apply -> live Revit 2024
            ap_res = http_json(base + "/api/apply", {"params": tweaked})
            assert ap_res.get("ok") is True and ap_res["revit"]["result"]["summary"]["failed"] == 0, f"apply failed: {ap_res}"

            # POST /api/capture -> live Revit 3D PNG
            cap = http_json(base + "/api/capture", {"view": "iso3d", "width": 1000})
            assert cap.get("ok") is True and cap["data_url"].startswith("data:image/png;base64,"), f"capture failed: {cap}"
            png_bytes = base64.b64decode(cap["data_url"].split(",", 1)[1])
            assert png_bytes[:8] == b"\x89PNG\r\n\x1a\n" and len(png_bytes) > 5000

            # POST /api/save -> Git-ready params.saved.json
            sv = http_json(base + "/api/save", {"params": tweaked})
            assert sv.get("ok") is True and saved_params.exists()
            saved_data = json.loads(saved_params.read_text(encoding="utf-8"))
            assert saved_data["span_x"] == 9500 and saved_data["canopy_wave"] == 600

            print(
                f"      PASS: Micro-UI at {base} — preview ({prev['latency_ms']} ms) + audit + "
                f"live Revit plan/apply + capture ({len(png_bytes)} B PNG) + save params.json"
            )
            passed += 1
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()

        # ------------------------------------------------------------------
        # 3. Thin MCP Facade (`bimpipe-mcp`) stdio JSON-RPC 2.0 E2E
        # ------------------------------------------------------------------
        print("[3/3] Testing Thin MCP Facade (`bimpipe-mcp`) stdio JSON-RPC 2.0...")
        mcp_exe = shutil.which("bimpipe-mcp") or "bimpipe-mcp"
        mcp_reqs = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "bimpipe_status", "arguments": {"error_tail": 3}}},
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "bimpipe_sync",
                    "arguments": {
                        "mode": "plan",
                        "producer_cmd": f'python "{gen_path}" --params "{saved_params}"',
                        "target": target,
                        "doc": doc,
                        "fallback_types": True,
                        "prune": True,
                    },
                },
            },
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "bimpipe_export", "arguments": {"action": "list", "target": target, "doc": doc}},
            },
        ]
        stdin_blob = "\n".join(json.dumps(r) for r in mcp_reqs) + "\n"
        mcp_proc = subprocess.run(
            [mcp_exe],
            input=stdin_blob,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=90,
        )
        assert mcp_proc.returncode == 0, f"bimpipe-mcp exited {mcp_proc.returncode}: {mcp_proc.stderr}"
        resps = [json.loads(line) for line in mcp_proc.stdout.strip().splitlines() if line.strip()]
        assert len(resps) == 5, f"Expected 5 MCP responses, got {len(resps)}"

        tool_names = [t["name"] for t in resps[1]["result"]["tools"]]
        assert tool_names == ["bimpipe_status", "bimpipe_sync", "bimpipe_inspect", "bimpipe_export"], tool_names

        st_payload = json.loads(resps[2]["result"]["content"][0]["text"])
        assert st_payload["ok"] is True and st_payload["doctor"]["live_daemons"] >= 1

        sync_payload = json.loads(resps[3]["result"]["content"][0]["text"])
        assert sync_payload["exit_code"] == 0
        p_sum = sync_payload["response"]["result"]["summary"]
        assert p_sum["create"] == 0 and p_sum["update"] == 0 and p_sum["delete"] == 0, f"Expected 0 drift: {p_sum}"

        exp_payload = json.loads(resps[4]["result"]["content"][0]["text"])
        assert exp_payload["exit_code"] == 0 and exp_payload["response"]["ok"] is True

        print(f"      PASS: bimpipe-mcp 4 tools verified (status, 0-drift sync plan, export catalog)")
        passed += 1

    print(f"\nALL {passed}/{total} ARC-33 AGENT DX / MICRO-UI / MCP CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
