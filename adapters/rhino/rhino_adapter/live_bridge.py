"""Crash-isolated Live Rhino 8/9 bridge via official rhinocode.exe CLI and HTTP fallback."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

from .ir_export import cmd_read
from .ir_import import cmd_write
from .paths import find_rhinocode_exe


def rhinocode_list_instances(exe: Path) -> list[dict[str, Any]]:
    proc = subprocess.run(
        [str(exe), "list"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=10,
    )
    if proc.returncode != 0:
        return []
    instances: list[dict[str, Any]] = []
    for line in proc.stdout.splitlines():
        s = line.strip()
        if not s or s.startswith("PID"):
            continue
        parts = s.split(None, 3)
        if len(parts) >= 2 and parts[0].isdigit():
            instances.append(
                {
                    "pid": int(parts[0]),
                    "id": parts[1],
                    "doc": parts[2] if len(parts) >= 3 else "",
                    "path": parts[3] if len(parts) >= 4 else "",
                }
            )
    return instances


def rhinocode_run_python(
    exe: Path,
    script_body: str,
    status_path: Path,
    rhino_id: str | None = None,
    timeout: float = 30.0,
) -> tuple[int, str, str, dict[str, Any] | None]:
    """Run a CPython 3 script inside live Rhino via rhinocode.exe and wait for atomic status_path."""
    tmp_py = (
        Path(tempfile.gettempdir())
        / f"bimpipe_rc_{os.getpid()}_{hashlib.sha1(script_body.encode()).hexdigest()[:8]}.py"
    )
    if status_path.exists():
        status_path.unlink()
    tmp_py.write_text("#! python3\n" + script_body, encoding="utf-8")
    try:
        cmd = [str(exe)]
        if rhino_id:
            cmd.extend(["-r", rhino_id])
        cmd.extend(["script", str(tmp_py)])
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
        )
        if proc.returncode != 0:
            return proc.returncode, proc.stdout, proc.stderr, None

        # rhinocode.exe dispatches asynchronously over Rhino's pipe; poll until script writes status_path
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if status_path.exists():
                try:
                    data = json.loads(status_path.read_text(encoding="utf-8"))
                    return 0, proc.stdout, proc.stderr, data
                except Exception:
                    pass
            time.sleep(0.05)
        return 0, proc.stdout, proc.stderr, None
    finally:
        try:
            tmp_py.unlink(missing_ok=True)
        except Exception:
            pass


def rhino_http_get(endpoint: str, path: str, timeout: float = 3.0) -> str:
    req = urllib.request.Request(f"{endpoint.rstrip('/')}{path}", method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def rhino_http_post_script(endpoint: str, script: str, timeout: float = 30.0) -> str:
    data = script.encode("utf-8")
    req = urllib.request.Request(
        f"{endpoint.rstrip('/')}/run-script",
        data=data,
        headers={"Content-Type": "text/plain; charset=utf-8"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return resp.read().decode("utf-8", errors="replace")


def resolve_live_transport(args: argparse.Namespace) -> tuple[str, Path | None, list[dict[str, Any]], str]:
    endpoint = args.endpoint or os.environ.get("BIMPIPE_RHINO_ENDPOINT") or "http://localhost:9000"
    transport = getattr(args, "transport", "auto") or "auto"
    rc_exe = find_rhinocode_exe()
    rc_instances = rhinocode_list_instances(rc_exe) if rc_exe else []

    if transport == "rhinocode":
        return "rhinocode", rc_exe, rc_instances, endpoint
    if transport == "http":
        return "http", rc_exe, rc_instances, endpoint

    # Auto mode: prefer official zero-click rhinocode.exe when an active Rhino 8/9 instance is discovered
    if rc_exe and rc_instances:
        return "rhinocode", rc_exe, rc_instances, endpoint
    return "http", rc_exe, rc_instances, endpoint


def pick_rhino_id(instances: list[dict[str, Any]], selector: str | None) -> str | None:
    if not instances:
        return None
    if not selector:
        return instances[0]["id"]
    for inst in instances:
        if selector == str(inst["pid"]) or selector == inst["id"] or selector.lower() in (inst.get("doc") or "").lower():
            return inst["id"]
    return selector


def cmd_live(args: argparse.Namespace) -> int:
    transport, rc_exe, rc_instances, endpoint = resolve_live_transport(args)
    rhino_id = pick_rhino_id(rc_instances, getattr(args, "rhino", None))

    if args.live_cmd == "status":
        http_ok = False
        http_preview = ""
        try:
            ctx = rhino_http_get(endpoint, "/get-context", timeout=1.5)
            http_ok = True
            http_preview = ctx[:200]
        except Exception:
            http_ok = False

        ok = (len(rc_instances) > 0) or http_ok
        payload = {
            "ok": ok,
            "preferred_transport": "rhinocode" if rc_instances else ("http" if http_ok else "none"),
            "rhinocode_exe": str(rc_exe) if rc_exe else None,
            "rhinocode_instances": rc_instances,
            "http_endpoint": endpoint,
            "http_bridge_ok": http_ok,
        }
        if http_preview:
            payload["http_preview"] = http_preview
        print(json.dumps(payload, ensure_ascii=False))
        return 0 if ok else 3

    if args.live_cmd == "exec":
        script_path = Path(args.script).resolve()
        if not script_path.exists():
            print(f"error: script not found: {script_path}", file=sys.stderr)
            return 2
        if transport == "rhinocode" and rc_exe and rc_instances:
            cmd = [str(rc_exe)]
            if rhino_id:
                cmd.extend(["-r", rhino_id])
            cmd.extend(["script", str(script_path)])
            proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=60)
            if proc.stdout:
                print(proc.stdout, end="")
            if proc.stderr:
                print(proc.stderr, end="", file=sys.stderr)
            return proc.returncode
        print("error: live exec requires a running Rhino 8.25+/9 instance reachable via rhinocode.exe", file=sys.stderr)
        return 3

    if args.live_cmd == "pull":
        tmp_3dm = Path(tempfile.gettempdir()) / f"bimpipe_live_rhino_{os.getpid()}.3dm"
        tmp_status = Path(tempfile.gettempdir()) / f"bimpipe_live_status_{os.getpid()}.json"
        if tmp_3dm.exists():
            tmp_3dm.unlink()
        if tmp_status.exists():
            tmp_status.unlink()

        if transport == "rhinocode" and rc_exe and rc_instances:
            py_script = f"""
