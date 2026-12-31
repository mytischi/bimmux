"""End-to-end & contract tests for `bimmux pack-scene --scene-json`, headless `bimmux render`,
the Cockpit Viewport Stage (`ui/viewer_template.html`), WebGPU/Three.js bundles, and ARC-77/ARC-79 HUD.
"""

from __future__ import annotations

import copy
import json
import math
import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Any

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
UI_DIR = REPO_ROOT / "ui"
TEMPLATE_PATH = UI_DIR / "viewer_template.html"


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _find_bimmux_exe() -> Path | None:
    env_bin = os.environ.get("BIMMUX_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for rel in (
        "target/release/bimmux.exe",
        "target/release/bimmux",
        "target/debug/bimmux.exe",
        "target/debug/bimmux",
    ):
        cand = REPO_ROOT / rel
        if cand.is_file():
            return cand
    found = shutil.which("bimmux")
    return Path(found) if found else None


def _require_bimmux_exe() -> Path:
    exe = _find_bimmux_exe()
    if exe is None:
        if os.environ.get("BIMMUX_REQUIRE_BIN") == "1":
            pytest.fail("BIMMUX_REQUIRE_BIN=1 but bimmux binary was not found")
        pytest.skip("bimmux Rust binary not built in this environment")
    return exe


def _compile_scene(
    doc: dict[str, Any],
    *,
    compare_doc: dict[str, Any] | None = None,
    base_doc: dict[str, Any] | None = None,
    clash: bool = False,
    title: str | None = None,
    mode: str | None = None,
    tmp_path: Path | None = None,
) -> dict[str, Any]:
    exe = _require_bimmux_exe()
    cmd = [str(exe), "pack-scene", "-", "--scene-json"]
    if compare_doc is not None:
        assert tmp_path is not None
        cmp_p = tmp_path / "compare.ir.json"
        cmp_p.write_text(json.dumps(compare_doc), encoding="utf-8")
        cmd.extend(["--compare", str(cmp_p)])
    if base_doc is not None:
        assert tmp_path is not None
        base_p = tmp_path / "base.ir.json"
        base_p.write_text(json.dumps(base_doc), encoding="utf-8")
        cmd.extend(["--base", str(base_p)])
    if clash:
        cmd.append("--clash")
    if title:
        cmd.extend(["--title", title])
    if mode:
        cmd.extend(["--mode", mode])
    proc = subprocess.run(
        cmd,
        input=json.dumps(doc),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=30,
        check=False,
    )
    assert proc.returncode == 0, f"bimmux pack-scene --scene-json failed ({proc.returncode}): {proc.stderr}"
    return json.loads(proc.stdout)


def _assert_valid_mesh(mesh: dict[str, Any]) -> None:
    verts = mesh["vertices"]
    idxs = mesh["indices"]
    assert len(verts) >= 9 and len(verts) % 3 == 0
    assert len(idxs) >= 3 and len(idxs) % 3 == 0
    assert all(math.isfinite(v) for v in verts)
    n_verts = len(verts) // 3
    for idx in idxs:
        assert isinstance(idx, int) and 0 <= idx < n_verts


def _extract_bootstrap_json(html_str: str) -> dict[str, Any]:
    m = re.search(
        r'<script id="bimmux-bootstrap" type="application/json">(.*?)</script>',
        html_str,
        flags=re.DOTALL,
    )
    assert m is not None, "Missing bimmux-bootstrap JSON script block"
    return json.loads(m.group(1))


def _line(p0: list[float], p1: list[float]) -> dict[str, Any]:
    return {"type": "line", "start": p0, "end": p1}


def _rect_loop(x0: float, y0: float, x1: float, y1: float, z: float, ccw: bool = True) -> list[dict[str, Any]]:
    pts = [[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
    if not ccw:
        pts.reverse()
    return [_line(pts[i], pts[(i + 1) % 4]) for i in range(4)]


# ---------------------------------------------------------------------------
# 1. Pure-Rust Scene Compilation, Unit Normalization & 3D Diff
# ---------------------------------------------------------------------------


def test_all_ir_kinds_solid_mesh_extraction_and_unit_normalization() -> None:
    doc_mm: dict[str, Any] = {
        "schema_version": "0.2",
        "units": "mm",
        "source": {"id": "test:all-kinds"},
        "elements": [
            {"sync_key": "level/L01", "kind": "level", "name": "L01", "elevation": 0},
            {"sync_key": "level/L02", "kind": "level", "name": "L02", "elevation": 3600},
            {"sync_key": "grid/A", "kind": "grid", "name": "A", "curve": _line([0, -1000, 0], [0, 9000, 0])},
            {"sync_key": "wall/straight", "kind": "wall", "level": "L01", "top_level": "L02", "curve": _line([0, 0, 0], [6000, 0, 0])},
            {"sync_key": "floor/L01", "kind": "floor", "level": "L01", "thickness_mm": 250, "boundary": _rect_loop(0, 0, 6000, 5000, 0), "openings": [_rect_loop(1500, 1500, 3000, 3000, 0, ccw=False)]},
            {"sync_key": "roof/R1", "kind": "roof", "level": "L02", "thickness_mm": 200, "boundary": _rect_loop(0, 0, 6000, 5000, 3600)},
            {"sync_key": "col/C1", "kind": "column", "level": "L01", "base_point": [3000, 2500, 0], "height": 3600},
            {"sync_key": "beam/B1", "kind": "beam", "level": "L02", "curve": _line([0, 2500, 3600], [6000, 2500, 3600])},
            {"sync_key": "pipe/P1", "kind": "pipe", "level": "L01", "diameter_mm": 110, "insulation_mm": 20, "curve": _line([500, 1000, 2800], [5500, 1000, 2800])},
            {"sync_key": "duct/D1", "kind": "duct", "level": "L01", "width_mm": 400, "height_mm": 250, "curve": _line([500, 2000, 3000], [5500, 2000, 3000])},
            {"sync_key": "tray/T1", "kind": "cable_tray", "level": "L01", "width_mm": 300, "height_mm": 100, "curve": _line([500, 3000, 2900], [5500, 3000, 2900])},
            {"sync_key": "conduit/K1", "kind": "conduit", "level": "L01", "diameter_mm": 32, "curve": _line([500, 3500, 2950], [5500, 3500, 2950])},
            {"sync_key": "equip/AHU1", "kind": "mep_equipment", "level": "L01", "location": [1000, 4000, 0], "width_mm": 1000, "depth_mm": 800, "height_mm": 1400},
        ],
    }
    scene = _compile_scene(doc_mm)
    assert scene["viewer_schema_version"] == "0.1"
    assert scene["units_scene"] == "m"
    assert scene["summary"]["total"] == len(doc_mm["elements"])
    by_sk = {el["sync_key"]: el for el in scene["elements"]}
    for sk in ("wall/straight", "floor/L01", "roof/R1", "col/C1", "beam/B1", "pipe/P1", "duct/D1", "tray/T1", "conduit/K1", "equip/AHU1"):
        assert by_sk[sk]["meshes"], f"Expected meshes for {sk}"
        for m in by_sk[sk]["meshes"]:
            _assert_valid_mesh(m)
    assert len(by_sk["pipe/P1"]["meshes"]) == 2  # solid + insulation sleeve
    assert by_sk["grid/A"]["lines"]
    assert by_sk["level/L01"]["lines"]

    # Units in meters must produce identical scene bounding box
    doc_m = {
        "schema_version": "0.1",
        "units": "m",
        "elements": [
            {"sync_key": "w1", "kind": "wall", "height": 3.0, "thickness_mm": 200, "curve": _line([0, 0, 0], [6.0, 0, 0])},
        ],
    }
    doc_mm_1 = {
        "schema_version": "0.1",
        "units": "mm",
        "elements": [
            {"sync_key": "w1", "kind": "wall", "height": 3000.0, "thickness_mm": 200, "curve": _line([0, 0, 0], [6000.0, 0, 0])},
        ],
    }
    s_m = _compile_scene(doc_m)
    s_mm = _compile_scene(doc_mm_1)
    assert s_m["bbox_m"] == s_mm["bbox_m"]


def test_arc56_roof_extrudes_up_and_floor_extrudes_down() -> None:
    """ARC-56: Roofs extrude UP [z, z+thick] and floors DOWN [z-thick, z]."""
    doc = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"sync_key": "lvl/L2", "kind": "level", "name": "L2", "elevation": 3000},
            {"sync_key": "floor/F1", "kind": "floor", "level": "L2", "thickness_mm": 200, "boundary": _rect_loop(0, 0, 4000, 4000, 3000)},
            {"sync_key": "roof/R1", "kind": "roof", "level": "L2", "thickness_mm": 200, "boundary": _rect_loop(0, 0, 4000, 4000, 3000)},
        ],
    }
    scene = _compile_scene(doc)
    by_sk = {el["sync_key"]: el for el in scene["elements"]}
    assert by_sk["floor/F1"]["bbox_m"]["min"][2] == pytest.approx(2.8, abs=1e-3)
    assert by_sk["floor/F1"]["bbox_m"]["max"][2] == pytest.approx(3.0, abs=1e-3)
    assert by_sk["roof/R1"]["bbox_m"]["min"][2] == pytest.approx(3.0, abs=1e-3)
    assert by_sk["roof/R1"]["bbox_m"]["max"][2] == pytest.approx(3.2, abs=1e-3)


