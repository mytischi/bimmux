"""bimpipe-blender: Headless Blender 4.x/5.x <-> Scene/BIM IR v0.1 UNIX adapter.

Subcommands:
  bimpipe-blender status
  bimpipe-blender read <model.blend> [--collection NAME] [--map mapping.yaml] [--level "Level 1"] [--out out.ir.json]
  bimpipe-blender write <in.ir.json|-> --out <context.blend> [--template base.blend]

UNIX contract:
  - stdout receives ONLY valid JSON (Scene/BIM IR for `read`, status JSON for `status`/`write`).
  - Blender console output is captured and routed to stderr only on failure (or with --verbose).
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

try:
    import winreg  # type: ignore[import-not-found]
except ImportError:  # Linux / macOS CI
    winreg = None  # type: ignore[assignment]


_BLENDER_VER_RE = re.compile(r"blender[^\d]*(\d+)(?:\.(\d+))?(?:\.(\d+))?", re.IGNORECASE)


def _blender_version_sort_key(path: Path) -> tuple[tuple[int, int, int], str]:
    m = _BLENDER_VER_RE.search(str(path))
    if m:
        ver = (int(m.group(1)), int(m.group(2) or 0), int(m.group(3) or 0))
    else:
        ver = (0, 0, 0)
    return (ver, str(path).lower())


def _program_files_roots() -> list[Path]:
    roots: list[Path] = []
    pf = os.environ.get("ProgramFiles")
    if pf:
        roots.append(Path(pf))
    pf64 = os.environ.get("ProgramW6432")
    if pf64 and (not pf or "(x86)" in pf.lower()):
        p64 = Path(pf64)
        if p64 not in roots:
            roots.append(p64)
    return roots


def _extract_blender_exe(raw: Any) -> Path | None:
    if not isinstance(raw, str):
        return None
    s = raw.strip()
    if not s:
        return None
    # Handle quoted command strings like '"C:\...\blender.exe" "%1"' or icon paths 'C:\...\blender.exe,0'
    if s.startswith('"'):
        end_q = s.find('"', 1)
        if end_q > 1:
            s = s[1:end_q]
    s = s.strip().strip('"').strip("'")
    if "," in s and not Path(s).exists():
        s = s.split(",", 1)[0].strip().strip('"')
    if not s:
        return None
    p = Path(s)
    if p.is_file() and p.name.lower() in ("blender.exe", "blender"):
        return p
    if p.is_dir():
        for name in ("blender.exe", "blender"):
            cand = p / name
            if cand.is_file():
                return cand
    return None


def _close_reg_key(key: Any) -> None:
    if key is None:
        return
    close_fn = getattr(key, "Close", None)
    if callable(close_fn):
        try:
            close_fn()
        except Exception:
            pass


def _reg_query_str(key: Any, name: str) -> str | None:
    try:
        res = winreg.QueryValueEx(key, name)
        val = res[0] if isinstance(res, tuple) else res
        return val if isinstance(val, str) else None
    except OSError:
        return None


def _reg_enum_subkeys(key: Any) -> list[str]:
    names: list[str] = []
    idx = 0
    while True:
        try:
            names.append(winreg.EnumKey(key, idx))
            idx += 1
        except OSError:
            break
    return names


def _discover_blenders_from_registry() -> list[Path]:
    """Query Windows Registry for Blender installations (guarded for non-Windows CI)."""
    if winreg is None:
        return []
    found: list[Path] = []
    hives = [
        h
        for h in (
            getattr(winreg, "HKEY_LOCAL_MACHINE", None),
            getattr(winreg, "HKEY_CURRENT_USER", None),
        )
        if h is not None
    ]

    # 1. SOFTWARE\BlenderFoundation (and any version subkeys)
    for hive in hives:
        base_key = None
        try:
            base_key = winreg.OpenKey(hive, r"SOFTWARE\BlenderFoundation")
            for vname in ("Install_Dir", "InstallPath", "Path", ""):
                exe = _extract_blender_exe(_reg_query_str(base_key, vname))
                if exe is not None:
                    found.append(exe)
            for sub_name in sorted(_reg_enum_subkeys(base_key), reverse=True):
                sub_key = None
                try:
                    sub_key = winreg.OpenKey(base_key, sub_name)
                    for vname in ("Install_Dir", "InstallPath", "Path", ""):
                        exe = _extract_blender_exe(_reg_query_str(sub_key, vname))
                        if exe is not None:
                            found.append(exe)
                except OSError:
                    continue
                finally:
                    _close_reg_key(sub_key)
        except OSError:
            continue
        finally:
            _close_reg_key(base_key)

    # 2. App Paths\blender.exe
    for hive in hives:
        key = None
        try:
            key = winreg.OpenKey(hive, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\blender.exe")
            for vname in ("", "Path"):
                exe = _extract_blender_exe(_reg_query_str(key, vname))
                if exe is not None:
                    found.append(exe)
        except OSError:
            continue
        finally:
            _close_reg_key(key)

    # 3. Uninstall keys matching "Blender"
    uninstall_paths = (
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
    )
    for hive in hives:
        for upath in uninstall_paths:
            ukey = None
            try:
                ukey = winreg.OpenKey(hive, upath)
                for sub_name in _reg_enum_subkeys(ukey):
                    skey = None
                    try:
                        skey = winreg.OpenKey(ukey, sub_name)
                        disp = _reg_query_str(skey, "DisplayName") or ""
                        if "blender" not in disp.lower():
                            continue
                        for vname in ("InstallLocation", "DisplayIcon", "UninstallString"):
                            exe = _extract_blender_exe(_reg_query_str(skey, vname))
                            if exe is not None:
                                found.append(exe)
                    except OSError:
                        continue
                    finally:
                        _close_reg_key(skey)
            except OSError:
                continue
            finally:
                _close_reg_key(ukey)

    return sorted(found, key=_blender_version_sort_key, reverse=True)


def discover_blenders() -> list[Path]:
    """Discover Blender executables in priority order: env -> PATH -> Registry -> ProgramFiles/LocalAppData."""
    found: list[Path] = []
    seen: set[str] = set()

    def _add(p: Path) -> None:
        if not p.is_file():
            return
        norm = os.path.normcase(str(p.resolve()))
        if norm not in seen:
            seen.add(norm)
            found.append(p)

    # 1. Explicit env overrides
    for env_name in ("BIMPIPE_BLENDER_EXE", "BLENDER_EXE"):
        env_exe = os.environ.get(env_name)
        if env_exe:
            p = Path(env_exe.strip().strip('"'))
            if p.is_file():
                _add(p)
            else:
                extracted = _extract_blender_exe(env_exe)
                if extracted is not None:
                    _add(extracted)

    # 2. PATH lookup
    on_path = shutil.which("blender")
    if on_path:
        _add(Path(on_path))

    # 3. Windows Registry (BlenderFoundation, App Paths, Uninstall)
    for reg_exe in _discover_blenders_from_registry():
        _add(reg_exe)

    # 4. Dynamic %ProgramFiles% / %LocalAppData% glob fallback (newest version first)
    glob_candidates: list[Path] = []
    for pf in _program_files_roots():
        for pattern in (
            str(pf / "Blender Foundation" / "Blender *" / "blender.exe"),
            str(pf / "Blender Foundation" / "Blender" / "blender.exe"),
        ):
            glob_candidates.extend(Path(c) for c in glob.glob(pattern))

    local_app = os.environ.get("LOCALAPPDATA") or os.environ.get("LocalAppData")
    if local_app:
        la = Path(local_app)
        for pattern in (
            str(la / "Programs" / "Blender Foundation" / "Blender *" / "blender.exe"),
            str(la / "Blender Foundation" / "Blender *" / "blender.exe"),
        ):
            glob_candidates.extend(Path(c) for c in glob.glob(pattern))

    for cand in sorted(glob_candidates, key=_blender_version_sort_key, reverse=True):
        _add(cand)

    return found


def find_blender_exe() -> Path | None:
    """Return the highest-priority discovered Blender executable, or None if unavailable."""
    blenders = discover_blenders()
    return blenders[0] if blenders else None


def resolve_blender_exe(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.exists():
            raise FileNotFoundError(f"Blender executable not found: {p}")
        return p
    exe = find_blender_exe()
    if exe is None:
        raise FileNotFoundError(
            "Blender executable not found. Install Blender 4.x/5.x, set BIMPIPE_BLENDER_EXE, or pass --blender-exe <path>."
        )
    return exe


def get_blender_version(exe: Path) -> str:
    try:
        proc = subprocess.run(
            [str(exe), "--version"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=15,
        )
        first = (proc.stdout or "").strip().splitlines()
        return first[0] if first else "unknown"
    except Exception:
        return "unknown"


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


def cmd_status(args: argparse.Namespace) -> int:
    exes = discover_blenders()
    if args.blender_exe:
        p = Path(args.blender_exe)
        if p.exists() and p not in exes:
            exes.insert(0, p)
    if not exes:
        _emit_json({
            "ok": False,
            "error": {
                "code": "BLENDER_NOT_FOUND",
                "message": "No Blender installation discovered.",
                "hint": "Install Blender 4.x/5.x or set BIMPIPE_BLENDER_EXE.",
                "retryable": False,
            },
        })
        return 3
    primary = exes[0]
    _emit_json({
        "ok": True,
        "blender_exe": str(primary),
        "version": get_blender_version(primary),
        "detected": [str(e) for e in exes],
    })
    return 0


def cmd_read(args: argparse.Namespace) -> int:
    blend_path = Path(args.input).resolve()
    if not blend_path.exists():
        _emit_json({
            "ok": False,
            "error": {
                "code": "FILE_NOT_FOUND",
                "message": f"Blender file not found: {blend_path}",
                "hint": "Check the .blend file path.",
                "retryable": False,
            },
        })
        return 2

    exe = resolve_blender_exe(args.blender_exe)
    worker = Path(__file__).resolve().parent / "blender_worker.py"

    with tempfile.TemporaryDirectory(prefix="bimpipe_blender_") as tmp:
        out_json = Path(tmp) / "out.ir.json"
        worker_args = [
            "read",
            "--out", str(out_json),
            "--units", args.units,
            "--level", args.level,
            "--category", args.category,
            "--source-id", args.source_id or f"blender:{blend_path.name}",
            "--source-file", str(blend_path),
        ]
        if args.collection:
            worker_args.extend(["--collection", args.collection])
        if args.map:
            worker_args.extend(["--map", str(Path(args.map).resolve())])

        cmd = [
            str(exe),
            "--background",
            str(blend_path),
            "--factory-startup",
            "--python-exit-code", "1",
            "--python", str(worker),
            "--",
            *worker_args,
        ]
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=args.timeout,
        )
        if args.verbose and proc.stdout:
            sys.stderr.write(proc.stdout + "\n")
        if proc.returncode != 0 or not out_json.exists():
            sys.stderr.write(proc.stderr or proc.stdout or "")
            _emit_json({
                "ok": False,
                "error": {
                    "code": "BLENDER_WORKER_FAILED",
                    "message": f"Headless Blender read exited {proc.returncode}.",
                    "hint": "Re-run with --verbose to inspect Blender Python traceback on stderr.",
                    "retryable": False,
                },
            })
            return 1

        data = json.loads(out_json.read_text(encoding="utf-8"))
        _emit_json(data, out=args.out)
        return 0


def cmd_write(args: argparse.Namespace) -> int:
    if args.input is None or args.input == "-":
        raw = sys.stdin.read()
    else:
        raw = Path(args.input).read_text(encoding="utf-8")

    try:
        ir_doc = json.loads(raw)
    except json.JSONDecodeError as ex:
        _emit_json({
            "ok": False,
            "error": {
                "code": "INVALID_JSON",
                "message": f"Invalid Scene/BIM IR JSON: {ex}",
                "hint": "Provide valid Scene/BIM IR v0.1 JSON via file path or stdin.",
                "retryable": False,
            },
        })
        return 2

    exe = resolve_blender_exe(args.blender_exe)
    worker = Path(__file__).resolve().parent / "blender_worker.py"
    out_blend = Path(args.out).resolve()
    out_blend.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="bimpipe_blender_") as tmp:
        in_json = Path(tmp) / "in.ir.json"
        res_json = Path(tmp) / "res.json"
        in_json.write_text(json.dumps(ir_doc, ensure_ascii=False), encoding="utf-8")

        cmd = [str(exe), "--background"]
        if args.template:
            cmd.append(str(Path(args.template).resolve()))
        else:
            cmd.append("--factory-startup")
        cmd.extend([
            "--python-exit-code", "1",
            "--python", str(worker),
            "--",
            "write",
            "--in", str(in_json),
            "--out", str(out_blend),
            "--result", str(res_json),
        ])
        if args.template:
            cmd.append("--keep-existing")

        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=args.timeout,
        )
        if args.verbose and proc.stdout:
            sys.stderr.write(proc.stdout + "\n")
        if proc.returncode != 0 or not res_json.exists():
            sys.stderr.write(proc.stderr or proc.stdout or "")
            _emit_json({
                "ok": False,
                "error": {
                    "code": "BLENDER_WORKER_FAILED",
                    "message": f"Headless Blender write exited {proc.returncode}.",
                    "hint": "Re-run with --verbose to inspect Blender Python traceback on stderr.",
                    "retryable": False,
                },
            })
            return 1

        res = json.loads(res_json.read_text(encoding="utf-8"))
        _emit_json(res)
        return 0


def main() -> int:
    ap = argparse.ArgumentParser(
        prog="bimpipe-blender",
        description="Headless Blender 4.x/5.x <-> Scene/BIM IR v0.1 UNIX adapter.",
    )
    ap.add_argument("--blender-exe", default=None, help="Explicit path to blender.exe")
    ap.add_argument("--timeout", type=int, default=120, help="Blender headless timeout in seconds")
    ap.add_argument("--verbose", action="store_true", help="Forward Blender stdout to stderr")

    sub = ap.add_subparsers(dest="cmd", required=True)

    p_stat = sub.add_parser("status", help="Show detected Blender executable and version")
    p_stat.set_defaults(func=cmd_status)

    p_read = sub.add_parser("read", help="Extract collections, curves, and meshes from a .blend file into Scene IR")
    p_read.add_argument("input", help="Source .blend file path")
    p_read.add_argument("--collection", default=None, help="Filter objects to a specific Blender Collection name")
    p_read.add_argument("--level", default="Level 1", help="Default Revit level name for extracted elements")
    p_read.add_argument("--category", default="OST_GenericModel", help="Default Revit BuiltInCategory for meshes")
    p_read.add_argument("--map", default=None, help="Optional YAML/JSON collection-to-BIM mapping file")
    p_read.add_argument("--source-id", default=None, help="Override IR source.id (default: blender:<filename>)")
    p_read.add_argument("--units", choices=["mm", "m"], default="mm", help="Output IR linear units")
    p_read.add_argument("-o", "--out", default=None, help="Output IR file path (default: stdout)")
    p_read.set_defaults(func=cmd_read)

    p_write = sub.add_parser("write", help="Import Scene/BIM IR (e.g. from `bimpipe pull`) into a native .blend file")
    p_write.add_argument("input", nargs="?", default="-", help="Input IR file path or '-' for stdin")
    p_write.add_argument("-o", "--out", required=True, help="Destination .blend file path")
    p_write.add_argument("--template", default=None, help="Optional existing .blend file to append into")
    p_write.set_defaults(func=cmd_write)

    args = ap.parse_args()
    try:
        return args.func(args)
    except FileNotFoundError as ex:
        _emit_json({
            "ok": False,
            "error": {
                "code": "NOT_FOUND",
                "message": str(ex),
                "retryable": False,
            },
        })
        return 3


if __name__ == "__main__":
    raise SystemExit(main())
