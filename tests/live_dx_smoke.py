"""Live E2E smoke test for ARC-33: Agent Skill (SKILL.md) and Thin MCP Facade (bimmux-mcp).

Verifies live against Revit:
  1. SKILL.md structure & key workflow sections.
  2. Thin MCP Facade (`bimmux-mcp`): stdio JSON-RPC 2.0 `initialize`, `tools/list` (4 tools),
     `bimmux_status`, `bimmux_sync(mode=plan)`, and `bimmux_export(action=list)`.

Usage:
  python tests/live_dx_smoke.py --revit-target 2024 --doc bimmux_e2e_test
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]


def main() -> int:
    ap = argparse.ArgumentParser(description="Live E2E test for ARC-33 DX (SKILL.md, bimmux-mcp).")
    ap.add_argument("--revit-target", default="2024")
    ap.add_argument("--doc", default="bimmux_e2e_test")
    args = ap.parse_args()

    target = args.revit_target
    doc = args.doc
    passed = 0
    total = 2

    # ------------------------------------------------------------------
    # 1. Agent Skill SKILL.md
    # ------------------------------------------------------------------
    print("[1/2] Checking Agent Skill SKILL.md...")
    skill_md = REPO_ROOT / "skill" / "SKILL.md"
    text = skill_md.read_text(encoding="utf-8")
    assert text.startswith("---\nname: bimmux\n"), "SKILL.md missing valid frontmatter"
    for token in ("bimmux targets", "bimmux audit", "bimmux cockpit", "bimmux render", "bimmux logs", "export --list"):
        assert token in text, f"SKILL.md missing section for '{token}'"
    print(f"      PASS: SKILL.md verified ({len(text)} chars)")
    passed += 1

    with tempfile.TemporaryDirectory(prefix="bimmux_arc33_") as tmp:
        work = Path(tmp)
        saved_params = work / "params.saved.json"
        saved_params.write_text(
            json.dumps(
                {
                    "span_x": 9500,
                    "span_y": 6500,
                    "height": 3800,
                    "canopy_wave": 600,
                    "col_inset": 450,
                    "offset_x": 28000,
                    "offset_y": 22000,
                    "level": "Level 1",
                }
            ),
            encoding="utf-8",
        )
        gen_path = REPO_ROOT / "ui" / "examples" / "pavilion_gen.py"

        # ------------------------------------------------------------------
        # 2. Thin MCP Facade (`bimmux-mcp`) stdio JSON-RPC 2.0 E2E
        # ------------------------------------------------------------------
        print("[2/2] Testing Thin MCP Facade (`bimmux-mcp`) stdio JSON-RPC 2.0...")
        mcp_exe = shutil.which("bimmux-mcp") or "bimmux-mcp"
        mcp_reqs = [
            {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}},
            {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}},
            {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "bimmux_status", "arguments": {"error_tail": 3}}},
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "bimmux_sync",
                    "arguments": {
                        "mode": "plan",
                        "producer_cmd": f'python "{gen_path}" --params "{saved_params}"',
                        "target": target,
                        "doc": doc,
                        "fallback_types": True,
                        "prune": False,
                    },
                },
            },
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "bimmux_export", "arguments": {"action": "list", "target": target, "doc": doc}},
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
        assert mcp_proc.returncode == 0, f"bimmux-mcp exited {mcp_proc.returncode}: {mcp_proc.stderr}"
        resps = [json.loads(line) for line in mcp_proc.stdout.strip().splitlines() if line.strip()]
        assert len(resps) == 5, f"Expected 5 MCP responses, got {len(resps)}"

        tool_names = [t["name"] for t in resps[1]["result"]["tools"]]
        assert tool_names == ["bimmux_status", "bimmux_sync", "bimmux_inspect", "bimmux_export"], tool_names

        st_payload = json.loads(resps[2]["result"]["content"][0]["text"])
        assert st_payload["ok"] is True and st_payload["doctor"]["live_daemons"] >= 1

        sync_payload = json.loads(resps[3]["result"]["content"][0]["text"])
        assert sync_payload["exit_code"] == 0

        exp_payload = json.loads(resps[4]["result"]["content"][0]["text"])
        assert exp_payload["exit_code"] == 0 and exp_payload["response"]["ok"] is True

        print("      PASS: bimmux-mcp 4 tools verified (status, sync plan, export catalog)")
        passed += 1

    print(f"\nALL {passed}/{total} ARC-33 AGENT DX / MCP CHECKS PASSED!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