def test_scene_diff_classifies_added_modified_removed_and_unchanged(tmp_path: Path) -> None:
    base = {
        "schema_version": "0.2",
        "units": "mm",
        "elements": [
            {"sync_key": "w/unchanged", "kind": "wall", "height": 3000, "curve": _line([0, 0, 0], [3000, 0, 0])},
            {"sync_key": "w/meta", "kind": "wall", "height": 3000, "curve": _line([0, 2000, 0], [3000, 2000, 0]), "parameters": {"Mark": "A"}},
            {"sync_key": "w/geom", "kind": "wall", "height": 3000, "curve": _line([0, 4000, 0], [3000, 4000, 0])},
            {"sync_key": "w/removed", "kind": "wall", "height": 3000, "curve": _line([0, 6000, 0], [3000, 6000, 0])},
        ],
    }
    curr = copy.deepcopy(base)
    curr["elements"][1]["parameters"]["Mark"] = "B"
    curr["elements"][2]["height"] = 4200
    curr["elements"].pop(3)
    curr["elements"].append({"sync_key": "w/added", "kind": "wall", "height": 3000, "curve": _line([0, 8000, 0], [3000, 8000, 0])})

    scene = _compile_scene(curr, compare_doc=base, tmp_path=tmp_path)
    assert scene["has_diff"] is True
    assert scene["default_mode"] == "diff"
    assert scene["summary"]["diff"] == {
        "added": 1,
        "modified_geom": 1,
        "modified_meta": 1,
        "removed": 1,
        "unchanged": 1,
    }
    by_sk = {el["sync_key"]: el for el in scene["elements"]}
    assert by_sk["w/added"]["diff_status"] == "added"
    assert by_sk["w/geom"]["diff_status"] == "modified_geom"
    assert by_sk["w/meta"]["diff_status"] == "modified_meta"
    assert by_sk["w/removed"]["diff_status"] == "removed"
    assert by_sk["w/unchanged"]["diff_status"] == "unchanged"


