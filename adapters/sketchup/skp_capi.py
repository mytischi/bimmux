"""Headless SketchUp (.skp) reader/writer powered by native SketchUpAPI.dll (C SDK via ctypes).

Zero external Python dependencies, zero SketchUp GUI required.
Supports:
  - Auto-discovery of installed SketchUpAPI.dll (SketchUp 2021..2026 or BIMMUX_SKETCHUP_API_DLL)
  - Hierarchical Group & ComponentInstance traversal with 4x4 column-major SUTransformation
  - Reflection detection (det < 0 -> automatic triangle winding flip)
  - SUMeshHelper face triangulation + vertex welding
  - Tag/Layer, Material (RGB + opacity), Group/Component Name, PersistentID, and
    AttributeDictionary("bimmux") roundtrip metadata (sync_key, kind, category, level, type_name)
  - Headless .skp generation from Scene/BIM IR v0.1 (walls, floors, roofs, ceilings, columns,
    beams, toposolids, direct_shape meshes, family_instance boxes) with BIMMUX::* tags and
    analysis annotation RGB materials.
"""

from __future__ import annotations

import ctypes
import fnmatch
import glob
import json
import math
import os
import re
from pathlib import Path
from typing import Any

try:
    import winreg  # type: ignore[import-not-found]
except ImportError:  # Linux / macOS CI
    winreg = None  # type: ignore[assignment]

INCH_TO_MM = 25.4
MM_TO_INCH = 1.0 / 25.4
BIMMUX_VERSION = "0.8.6"


def _bimmux_version() -> str:
    root = Path(__file__).resolve().parents[2]
    ver_file = root / "VERSION"
    if ver_file.is_file():
        txt = ver_file.read_text(encoding="utf-8").strip().lstrip("vV")
        if txt:
            return txt
    return BIMMUX_VERSION

# ---------------------------------------------------------------------------
# C API Value Structures
# ---------------------------------------------------------------------------


class SUPoint3D(ctypes.Structure):
    _fields_ = [("x", ctypes.c_double), ("y", ctypes.c_double), ("z", ctypes.c_double)]


class SUColor(ctypes.Structure):
    _fields_ = [
        ("red", ctypes.c_ubyte),
        ("green", ctypes.c_ubyte),
        ("blue", ctypes.c_ubyte),
        ("alpha", ctypes.c_ubyte),
    ]


class SUTransformation(ctypes.Structure):
    _fields_ = [("values", ctypes.c_double * 16)]


# ---------------------------------------------------------------------------
# SDK Discovery & Binding
# ---------------------------------------------------------------------------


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


def _clean_reg_path(raw: Any) -> Path | None:
    if not isinstance(raw, str):
        return None
    s = raw.strip()
    if not s:
        return None
    if s.startswith('"'):
        end_q = s.find('"', 1)
        if end_q > 1:
            s = s[1:end_q]
    s = s.strip().strip('"').strip("'")
    if "," in s and not Path(s).exists():
        s = s.split(",", 1)[0].strip().strip('"')
    return Path(s) if s else None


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


def _resolve_sketchup_pair(hint: Path) -> tuple[Path | None, Path | None]:
    """Derive (SketchUp.exe, SketchUpAPI.dll) from a discovered file or install directory."""
    exe: Path | None = None
    dll: Path | None = None

    if hint.is_file():
        low = hint.name.lower()
        if low == "sketchupapi.dll":
            dll = hint
            for cand in (hint.parent / "SketchUp.exe", hint.parent.parent / "SketchUp.exe"):
                if cand.is_file():
                    exe = cand
                    break
        elif low == "sketchup.exe":
            exe = hint
            for cand in (hint.parent / "SketchUpAPI.dll", hint.parent / "SketchUp" / "SketchUpAPI.dll"):
                if cand.is_file():
                    dll = cand
                    break
        return exe, dll

    if hint.is_dir():
        for cand in (hint / "SketchUp" / "SketchUpAPI.dll", hint / "SketchUpAPI.dll"):
            if cand.is_file():
                dll = cand
                break
        for cand in (hint / "SketchUp" / "SketchUp.exe", hint / "SketchUp.exe"):
            if cand.is_file():
                exe = cand
                break
    return exe, dll