import json, os, Rhino
doc = Rhino.RhinoDoc.ActiveDoc
out_path = {json.dumps(str(tmp_3dm))}
status_path = {json.dumps(str(tmp_status))}
err_msg = ""
ok = False
count = 0
doc_name = ""
try:
    if doc is not None:
        doc_name = doc.Name or ""
        count = doc.Objects.Count
        opts = Rhino.FileIO.FileWriteOptions()
        opts.WriteSelectedObjectsOnly = {str(bool(args.selected))}
        ok = bool(doc.WriteFile(out_path, opts))
        if not ok and count == 0:
            empty = Rhino.FileIO.File3dm()
            empty.Settings.ModelUnitSystem = doc.ModelUnitSystem
            ok = bool(empty.Write(out_path, 7))
except Exception as ex:
    err_msg = str(ex)
tmp_s = status_path + ".tmp"
with open(tmp_s, "w", encoding="utf-8") as f:
    json.dump({{"ok": ok, "doc_name": doc_name, "objects": count, "error": err_msg}}, f)
os.replace(tmp_s, status_path)
"""
            rc, out, err, st = rhinocode_run_python(rc_exe, py_script, tmp_status, rhino_id=rhino_id)
            if rc != 0 or not st or not st.get("ok") or not tmp_3dm.exists():
                detail = (st.get("error") if st else "") or (err or out).strip() or "timed out waiting for Rhino script"
                print(f"error: rhinocode live pull failed (rc={rc}): {detail}", file=sys.stderr)
                return 3
        else:
            escaped = str(tmp_3dm).replace("\\", "\\\\")
            selected_only = "true" if args.selected else "false"
            cs = f"""
var opts = new Rhino.FileIO.FileWriteOptions();
opts.WriteSelectedObjectsOnly = {selected_only};
bool ok = doc.WriteFile("{escaped}", opts);
if (!ok) throw new System.Exception("Rhino doc.WriteFile failed.");
"""
            try:
                rhino_http_post_script(endpoint, cs, timeout=30.0)
            except Exception as ex:
                print(f"error: live Rhino bridge unreachable (rhinocode + {endpoint}): {ex}", file=sys.stderr)
                return 3

        read_args = argparse.Namespace(
            file=str(tmp_3dm),
            map=args.map,
            units=args.units,
            source_id=args.source_id or "rhino:live",
            blobs_dir=args.blobs_dir,
            out=args.out,
            include_hidden=False,
        )
        return cmd_read(read_args)

    if args.live_cmd == "push":
        tmp_3dm = Path(tempfile.gettempdir()) / f"bimpipe_live_push_{os.getpid()}.3dm"
        tmp_status = Path(tempfile.gettempdir()) / f"bimpipe_live_push_status_{os.getpid()}.json"
        if tmp_status.exists():
            tmp_status.unlink()

        write_args = argparse.Namespace(out=str(tmp_3dm), input=args.input, no_analysis=getattr(args, "no_analysis", False))
        rc = cmd_write(write_args)
        if rc != 0:
            return rc

        prefix = (args.layer_prefix or "BIMPIPE").replace('"', "")
        if transport == "rhinocode" and rc_exe and rc_instances:
            py_script = f"""