def test_ir_v03_parametric_nested_connectors_symbols_and_bpv1() -> None:
    exe = _require_bimmux_exe()
    doc: dict[str, Any] = {
        "schema_version": "0.3",
        "units": "mm",
        "source": {"id": "test:v03"},
        "materials": [
            {"name": "Oak", "color_rgb": [180, 130, 80]},
            {"name": "Steel", "color_rgb": [190, 198, 206]},
            {"name": "Glass", "color_rgb": [120, 190, 235], "transparency": 60},
        ],
        "system_types": [
            {"kind": "wall", "name": "Ext 300", "thickness_mm": 300.0, "layers": [{"function": "structure", "material": "Oak", "thickness_mm": 300.0}]},
        ],
        "family_definitions": [
            {
                "key": "f/handle",
                "name": "Handle",
                "category": "OST_GenericModel",
                "shared": True,
                "parameters": [{"name": "Handle Length", "default": {"value": 180.0, "unit": "mm"}}],
                "parametric": {"forms": [{"id": "h0", "kind": "box_extrusion", "material": "Steel", "x0": "-Handle Length / 2", "x1": "Handle Length / 2", "y0": "0", "y1": "45", "z0": "0", "z1": "24"}]},
            },
            {
                "key": "f/cabinet",
                "name": "Cabinet",
                "category": "OST_Casework",
                "parameters": [
                    {"name": "Width", "default": {"value": 1000.0, "unit": "mm"}},
                    {"name": "Depth", "default": {"value": 600.0, "unit": "mm"}},
                    {"name": "Height", "default": {"value": 850.0, "unit": "mm"}},
                ],
                "parametric": {"forms": [{"id": "c0", "kind": "box_extrusion", "material": "Oak", "x0": "-Width / 2", "x1": "Width / 2", "y0": "-Depth / 2", "y1": "Depth / 2", "z0": "0", "z1": "Height"}]},
                "nested_instances": [{"id": "ni1", "family_ref": "f/handle", "x": "0", "y": "Depth / 2", "z": "Height - 140", "params": {"Handle Length": "Width / 4"}}],
                "connectors": [{"name": "Power", "kind": "power", "at": [0.0, 0.0, 100.0], "direction": [0.0, 0.0, -1.0]}],
            },
            {
                "key": "f/door",
                "name": "Single Door",
                "category": "OST_Doors",
                "hosting": "wall_opening",
                "parameters": [
                    {"name": "Width", "default": {"value": 900.0, "unit": "mm"}},
                    {"name": "Height", "default": {"value": 2100.0, "unit": "mm"}},
                ],
                "parametric": {"forms": [{"id": "leaf", "kind": "box_extrusion", "material": "Oak", "x0": "-Width / 2", "x1": "Width / 2", "y0": "-22", "y1": "22", "z0": "0", "z1": "Height"}]},
                "symbols_2d": [
                    {"type": "line", "start": ["-Width / 2", "0"], "end": ["-Width / 2", "Width"], "subcategory": "Swing"},
                    {"type": "arc", "center": ["-Width / 2", "0"], "radius": "Width", "start_deg": "0", "end_deg": "90", "subcategory": "Swing"},
                ],
            },
        ],
        "elements": [
            {"sync_key": "lvl/L1", "kind": "level", "name": "L1", "elevation": 0.0},
            {"sync_key": "wall/W1", "kind": "wall", "level": "L1", "type_name": "Ext 300", "height": 3000.0, "curve": _line([0, 0, 0], [5000, 0, 0])},
            {"sync_key": "door/D1", "kind": "family_instance", "level": "L1", "family_ref": "f/door", "host_sync_key": "wall/W1", "location": [2000, 0, 0]},
            {"sync_key": "cab/C1", "kind": "family_instance", "level": "L1", "family_ref": "f/cabinet", "location": [3000, 2000, 0]},
        ],
    }
    scene = _compile_scene(doc)
    assert scene["v03"]["family_definitions_count"] == 3
    assert scene["v03"]["system_types_count"] == 1
    assert scene["v03"]["nested_instances_count"] == 1
    assert scene["v03"]["connectors_count"] == 1
    assert scene["v03"]["symbols_2d_count"] == 2

    by_sk = {e["sync_key"]: e for e in scene["elements"]}
    assert len(by_sk["wall/W1"]["layers"]) == 1
    assert by_sk["door/D1"]["family_tier"] == "tier2_parametric"
    assert len(by_sk["door/D1"]["symbols_2d_world"]) == 2
    assert len(by_sk["cab/C1"]["nested_children"]) == 1
    assert len(by_sk["cab/C1"]["connectors"]) == 1

    # Also verify binary BPV1 compilation via `bimmux pack-scene --y-up`
    p = subprocess.run(
        [str(exe), "pack-scene", "-", "--y-up"],
        input=json.dumps(doc).encode("utf-8"),
        capture_output=True,
        timeout=30,
        check=False,
    )
    assert p.returncode == 0, p.stderr.decode("utf-8", errors="replace")
    assert p.stdout[:4] == b"BPV1"
    mesh_count = int.from_bytes(p.stdout[12:16], "little")
    assert mesh_count >= 5


# ---------------------------------------------------------------------------
# 2. Headless `bimmux render` Validation & Optional Real Chromium PNG Render
# ---------------------------------------------------------------------------