def _discover_sketchup_from_registry() -> list[tuple[Path | None, Path | None]]:
    """Query Windows Registry (SketchUp, Trimble, App Paths, Uninstall) for SketchUp installs."""
    if winreg is None:
        return []
    pairs: list[tuple[Path | None, Path | None]] = []
    hives = [
        h
        for h in (
            getattr(winreg, "HKEY_LOCAL_MACHINE", None),
            getattr(winreg, "HKEY_CURRENT_USER", None),
        )
        if h is not None
    ]
    path_values = ("InstallLocation", "InstallDir", "InstallPath", "Path", "ApplicationPath", "Executable", "")

    def _scan_key(key: Any, depth: int = 0) -> None:
        for vname in path_values:
            p = _clean_reg_path(_reg_query_str(key, vname))
            if p is not None:
                exe, dll = _resolve_sketchup_pair(p)
                if exe is not None or dll is not None:
                    pairs.append((exe, dll))
        if depth >= 2:
            return
        for sub_name in sorted(_reg_enum_subkeys(key), reverse=True):
            sub_key = None
            try:
                sub_key = winreg.OpenKey(key, sub_name)
                _scan_key(sub_key, depth + 1)
            except OSError:
                continue
            finally:
                _close_reg_key(sub_key)

    # 1. HKLM/HKCU\SOFTWARE\SketchUp and SOFTWARE\Trimble
    for hive in hives:
        for root_subkey in (r"SOFTWARE\SketchUp", r"SOFTWARE\Trimble"):
            root_key = None
            try:
                root_key = winreg.OpenKey(hive, root_subkey)
                if root_subkey.endswith(r"\Trimble"):
                    for sub_name in sorted(_reg_enum_subkeys(root_key), reverse=True):
                        if "sketchup" not in sub_name.lower():
                            continue
                        sub_key = None
                        try:
                            sub_key = winreg.OpenKey(root_key, sub_name)
                            _scan_key(sub_key, depth=1)
                        except OSError:
                            continue
                        finally:
                            _close_reg_key(sub_key)
                else:
                    _scan_key(root_key, depth=0)
            except OSError:
                continue
            finally:
                _close_reg_key(root_key)

    # 2. App Paths\SketchUp.exe
    for hive in hives:
        key = None
        try:
            key = winreg.OpenKey(hive, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\SketchUp.exe")
            for vname in ("", "Path"):
                p = _clean_reg_path(_reg_query_str(key, vname))
                if p is not None:
                    exe, dll = _resolve_sketchup_pair(p)
                    if exe is not None or dll is not None:
                        pairs.append((exe, dll))
        except OSError:
            continue
        finally:
            _close_reg_key(key)

    # 3. Uninstall keys matching "SketchUp"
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
                        if "sketchup" not in disp.lower():
                            continue
                        for vname in ("InstallLocation", "DisplayIcon", "UninstallString"):
                            p = _clean_reg_path(_reg_query_str(skey, vname))
                            if p is not None:
                                exe, dll = _resolve_sketchup_pair(p)
                                if exe is not None or dll is not None:
                                    pairs.append((exe, dll))
                    except OSError:
                        continue
                    finally:
                        _close_reg_key(skey)
            except OSError:
                continue
            finally:
                _close_reg_key(ukey)

    def _pair_sort_key(pair: tuple[Path | None, Path | None]) -> tuple[int, str]:
        ref = str(pair[1] or pair[0] or "")
        m = re.search(r"SketchUp\s+(\d{4})", ref, re.IGNORECASE)
        return (int(m.group(1)) if m else 0, ref.lower())

    return sorted(pairs, key=_pair_sort_key, reverse=True)


def discover_sketchup_installs() -> list[dict[str, str]]:
    """Return discovered SketchUp installations (env -> Registry -> dynamic %ProgramFiles%, newest first)."""
    results: list[dict[str, str]] = []
    seen: set[str] = set()

    def _add(exe: Path | None, dll: Path | None) -> None:
        primary = dll if (dll and dll.exists()) else (exe if (exe and exe.exists()) else None)
        if primary is None:
            return
        key = os.path.normcase(str(primary.resolve()))
        if not key or key in seen:
            return
        seen.add(key)
        ver_match = re.search(r"SketchUp\s+(\d{4})", str(dll or exe or ""), re.IGNORECASE)
        results.append({
            "version": ver_match.group(1) if ver_match else "custom",
            "exe": str(exe) if (exe and exe.exists()) else "",
            "sdk_dll": str(dll) if (dll and dll.exists()) else "",
        })

    # 1. Explicit environment overrides
    env_dll = os.environ.get("BIMMUX_SKETCHUP_API_DLL")
    env_exe = os.environ.get("BIMMUX_SKETCHUP_EXE")
    env_dll_path = Path(env_dll.strip().strip('"')) if env_dll else None
    env_exe_path = Path(env_exe.strip().strip('"')) if env_exe else None

    if env_dll_path and env_dll_path.is_file():
        e = env_exe_path if (env_exe_path and env_exe_path.is_file()) else env_dll_path.parent / "SketchUp.exe"
        _add(e if e.is_file() else None, env_dll_path)
    if env_exe_path and env_exe_path.is_file():
        d = env_dll_path if (env_dll_path and env_dll_path.is_file()) else env_exe_path.parent / "SketchUpAPI.dll"
        _add(env_exe_path, d if d.is_file() else None)

    # 2. Windows Registry (HKLM/HKCU SketchUp, Trimble, App Paths, Uninstall)
    for reg_exe, reg_dll in _discover_sketchup_from_registry():
        _add(reg_exe, reg_dll)

    # 3. Dynamic %ProgramFiles% glob fallback
    dll_patterns: list[str] = []
    exe_patterns: list[str] = []
    for pf in _program_files_roots():
        dll_patterns.extend([
            str(pf / "SketchUp" / "SketchUp *" / "SketchUp" / "SketchUpAPI.dll"),
            str(pf / "SketchUp" / "SketchUp *" / "SketchUpAPI.dll"),
            str(pf / "Trimble" / "SketchUp *" / "SketchUp" / "SketchUpAPI.dll"),
            str(pf / "Trimble" / "SketchUp *" / "SketchUpAPI.dll"),
        ])
        exe_patterns.extend([
            str(pf / "SketchUp" / "SketchUp *" / "SketchUp" / "SketchUp.exe"),
            str(pf / "SketchUp" / "SketchUp *" / "SketchUp.exe"),
            str(pf / "Trimble" / "SketchUp *" / "SketchUp" / "SketchUp.exe"),
            str(pf / "Trimble" / "SketchUp *" / "SketchUp.exe"),
        ])

    found_dlls: list[Path] = []
    for pat in dll_patterns:
        found_dlls.extend(Path(p) for p in glob.glob(pat))

    for d in sorted(found_dlls, key=lambda p: str(p), reverse=True):
        e, resolved_d = _resolve_sketchup_pair(d)
        _add(e, resolved_d)

    # Also catch SketchUp.exe without DLL if any
    found_exes: list[Path] = []
    for pat in exe_patterns:
        found_exes.extend(Path(p) for p in glob.glob(pat))

    for e in sorted(found_exes, key=lambda p: str(p), reverse=True):
        resolved_e, d = _resolve_sketchup_pair(e)
        _add(resolved_e, d)

    return results


def resolve_sdk_dll(explicit: str | None = None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.exists():
            raise FileNotFoundError(f"SketchUpAPI.dll not found: {p}")
        return p
    for item in discover_sketchup_installs():
        if item.get("sdk_dll"):
            return Path(item["sdk_dll"])
    raise FileNotFoundError(
        "SketchUpAPI.dll not found. Install SketchUp 2021-2026 or set BIMMUX_SKETCHUP_API_DLL."
    )


class SketchUpCApi:
    """Thin typed wrapper around SketchUpAPI.dll (64-bit safe)."""

    def __init__(self, dll_path: Path):
        self.dll_path = dll_path
        self._dll_dir_handle = None
        if hasattr(os, "add_dll_directory"):
            self._dll_dir_handle = os.add_dll_directory(str(dll_path.parent))
        self.dll = ctypes.CDLL(str(dll_path))
        self._bind_signatures()
        self.dll.SUInitialize()
        self._closed = False

    def close(self) -> None:
        if not self._closed:
            self.dll.SUTerminate()
            self._closed = True
        if self._dll_dir_handle is not None:
            try:
                self._dll_dir_handle.close()
            except Exception:
                pass
            self._dll_dir_handle = None

    def __enter__(self) -> "SketchUpCApi":
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self.close()

    def _bind_signatures(self) -> None:
        vp = ctypes.c_void_p
        sz = ctypes.c_size_t
        cp = ctypes.c_char_p
        ci = ctypes.c_int
        cb = ctypes.c_bool
        cd = ctypes.c_double
        i64 = ctypes.c_int64
        P = ctypes.POINTER

        sigs: dict[str, tuple[list[Any], Any]] = {
            "SUInitialize": ([], None),
            "SUTerminate": ([], None),
            "SUGetAPIVersion": ([P(sz), P(sz)], None),
            # Strings
            "SUStringCreate": ([P(vp)], ci),
            "SUStringRelease": ([P(vp)], ci),
            "SUStringGetUTF8Length": ([vp, P(sz)], ci),
            "SUStringGetUTF8": ([vp, sz, cp, P(sz)], ci),
            # Model
            "SUModelCreate": ([P(vp)], ci),
            "SUModelCreateFromFileWithStatus": ([P(vp), cp, P(ci)], ci),
            "SUModelSaveToFile": ([vp, cp], ci),
            "SUModelRelease": ([P(vp)], ci),
            "SUModelGetName": ([vp, P(vp)], ci),
            "SUModelGetEntities": ([vp, P(vp)], ci),
            "SUModelGetNumLayers": ([vp, P(sz)], ci),
            "SUModelGetLayers": ([vp, sz, P(vp), P(sz)], ci),
            "SUModelAddLayers": ([vp, sz, P(vp)], ci),
            "SUModelGetNumMaterials": ([vp, P(sz)], ci),
            "SUModelGetMaterials": ([vp, sz, P(vp), P(sz)], ci),
            "SUModelAddMaterials": ([vp, sz, P(vp)], ci),
            "SUModelGetNumComponentDefinitions": ([vp, P(sz)], ci),
            # Entities
            "SUEntitiesGetNumFaces": ([vp, P(sz)], ci),
            "SUEntitiesGetFaces": ([vp, sz, P(vp), P(sz)], ci),
            "SUEntitiesGetNumGroups": ([vp, P(sz)], ci),
            "SUEntitiesGetGroups": ([vp, sz, P(vp), P(sz)], ci),
            "SUEntitiesGetNumInstances": ([vp, P(sz)], ci),
            "SUEntitiesGetInstances": ([vp, sz, P(vp), P(sz)], ci),
            "SUEntitiesAddGroup": ([vp, vp], ci),
            "SUEntitiesFill": ([vp, vp, cb], ci),
            # Group / ComponentInstance / ComponentDefinition
            "SUGroupCreate": ([P(vp)], ci),
            "SUGroupGetName": ([vp, P(vp)], ci),
            "SUGroupSetName": ([vp, cp], ci),
            "SUGroupGetTransform": ([vp, P(SUTransformation)], ci),
            "SUGroupSetTransform": ([vp, P(SUTransformation)], ci),
            "SUGroupGetEntities": ([vp, P(vp)], ci),
            "SUGroupToEntity": ([vp], vp),
            "SUGroupToDrawingElement": ([vp], vp),
            "SUComponentInstanceGetName": ([vp, P(vp)], ci),
            "SUComponentInstanceGetTransform": ([vp, P(SUTransformation)], ci),
            "SUComponentInstanceGetDefinition": ([vp, P(vp)], ci),
            "SUComponentInstanceToEntity": ([vp], vp),
            "SUComponentInstanceToDrawingElement": ([vp], vp),
            "SUComponentDefinitionGetName": ([vp, P(vp)], ci),
            "SUComponentDefinitionGetEntities": ([vp, P(vp)], ci),
            # Face & MeshHelper
            "SUFaceToDrawingElement": ([vp], vp),
            "SUFaceGetFrontMaterial": ([vp, P(vp)], ci),
            "SUMeshHelperCreate": ([P(vp), vp], ci),
            "SUMeshHelperRelease": ([P(vp)], ci),
            "SUMeshHelperGetNumTriangles": ([vp, P(sz)], ci),
            "SUMeshHelperGetNumVertices": ([vp, P(sz)], ci),
            "SUMeshHelperGetVertices": ([vp, sz, P(SUPoint3D), P(sz)], ci),
            "SUMeshHelperGetVertexIndices": ([vp, sz, P(sz), P(sz)], ci),
            # DrawingElement / Layer / Material
            "SUDrawingElementGetLayer": ([vp, P(vp)], ci),
            "SUDrawingElementSetLayer": ([vp, vp], ci),
            "SUDrawingElementGetMaterial": ([vp, P(vp)], ci),
            "SUDrawingElementSetMaterial": ([vp, vp], ci),
            "SULayerCreate": ([P(vp)], ci),
            "SULayerGetName": ([vp, P(vp)], ci),
            "SULayerSetName": ([vp, cp], ci),
            "SUMaterialCreate": ([P(vp)], ci),
            "SUMaterialGetName": ([vp, P(vp)], ci),
            "SUMaterialSetName": ([vp, cp], ci),
            "SUMaterialGetColor": ([vp, P(SUColor)], ci),
            "SUMaterialSetColor": ([vp, P(SUColor)], ci),
            "SUMaterialSetOpacity": ([vp, cd], ci),
            "SUMaterialGetOpacity": ([vp, P(cd)], ci),
            # Entity & AttributeDictionary
            "SUEntityGetPersistentID": ([vp, P(i64)], ci),
            "SUEntityGetAttributeDictionary": ([vp, cp, P(vp)], ci),
            "SUAttributeDictionaryGetNumKeys": ([vp, P(sz)], ci),
            "SUAttributeDictionaryGetKeys": ([vp, sz, P(vp), P(sz)], ci),
            "SUAttributeDictionaryGetValue": ([vp, cp, P(vp)], ci),
            "SUAttributeDictionarySetValue": ([vp, cp, vp], ci),
            "SUTypedValueCreate": ([P(vp)], ci),
            "SUTypedValueRelease": ([P(vp)], ci),
            "SUTypedValueGetType": ([vp, P(ci)], ci),
            "SUTypedValueGetString": ([vp, P(vp)], ci),
            "SUTypedValueSetString": ([vp, cp], ci),
            # GeometryInput
            "SUGeometryInputCreate": ([P(vp)], ci),
            "SUGeometryInputRelease": ([P(vp)], ci),
            "SUGeometryInputSetVertices": ([vp, sz, P(SUPoint3D)], ci),
            "SULoopInputCreate": ([P(vp)], ci),
            "SULoopInputRelease": ([P(vp)], ci),
            "SULoopInputAddVertexIndex": ([vp, sz], ci),
            "SUGeometryInputAddFace": ([vp, P(vp), P(sz)], ci),
        }
        for name, (argtypes, restype) in sigs.items():
            fn = getattr(self.dll, name)
            fn.argtypes = argtypes
            fn.restype = restype

    def api_version(self) -> str:
        maj = ctypes.c_size_t()
        min_ = ctypes.c_size_t()
        self.dll.SUGetAPIVersion(ctypes.byref(maj), ctypes.byref(min_))
        return f"{maj.value}.{min_.value}"

    def _read_su_string(self, getter, handle) -> str:
        s = ctypes.c_void_p()
        if self.dll.SUStringCreate(ctypes.byref(s)) != 0:
            return ""
        try:
            if getter(handle, ctypes.byref(s)) != 0:
                return ""
            return self._su_string_to_py(s)
        finally:
            self.dll.SUStringRelease(ctypes.byref(s))

    def _su_string_to_py(self, su_str: ctypes.c_void_p) -> str:
        n = ctypes.c_size_t()
        if self.dll.SUStringGetUTF8Length(su_str, ctypes.byref(n)) != 0 or n.value == 0:
            return ""
        buf = ctypes.create_string_buffer(n.value + 1)
        out_n = ctypes.c_size_t()
        if self.dll.SUStringGetUTF8(su_str, n.value + 1, buf, ctypes.byref(out_n)) != 0:
            return ""
        return buf.value.decode("utf-8", errors="replace")

    def get_layer_name(self, drawing_el: ctypes.c_void_p) -> str:
        lay = ctypes.c_void_p()
        if self.dll.SUDrawingElementGetLayer(drawing_el, ctypes.byref(lay)) != 0 or not lay.value:
            return "Untagged"
        name = self._read_su_string(self.dll.SULayerGetName, lay)
        if not name or name == "Layer0":
            return "Untagged"
        return name

    def get_material_info(self, drawing_el: ctypes.c_void_p) -> tuple[str, list[int] | None]:
        mat = ctypes.c_void_p()
        if self.dll.SUDrawingElementGetMaterial(drawing_el, ctypes.byref(mat)) != 0 or not mat.value:
            return "", None
        name = self._read_su_string(self.dll.SUMaterialGetName, mat)
        col = SUColor()
        rgb = None
        if self.dll.SUMaterialGetColor(mat, ctypes.byref(col)) == 0:
            rgb = [int(col.red), int(col.green), int(col.blue)]
        return name, rgb

    def get_bimmux_attrs(self, entity: ctypes.c_void_p) -> dict[str, str]:
        ad = ctypes.c_void_p()
        # Note: SUEntityGetAttributeDictionary returns SU_ERROR_NO_DATA (8) if absent
        if self.dll.SUEntityGetAttributeDictionary(entity, b"bimmux", ctypes.byref(ad)) != 0 or not ad.value:
            return {}
        n_keys = ctypes.c_size_t()
        if self.dll.SUAttributeDictionaryGetNumKeys(ad, ctypes.byref(n_keys)) != 0 or n_keys.value == 0:
            return {}
        arr = (ctypes.c_void_p * n_keys.value)()
        for i in range(n_keys.value):
            s = ctypes.c_void_p()
            self.dll.SUStringCreate(ctypes.byref(s))
            arr[i] = s
        count = ctypes.c_size_t()
        out: dict[str, str] = {}
        try:
            if self.dll.SUAttributeDictionaryGetKeys(ad, n_keys.value, arr, ctypes.byref(count)) == 0:
                for i in range(count.value):
                    k = self._su_string_to_py(ctypes.c_void_p(arr[i]))
                    if not k:
                        continue
                    tv = ctypes.c_void_p()
                    if self.dll.SUTypedValueCreate(ctypes.byref(tv)) == 0:
                        try:
                            if self.dll.SUAttributeDictionaryGetValue(ad, k.encode("utf-8"), ctypes.byref(tv)) == 0:
                                t_type = ctypes.c_int()
                                if self.dll.SUTypedValueGetType(tv, ctypes.byref(t_type)) == 0 and t_type.value == 9:
                                    out[k] = self._read_su_string(self.dll.SUTypedValueGetString, tv)
                        finally:
                            self.dll.SUTypedValueRelease(ctypes.byref(tv))
        finally:
            for i in range(n_keys.value):
                s = ctypes.c_void_p(arr[i])
                self.dll.SUStringRelease(ctypes.byref(s))
        return out

    def set_bimmux_attrs(self, entity: ctypes.c_void_p, attrs: dict[str, str]) -> None:
        if not attrs:
            return
        ad = ctypes.c_void_p()
        if self.dll.SUEntityGetAttributeDictionary(entity, b"bimmux", ctypes.byref(ad)) != 0 or not ad.value:
            return
        for k, v in attrs.items():
            if v is None:
                continue
            tv = ctypes.c_void_p()
            if self.dll.SUTypedValueCreate(ctypes.byref(tv)) == 0:
                try:
                    self.dll.SUTypedValueSetString(tv, str(v).encode("utf-8"))
                    self.dll.SUAttributeDictionarySetValue(ad, k.encode("utf-8"), tv)
                finally:
                    self.dll.SUTypedValueRelease(ctypes.byref(tv))


# ---------------------------------------------------------------------------
# 4x4 Column-Major Matrix Helpers
# ---------------------------------------------------------------------------

IDENTITY_4X4: tuple[float, ...] = (
    1.0, 0.0, 0.0, 0.0,
    0.0, 1.0, 0.0, 0.0,
    0.0, 0.0, 1.0, 0.0,
    0.0, 0.0, 0.0, 1.0,
)


def mat4_mul(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, ...]:
    """Multiply two column-major 4x4 matrices (A * B)."""
    out = [0.0] * 16
    for col in range(4):
        for row in range(4):
            out[col * 4 + row] = (
                a[0 * 4 + row] * b[col * 4 + 0]
                + a[1 * 4 + row] * b[col * 4 + 1]
                + a[2 * 4 + row] * b[col * 4 + 2]
                + a[3 * 4 + row] * b[col * 4 + 3]
            )
    return tuple(out)


def mat4_det3(m: tuple[float, ...]) -> float:
    return (
        m[0] * (m[5] * m[10] - m[9] * m[6])
        - m[4] * (m[1] * m[10] - m[9] * m[2])
        + m[8] * (m[1] * m[6] - m[5] * m[2])
    )


def mat4_transform_pt_mm(m: tuple[float, ...], x: float, y: float, z: float) -> tuple[float, float, float]:
    """Transform a point in SketchUp inches by column-major 4x4 matrix and return mm."""
    nx = m[0] * x + m[4] * y + m[8] * z + m[12]
    ny = m[1] * x + m[5] * y + m[9] * z + m[13]
    nz = m[2] * x + m[6] * y + m[10] * z + m[14]
    w = m[3] * x + m[7] * y + m[11] * z + m[15]
    if abs(w) > 1e-12 and abs(w - 1.0) > 1e-9:
        nx /= w
        ny /= w
        nz /= w
    return (nx * INCH_TO_MM, ny * INCH_TO_MM, nz * INCH_TO_MM)


# ---------------------------------------------------------------------------
# Category / Sync-Key / Mapping Utilities
# ---------------------------------------------------------------------------


def sanitize_sync_key(raw: str) -> str:
    s = re.sub(r"[^A-Za-z0-9._:/-]+", "_", raw.strip())
    s = re.sub(r"_+", "_", s).strip("_/")
    return (s or "skp/el")[:180]


def infer_category(tag: str, name: str) -> str:
    hay = f"{tag} {name}".lower()
    rules = [
        (("wall", "стен"), "OST_Walls"),
        (("floor", "slab", "перекрыт", "плит"), "OST_Floors"),
        (("roof", "кровл", "крыш"), "OST_Roofs"),
        (("ceiling", "потолок"), "OST_Ceilings"),
        (("column", "колонн"), "OST_Columns"),
        (("beam", "framing", "балк", "ригел"), "OST_StructuralFraming"),
        (("door", "двер"), "OST_Doors"),
        (("window", "окн", "витраж", "curtain"), "OST_Windows"),
        (("stair", "лестниц"), "OST_Stairs"),
        (("railing", "огражд"), "OST_StairsRailing"),
        (("furniture", "мебел"), "OST_Furniture"),
        (("topo", "site", "terrain", "рельеф"), "OST_Toposolid"),
        (("duct", "воздуховод"), "OST_DuctCurves"),
        (("pipe", "труб"), "OST_PipeCurves"),
    ]
    for keywords, cat in rules:
        if any(kw in hay for kw in keywords):
            return cat
    return "OST_GenericModel"


def match_mapping_rule(mapping: dict[str, Any] | None, tag: str, name: str) -> dict[str, Any]:
    if not mapping:
        return {}
    rules = mapping.get("rules") or mapping.get("layers") or []
    if isinstance(rules, dict):
        # dict format: { "LayerName": { ... } }
        for pat, cfg in rules.items():
            if fnmatch.fnmatchcase(tag.lower(), pat.lower()) or fnmatch.fnmatchcase(name.lower(), pat.lower()):
                return dict(cfg) if isinstance(cfg, dict) else {}
    elif isinstance(rules, list):
        for rule in rules:
            if not isinstance(rule, dict):
                continue
            pat = str(rule.get("layer") or rule.get("tag") or rule.get("match") or "*")
            if fnmatch.fnmatchcase(tag.lower(), pat.lower()) or fnmatch.fnmatchcase(name.lower(), pat.lower()):
                return dict(rule)
    return {}


# ---------------------------------------------------------------------------
# Mesh Collector & Welding
# ---------------------------------------------------------------------------


class _MeshBuilder:
    def __init__(self, weld_tol_mm: float = 0.05) -> None:
        self.inv_tol = 1.0 / max(weld_tol_mm, 1e-6)
        self.vert_map: dict[tuple[int, int, int], int] = {}
        self.vertices: list[list[float]] = []
        self.faces: list[list[int]] = []

    def add_vertex(self, pt: tuple[float, float, float]) -> int:
        key = (
            int(round(pt[0] * self.inv_tol)),
            int(round(pt[1] * self.inv_tol)),
            int(round(pt[2] * self.inv_tol)),
        )
        idx = self.vert_map.get(key)
        if idx is None:
            idx = len(self.vertices)
            self.vert_map[key] = idx
            self.vertices.append([round(pt[0], 3), round(pt[1], 3), round(pt[2], 3)])
        return idx

    def add_triangle(
        self,
        p0: tuple[float, float, float],
        p1: tuple[float, float, float],
        p2: tuple[float, float, float],
        flip: bool = False,
    ) -> None:
        i0 = self.add_vertex(p0)
        i1 = self.add_vertex(p1)
        i2 = self.add_vertex(p2)
        if i0 == i1 or i1 == i2 or i2 == i0:
            return
        if flip:
            self.faces.append([i0, i2, i1])
        else:
            self.faces.append([i0, i1, i2])


def _append_entities_faces(
    api: SketchUpCApi,
    entities: ctypes.c_void_p,
    xform: tuple[float, ...],
    mb: _MeshBuilder,
    mat_hint: list[str],
    recurse: bool = True,
) -> None:
    dll = api.dll
    flip = mat4_det3(xform) < 0.0

    # Faces at this level
    n_faces = ctypes.c_size_t()
    if dll.SUEntitiesGetNumFaces(entities, ctypes.byref(n_faces)) == 0 and n_faces.value > 0:
        f_arr = (ctypes.c_void_p * n_faces.value)()
        got = ctypes.c_size_t()
        if dll.SUEntitiesGetFaces(entities, n_faces.value, f_arr, ctypes.byref(got)) == 0:
            for i in range(got.value):
                face = ctypes.c_void_p(f_arr[i])
                if not mat_hint[0]:
                    fm = ctypes.c_void_p()
                    if dll.SUFaceGetFrontMaterial(face, ctypes.byref(fm)) == 0 and fm.value:
                        mat_hint[0] = api._read_su_string(dll.SUMaterialGetName, fm)
                mh = ctypes.c_void_p()
                if dll.SUMeshHelperCreate(ctypes.byref(mh), face) != 0 or not mh.value:
                    continue
                try:
                    nv = ctypes.c_size_t()
                    nt = ctypes.c_size_t()
                    dll.SUMeshHelperGetNumVertices(mh, ctypes.byref(nv))
                    dll.SUMeshHelperGetNumTriangles(mh, ctypes.byref(nt))
                    if nv.value == 0 or nt.value == 0:
                        continue
                    v_arr = (SUPoint3D * nv.value)()
                    v_got = ctypes.c_size_t()
                    dll.SUMeshHelperGetVertices(mh, nv.value, v_arr, ctypes.byref(v_got))
                    idx_len = nt.value * 3
                    i_arr = (ctypes.c_size_t * idx_len)()
                    i_got = ctypes.c_size_t()
                    dll.SUMeshHelperGetVertexIndices(mh, idx_len, i_arr, ctypes.byref(i_got))
                    pts_mm = [
                        mat4_transform_pt_mm(xform, v_arr[k].x, v_arr[k].y, v_arr[k].z)
                        for k in range(v_got.value)
                    ]
                    for t in range(0, i_got.value - 2, 3):
                        a, b, c = int(i_arr[t]), int(i_arr[t + 1]), int(i_arr[t + 2])
                        if a < len(pts_mm) and b < len(pts_mm) and c < len(pts_mm):
                            mb.add_triangle(pts_mm[a], pts_mm[b], pts_mm[c], flip=flip)
                finally:
                    dll.SUMeshHelperRelease(ctypes.byref(mh))

    if not recurse:
        return

    # Nested groups
    n_grp = ctypes.c_size_t()
    if dll.SUEntitiesGetNumGroups(entities, ctypes.byref(n_grp)) == 0 and n_grp.value > 0:
        g_arr = (ctypes.c_void_p * n_grp.value)()
        got = ctypes.c_size_t()
        if dll.SUEntitiesGetGroups(entities, n_grp.value, g_arr, ctypes.byref(got)) == 0:
            for i in range(got.value):
                g = ctypes.c_void_p(g_arr[i])
                tr = SUTransformation()
                dll.SUGroupGetTransform(g, ctypes.byref(tr))
                sub_m = mat4_mul(xform, tuple(tr.values))
                sub_e = ctypes.c_void_p()
                if dll.SUGroupGetEntities(g, ctypes.byref(sub_e)) == 0 and sub_e.value:
                    _append_entities_faces(api, sub_e, sub_m, mb, mat_hint, recurse=True)

    # Nested component instances
    n_inst = ctypes.c_size_t()
    if dll.SUEntitiesGetNumInstances(entities, ctypes.byref(n_inst)) == 0 and n_inst.value > 0:
        c_arr = (ctypes.c_void_p * n_inst.value)()
        got = ctypes.c_size_t()
        if dll.SUEntitiesGetInstances(entities, n_inst.value, c_arr, ctypes.byref(got)) == 0:
            for i in range(got.value):
                inst = ctypes.c_void_p(c_arr[i])
                tr = SUTransformation()
                dll.SUComponentInstanceGetTransform(inst, ctypes.byref(tr))
                sub_m = mat4_mul(xform, tuple(tr.values))
                defn = ctypes.c_void_p()
                if dll.SUComponentInstanceGetDefinition(inst, ctypes.byref(defn)) == 0 and defn.value:
                    sub_e = ctypes.c_void_p()
                    if dll.SUComponentDefinitionGetEntities(defn, ctypes.byref(sub_e)) == 0 and sub_e.value:
                        _append_entities_faces(api, sub_e, sub_m, mb, mat_hint, recurse=True)


# ---------------------------------------------------------------------------
# High-Level Headless Operations: inspect_skp, read_skp, write_skp
# ---------------------------------------------------------------------------


def inspect_skp(skp_path: Path, sdk_dll: Path | None = None) -> dict[str, Any]:
    dll_path = sdk_dll or resolve_sdk_dll()
    with SketchUpCApi(dll_path) as api:
        dll = api.dll
        m = ctypes.c_void_p()
        st = ctypes.c_int()
        rc = dll.SUModelCreateFromFileWithStatus(ctypes.byref(m), str(skp_path).encode("utf-8"), ctypes.byref(st))
        if rc != 0 or not m.value:
            raise RuntimeError(f"SUModelCreateFromFileWithStatus failed (code={rc}, status={st.value}) for {skp_path}")
        try:
            ents = ctypes.c_void_p()
            dll.SUModelGetEntities(m, ctypes.byref(ents))
            ng = ctypes.c_size_t()
            ni = ctypes.c_size_t()
            nf = ctypes.c_size_t()
            nd = ctypes.c_size_t()
            nl = ctypes.c_size_t()
            nm = ctypes.c_size_t()
            dll.SUEntitiesGetNumGroups(ents, ctypes.byref(ng))
            dll.SUEntitiesGetNumInstances(ents, ctypes.byref(ni))
            dll.SUEntitiesGetNumFaces(ents, ctypes.byref(nf))
            dll.SUModelGetNumComponentDefinitions(m, ctypes.byref(nd))
            dll.SUModelGetNumLayers(m, ctypes.byref(nl))
            dll.SUModelGetNumMaterials(m, ctypes.byref(nm))

            layers: list[str] = []
            if nl.value > 0:
                l_arr = (ctypes.c_void_p * nl.value)()
                got = ctypes.c_size_t()
                if dll.SUModelGetLayers(m, nl.value, l_arr, ctypes.byref(got)) == 0:
                    for i in range(got.value):
                        ln = api._read_su_string(dll.SULayerGetName, ctypes.c_void_p(l_arr[i]))
                        layers.append("Untagged" if (not ln or ln == "Layer0") else ln)

            materials: list[str] = []
            if nm.value > 0:
                m_arr = (ctypes.c_void_p * nm.value)()
                got = ctypes.c_size_t()
                if dll.SUModelGetMaterials(m, nm.value, m_arr, ctypes.byref(got)) == 0:
                    for i in range(got.value):
                        mn = api._read_su_string(dll.SUMaterialGetName, ctypes.c_void_p(m_arr[i]))
                        if mn:
                            materials.append(mn)

            sample: list[dict[str, Any]] = []
            if ng.value > 0:
                g_arr = (ctypes.c_void_p * ng.value)()
                got = ctypes.c_size_t()
                dll.SUEntitiesGetGroups(ents, ng.value, g_arr, ctypes.byref(got))
                for i in range(min(25, got.value)):
                    g = ctypes.c_void_p(g_arr[i])
                    de = dll.SUGroupToDrawingElement(g)
                    ent = dll.SUGroupToEntity(g)
                    pid = ctypes.c_int64()
                    dll.SUEntityGetPersistentID(ent, ctypes.byref(pid))
                    sample.append({
                        "type": "group",
                        "name": api._read_su_string(dll.SUGroupGetName, g),
                        "tag": api.get_layer_name(de),
                        "persistent_id": int(pid.value),
                        "bimmux": api.get_bimmux_attrs(ent),
                    })
            if ni.value > 0:
                c_arr = (ctypes.c_void_p * ni.value)()
                got = ctypes.c_size_t()
                dll.SUEntitiesGetInstances(ents, ni.value, c_arr, ctypes.byref(got))
                for i in range(min(25, got.value)):
                    c = ctypes.c_void_p(c_arr[i])
                    de = dll.SUComponentInstanceToDrawingElement(c)
                    ent = dll.SUComponentInstanceToEntity(c)
                    defn = ctypes.c_void_p()
                    dll.SUComponentInstanceGetDefinition(c, ctypes.byref(defn))
                    dname = api._read_su_string(dll.SUComponentDefinitionGetName, defn) if defn.value else ""
                    pid = ctypes.c_int64()
                    dll.SUEntityGetPersistentID(ent, ctypes.byref(pid))
                    sample.append({
                        "type": "component_instance",
                        "name": api._read_su_string(dll.SUComponentInstanceGetName, c) or dname,
                        "definition": dname,
                        "tag": api.get_layer_name(de),
                        "persistent_id": int(pid.value),
                        "bimmux": api.get_bimmux_attrs(ent),
                    })

            return {
                "ok": True,
                "file": str(skp_path.resolve()),
                "size_bytes": skp_path.stat().st_size,
                "sdk_api_version": api.api_version(),
                "load_status": int(st.value),
                "counts": {
                    "groups": int(ng.value),
                    "component_instances": int(ni.value),
                    "component_definitions": int(nd.value),
                    "loose_faces": int(nf.value),
                    "tags": len(layers),
                    "materials": len(materials),
                },
                "tags": layers,
                "materials": materials[:40],
                "sample_entities": sample,
            }
        finally:
            dll.SUModelRelease(ctypes.byref(m))


def read_skp(
    skp_path: Path,
    mapping: dict[str, Any] | None = None,
    default_level: str = "Level 1",
    tag_filter: str | None = None,
    source_id: str | None = None,
    sdk_dll: Path | None = None,
) -> dict[str, Any]:
    """Read a native .skp file headlessly into Scene/BIM IR v0.1."""
    dll_path = sdk_dll or resolve_sdk_dll()
    elements: list[dict[str, Any]] = []
    seen_keys: dict[str, int] = {}

    def _unique_key(base: str) -> str:
        k = sanitize_sync_key(base)
        cnt = seen_keys.get(k, 0)
        seen_keys[k] = cnt + 1
        return k if cnt == 0 else f"{k}_{cnt + 1}"

    def _tag_allowed(tag: str) -> bool:
        if not tag_filter:
            return True
        return fnmatch.fnmatchcase(tag.lower(), tag_filter.lower()) or tag_filter.lower() in tag.lower()

    with SketchUpCApi(dll_path) as api:
        dll = api.dll
        m = ctypes.c_void_p()
        st = ctypes.c_int()
        rc = dll.SUModelCreateFromFileWithStatus(ctypes.byref(m), str(skp_path).encode("utf-8"), ctypes.byref(st))
        if rc != 0 or not m.value:
            raise RuntimeError(f"Failed to load '{skp_path}' (SU error={rc}, status={st.value})")
        try:
            ents = ctypes.c_void_p()
            dll.SUModelGetEntities(m, ctypes.byref(ents))

            def _emit_container(
                kind_label: str,
                name: str,
                tag: str,
                mat_name: str,
                mat_rgb: list[int] | None,
                pid: int,
                bp_attrs: dict[str, str],
                mb: _MeshBuilder,
                extra_meta: dict[str, Any] | None = None,
            ) -> None:
                if not mb.faces or not _tag_allowed(tag):
                    return
                rule = match_mapping_rule(mapping, tag, name)
                raw_key = bp_attrs.get("sync_key") or f"skp/{tag}/{name or kind_label}_{pid}"
                sync_key = _unique_key(raw_key)
                category = (
                    bp_attrs.get("category")
                    or rule.get("category")
                    or infer_category(tag, name)
                )
                level = bp_attrs.get("level") or rule.get("level") or default_level
                params: dict[str, Any] = {}
                if isinstance(rule.get("parameters"), dict):
                    params.update(rule["parameters"])
                if bp_attrs.get("parameters_json"):
                    try:
                        parsed_p = json.loads(bp_attrs["parameters_json"])
                        if isinstance(parsed_p, dict):
                            params.update(parsed_p)
                    except Exception:
                        pass
                if "Comments" not in params:
                    params["Comments"] = f"SketchUp {kind_label} ({tag})"

                el: dict[str, Any] = {
                    "sync_key": sync_key,
                    "kind": "direct_shape",
                    "name": name or sync_key,
                    "layer": tag,
                    "level": level,
                    "category": category,
                    "mesh": {
                        "vertices": mb.vertices,
                        "faces": mb.faces,
                    },
                    "parameters": params,
                    "extensions": {
                        "sketchup": {
                            "entity_type": kind_label,
                            "tag": tag,
                            "persistent_id": pid,
                            "material": mat_name,
                            **(extra_meta or {}),
                        }
                    },
                }
                if mat_name:
                    el["material"] = mat_name
                if mat_rgb is not None:
                    el["extensions"]["sketchup"]["color_rgb"] = mat_rgb
                if bp_attrs.get("type_name"):
                    el["type_name"] = bp_attrs["type_name"]
                if bp_attrs.get("revit_unique_id"):
                    el["extensions"]["sketchup"]["revit_unique_id"] = bp_attrs["revit_unique_id"]
                elements.append(el)

            # 1. Top-level groups
            ng = ctypes.c_size_t()
            if dll.SUEntitiesGetNumGroups(ents, ctypes.byref(ng)) == 0 and ng.value > 0:
                g_arr = (ctypes.c_void_p * ng.value)()
                got = ctypes.c_size_t()
                dll.SUEntitiesGetGroups(ents, ng.value, g_arr, ctypes.byref(got))
                for i in range(got.value):
                    g = ctypes.c_void_p(g_arr[i])
                    de = dll.SUGroupToDrawingElement(g)
                    ent = dll.SUGroupToEntity(g)
                    name = api._read_su_string(dll.SUGroupGetName, g)
                    tag = api.get_layer_name(de)
                    mat_name, mat_rgb = api.get_material_info(de)
                    pid = ctypes.c_int64()
                    dll.SUEntityGetPersistentID(ent, ctypes.byref(pid))
                    bp_attrs = api.get_bimmux_attrs(ent)
                    tr = SUTransformation()
                    dll.SUGroupGetTransform(g, ctypes.byref(tr))
                    sub_e = ctypes.c_void_p()
                    mb = _MeshBuilder()
                    mat_hint = [mat_name]
                    if dll.SUGroupGetEntities(g, ctypes.byref(sub_e)) == 0 and sub_e.value:
                        _append_entities_faces(api, sub_e, tuple(tr.values), mb, mat_hint, recurse=True)
                    _emit_container(
                        "group", name, tag, mat_hint[0], mat_rgb, int(pid.value), bp_attrs, mb
                    )

            # 2. Top-level component instances
            ni = ctypes.c_size_t()
            if dll.SUEntitiesGetNumInstances(ents, ctypes.byref(ni)) == 0 and ni.value > 0:
                c_arr = (ctypes.c_void_p * ni.value)()
                got = ctypes.c_size_t()
                dll.SUEntitiesGetInstances(ents, ni.value, c_arr, ctypes.byref(got))
                for i in range(got.value):
                    inst = ctypes.c_void_p(c_arr[i])
                    de = dll.SUComponentInstanceToDrawingElement(inst)
                    ent = dll.SUComponentInstanceToEntity(inst)
                    defn = ctypes.c_void_p()
                    dll.SUComponentInstanceGetDefinition(inst, ctypes.byref(defn))
                    dname = api._read_su_string(dll.SUComponentDefinitionGetName, defn) if defn.value else ""
                    iname = api._read_su_string(dll.SUComponentInstanceGetName, inst)
                    name = iname or dname
                    tag = api.get_layer_name(de)
                    mat_name, mat_rgb = api.get_material_info(de)
                    pid = ctypes.c_int64()
                    dll.SUEntityGetPersistentID(ent, ctypes.byref(pid))
                    bp_attrs = api.get_bimmux_attrs(ent)
                    tr = SUTransformation()
                    dll.SUComponentInstanceGetTransform(inst, ctypes.byref(tr))
                    mb = _MeshBuilder()
                    mat_hint = [mat_name]
                    if defn.value:
                        sub_e = ctypes.c_void_p()
                        if dll.SUComponentDefinitionGetEntities(defn, ctypes.byref(sub_e)) == 0 and sub_e.value:
                            _append_entities_faces(api, sub_e, tuple(tr.values), mb, mat_hint, recurse=True)
                    _emit_container(
                        "component_instance",
                        name,
                        tag,
                        mat_hint[0],
                        mat_rgb,
                        int(pid.value),
                        bp_attrs,
                        mb,
                        extra_meta={"definition": dname},
                    )

            # 3. Loose top-level faces grouped by Tag
            nf = ctypes.c_size_t()
            if dll.SUEntitiesGetNumFaces(ents, ctypes.byref(nf)) == 0 and nf.value > 0:
                f_arr = (ctypes.c_void_p * nf.value)()
                got = ctypes.c_size_t()
                dll.SUEntitiesGetFaces(ents, nf.value, f_arr, ctypes.byref(got))
                loose_by_tag: dict[str, tuple[_MeshBuilder, str]] = {}
                for i in range(got.value):
                    face = ctypes.c_void_p(f_arr[i])
                    de = dll.SUFaceToDrawingElement(face)
                    tag = api.get_layer_name(de)
                    if not _tag_allowed(tag):
                        continue
                    mb, mname = loose_by_tag.get(tag, (_MeshBuilder(), ""))
                    if not mname:
                        fm = ctypes.c_void_p()
                        if dll.SUFaceGetFrontMaterial(face, ctypes.byref(fm)) == 0 and fm.value:
                            mname = api._read_su_string(dll.SUMaterialGetName, fm)
                    mh = ctypes.c_void_p()
                    if dll.SUMeshHelperCreate(ctypes.byref(mh), face) == 0 and mh.value:
                        try:
                            nv = ctypes.c_size_t()
                            nt = ctypes.c_size_t()
                            dll.SUMeshHelperGetNumVertices(mh, ctypes.byref(nv))
                            dll.SUMeshHelperGetNumTriangles(mh, ctypes.byref(nt))
                            if nv.value > 0 and nt.value > 0:
                                v_arr = (SUPoint3D * nv.value)()
                                v_got = ctypes.c_size_t()
                                dll.SUMeshHelperGetVertices(mh, nv.value, v_arr, ctypes.byref(v_got))
                                idx_len = nt.value * 3
                                i_arr = (ctypes.c_size_t * idx_len)()
                                i_got = ctypes.c_size_t()
                                dll.SUMeshHelperGetVertexIndices(mh, idx_len, i_arr, ctypes.byref(i_got))
                                pts_mm = [
                                    (v_arr[k].x * INCH_TO_MM, v_arr[k].y * INCH_TO_MM, v_arr[k].z * INCH_TO_MM)
                                    for k in range(v_got.value)
                                ]
                                for t in range(0, i_got.value - 2, 3):
                                    a, b, c = int(i_arr[t]), int(i_arr[t + 1]), int(i_arr[t + 2])
                                    if a < len(pts_mm) and b < len(pts_mm) and c < len(pts_mm):
                                        mb.add_triangle(pts_mm[a], pts_mm[b], pts_mm[c], flip=False)
                        finally:
                            dll.SUMeshHelperRelease(ctypes.byref(mh))
                    loose_by_tag[tag] = (mb, mname)

                for tag, (mb, mname) in loose_by_tag.items():
                    _emit_container("loose_faces", f"loose_{tag}", tag, mname, None, 0, {}, mb)

        finally:
            dll.SUModelRelease(ctypes.byref(m))

    return {
        "schema_version": "0.1",
        "units": "mm",
        "coordinate_system": "internal",
        "source": {
            "id": source_id or f"sketchup:{skp_path.stem}",
            "tool": "sketchup",
            "version": _bimmux_version(),
            "file": str(skp_path.resolve()),
        },
        "elements": elements,
    }


# ---------------------------------------------------------------------------
# IR -> Mesh Triangulation Helpers (for write_skp)
# ---------------------------------------------------------------------------


def _box_mesh(pmin: tuple[float, float, float], pmax: tuple[float, float, float]) -> tuple[list[list[float]], list[list[int]]]:
    x0, y0, z0 = pmin
    x1, y1, z1 = pmax
    verts = [
        [x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0],
        [x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1],
    ]
    faces = [
        [0, 3, 2], [0, 2, 1],
        [4, 5, 6], [4, 6, 7],
        [0, 1, 5], [0, 5, 4],
        [1, 2, 6], [1, 6, 5],
        [2, 3, 7], [2, 7, 6],
        [3, 0, 4], [3, 4, 7],
    ]
    return verts, faces


def _extrude_polygon(pts_2d: list[tuple[float, float]], z0: float, z1: float) -> tuple[list[list[float]], list[list[int]]]:
    if len(pts_2d) >= 2 and math.hypot(pts_2d[0][0] - pts_2d[-1][0], pts_2d[0][1] - pts_2d[-1][1]) < 1e-3:
        pts_2d = pts_2d[:-1]
    n = len(pts_2d)
    if n < 3:
        return [], []
    # Ensure CCW winding
    area2 = sum(pts_2d[i][0] * pts_2d[(i + 1) % n][1] - pts_2d[(i + 1) % n][0] * pts_2d[i][1] for i in range(n))
    if area2 < 0:
        pts_2d = list(reversed(pts_2d))
    verts: list[list[float]] = []
    for x, y in pts_2d:
        verts.append([x, y, z0])
    for x, y in pts_2d:
        verts.append([x, y, z1])
    faces: list[list[int]] = []
    # Bottom & top fan
    for i in range(1, n - 1):
        faces.append([0, i + 1, i])
        faces.append([n, n + i, n + i + 1])
    # Sides
    for i in range(n):
        j = (i + 1) % n
        faces.append([i, j, n + j])
        faces.append([i, n + j, n + i])
    return verts, faces


def _oriented_prism(
    p0: list[float], p1: list[float], width: float, z0: float, z1: float
) -> tuple[list[list[float]], list[list[int]]]:
    dx, dy = p1[0] - p0[0], p1[1] - p0[1]
    length = math.hypot(dx, dy)
    if length < 1e-3:
        return [], []
    nx, ny = (-dy / length) * (width * 0.5), (dx / length) * (width * 0.5)
    pts = [
        (p0[0] - nx, p0[1] - ny),
        (p1[0] - nx, p1[1] - ny),
        (p1[0] + nx, p1[1] + ny),
        (p0[0] + nx, p0[1] + ny),
    ]
    return _extrude_polygon(pts, z0, z1)


def _curve_endpoints(curve: dict[str, Any] | None) -> tuple[list[float], list[float]] | None:
    if not isinstance(curve, dict):
        return None
    if "start" in curve and "end" in curve:
        return [float(v) for v in curve["start"]], [float(v) for v in curve["end"]]
    pts = curve.get("points")
    if isinstance(pts, list) and len(pts) >= 2:
        return [float(v) for v in pts[0]], [float(v) for v in pts[-1]]
    return None


def _loop_points_2d(boundary: dict[str, Any] | None) -> tuple[list[tuple[float, float]], float]:
    if not isinstance(boundary, dict):
        return [], 0.0
    pts_2d: list[tuple[float, float]] = []
    z_val = 0.0
    if isinstance(boundary.get("points"), list) and boundary["points"]:
        z_val = float(boundary["points"][0][2])
        pts_2d = [(float(p[0]), float(p[1])) for p in boundary["points"]]
        return pts_2d, z_val
    curves = boundary.get("curves") or []
    for c in curves:
        ep = _curve_endpoints(c)
        if ep:
            if not pts_2d:
                z_val = ep[0][2]
            pts_2d.append((ep[0][0], ep[0][1]))
    return pts_2d, z_val


def element_to_mesh_mm(el: dict[str, Any], scale: float, level_elevs: dict[str, float]) -> tuple[list[list[float]], list[list[int]]]:
    """Convert any Scene/BIM IR v0.1 element into triangle mesh (vertices_mm, faces)."""
    kind = str(el.get("kind", "")).lower()

    # Direct explicit mesh (direct_shape, component_family, fallback_mesh)
    mesh = el.get("mesh") or el.get("fallback_mesh")
    if isinstance(mesh, dict) and mesh.get("vertices") and mesh.get("faces"):
        verts = [[float(c) * scale for c in v] for v in mesh["vertices"]]
        faces: list[list[int]] = []
        for f in mesh["faces"]:
            if len(f) == 3:
                faces.append([int(f[0]), int(f[1]), int(f[2])])
            elif len(f) > 3:
                for i in range(1, len(f) - 1):
                    faces.append([int(f[0]), int(f[i]), int(f[i + 1])])
        return verts, faces

    lvl_z = level_elevs.get(str(el.get("level", "")), 0.0)
    base_off = float(el.get("base_offset") or el.get("offset") or 0.0) * scale

    if kind == "wall":
        ep = _curve_endpoints(el.get("curve"))
        if ep:
            p0 = [c * scale for c in ep[0]]
            p1 = [c * scale for c in ep[1]]
            z0 = (p0[2] if abs(p0[2]) > 1e-3 else lvl_z) + base_off
            h = float(el.get("height") or 3000.0) * scale
            return _oriented_prism(p0, p1, 200.0, z0, z0 + h)

    if kind in ("floor", "roof", "ceiling", "toposolid"):
        pts2d, bz = _loop_points_2d(el.get("boundary"))
        if pts2d:
            pts2d = [(x * scale, y * scale) for x, y in pts2d]
            z_top = (bz * scale if abs(bz) > 1e-3 else lvl_z) + base_off
            thick = float(el.get("thickness") or 220.0) * scale
            return _extrude_polygon(pts2d, z_top - thick, z_top)

    if kind == "column":
        bp = el.get("base_point") or el.get("location")
        if isinstance(bp, list) and len(bp) >= 3:
            cx, cy, cz = float(bp[0]) * scale, float(bp[1]) * scale, float(bp[2]) * scale
            z0 = (cz if abs(cz) > 1e-3 else lvl_z) + base_off
            h = float(el.get("height") or 3200.0) * scale
            return _box_mesh((cx - 200.0, cy - 200.0, z0), (cx + 200.0, cy + 200.0, z0 + h))

    if kind == "beam":
        ep = _curve_endpoints(el.get("curve"))
        if ep:
            p0 = [c * scale for c in ep[0]]
            p1 = [c * scale for c in ep[1]]
            z_top = (p0[2] if abs(p0[2]) > 1e-3 else (lvl_z + 3000.0)) + base_off
            return _oriented_prism(p0, p1, 250.0, z_top - 400.0, z_top)

    if kind == "family_instance":
        loc = el.get("location")
        if isinstance(loc, list) and len(loc) >= 3:
            cx, cy, cz = float(loc[0]) * scale, float(loc[1]) * scale, float(loc[2]) * scale
            return _box_mesh((cx - 250.0, cy - 250.0, cz), (cx + 250.0, cy + 250.0, cz + 800.0))

    return [], []


_KIND_DEFAULT_RGB: dict[str, tuple[int, int, int]] = {
    "wall": (212, 212, 216),
    "floor": (176, 180, 188),
    "roof": (150, 156, 166),
    "ceiling": (232, 232, 236),
    "toposolid": (164, 178, 152),
    "column": (110, 118, 130),
    "beam": (88, 98, 112),
    "direct_shape": (186, 194, 204),
    "family_instance": (196, 172, 144),
}


def resolve_element_color(el: dict[str, Any]) -> tuple[int, int, int]:
    anns = el.get("annotations") or []
    for ann in reversed(anns):
        if isinstance(ann, dict):
            rgb = ann.get("color_rgb")
            if isinstance(rgb, list) and len(rgb) >= 3:
                return (int(rgb[0]), int(rgb[1]), int(rgb[2]))
    ext_su = (el.get("extensions") or {}).get("sketchup") or {}
    if isinstance(ext_su.get("color_rgb"), list) and len(ext_su["color_rgb"]) >= 3:
        c = ext_su["color_rgb"]
        return (int(c[0]), int(c[1]), int(c[2]))
    return _KIND_DEFAULT_RGB.get(str(el.get("kind", "")).lower(), (186, 194, 204))


def write_skp(ir_doc: dict[str, Any], out_path: Path, sdk_dll: Path | None = None) -> dict[str, Any]:
    """Write a Scene/BIM IR v0.1 document headlessly into a native .skp file."""
    dll_path = sdk_dll or resolve_sdk_dll()
    scale = 1000.0 if str(ir_doc.get("units", "mm")).lower() == "m" else 1.0
    elements = ir_doc.get("elements") or []
    source_id = str((ir_doc.get("source") or {}).get("id", "bimmux"))

    level_elevs: dict[str, float] = {}
    for el in elements:
        if str(el.get("kind", "")).lower() == "level":
            nm = str(el.get("name") or el.get("sync_key") or "")
            if nm and el.get("elevation") is not None:
                level_elevs[nm] = float(el["elevation"]) * scale

    out_path.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    skipped = 0

    with SketchUpCApi(dll_path) as api:
        dll = api.dll
        m = ctypes.c_void_p()
        if dll.SUModelCreate(ctypes.byref(m)) != 0:
            raise RuntimeError("SUModelCreate failed")
        try:
            ents = ctypes.c_void_p()
            dll.SUModelGetEntities(m, ctypes.byref(ents))

            layer_cache: dict[str, ctypes.c_void_p] = {}
            mat_cache: dict[str, ctypes.c_void_p] = {}

            def _get_or_create_layer(tag_name: str) -> ctypes.c_void_p:
                if tag_name in layer_cache:
                    return layer_cache[tag_name]
                lay = ctypes.c_void_p()
                dll.SULayerCreate(ctypes.byref(lay))
                dll.SULayerSetName(lay, tag_name.encode("utf-8"))
                arr = (ctypes.c_void_p * 1)(lay)
                dll.SUModelAddLayers(m, 1, arr)
                layer_cache[tag_name] = lay
                return lay

            def _get_or_create_mat(name: str, rgb: tuple[int, int, int]) -> ctypes.c_void_p:
                key = f"{name}_{rgb[0]}_{rgb[1]}_{rgb[2]}"
                if key in mat_cache:
                    return mat_cache[key]
                mat = ctypes.c_void_p()
                dll.SUMaterialCreate(ctypes.byref(mat))
                dll.SUMaterialSetName(mat, key.encode("utf-8"))
                col = SUColor(rgb[0], rgb[1], rgb[2], 255)
                dll.SUMaterialSetColor(mat, ctypes.byref(col))
                arr = (ctypes.c_void_p * 1)(mat)
                dll.SUModelAddMaterials(m, 1, arr)
                mat_cache[key] = mat
                return mat

            for el in elements:
                verts_mm, faces = element_to_mesh_mm(el, scale, level_elevs)
                if not verts_mm or not faces:
                    skipped += 1
                    continue

                sync_key = str(el.get("sync_key", f"el_{written}"))
                kind = str(el.get("kind", "direct_shape"))
                tag_name = str(el.get("layer") or f"BIMMUX::{kind.capitalize()}")
                rgb = resolve_element_color(el)
                mat_label = str(el.get("material") or f"bp_{kind}")

                grp = ctypes.c_void_p()
                if dll.SUGroupCreate(ctypes.byref(grp)) != 0:
                    skipped += 1
                    continue
                dll.SUEntitiesAddGroup(ents, grp)
                dll.SUGroupSetName(grp, str(el.get("name") or sync_key).encode("utf-8"))

                de = dll.SUGroupToDrawingElement(grp)
                dll.SUDrawingElementSetLayer(de, _get_or_create_layer(tag_name))
                dll.SUDrawingElementSetMaterial(de, _get_or_create_mat(mat_label, rgb))

                ent = dll.SUGroupToEntity(grp)
                attrs: dict[str, str] = {
                    "sync_key": sync_key,
                    "source_id": source_id,
                    "kind": kind,
                    "category": str(el.get("category") or infer_category(tag_name, sync_key)),
                    "level": str(el.get("level") or "Level 1"),
                }
                if el.get("type_name"):
                    attrs["type_name"] = str(el["type_name"])
                revit_meta = el.get("revit") or {}
                if isinstance(revit_meta, dict) and revit_meta.get("unique_id"):
                    attrs["revit_unique_id"] = str(revit_meta["unique_id"])
                if isinstance(el.get("parameters"), dict) and el["parameters"]:
                    attrs["parameters_json"] = json.dumps(el["parameters"], ensure_ascii=False)
                api.set_bimmux_attrs(ent, attrs)

                gents = ctypes.c_void_p()
                dll.SUGroupGetEntities(grp, ctypes.byref(gents))
                gi = ctypes.c_void_p()
                dll.SUGeometryInputCreate(ctypes.byref(gi))
                try:
                    pts = (SUPoint3D * len(verts_mm))()
                    for idx, v in enumerate(verts_mm):
                        pts[idx] = SUPoint3D(v[0] * MM_TO_INCH, v[1] * MM_TO_INCH, v[2] * MM_TO_INCH)
                    dll.SUGeometryInputSetVertices(gi, len(verts_mm), pts)

                    for f in faces:
                        if len(f) < 3 or f[0] == f[1] or f[1] == f[2] or f[2] == f[0]:
                            continue
                        loop = ctypes.c_void_p()
                        dll.SULoopInputCreate(ctypes.byref(loop))
                        for vi in f[:3]:
                            dll.SULoopInputAddVertexIndex(loop, int(vi))
                        fidx = ctypes.c_size_t()
                        rc_f = dll.SUGeometryInputAddFace(gi, ctypes.byref(loop), ctypes.byref(fidx))
                        if rc_f != 0 and loop.value:
                            dll.SULoopInputRelease(ctypes.byref(loop))

                    dll.SUEntitiesFill(gents, gi, True)
                finally:
                    dll.SUGeometryInputRelease(ctypes.byref(gi))
                written += 1

            rc = dll.SUModelSaveToFile(m, str(out_path).encode("utf-8"))
            if rc != 0:
                raise RuntimeError(f"SUModelSaveToFile failed (code={rc}) for {out_path}")
        finally:
            dll.SUModelRelease(ctypes.byref(m))

    return {
        "ok": True,
        "out": str(out_path.resolve()),
        "size_bytes": out_path.stat().st_size,
        "groups_written": written,
        "elements_skipped": skipped,
        "layers_created": len(layer_cache),
        "materials_created": len(mat_cache),
    }
