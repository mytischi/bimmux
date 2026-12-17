"""Cross-platform Rhino & rhinocode executable auto-detection (env, Registry, PATH, ProgramFiles)."""

from __future__ import annotations

import glob
import os
import re
import shutil
from pathlib import Path
from typing import Any

try:
    import winreg  # type: ignore[import-not-found]
except ImportError:  # Linux / macOS CI
    winreg = None  # type: ignore[assignment]


_RHINO_REGISTRY_INSTALL_KEYS: tuple[tuple[str, str], ...] = (
    ("9.0", r"SOFTWARE\McNeel\Rhinoceros\9.0\Install"),
    ("8.0", r"SOFTWARE\McNeel\Rhinoceros\8.0\Install"),
    ("7.0", r"SOFTWARE\McNeel\Rhinoceros\7.0\Install"),
)

_RHINO_APP_PATHS_KEY = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\Rhino.exe"
_RHINO_FALLBACK_VERSIONS: tuple[str, ...] = ("Rhino 9", "Rhino 9 WIP", "Rhino 8", "Rhino 7")


def _program_files_roots() -> list[Path]:
    """Return dynamic Windows Program Files root directories from environment variables."""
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


def _clean_reg_path(raw: Any) -> Path | None:
    if not isinstance(raw, str):
        return None
    s = raw.strip().strip('"').strip("'")
    if not s:
        return None
    # Strip icon index or command-line suffix if present (e.g. "C:\...\Rhino.exe,0")
    if "," in s and not Path(s).exists():
        s = s.split(",", 1)[0].strip().strip('"')
    return Path(s)


def _reg_query_values(subkey: str, value_names: tuple[str, ...]) -> list[Path]:
    if winreg is None:
        return []
    hklm = getattr(winreg, "HKEY_LOCAL_MACHINE", None)
    if hklm is None:
        return []
    out: list[Path] = []
    key = None
    try:
        key = winreg.OpenKey(hklm, subkey)
        for vname in value_names:
            try:
                res = winreg.QueryValueEx(key, vname)
                val = res[0] if isinstance(res, tuple) else res
                p = _clean_reg_path(val)
                if p is not None and p not in out:
                    out.append(p)
            except OSError:
                continue
    except OSError:
        return []
    finally:
        if key is not None:
            close_fn = getattr(key, "Close", None)
            if callable(close_fn):
                try:
                    close_fn()
                except Exception:
                    pass
    return out


def _query_registry_rhino_locations() -> list[tuple[str, Path]]:
    """Query Windows Registry for installed Rhino 9/8/7 directories and App Paths."""
    found: list[tuple[str, Path]] = []
    for ver, subkey in _RHINO_REGISTRY_INSTALL_KEYS:
        for p in _reg_query_values(subkey, ("Path", "InstallPath")):
            found.append((ver, p))
    for p in _reg_query_values(_RHINO_APP_PATHS_KEY, ("", "Path")):
        found.append(("app_paths", p))
    return found


def _resolve_candidate_exe(base: Path, exe_names: tuple[str, ...]) -> Path | None:
    """Given a file or directory hint, locate the first existing executable matching exe_names."""
    lower_targets = {n.lower() for n in exe_names}
    if base.is_file():
        if base.name.lower() in lower_targets:
            return base
        for name in exe_names:
            sib = base.parent / name
            if sib.is_file():
                return sib
            sys_sib = base.parent / "System" / name
            if sys_sib.is_file():
                return sys_sib
        return None

    for candidate_dir in (base, base / "System"):
        for name in exe_names:
            cand = candidate_dir / name
            if cand.is_file():
                return cand
    return None


def find_rhinocode_exe() -> Path | None:
    """Locate `rhinocode.exe` (or `rhinocode`) via env -> Registry -> PATH -> %ProgramFiles%."""
    # 1. Explicit environment overrides
    for env_name in ("BIMPIPE_RHINOCODE_EXE", "RHINOCODE_EXE"):
        raw = os.environ.get(env_name)
        if raw:
            p = Path(raw.strip().strip('"'))
            if p.is_file():
                return p
            resolved = _resolve_candidate_exe(p, ("rhinocode.exe", "rhinocode"))
            if resolved is not None:
                return resolved

    env_rhino = os.environ.get("BIMPIPE_RHINO_EXE")
    if env_rhino:
        p = Path(env_rhino.strip().strip('"'))
        resolved = _resolve_candidate_exe(p, ("rhinocode.exe", "rhinocode"))
        if resolved is not None:
            return resolved

    # 2. Windows Registry (HKLM McNeel Rhinoceros 9.0 / 8.0 / 7.0 & App Paths)
    for _ver, reg_path in _query_registry_rhino_locations():
        resolved = _resolve_candidate_exe(reg_path, ("rhinocode.exe", "rhinocode"))
        if resolved is not None:
            return resolved

    # 3. PATH lookup
    for bin_name in ("rhinocode", "rhinocode.exe"):
        on_path = shutil.which(bin_name)
        if on_path:
            p = Path(on_path)
            if p.is_file():
                return p

    # 4. Dynamic %ProgramFiles% fallback
    for pf in _program_files_roots():
        for ver in _RHINO_FALLBACK_VERSIONS:
            cand = pf / ver / "System" / "rhinocode.exe"
            if cand.is_file():
                return cand
        for match in sorted(glob.glob(str(pf / "Rhino *" / "System" / "rhinocode.exe")), reverse=True):
            cand = Path(match)
            if cand.is_file():
                return cand

    return None