def test_render_cli_validates_view_theme_and_size(tmp_path: Path) -> None:
    exe = _require_bimmux_exe()
    mep_ir = REPO_ROOT / "examples" / "mep-routing.ir.json"
    out_png = tmp_path / "shot.png"

    for bad_args in (
        ["--size", "10x10"],
        ["--view", "invalid_cam"],
        ["--theme", "neon"],
        ["--mode", "bogus"],
    ):
        proc = subprocess.run(
            [str(exe), "render", str(mep_ir), "--out", str(out_png), *bad_args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=15,
            check=False,
        )
        assert proc.returncode == 2, f"Expected exit 2 for {bad_args}, got {proc.returncode}"
        assert "INVALID_ARGUMENT" in (proc.stdout + proc.stderr)


def test_render_headless_png_from_ir_if_browser_present(tmp_path: Path) -> None:
    exe = _require_bimmux_exe()
    mep_ir = REPO_ROOT / "examples" / "mep-routing.ir.json"
    out_png = tmp_path / "mep_iso.png"

    proc = subprocess.run(
        [str(exe), "render", str(mep_ir), "--out", str(out_png), "--view", "iso", "--size", "800x600", "--clash"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=45,
        check=False,
    )
    if proc.returncode != 0 and "No Chromium/Chrome/Edge browser found" in (proc.stdout + proc.stderr):
        pytest.skip("No headless Chrome/Edge browser installed in this environment")
    assert proc.returncode == 0, f"bimmux render failed ({proc.returncode}): {proc.stderr}\n{proc.stdout}"
    meta = json.loads(proc.stdout)
    assert meta["ok"] is True
    assert meta["mode"] == "render"
    assert meta["elements"] > 0
    png_bytes = out_png.read_bytes()
    assert png_bytes[:8] == b"\x89PNG\r\n\x1a\n"
    assert len(png_bytes) > 1000


# ---------------------------------------------------------------------------
# 3. Pure Viewport Stage Contract, Zero-CDN, ARC-77 & ARC-79
# ---------------------------------------------------------------------------


def test_viewer_template_has_zero_cdn_and_single_bpv1_decoder() -> None:
    html_doc = TEMPLATE_PATH.read_text(encoding="utf-8")
    assert "cdn.jsdelivr.net" not in html_doc
    assert "fonts.googleapis.com" not in html_doc
    assert "function parseBpv1Buffer(" not in html_doc, "Duplicate BPV1 parser must stay removed from viewer_template.html"
    assert "BOOT.threeAssetUrl" in html_doc
    assert "__BIMMUX_THREE__" in html_doc

    # Standalone viewer chrome must stay removed (UI lives strictly in Cockpit)
    for dead_id in (
        'id="top-capsule"',
        'id="lens-popover"',
        'id="sun-popover"',
        'id="panel-clashes"',
        'id="panel-kpi"',
        'id="mode-tabs"',
        'id="vp-readout"',
        "async function runClashCheck(",
    ):
        assert dead_id not in html_doc, f"Removed standalone chrome leaked back into viewer_template.html: {dead_id}"

    bridge_ts = (UI_DIR / "webgpu" / "src" / "bridge.ts").read_text(encoding="utf-8")
    assert "export function parseBpv1Buffer(" in bridge_ts
    assert "export function parseBpv1ToMeshData(" in bridge_ts


def test_arc77_section_box_overlay_layering_and_occlusion_guards() -> None:
    """ARC-77: 3D SVG overlays stay isolated below UI panels, clip w<=0/frustum, and mask under open panels."""
    html_doc = TEMPLATE_PATH.read_text(encoding="utf-8")

    vp_layer_match = re.search(
        r'<div id="viewport-layer">(.*?)</div>\s*<div class="tool-pills"',
        html_doc,
        flags=re.DOTALL,
    )
    assert vp_layer_match is not None, "Missing isolated #viewport-layer wrapper"
    vp_inner = vp_layer_match.group(1)
    for overlay_id in ("stage-mount", "plan-overlay-svg", "measure-svg", "section-svg"):
        assert f'id="{overlay_id}"' in vp_inner, f"{overlay_id} must live inside #viewport-layer"

    def _css_z(selector_re: str) -> int:
        m = re.search(selector_re + r"[^{]*\{[^}]*?z-index:\s*(\d+)", html_doc, flags=re.DOTALL)
        assert m is not None, f"Missing z-index for {selector_re}"
        return int(m.group(1))

    assert re.search(r"#viewport-layer\s*\{[^}]*isolation:\s*isolate", html_doc, flags=re.DOTALL)
    z_viewport = _css_z(r"#viewport-layer")
    z_plan = _css_z(r"#plan-overlay-svg,\s*#measure-svg,\s*#section-svg")
    z_measure = _css_z(r"#measure-svg\s*")
    z_section = _css_z(r"#section-svg\s*")
    z_drawer = _css_z(r"\.left-drawer\s*")
    z_inspector = _css_z(r"\.inspector\s*")
    z_dock = _css_z(r"\.bottom-dock\s*")
    z_viewcube = _css_z(r"\.viewcube-hud\s*")

    min_ui_z = min(z_drawer, z_inspector, z_dock, z_viewcube)
    assert z_viewport < min_ui_z
    assert max(z_plan, z_measure, z_section) < min_ui_z

    for marker in (
        "_projectToClipZup",
        "projectSegmentZup",
        "projectPolygonZup",
        "getVisibleUiOccluderRects",
        "buildUiCutoutMaskDef",
        "isPointOccludedByUi",
        "placeFloatingLabel",
        "updateOverlayChromeBounds",
        "bimmux:setHostOccluders",
        "sec-ui-mask",
        "meas-ui-mask",
        "plan-ui-mask",
    ):
        assert marker in html_doc, f"Missing ARC-77 guard {marker} in viewer_template.html"

    bridge_ts = (UI_DIR / "webgpu" / "src" / "bridge.ts").read_text(encoding="utf-8")
    for marker in ("projectToClipZup", "projectPointZup", "projectSegmentZup", "projectPolygonZup"):
        assert marker in bridge_ts, f"Missing {marker} in ui/webgpu/src/bridge.ts"

    assert "body.bimmux-hide-ui #inspector" in html_doc
    assert "body.bimmux-hide-ui #plan-overlay-svg" in html_doc
    assert "body.bimmux-hide-ui #measure-svg" in html_doc
    assert "body.bimmux-hide-ui #section-svg" in html_doc


def test_arc79_multi_select_hide_isolate_ui_and_bridge_contracts() -> None:
    """ARC-79: Hide/Isolate/Unhide all controls across #inspector, context menu, WebGPU/WebGL, and Cockpit."""
    html_doc = TEMPLATE_PATH.read_text(encoding="utf-8")

    insp_match = re.search(r'<aside class="inspector[^"]*" id="inspector">(.*?)</aside>', html_doc, flags=re.DOTALL)
    assert insp_match is not None, "Missing #inspector panel"
    insp_html = insp_match.group(1)
    for btn_id in ("insp-hide", "insp-isolate"):
        assert f'id="{btn_id}"' in insp_html, f"Missing #{btn_id} in #inspector"
    # ARC-90: Duplicate visibility controls were consolidated out of #inspector, #bottom-dock, and #left-drawer
    for removed_id in ("insp-vis-bar", "insp-btn-hide", "insp-btn-isolate", "insp-btn-unhide-all", "btn-isolate", "btn-cmd-palette", "btn-show-all"):
        assert f'id="{removed_id}"' not in html_doc, f"Removed duplicate control #{removed_id} leaked back into viewer_template.html"

    for marker in (
        "getValidSelectedKeys",
        "getIsolatedElementCount",
        "isExactIsolatedSet",
        "hideElements",
        "hideSelectedElements",
        "isolateElements",
        "syncMultiInspectorVisibilityRows",
        "const preserveSelection = STATE.selectedKeys.has(syncKey);",
        "bimmux:hideKeys",
        "bimmux:isolateKeys",
        "bimmux:unhideAll",
        "allSelectedHidden",
        "selectionIsolated",
        "isolatedCount",
    ):
        assert marker in html_doc, f"Missing ARC-79 marker {marker} in viewer_template.html"

    vis_match = re.search(r"function isElementVisible\(el\)\s*\{(.*?)\n\}", html_doc, flags=re.DOTALL)
    assert vis_match is not None
    vis_body = vis_match.group(1)
    assert vis_body.index("STATE.hiddenKeys.has(el.sync_key)") < vis_body.index("getActiveIsolatedKeys()")
    assert "matchesSearch" not in vis_body, "ARC-90: tree search must not cull 3D element visibility"

    bridge_ts = (UI_DIR / "webgpu" / "src" / "bridge.ts").read_text(encoding="utf-8")
    for marker in ("getActiveIsolatedKeys", "isIdVisible", "this.isolatedIds = iso", "this.hiddenIds = hidden", "pickSyncKeyAt"):
        assert marker in bridge_ts, f"Missing ARC-79/ARC-90 WebGPU bridge logic: {marker}"

    viewport_tsx = (REPO_ROOT / "cockpit" / "src" / "components" / "ViewportHost.tsx").read_text(encoding="utf-8")
    for marker in (
        "hideKeys",
        "bimmux:hideKeys",
        "clearSelection",
        "fitSectionToSelection",
        "sendShortcut",
        "onHideSelection",
        "onIsolateSelection",
        "onUnhideAll",
        "chipsNaturalWidth",
        "drawer.pillsLeft",
        "drawer.pillsRight",
        "drawer.pillsBottom",
        'data-chip="selection"',
        'data-chip="visibility"',
        't("view.hide")',
        't("view.isolate")',
        't("view.unhideAll")',
    ):
        assert marker in viewport_tsx, f"Missing {marker} in ViewportHost.tsx"

    i18n_ts = (REPO_ROOT / "cockpit" / "src" / "i18n.ts").read_text(encoding="utf-8")
    for key in (
        '"view.selected"',
        '"view.hide"',
        '"view.hideHint"',
        '"view.unhide"',
        '"view.isolate"',
        '"view.isolateHint"',
        '"view.hidden"',
        '"view.unhideAll"',
        '"view.unhideAllHint"',
    ):
        assert i18n_ts.count(key) >= 2, f"Expected both EN and RU translations for {key} in cockpit/src/i18n.ts"

    styles_css = (REPO_ROOT / "cockpit" / "src" / "styles.css").read_text(encoding="utf-8")
    assert ".ctx-chip.ctx-group" in styles_css


def test_arc79_multi_select_context_menu_hide_isolate_runtime(tmp_path: Path) -> None:
    """ARC-79 runtime test: execute viewer_template.html JS in Node to verify multi-select RMB, Hide, Isolate & Unhide all."""
    node_exe = shutil.which("node")
    if not node_exe:
        pytest.skip("node not installed")

    html_doc = TEMPLATE_PATH.read_text(encoding="utf-8")
    m = re.search(r'<script type="module">(.*?)</script>', html_doc, flags=re.DOTALL)
    assert m is not None
    viewer_js = m.group(1)
    assert re.search(r"\nmain\(\);\s*$", viewer_js), "Expected trailing main() call in viewer_template.html"
    viewer_js_no_main = re.sub(r"\nmain\(\);\s*$", "\n", viewer_js)

    harness = """
import assert from "node:assert/strict";

class FakeClassList {
  constructor() { this.set = new Set(); }
  add(...xs) { xs.forEach((x) => this.set.add(x)); }
  remove(...xs) { xs.forEach((x) => this.set.delete(x)); }
  toggle(x, force) {
    if (force === undefined) {
      if (this.set.has(x)) { this.set.delete(x); return false; }
      this.set.add(x); return true;
    }
    if (force) this.set.add(x); else this.set.delete(x);
    return Boolean(force);
  }
  contains(x) { return this.set.has(x); }
}

class FakeEl {
  constructor(tag = "div", id = "") {
    this.tagName = tag.toUpperCase();
    this.id = id;
    this.className = "";
    this.classList = new FakeClassList();
    this.style = { setProperty() {}, removeProperty() {} };
    this.dataset = {};
    this.attributes = {};
    this.children = [];
    this.listeners = {};
    this._innerHTML = "";
    this.textContent = "";
    this.value = "";
    this.disabled = false;
    this.title = "";
    this.offsetWidth = 200;
    this.offsetHeight = 120;
    this.clientWidth = 1000;
    this.clientHeight = 700;
    this.scrollTop = 0;
  }
  set innerHTML(v) { this._innerHTML = String(v); this.children = []; }
  get innerHTML() { return this._innerHTML; }
  appendChild(c) { this.children.push(c); return c; }
  addEventListener(ev, fn) { (this.listeners[ev] ||= []).push(fn); }
  click() { (this.listeners.click || []).forEach((fn) => fn({ stopPropagation() {}, preventDefault() {}, currentTarget: this, target: this })); }
  setAttribute(k, v) { this.attributes[k] = String(v); }
  getAttribute(k) { return this.attributes[k] ?? null; }
  hasAttribute(k) { return Object.prototype.hasOwnProperty.call(this.attributes, k); }
  querySelectorAll() { return []; }
  querySelector() { return null; }
  closest() { return null; }
  contains(t) { return t === this || this.children.includes(t); }
  getBoundingClientRect() { return { left: 0, top: 0, right: this.offsetWidth, bottom: this.offsetHeight, width: this.offsetWidth, height: this.offsetHeight }; }
  focus() {}
  blur() {}
  remove() {}
}

const elRegistry = new Map();
function getEl(id) {
  if (!elRegistry.has(id)) elRegistry.set(id, new FakeEl("div", id));
  return elRegistry.get(id);
}
const bootEl = getEl("bimmux-bootstrap");
bootEl.textContent = JSON.stringify({ scene: null, apiUrl: null });

const postedMessages = [];
const winListeners = {};
globalThis.window = {
  location: { origin: "http://127.0.0.1:8780", search: "?embedded=1" },
  innerWidth: 1280,
  innerHeight: 800,
  devicePixelRatio: 1,
  addEventListener(ev, fn) { (winListeners[ev] ||= []).push(fn); },
  getComputedStyle: () => ({ display: "block", visibility: "visible", opacity: "1" }),
  requestAnimationFrame(fn) { return setTimeout(fn, 0); },
  cancelAnimationFrame(id) { clearTimeout(id); },
  parent: { postMessage(msg) { postedMessages.push(msg); } },
};
globalThis.document = {
  documentElement: new FakeEl("html"),
  body: new FakeEl("body"),
  getElementById: getEl,
  querySelectorAll: () => [],
  querySelector: () => null,
  createElement: (tag) => new FakeEl(tag),
  createElementNS: (_ns, tag) => new FakeEl(tag),
  addEventListener() {},
};
Object.defineProperty(globalThis, "navigator", {
  value: { platform: "Win32", clipboard: { writeText: async () => {} } },
  configurable: true,
});
globalThis.requestAnimationFrame = globalThis.window.requestAnimationFrame;
globalThis.cancelAnimationFrame = globalThis.window.cancelAnimationFrame;

__VIEWER_JS__

const elems = [
  { sync_key: "wall/A", kind: "wall", name: "Wall A", level: "L1", color_rgb: [200, 200, 200], bbox_m: { min: [0, 0, 0], max: [1, 1, 3] }, center_m: [0.5, 0.5, 1.5] },
  { sync_key: "wall/B", kind: "wall", name: "Wall B", level: "L1", color_rgb: [200, 200, 200], bbox_m: { min: [2, 0, 0], max: [3, 1, 3] }, center_m: [2.5, 0.5, 1.5] },
  { sync_key: "door/C", kind: "door", name: "Door C", level: "L1", color_rgb: [180, 140, 100], bbox_m: { min: [4, 0, 0], max: [5, 1, 2] }, center_m: [4.5, 0.5, 1.0] },
  { sync_key: "col/D", kind: "column", name: "Col D", level: "L1", color_rgb: [150, 150, 160], bbox_m: { min: [6, 0, 0], max: [7, 1, 3] }, center_m: [6.5, 0.5, 1.5] },
];

STATE.scene = { elements: elems, bbox_m: { min: [0, 0, 0], max: [7, 1, 3], size: [7, 1, 3], center: [3.5, 0.5, 1.5] } };
STATE.elMap = new Map(elems.map((e) => [e.sync_key, e]));

let refreshVisCalls = 0;
let refreshStyleCalls = 0;
let focusedGroups = [];
let presetCalls = [];
VIEWER = {
  refreshVisibility() { refreshVisCalls++; },
  refreshStyles() { refreshStyleCalls++; },
  updateClipping() {},
  resize() {},
  setPreset(p) { presetCalls.push(p); },
  focusElement(sk) { focusedGroups.push([sk]); },
  focusElements(keys) { focusedGroups.push([...keys]); },
  focusPoint() {},
  projectPointZup(pt) { return { x: 520 + (pt[0] || 0) * 10, y: 380 - (pt[1] || 0) * 10, visible: true, inFront: true, w: 1, depth: 0.5 }; },
};

wireControls();

// 1. Multi-select 3 elements with Ctrl+click
selectElement("wall/A", { modifiers: { ctrlKey: false, shiftKey: false, metaKey: false } });
selectElement("wall/B", { modifiers: { ctrlKey: true, shiftKey: false, metaKey: false } });
selectElement("door/C", { modifiers: { ctrlKey: true, shiftKey: false, metaKey: false } });
assert.deepEqual(Array.from(STATE.selectedKeys), ["wall/A", "wall/B", "door/C"]);

// 2. Right-click on already-selected element wall/B MUST preserve the 3-element multi-selection
openContextMenu("wall/B", 240, 180, null);
assert.deepEqual(Array.from(STATE.selectedKeys), ["wall/A", "wall/B", "door/C"]);
const ctxMenu = getEl("ctx-menu");
const labels = ctxMenu.children.map((c) => c.innerHTML || c.textContent);
assert.ok(labels.some((s) => s.includes("3 elements selected")), "Expected multi-select context header");
const hideBtn = ctxMenu.children.find((c) => (c.innerHTML || "").includes("Hide selected (3)"));
const isoBtn = ctxMenu.children.find((c) => (c.innerHTML || "").includes("Isolate selected (3)"));
assert.ok(hideBtn, "Missing Hide selected (3) in context menu");
assert.ok(isoBtn, "Missing Isolate selected (3) in context menu");

// 3. Context-menu Hide applies to the entire selected group
hideBtn.click();
assert.deepEqual(Array.from(STATE.hiddenKeys).sort(), ["door/C", "wall/A", "wall/B"]);
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), false);
assert.equal(isElementVisible(STATE.elMap.get("wall/B")), false);
assert.equal(isElementVisible(STATE.elMap.get("door/C")), false);
assert.equal(isElementVisible(STATE.elMap.get("col/D")), true);
assert.equal(getEl("insp-hide").classList.contains("active"), true);
assert.ok(refreshVisCalls > 0);
assert.ok(refreshStyleCalls > 0);

// Last displayState reports hiddenCount=3 and allSelectedHidden=true
const dispAfterHide = [...postedMessages].reverse().find((m) => m.type === "bimmux:displayState");
assert.equal(dispAfterHide.state.hiddenCount, 3);
assert.equal(dispAfterHide.state.allSelectedHidden, true);

// 4. Host unhideAll restores all hidden elements
window.BIMMUX_VIEWPORT.send({ type: "bimmux:unhideAll" });
assert.equal(STATE.hiddenKeys.size, 0);
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), true);
assert.equal(getEl("insp-hide").classList.contains("active"), false);

// 5. Right-click wall/B again and Isolate selected (3) -> isolates entire group
openContextMenu("wall/B", 240, 180, null);
assert.deepEqual(Array.from(STATE.selectedKeys), ["wall/A", "wall/B", "door/C"]);
const isoBtn2 = ctxMenu.children.find((c) => (c.innerHTML || "").includes("Isolate selected (3)"));
isoBtn2.click();
assert.equal(STATE.isolated, true);
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), true);
assert.equal(isElementVisible(STATE.elMap.get("wall/B")), true);
assert.equal(isElementVisible(STATE.elMap.get("door/C")), true);
assert.equal(isElementVisible(STATE.elMap.get("col/D")), false);
assert.equal(getEl("insp-isolate").classList.contains("active"), true);

// 6. Hiding an element while isolated MUST win over isolation (both WebGPU & WebGL parity)
window.BIMMUX_VIEWPORT.send({ type: "bimmux:hideKeys", syncKeys: ["wall/A"] });
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), false);
assert.equal(isElementVisible(STATE.elMap.get("wall/B")), true);
assert.equal(isElementVisible(STATE.elMap.get("door/C")), true);
assert.equal(isElementVisible(STATE.elMap.get("col/D")), false);
const dispIsoPlusHide = [...postedMessages].reverse().find((m) => m.type === "bimmux:displayState");
assert.equal(dispIsoPlusHide.state.isolated, true);
assert.equal(dispIsoPlusHide.state.isolatedCount, 2);
assert.equal(dispIsoPlusHide.state.hiddenCount, 1);

// 7. Host bimmux:unhideAll clears both hidden keys and isolation
window.BIMMUX_VIEWPORT.send({ type: "bimmux:unhideAll" });
assert.equal(STATE.isolated, false);
assert.equal(STATE.hiddenKeys.size, 0);
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), true);
assert.equal(isElementVisible(STATE.elMap.get("col/D")), true);

// 8. Right-click on an UNSELECTED element switches selection to that single element
openContextMenu("col/D", 300, 200, null);
assert.deepEqual(Array.from(STATE.selectedKeys), ["col/D"]);

// 9. Shift multi-select preference works too
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setPreferences", multiSelectKey: "shift", hoverTooltip: false });
assert.equal(STATE.hoverTooltip, false);
selectElement("wall/A", { modifiers: { ctrlKey: false, shiftKey: true, metaKey: false } });
assert.deepEqual(Array.from(STATE.selectedKeys), ["col/D", "wall/A"]);
getEl("insp-hide").click();
assert.deepEqual(Array.from(STATE.hiddenKeys).sort(), ["col/D", "wall/A"]);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:unhideAll" });

// 10. ARC-90: Tree search MUST NOT cull 3D visibility
STATE.search = "door";
assert.equal(isElementVisible(STATE.elMap.get("wall/A")), true);
assert.equal(isElementVisible(STATE.elMap.get("door/C")), true);
STATE.search = "";

// 11. ARC-90: F shortcut focuses selection when selected, falls back to fit when empty
focusedGroups = [];
presetCalls = [];
window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "f" });
assert.deepEqual(focusedGroups, [["col/D", "wall/A"]]);
assert.deepEqual(presetCalls, []);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:clearSelection" });
assert.equal(STATE.selectedKeys.size, 0);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "f" });
assert.deepEqual(presetCalls, ["fit"]);

// 12. ARC-90: Escape unwind order: menu -> measure -> isolation/hostHighlight (emits clearHostFocus) -> sectionBox -> selection
selectElement("wall/A");
toggleSectionBox(true);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:highlightKeys", syncKeys: ["wall/A"], ghostRest: true });
toggleMeasureMode(true);
openContextMenu("wall/A", 120, 120, null);

window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "Escape" });
assert.equal(getEl("ctx-menu").classList.contains("open"), false);
assert.equal(STATE.measureMode, true);

window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "Escape" });
assert.equal(STATE.measureMode, false);
assert.ok(STATE.hostHighlightKeys && STATE.hostHighlightKeys.size === 1);

const clearFocusBefore = postedMessages.filter((m) => m.type === "bimmux:clearHostFocus").length;
window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "Escape" });
assert.equal(STATE.hostHighlightKeys, null);
assert.equal(postedMessages.filter((m) => m.type === "bimmux:clearHostFocus").length, clearFocusBefore + 1);
assert.equal(STATE.clip.enabled, true);

window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "Escape" });
assert.equal(STATE.clip.enabled, false);
assert.equal(STATE.selectedKeys.size, 1);

window.BIMMUX_VIEWPORT.send({ type: "bimmux:shortcut", key: "Escape" });
assert.equal(STATE.selectedKeys.size, 0);

// 13. ARC-92: Context menu "Inspect properties" posts bimmux:openProperties
const openPropBefore = postedMessages.filter((m) => m.type === "bimmux:openProperties").length;
openContextMenu("wall/A", 140, 140, null);
const inspectBtn = ctxMenu.children.find((c) => (c.innerHTML || "").includes("Inspect properties"));
assert.ok(inspectBtn, "Missing Inspect properties in context menu");
inspectBtn.click();
assert.equal(postedMessages.filter((m) => m.type === "bimmux:openProperties").length, openPropBefore + 1);

// 14. ARC-92: Ctrl+K forwards bimmux:commandPaletteShortcut instead of opening iframe #cmd-overlay
const cmdBefore = postedMessages.filter((m) => m.type === "bimmux:commandPaletteShortcut").length;
(winListeners.keydown || []).forEach((fn) =>
  fn({ key: "k", code: "KeyK", ctrlKey: true, metaKey: false, altKey: false, shiftKey: false, target: null, preventDefault() {} })
);
assert.equal(STATE.cmdOpen, false);
assert.equal(postedMessages.filter((m) => m.type === "bimmux:commandPaletteShortcut").length, cmdBefore + 1);

// 15. ARC-92: Live RU/EN i18n via bimmux:setPreferences
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setPreferences", lang: "ru" });
assert.equal(STATE.lang, "ru");
assert.equal(getEl("search-box").placeholder, "Фильтр элементов…");
openContextMenu("wall/A", 140, 140, null);
const ruLabels = ctxMenu.children.map((c) => c.innerHTML || c.textContent);
assert.ok(ruLabels.some((s) => s.includes("Свойства")), "Expected RU Inspect properties label");
assert.ok(ruLabels.some((s) => s.includes("Скрыть элемент")), "Expected RU Hide element label");
closeContextMenu();
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setPreferences", lang: "en" });
assert.equal(STATE.lang, "en");

// 16. ARC-92: Axis Section Plane (X/Y/Z), flip, bounds test, and viewState roundtrip
initSectionSliders(STATE.scene.bbox_m);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSectionPlane", enabled: true, axis: "z", position: 50, flipped: false });
assert.equal(STATE.clip.enabled, true);
assert.equal(STATE.clip.mode, "plane");
assert.equal(STATE.clip.plane.axis, "z");
assert.equal(isInsideSectionBox(3.5, 0.5, 0.5), true);
assert.equal(isInsideSectionBox(3.5, 0.5, 2.8), false);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSectionPlane", enabled: true, mode: "plane", flipped: true });
assert.equal(isInsideSectionBox(3.5, 0.5, 0.5), false);
assert.equal(isInsideSectionBox(3.5, 0.5, 2.8), true);
const savedView = window.BIMMUX_VIEWPORT.getViewState();
assert.equal(savedView.sectionBox.mode, "plane");
assert.equal(savedView.sectionBox.plane.axis, "z");
assert.equal(savedView.sectionBox.plane.flipped, true);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSectionBox", enabled: false });
assert.equal(STATE.clip.enabled, false);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSectionBoxState", sectionBox: savedView.sectionBox });
assert.equal(STATE.clip.enabled, true);
assert.equal(STATE.clip.mode, "plane");
assert.equal(STATE.clip.plane.flipped, true);

// 17. ARC-92: bimmux:deselectKey removes one element from multi-selection
selectElement("wall/A", { modifiers: { ctrlKey: false, shiftKey: false, metaKey: false } });
selectElement("wall/B", { modifiers: { ctrlKey: true, shiftKey: false, metaKey: false } });
window.BIMMUX_VIEWPORT.send({ type: "bimmux:deselectKey", syncKey: "wall/A" });
assert.deepEqual(Array.from(STATE.selectedKeys), ["wall/B"]);

// 18. Cockpit topbar owns model tree toggle via bimmux:setSidebar + bimmux:drawerState
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSidebar", open: true });
assert.equal(STATE.sidebarOpen, true);
assert.equal(getEl("left-drawer").classList.contains("collapsed"), false);
const drawerOpenedMsg = [...postedMessages].reverse().find((m) => m.type === "bimmux:drawerState");
assert.equal(drawerOpenedMsg.open, true);
window.BIMMUX_VIEWPORT.send({ type: "bimmux:setSidebar", open: false });
assert.equal(STATE.sidebarOpen, false);
assert.equal(getEl("left-drawer").classList.contains("collapsed"), true);
const drawerClosedMsg = [...postedMessages].reverse().find((m) => m.type === "bimmux:drawerState");
assert.equal(drawerClosedMsg.open, false);

// 19. ARC-95: Model Basepoints overlay toggles cleanly, projects filename pills, and respects hiddenSources
STATE.scene.basepoints = [
  { source_id: "ar", label: "Model_AR.ifc", position_m: [0, 0, 0], origin_source: "ifc_site" },
  { source_id: "kr", label: "Model_KR.ifc", position_m: [0, 0, 0], origin_source: "origin" },
];
assert.equal(STATE.showBasepoints, false);
toggleBasepointsOverlay(true);
assert.equal(STATE.showBasepoints, true);
assert.equal(getEl("btn-basepoints").classList.contains("active"), true);
assert.ok(getEl("basepoints-svg").innerHTML.includes("Model_AR.ifc"));
assert.ok(getEl("basepoints-svg").innerHTML.includes("Model_KR.ifc"));
// Hiding a source must hide its basepoint pin immediately
STATE.hiddenSources.add("kr");
renderBasepointsOverlay();
assert.ok(getEl("basepoints-svg").innerHTML.includes("Model_AR.ifc"));
assert.ok(!getEl("basepoints-svg").innerHTML.includes("Model_KR.ifc"));
STATE.hiddenSources.delete("kr");
toggleBasepointsOverlay(false);
assert.equal(STATE.showBasepoints, false);
assert.equal(getEl("basepoints-svg").innerHTML, "");

console.log("ARC79_OK");
""".replace("__VIEWER_JS__", viewer_js_no_main)

    harness_path = tmp_path / "arc79_runtime_test.mjs"
    harness_path.write_text(harness, encoding="utf-8")
    proc = subprocess.run([node_exe, str(harness_path)], capture_output=True, text=True, encoding="utf-8", check=False)
    assert proc.returncode == 0, f"Node runtime test failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
    assert "ARC79_OK" in proc.stdout


def test_arc92_unified_cockpit_properties_omnibox_i18n_and_section_plane_contracts() -> None:
    """ARC-92: Embedded inspector/cmd hidden, React PropertiesPanel & CommandPalette, RU/EN viewer i18n, Axis Section Plane."""
    html_doc = TEMPLATE_PATH.read_text(encoding="utf-8")
    for marker in (
        "body.embedded #inspector",
        "body.embedded #cmd-overlay",
        "body.embedded .tree-toggle-btn { display: none !important; }",
        "bimmux:setSidebar",
        "bimmux:openProperties",
        "bimmux:commandPaletteShortcut",
        "bimmux:setSectionPlane",
        "bimmux:setSectionBoxState",
        "bimmux:deselectKey",
        "bimmux:switchEngine",
        "VIEWER_I18N",
        "applyViewerI18n",
        "btn-sec-mode-box",
        "btn-sec-mode-x",
        "btn-sec-mode-y",
        "btn-sec-mode-z",
        "sec-plane-range",
        "btn-sec-flip",
    ):
        assert marker in html_doc, f"Missing ARC-92 marker {marker} in viewer_template.html"

    bridge_ts = (UI_DIR / "webgpu" / "src" / "bridge.ts").read_text(encoding="utf-8")
    assert "clip.mode === 'plane'" in bridge_ts
    assert "axis_${clip.plane.axis}" in bridge_ts
    # ARC-97: bridge must keep outward normal unflipped because @ifc-lite/renderer applies `flipped` itself
    assert "ax === 0 ? [1, 0, 0] : ax === 1 ? [0, 0, -1] : [0, 1, 0]" in bridge_ts
    assert "const sign = clip.plane.flipped" not in bridge_ts

    # ARC-101 & ARC-102: Model tree row isolate button + Floor plan dock button removed
    assert 'id="btn-plan-2d"' not in html_doc
    assert "data-isolate" in html_doc
    assert '"tree.isolate"' in html_doc
    assert '"tree.stopIsolate"' in html_doc

    # ARC-95: Model Basepoints overlay & toggle button
    for bp_marker in (
        'id="btn-basepoints"',
        'id="basepoints-svg"',
        "body.bimmux-hide-ui #basepoints-svg",
        "renderBasepointsOverlay",
        "toggleBasepointsOverlay",
        '"dock.basepointsShow"',
        '"dock.basepointsHide"',
    ):
        assert bp_marker in html_doc, f"Missing ARC-95 basepoints marker {bp_marker}"

    models_tsx = (REPO_ROOT / "cockpit" / "src" / "components" / "ModelsPanel.tsx").read_text(encoding="utf-8")
    assert "createPortal(" in models_tsx
    assert "model-menu-portal" in models_tsx

    styles_css = (REPO_ROOT / "cockpit" / "src" / "styles.css").read_text(encoding="utf-8")
    assert ".popover.model-menu-portal" in styles_css
    assert "display: inline-block;" in styles_css

    props_tsx = (REPO_ROOT / "cockpit" / "src" / "components" / "PropertiesPanel.tsx").read_text(encoding="utf-8")
    for marker in ("splitPropertySets", "extensions?.ifc?.quantities", "onDeselectKey", "onFocusClash"):
        assert marker in props_tsx, f"Missing {marker} in PropertiesPanel.tsx"

    cmd_tsx = (REPO_ROOT / "cockpit" / "src" / "components" / "CommandPalette.tsx").read_text(encoding="utf-8")
    for marker in ("cmd-dialog", "onPickElement", "onPickClash", "onPickTicket"):
        assert marker in cmd_tsx, f"Missing {marker} in CommandPalette.tsx"

    cockpit_src = REPO_ROOT / "cockpit" / "src"
    app_shell_files = [
        cockpit_src / "App.tsx",
        *sorted((cockpit_src / "app").glob("*.ts")),
        cockpit_src / "components" / "TopBar.tsx",
        cockpit_src / "components" / "InspectorSidebar.tsx",
        cockpit_src / "components" / "StatusBar.tsx",
        cockpit_src / "components" / "ShellOverlays.tsx",
    ]
    app_shell_src = "\n".join(p.read_text(encoding="utf-8") for p in app_shell_files)
    for marker in (
        "PropertiesPanel",
        "CommandPalette",
        "open_in_folder",
        "BASELINE_COMPARE_ID",
        "section_box",
        "handleRevitPull",
        "PanelLeft",
        "onDrawerOpenChange={setTreeOpen}",
    ):
        assert marker in app_shell_src, f"Missing {marker} in Cockpit App shell sources"