import json, os, System, Rhino
doc = Rhino.RhinoDoc.ActiveDoc
prefix = {json.dumps(prefix)}
do_replace = {str(bool(args.replace))}
src_path = {json.dumps(str(tmp_3dm))}
status_path = {json.dumps(str(tmp_status))}
err_msg = ""
added = 0
doc_name = ""
ok = False
try:
    if doc is None:
        raise RuntimeError("No active Rhino document")
    doc_name = doc.Name or ""
    if do_replace:
        for obj in list(doc.Objects):
            lyr = doc.Layers.FindIndex(obj.Attributes.LayerIndex)
            if lyr is not None and (lyr.FullPath == prefix or lyr.FullPath.startswith(prefix + "::")):
                doc.Objects.Delete(obj, True)

    src = Rhino.FileIO.File3dm.Read(src_path)
    if src is None:
        raise RuntimeError("Failed reading temp 3dm: " + src_path)

    layer_map = {{}}
    id_map = {{}}
    for l in src.Layers:
        idx = doc.Layers.FindByFullPath(l.FullPath, -1)
        if idx < 0:
            nl = Rhino.DocObjects.Layer()
            nl.Name = l.Name
            nl.Color = l.Color
            if l.ParentLayerId != System.Guid.Empty and l.ParentLayerId in id_map:
                nl.ParentLayerId = id_map[l.ParentLayerId]
            idx = doc.Layers.Add(nl)
        layer_map[l.Index] = idx
        doc_lyr = doc.Layers.FindIndex(idx)
        if doc_lyr is not None:
            id_map[l.Id] = doc_lyr.Id

    for obj in src.Objects:
        a = obj.Attributes.Duplicate()
        if a.LayerIndex in layer_map:
            a.LayerIndex = layer_map[a.LayerIndex]
        doc.Objects.Add(obj.Geometry, a)
        added += 1

    doc.Views.Redraw()
    ok = True
except Exception as ex:
    err_msg = str(ex)

tmp_s = status_path + ".tmp"
with open(tmp_s, "w", encoding="utf-8") as f:
    json.dump({{"ok": ok, "added": added, "doc_name": doc_name, "error": err_msg}}, f)
os.replace(tmp_s, status_path)
"""
            code, out, err, st = rhinocode_run_python(rc_exe, py_script, tmp_status, rhino_id=rhino_id)
            if code != 0 or not st or not st.get("ok"):
                detail = (st.get("error") if st else "") or (err or out).strip() or "timed out waiting for Rhino script"
                print(f"error: rhinocode live push failed (rc={code}): {detail}", file=sys.stderr)
                return 3
            print(f"Pushed {st.get('added', 0)} objects into live Rhino via rhinocode ({rhino_id})", file=sys.stderr)
            return 0

        escaped = str(tmp_3dm).replace("\\", "\\\\")
        clear_block = ""
        if args.replace:
            clear_block = f"""
foreach (var obj in doc.Objects.ToArray()) {{
    var lyr = doc.Layers.FindIndex(obj.Attributes.LayerIndex);
    if (lyr != null && (lyr.FullPath == "{prefix}" || lyr.FullPath.StartsWith("{prefix}::"))) {{
        doc.Objects.Delete(obj, true);
    }}
}}
"""
        cs = f"""
{clear_block}
var src = Rhino.FileIO.File3dm.Read("{escaped}");
if (src == null) throw new System.Exception("Failed reading temp 3dm.");
var layerMap = new System.Collections.Generic.Dictionary<int, int>();
var idMap = new System.Collections.Generic.Dictionary<System.Guid, System.Guid>();
foreach (var l in src.Layers) {{
    int idx = doc.Layers.FindByFullPath(l.FullPath, -1);
    if (idx < 0) {{
        var nl = new Rhino.DocObjects.Layer {{ Name = l.Name, Color = l.Color }};
        if (l.ParentLayerId != System.Guid.Empty && idMap.ContainsKey(l.ParentLayerId))
            nl.ParentLayerId = idMap[l.ParentLayerId];
        idx = doc.Layers.Add(nl);
    }}
    layerMap[l.Index] = idx;
    var docLyr = doc.Layers.FindIndex(idx);
    if (docLyr != null) idMap[l.Id] = docLyr.Id;
}}
foreach (var obj in src.Objects) {{
    var a = obj.Attributes.Duplicate();
    if (layerMap.ContainsKey(a.LayerIndex)) a.LayerIndex = layerMap[a.LayerIndex];
    doc.Objects.Add(obj.Geometry, a);
}}
doc.Views.Redraw();
"""
        try:
            rhino_http_post_script(endpoint, cs, timeout=30.0)
            print(f"Pushed context into live Rhino 8 ({endpoint})", file=sys.stderr)
            return 0
        except Exception as ex:
            print(f"error: live Rhino push failed (rhinocode + {endpoint}): {ex}", file=sys.stderr)
            return 3

    return 2