def find_rhino_exe() -> Path | None:
    """Locate `Rhino.exe` via env -> Registry -> PATH -> %ProgramFiles%."""
    # 1. Explicit environment overrides
    env_rhino = os.environ.get("BIMPIPE_RHINO_EXE")
    if env_rhino:
        p = Path(env_rhino.strip().strip('"'))
        if p.is_file():
            return p
        resolved = _resolve_candidate_exe(p, ("Rhino.exe", "rhino"))
        if resolved is not None:
            return resolved

    for env_name in ("BIMPIPE_RHINOCODE_EXE", "RHINOCODE_EXE"):
        raw = os.environ.get(env_name)
        if raw:
            p = Path(raw.strip().strip('"'))
            resolved = _resolve_candidate_exe(p, ("Rhino.exe", "rhino"))
            if resolved is not None:
                return resolved

    # 2. Windows Registry
    for _ver, reg_path in _query_registry_rhino_locations():
        resolved = _resolve_candidate_exe(reg_path, ("Rhino.exe", "rhino"))
        if resolved is not None:
            return resolved

    # 3. PATH lookup
    for bin_name in ("Rhino", "Rhino.exe", "rhino"):
        on_path = shutil.which(bin_name)
        if on_path:
            p = Path(on_path)
            if p.is_file():
                return p

    # 4. Dynamic %ProgramFiles% fallback
    for pf in _program_files_roots():
        for ver in _RHINO_FALLBACK_VERSIONS:
            cand = pf / ver / "System" / "Rhino.exe"
            if cand.is_file():
                return cand
        for match in sorted(glob.glob(str(pf / "Rhino *" / "System" / "Rhino.exe")), reverse=True):
            cand = Path(match)
            if cand.is_file():
                return cand

    return None


def discover_rhino_installs() -> list[dict[str, str]]:
    """Return discovered Rhino installations (env, Registry, PATH, %ProgramFiles%)."""
    installs: list[dict[str, str]] = []
    seen: set[str] = set()

    def _record(version: str, rhino_exe: Path | None, rhinocode_exe: Path | None) -> None:
        primary = rhinocode_exe or rhino_exe
        if primary is None:
            return
        key = str(primary.resolve()).lower()
        if key in seen:
            return
        seen.add(key)
        ver = version
        if ver in ("", "app_paths", "env", "path", "fallback"):
            m = re.search(r"Rhino\s+(\d+(?:\.\d+)?(?:\s+WIP)?)", str(primary), re.IGNORECASE)
            if m:
                ver = m.group(1)
        installs.append(
            {
                "version": ver,
                "rhino_exe": str(rhino_exe) if (rhino_exe and rhino_exe.is_file()) else "",
                "rhinocode_exe": str(rhinocode_exe) if (rhinocode_exe and rhinocode_exe.is_file()) else "",
            }
        )

    rc = find_rhinocode_exe()
    rh = find_rhino_exe()
    if rc or rh:
        _record("primary", rh, rc)

    for ver, reg_path in _query_registry_rhino_locations():
        r_exe = _resolve_candidate_exe(reg_path, ("Rhino.exe", "rhino"))
        rc_exe = _resolve_candidate_exe(reg_path, ("rhinocode.exe", "rhinocode"))
        _record(ver, r_exe, rc_exe)

    for pf in _program_files_roots():
        for match in sorted(glob.glob(str(pf / "Rhino *" / "System")), reverse=True):
            sys_dir = Path(match)
            r_exe = sys_dir / "Rhino.exe" if (sys_dir / "Rhino.exe").is_file() else None
            rc_exe = sys_dir / "rhinocode.exe" if (sys_dir / "rhinocode.exe").is_file() else None
            _record("fallback", r_exe, rc_exe)

    return installs
