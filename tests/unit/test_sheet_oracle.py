"""Unit & negative tests for tests/visual/sheet_oracle.py and tests/live_drawings_visual_qa.py."""

from __future__ import annotations

import json
import subprocess
import sys
import zipfile
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent.parent
VISUAL_DIR = ROOT / "tests" / "visual"
if str(VISUAL_DIR) not in sys.path:
    sys.path.insert(0, str(VISUAL_DIR))

import sheet_oracle as oracle  # noqa: E402


# Synthetic sheet: 200 x 140 mm at 2 px/mm -> 400 x 280 px (fast & deterministic).
SHEET_MM = (200.0, 140.0)
IMG_SIZE = (400, 280)
VIEWPORTS = [
    oracle.ViewportROI("vp/plan_l1", 10.0, 75.0, 80.0, 130.0, "view/plan_l1", "Level 1"),
    oracle.ViewportROI("vp/sec_aa", 90.0, 75.0, 160.0, 130.0, "view/sec_aa", "Section A-A"),
    oracle.ViewportROI("vp/elev_south", 10.0, 15.0, 80.0, 65.0, "view/elev_south", "South Elevation"),
    oracle.ViewportROI("vp/detail_door", 90.0, 15.0, 150.0, 65.0, "view/detail_door", "Door Detail"),
]
TITLEBLOCK_MM = (162.0, 4.0, 196.0, 44.0)


def _draw_box_geometry(
    draw: ImageDraw.ImageDraw,
    rect_mm: tuple[float, float, float, float],
    *,
    shift_mm: tuple[float, float] = (0.0, 0.0),
    line_width: int = 3,
) -> None:
    """Draw deterministic architectural linework inside a paper-mm ROI."""
    dx, dy = shift_mm
    shifted = (rect_mm[0] + dx, rect_mm[1] + dy, rect_mm[2] + dx, rect_mm[3] + dy)
    x0, y0, x1, y1 = oracle.paper_mm_to_px_box(shifted, SHEET_MM, IMG_SIZE)
    pad = 8
    ax0, ay0, ax1, ay1 = x0 + pad, y0 + pad, x1 - pad, y1 - pad
    draw.rectangle([ax0, ay0, ax1, ay1], outline=(20, 20, 20), width=line_width)
    draw.line([ax0, ay0, ax1, ay1], fill=(20, 20, 20), width=line_width)
    draw.line([ax0, ay1, ax1, ay0], fill=(20, 20, 20), width=line_width)
    mx = (ax0 + ax1) // 2
    my = (ay0 + ay1) // 2
    draw.line([mx, ay0, mx, ay1], fill=(20, 20, 20), width=line_width)
    draw.line([ax0, my, ax1, my], fill=(20, 20, 20), width=line_width)


def _draw_titleblock(draw: ImageDraw.ImageDraw, rect_mm: tuple[float, float, float, float]) -> None:
    x0, y0, x1, y1 = oracle.paper_mm_to_px_box(rect_mm, SHEET_MM, IMG_SIZE)
    draw.rectangle([x0, y0, x1, y1], outline=(10, 10, 10), width=3)
    for frac in (0.25, 0.5, 0.75):
        y = int(round(y0 + (y1 - y0) * frac))
        draw.line([x0, y, x1, y], fill=(10, 10, 10), width=2)
    draw.line([(x0 + x1) // 2, y0, (x0 + x1) // 2, y1], fill=(10, 10, 10), width=2)


def _make_sheet_png(
    path: Path,
    *,
    omit_viewports: set[str] | None = None,
    include_titleblock: bool = True,
    viewport_shifts: dict[str, tuple[float, float]] | None = None,
    rgba_transparent_bg: bool = False,
) -> Path:
    omit = omit_viewports or set()
    shifts = viewport_shifts or {}
    if rgba_transparent_bg:
        img = Image.new("RGBA", IMG_SIZE, (255, 255, 255, 0))
    else:
        img = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    draw = ImageDraw.Draw(img)
    for vp in VIEWPORTS:
        if vp.sync_key in omit:
            continue
        _draw_box_geometry(
            draw,
            (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm),
            shift_mm=shifts.get(vp.sync_key, (0.0, 0.0)),
        )
    if include_titleblock:
        _draw_titleblock(draw, TITLEBLOCK_MM)
    img.save(path)
    return path


def test_paper_mm_to_px_box_flips_y_bottom_up_to_top_down() -> None:
    # Bottom-left corner [0, 0]..[50, 35] on 200x140 mm -> 400x280 px must map to bottom rows [210..280].
    box = oracle.paper_mm_to_px_box((0.0, 0.0, 50.0, 35.0), (200.0, 140.0), (400, 280))
    assert box == (0, 210, 100, 280)
    # Top-right corner [150, 105]..[200, 140] must map to top rows [0..70].
    box_tr = oracle.paper_mm_to_px_box((150.0, 105.0, 200.0, 140.0), (200.0, 140.0), (400, 280))
    assert box_tr == (300, 0, 400, 70)


def test_rgba_transparent_background_flattens_to_white(tmp_path: Path) -> None:
    p = tmp_path / "alpha_blank.png"
    Image.new("RGBA", (64, 64), (0, 0, 0, 0)).save(p)
    gray, ink = oracle.load_flattened_grayscale(p)
    assert int(gray.min()) == 255
    assert int(ink.sum()) == 0


def test_negative_s1_erased_viewport_fails_i1_and_i5(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_s1.png")
    bimcraft = _make_sheet_png(tmp_path / "bimcraft_s1.png", omit_viewports={"vp/sec_aa"})

    i1 = oracle.check_viewport_ink(
        SHEET_MM, VIEWPORTS, revit, bimcraft, min_ink_mm2=20.0
    )
    assert not i1["passed"]
    assert any("vp/sec_aa" in msg for msg in i1["failures"])
    sec_row = next(v for v in i1["viewports"] if v["sync_key"] == "vp/sec_aa")
    assert sec_row["bimcraft_ink_mm2"] == 0.0
    assert not sec_row["passed"]

    sec_vp = VIEWPORTS[1]
    i5 = oracle.check_aligned_overlap(
        revit_png=revit,
        bimcraft_png=bimcraft,
        roi_mm=(sec_vp.x0_mm, sec_vp.y0_mm, sec_vp.x1_mm, sec_vp.y1_mm),
        sheet_size_mm=SHEET_MM,
        label=sec_vp.sync_key,
    )
    assert not i5["passed"]
    assert i5["best_recall"] == 0.0
    assert any("vp/sec_aa" in msg for msg in i5["failures"])


def test_negative_s5_blank_titleblock_fails_i2(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_s5.png", include_titleblock=True)
    bimcraft = _make_sheet_png(tmp_path / "bimcraft_s5.png", include_titleblock=False)

    i2 = oracle.check_titleblock_ink(
        SHEET_MM, revit, bimcraft, titleblock_roi_mm=TITLEBLOCK_MM, min_ratio=0.25
    )
    assert not i2["passed"]
    assert i2["revit_ink_mm2"] > 0.0
    assert i2["bimcraft_ink_mm2"] == 0.0
    assert i2["ratio"] == 0.0


def test_negative_i3_shaved_border_fails_and_inset_passes(tmp_path: Path) -> None:
    clipped = tmp_path / "clipped_view.png"
    img_bad = Image.new("RGB", (200, 160), (255, 255, 255))
    draw_bad = ImageDraw.Draw(img_bad)
    # Dark line touching top edge row y=0.
    draw_bad.line([20, 0, 180, 0], fill=(0, 0, 0), width=2)
    img_bad.save(clipped)

    res_bad = oracle.check_border_clipping(clipped, margin_px=2, max_border_ink_px=0, label="drafting")
    assert not res_bad["passed"]
    assert res_bad["edges_px"]["top"] > 0
    assert "top" in res_bad["failures"][0]

    inset = tmp_path / "inset_view.png"
    img_ok = Image.new("RGB", (200, 160), (255, 255, 255))
    draw_ok = ImageDraw.Draw(img_ok)
    draw_ok.rectangle([8, 8, 191, 151], outline=(0, 0, 0), width=2)
    img_ok.save(inset)

    res_ok = oracle.check_border_clipping(inset, margin_px=2, max_border_ink_px=0, label="drafting")
    assert res_ok["passed"]
    assert res_ok["border_ink_px"] == 0


def test_negative_i6_registration_shift_detects_6mm_and_fails(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_i6.png")
    bimcraft = _make_sheet_png(
        tmp_path / "bimcraft_i6.png",
        viewport_shifts={"vp/plan_l1": (6.0, 0.0)},
    )
    vp = VIEWPORTS[0]
    res = oracle.check_aligned_overlap(
        revit_png=revit,
        bimcraft_png=bimcraft,
        roi_mm=(vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm),
        sheet_size_mm=SHEET_MM,
        grid_px_per_mm=2.0,
        radius_mm=1.0,
        max_shift_mm=10.0,
        min_recall=0.50,
        max_registration_shift_mm=2.0,
        label=vp.sync_key,
    )
    assert res["best_recall"] >= 0.85
    assert abs(res["best_shift_mm_x"] - 6.0) <= 1.0
    assert abs(res["shift_dist_mm"] - 6.0) <= 1.0
    assert not res["passed"]
    assert any("I6 registration shift" in msg for msg in res["failures"])


def test_negative_i7_stray_color_change_fails_and_isolated_passes(tmp_path: Path) -> None:
    before = tmp_path / "before.png"
    after_clean = tmp_path / "after_clean.png"
    after_bleed = tmp_path / "after_bleed.png"

    base = Image.new("RGB", (200, 140), (255, 255, 255))
    d0 = ImageDraw.Draw(base)
    d0.rectangle([30, 30, 80, 90], fill=(180, 180, 180))
    d0.rectangle([120, 30, 170, 90], fill=(180, 180, 180))
    base.save(before)

    # Change strictly inside left wall [30..80, 30..90] -> normalized [0.15, 0.214, 0.40, 0.643]
    clean = base.copy()
    ImageDraw.Draw(clean).rectangle([32, 32, 78, 88], fill=(230, 40, 40))
    clean.save(after_clean)

    # Change inside left wall AND stray change on right wall outside ROI.
    bleed = clean.copy()
    ImageDraw.Draw(bleed).rectangle([130, 40, 150, 60], fill=(40, 180, 40))
    bleed.save(after_bleed)

    roi_px = (28.0, 28.0, 82.0, 92.0)
    ok_res = oracle.check_color_change_isolation(
        before, after_clean, expected_roi=roi_px, normalized=False, min_changed_px=50, max_outside_changed_px=0
    )
    assert ok_res["passed"]
    assert ok_res["inside_changed_px"] > 500
    assert ok_res["outside_changed_px"] == 0

    bad_res = oracle.check_color_change_isolation(
        before, after_bleed, expected_roi=roi_px, normalized=False, min_changed_px=50, max_outside_changed_px=0
    )
    assert not bad_res["passed"]
    assert bad_res["outside_changed_px"] > 100


def test_negative_b7_bimcraft_cli_warning_and_allowlist() -> None:
    noisy = (
        '{"ok": true, "failed": 0}\n'
        "WARN: Fill pattern 'Cross 45' missing, replaced with Solid\n"
    )
    res_fail = oracle.check_bimcraft_cli_output(noisy)
    assert not res_fail["passed"]
    assert any("replaced with Solid" in f for f in res_fail["failures"])

    res_allow = oracle.check_bimcraft_cli_output(noisy, allowlist=["replaced with Solid"])
    assert res_allow["passed"]

    json_fail = '{"created": 4, "failed": 1, "warnings": []}'
    res_json_fail = oracle.check_bimcraft_cli_output(json_fail)
    assert not res_json_fail["passed"]
    assert any("failed=1" in f for f in res_json_fail["failures"])


def test_positive_end_to_end_synthetic_pair_passes_all_checks(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_ok.png", include_titleblock=True)
    bimcraft = _make_sheet_png(
        tmp_path / "bimcraft_ok.png", include_titleblock=True, rgba_transparent_bg=True
    )
    view_ok = tmp_path / "view_ok.png"
    v_img = Image.new("RGB", (200, 140), (255, 255, 255))
    ImageDraw.Draw(v_img).rectangle([12, 12, 188, 128], outline=(0, 0, 0), width=2)
    v_img.save(view_ok)

    report = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=VIEWPORTS,
        revit_sheet_png=revit,
        bimcraft_sheet_png=bimcraft,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
        min_recall=0.90,
        max_registration_shift_mm=1.0,
        border_views=[("plan_level1", view_ok)],
        bimcraft_cli_outputs=[("export", '{"ok": true, "failed": 0}')],
    )
    assert report["passed"], f"Expected all checks to pass, got failures: {report['failures']}"
    assert report["checks_failed"] == 0


def test_resolution_precondition_enforced(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "lowres.png")
    res = oracle.check_min_px_per_mm(revit, SHEET_MM, min_px_per_mm=4.0, label="revit_sheet")
    assert not res["passed"]
    assert res["px_per_mm_x"] == 2.0


def test_drafting_bbox_expands_circle_and_ellipse() -> None:
    ir_doc = {
        "schema_version": "0.4",
        "units": "mm",
        "elements": [],
        "drawings": {
            "complete": True,
            "views": [
                {"kind": "drafting", "sync_key": "view/draft_circle", "name": "Draft", "scale": 10},
                {
                    "kind": "sheet",
                    "sync_key": "sheet/a1",
                    "number": "A-1",
                    "name": "Details",
                    "width_mm": 400.0,
                    "height_mm": 300.0,
                },
            ],
            "items": [
                {
                    "kind": "detail_line",
                    "sync_key": "dl/circle",
                    "view_key": "view/draft_circle",
                    "style": "Thin Lines",
                    "curves": [{"type": "circle", "centre": [100.0, 100.0], "radius": 250.0}],
                },
                {
                    "kind": "viewport",
                    "sync_key": "vp/draft_circle",
                    "sheet_key": "sheet/a1",
                    "view_key": "view/draft_circle",
                    "center_mm": [200.0, 150.0],
                    "scale": 10,
                },
            ],
        },
    }
    extracted = oracle.extract_sheet_viewports_from_ir(ir_doc)
    assert len(extracted["viewports"]) == 1
    vp = extracted["viewports"][0]
    # Diameter 500 mm / scale 10 = 50 mm paper box centered at [200, 150] -> [175, 125, 225, 175].
    assert (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm) == (175.0, 125.0, 225.0, 175.0)


def test_live_drawings_visual_qa_cli_end_to_end(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_cli.png", include_titleblock=True)
    bimcraft = _make_sheet_png(tmp_path / "bimcraft_cli.png", include_titleblock=True)
    view_ok = tmp_path / "standalone_ok.png"
    v_img = Image.new("RGB", (180, 120), (255, 255, 255))
    ImageDraw.Draw(v_img).rectangle([10, 10, 170, 110], outline=(0, 0, 0), width=2)
    v_img.save(view_ok)

    ir_doc = {
        "schema_version": "0.4",
        "units": "mm",
        "elements": [],
        "drawings": {
            "complete": True,
            "views": [
                {
                    "kind": "floor_plan",
                    "sync_key": "view/plan_l1",
                    "name": "Level 1",
                    "level": "Level 1",
                    "scale": 100,
                    "crop": [[0.0, 0.0], [7000.0, 5500.0]],
                },
                {
                    "kind": "section",
                    "sync_key": "view/sec_aa",
                    "name": "Section A-A",
                    "line": {"start": [0.0, 0.0], "end": [7000.0, 0.0]},
                    "z_range": [0.0, 5500.0],
                    "scale": 100,
                },
                {
                    "kind": "elevation",
                    "sync_key": "view/elev_south",
                    "name": "South Elevation",
                    "line": {"start": [0.0, 0.0], "end": [7000.0, 0.0]},
                    "z_range": [0.0, 5000.0],
                    "scale": 100,
                },
                {
                    "kind": "detail",
                    "sync_key": "view/detail_door",
                    "name": "Door Detail",
                    "parent_view_key": "view/plan_l1",
                    "region": [[0.0, 0.0], [3000.0, 2500.0]],
                    "scale": 50,
                },
                {
                    "kind": "sheet",
                    "sync_key": "sheet/a101",
                    "number": "A-101",
                    "name": "Overview Sheet",
                    "width_mm": 200.0,
                    "height_mm": 140.0,
                },
            ],
            "items": [
                {"kind": "viewport", "sync_key": "vp/plan_l1", "sheet_key": "sheet/a101", "view_key": "view/plan_l1", "center_mm": [45.0, 102.5], "scale": 100},
                {"kind": "viewport", "sync_key": "vp/sec_aa", "sheet_key": "sheet/a101", "view_key": "view/sec_aa", "center_mm": [125.0, 102.5], "scale": 100},
                {"kind": "viewport", "sync_key": "vp/elev_south", "sheet_key": "sheet/a101", "view_key": "view/elev_south", "center_mm": [45.0, 40.0], "scale": 100},
                {"kind": "viewport", "sync_key": "vp/detail_door", "sheet_key": "sheet/a101", "view_key": "view/detail_door", "center_mm": [120.0, 40.0], "scale": 50},
            ],
        },
    }
    ir_path = tmp_path / "ir.json"
    ir_path.write_text(json.dumps(ir_doc), encoding="utf-8")

    views_manifest = {
        "border_views": [{"label": "plan_standalone", "path": view_ok.name}],
    }
    views_json = tmp_path / "views.json"
    views_json.write_text(json.dumps(views_manifest), encoding="utf-8")
    out_report = tmp_path / "qa_report.json"

    proc = subprocess.run(
        [
            sys.executable,
            str(ROOT / "tests" / "live_drawings_visual_qa.py"),
            "--ir",
            str(ir_path),
            "--revit-sheet",
            str(revit),
            "--bimcraft-sheet",
            str(bimcraft),
            "--views-json",
            str(views_json),
            "--min-px-per-mm",
            "2.0",
            "--min-ink-mm2",
            "20.0",
            "--titleblock-roi-mm",
            "162,4,196,44",
            "--out-report",
            str(out_report),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode == 0, f"CLI failed:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
    data = json.loads(out_report.read_text(encoding="utf-8"))
    assert data["passed"] is True
    assert "OVERALL: PASS" in proc.stdout


# ---------------------------------------------------------------------------
# v3 Re-Audit Hardening Tests (N1, P1, P2, N3, I1 edge-ink, I3 pre-pad, I6)
# ---------------------------------------------------------------------------


def _write_bimc_zip(path: Path, project: dict) -> Path:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("project.json", json.dumps(project, indent=2))
    return path


def _make_sample_ir_and_bimc(
    *,
    bimc_wall_th_mm: float = 150.0,
    bimc_floor_th_mm: float = 400.0,
    bimc_win_w_mm: float = 610.0,
    bimc_win_h_mm: float = 610.0,
    bimc_door_flip_hand: bool = True,
    use_family_for_window: bool = False,
) -> tuple[dict, dict]:
    ir_doc = {
        "schema_version": "0.4",
        "units": "mm",
        "system_types": [
            {"kind": "wall", "name": "Generic - 150mm", "thickness_mm": 150.0},
            {"kind": "floor", "name": "Generic Floor - 400mm", "thickness_mm": 400.0},
        ],
        "elements": [
            {
                "sync_key": "wall/w1",
                "kind": "wall",
                "type_name": "Generic - 150mm",
                "thickness_mm": 150.0,
            },
            {
                "sync_key": "floor/f1",
                "kind": "floor",
                "type_name": "Generic Floor - 400mm",
                "thickness_mm": 400.0,
            },
            {
                "sync_key": "win/w01",
                "kind": "family_instance",
                "revit": {"category": "Windows"},
                "parameters": {
                    "Width": {"value": 610.0, "unit": "mm"},
                    "Height": {"value": 610.0, "unit": "mm"},
                },
                "extensions": {
                    "ifc": {"class": "IfcWindow"},
                    "opening_dims_mm": [610.0, 610.0],
                },
            },
            {
                "sync_key": "door/d01",
                "kind": "family_instance",
                "revit": {"category": "Doors"},
                "parameters": {
                    "Width": {"value": 900.0, "unit": "mm"},
                    "Height": {"value": 2100.0, "unit": "mm"},
                },
                "extensions": {
                    "ifc": {"class": "IfcDoor"},
                    "opening_dims_mm": [900.0, 2100.0],
                    "hinge_side": "end",
                },
            },
        ],
    }

    bimc_project: dict = {
        "library": {
            "lib_w": {"guid": "guid-wall-150", "kind": "type:wall", "name": "Generic - 150mm"},
            "lib_f": {"guid": "guid-floor-400", "kind": "type:floor", "name": "Generic Floor - 400mm"},
            "lib_d": {"guid": "guid-door-900", "kind": "type:door", "name": "Door 900x2100"},
            "lib_win": {"guid": "guid-win-610", "kind": "type:window", "name": "Window 610x610"},
            "lib_win_fam": {"guid": "guid-fam-win", "kind": "family:window", "name": "Fixed Window"},
        },
        "types": {
            "wall": {
                "Generic - 150mm": {"guid": "guid-wall-150", "thickness": bimc_wall_th_mm},
            },
            "floor": {
                "Generic Floor - 400mm": {"guid": "guid-floor-400", "thickness": bimc_floor_th_mm},
            },
            "door": {
                "Door 900x2100": {"guid": "guid-door-900", "width": 900.0, "height": 2100.0, "sill": 0.0},
            },
            "window": {}
            if use_family_for_window
            else {
                "Window 610x610": {
                    "guid": "guid-win-610",
                    "width": bimc_win_w_mm,
                    "height": bimc_win_h_mm,
                    "sill": 900.0,
                },
            },
        },
        "families": {
            "Fixed Window": {
                "guid": "guid-fam-win",
                "types": {
                    "Window 610x610": {
                        "Width": bimc_win_w_mm,
                        "Height": bimc_win_h_mm,
                    }
                },
            }
        }
        if use_family_for_window
        else {},
        "elements": {
            "el_1": {
                "category": "wall",
                "type": "guid-wall-150",
                "params": {"bimmux_sync_key": "wall/w1"},
            },
            "el_2": {
                "category": "floor",
                "type": "guid-floor-400",
                "params": {"bimmux_sync_key": "floor/f1"},
            },
            "el_3": {
                "category": "window",
                "type": "guid-win-610",
                **({"family": "guid-fam-win"} if use_family_for_window else {}),
                "params": {"bimmux_sync_key": "win/w01"},
            },
            "el_4": {
                "category": "door",
                "type": "guid-door-900",
                "flip_hand": bimc_door_flip_hand,
                "params": {"bimmux_sync_key": "door/d01"},
            },
        },
    }
    return ir_doc, bimc_project


def test_positive_b3_b4_bimc_geometry_parity_passes_zip_and_raw_json(tmp_path: Path) -> None:
    ir_doc, bimc_proj = _make_sample_ir_and_bimc()
    zip_path = _write_bimc_zip(tmp_path / "model.bimc", bimc_proj)
    res_zip = oracle.check_bimc_geometry_parity(ir_doc, zip_path)
    assert res_zip["passed"], f"Expected ZIP parity PASS, got {res_zip['failures']}"
    assert res_zip["checked_thickness"] == 2
    assert res_zip["checked_openings"] == 2
    assert res_zip["checked_hinges"] == 1

    # Also verify family-based window resolution + raw JSON .bimc
    ir_fam, bimc_fam = _make_sample_ir_and_bimc(use_family_for_window=True)
    raw_path = tmp_path / "model_raw.bimc"
    raw_path.write_text(json.dumps(bimc_fam), encoding="utf-8")
    res_raw = oracle.check_bimc_geometry_parity(ir_fam, raw_path)
    assert res_raw["passed"], f"Expected raw JSON parity PASS, got {res_raw['failures']}"


def test_negative_b3_fails_when_wall_150_or_floor_400_becomes_200_repro_n1(tmp_path: Path) -> None:
    # Reproduce N1: 150 mm wall and 400 mm floor both reverted to 200 mm in .bimc
    ir_doc, bimc_proj = _make_sample_ir_and_bimc(bimc_wall_th_mm=200.0, bimc_floor_th_mm=200.0)
    bimc_path = _write_bimc_zip(tmp_path / "n1_repro.bimc", bimc_proj)

    res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
    assert not res["passed"]
    codes = [m["code"] for m in res["mismatches"]]
    assert codes.count("B3_THICKNESS_MISMATCH") == 2
    assert any("wall/w1" in f and "150.00 mm" in f and "200.00 mm" in f for f in res["failures"])
    assert any("floor/f1" in f and "400.00 mm" in f and "200.00 mm" in f for f in res["failures"])


def test_negative_b3_fails_when_window_610x610_becomes_1200x1500_repro_p2(tmp_path: Path) -> None:
    # Reproduce P2: 610x610 window silently fell back to 1200x1500 in .bimc
    for use_fam in (False, True):
        ir_doc, bimc_proj = _make_sample_ir_and_bimc(
            bimc_win_w_mm=1200.0,
            bimc_win_h_mm=1500.0,
            use_family_for_window=use_fam,
        )
        bimc_path = _write_bimc_zip(tmp_path / f"p2_repro_{use_fam}.bimc", bimc_proj)

        res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
        assert not res["passed"]
        assert any(m["code"] == "B3_OPENING_SIZE_MISMATCH" and m["sync_key"] == "win/w01" for m in res["mismatches"])
        assert any("B3_OPENING_SIZE_MISMATCH" in f and "win/w01" in f for f in res["failures"])


def test_b3_resolves_real_bimc_family_type_prefix_and_value_defaults(tmp_path: Path) -> None:
    # Real .bimc library stores family-type as "<fam_name>: <type_name>", while
    # families[<fam_name>]["types"] is keyed by bare "<type_name>" and parameter defaults use "value".
    ir_doc = {
        "schema_version": "0.4",
        "units": "mm",
        "elements": [
            {
                "sync_key": "win/fam_type",
                "kind": "family_instance",
                "revit": {"category": "Windows"},
                "extensions": {"opening_dims_mm": [610.0, 610.0]},
            },
            {
                "sync_key": "door/fam_defaults",
                "kind": "family_instance",
                "revit": {"category": "Doors"},
                "extensions": {"opening_dims_mm": [900.0, 2100.0], "hinge_side": "start"},
            },
        ],
    }
    bimc_proj = {
        "library": {
            "1": {"guid": "g-fam-win", "kind": "family", "name": "Fixed Window"},
            "2": {"guid": "g-ft-win", "kind": "family-type", "name": "Fixed Window: 610x610"},
            "3": {"guid": "g-fam-door", "kind": "family", "name": "Single Flush"},
            "4": {"guid": "g-ft-door", "kind": "family-type", "name": "Single Flush: DefaultType"},
        },
        "families": {
            "Fixed Window": {
                "parameters": [
                    {"name": "Width", "value": 1200.0},
                    {"name": "Height", "value": 1500.0},
                ],
                "types": {
                    "610x610": {"Width": 610.0, "Height": 610.0},
                },
            },
            "Single Flush": {
                "parameters": [
                    {"name": "Width", "value": 900.0},
                    {"name": "Height", "value": 2100.0},
                ],
                "types": {
                    "DefaultType": {},
                },
            },
        },
        "elements": {
            "e1": {
                "category": "window",
                "family": "g-fam-win",
                "type": "g-ft-win",
                "params": {"bimmux_sync_key": "win/fam_type"},
            },
            "e2": {
                "category": "door",
                "family": "g-fam-door",
                "type": "g-ft-door",
                "flip_hand": False,
                "params": {"bimmux_sync_key": "door/fam_defaults"},
            },
        },
    }
    bimc_path = _write_bimc_zip(tmp_path / "real_family_types.bimc", bimc_proj)
    res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
    assert res["passed"], f"Real family-type prefix & value defaults should pass, got {res['failures']}"
    assert res["checked_openings"] == 2
    assert res["checked_hinges"] == 1


def test_negative_b3_project_opening_type_not_masked_by_stamped_params(tmp_path: Path) -> None:
    # Project opening type (`family` absent): regressed types.window (1200x1500) MUST FAIL
    # even when bimc_el["params"] has stamped IR roundtrip Width=610, Height=610!
    ir_doc, bimc_proj = _make_sample_ir_and_bimc(
        bimc_win_w_mm=1200.0,
        bimc_win_h_mm=1500.0,
        use_family_for_window=False,
    )
    bimc_proj["elements"]["el_3"]["params"]["Width"] = 610.0
    bimc_proj["elements"]["el_3"]["params"]["Height"] = 610.0
    bimc_path = _write_bimc_zip(tmp_path / "p2_params_mask.bimc", bimc_proj)

    res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
    assert not res["passed"]
    assert any(
        m["code"] == "B3_OPENING_SIZE_MISMATCH"
        and m["sync_key"] == "win/w01"
        and m["actual_width_mm"] == 1200.0
        and m["actual_height_mm"] == 1500.0
        for m in res["mismatches"]
    )


def test_negative_b4_fails_when_door_flip_hand_disagrees_with_hinge_side_repro_p1(tmp_path: Path) -> None:
    # Reproduce P1: IR hinge_side="end" expects flip_hand=True, but .bimc has flip_hand=False
    ir_doc, bimc_proj = _make_sample_ir_and_bimc(bimc_door_flip_hand=False)
    bimc_path = _write_bimc_zip(tmp_path / "p1_repro.bimc", bimc_proj)

    res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
    assert not res["passed"]
    assert any(m["code"] == "B4_DOOR_HINGE_MISMATCH" and m["sync_key"] == "door/d01" for m in res["mismatches"])
    assert any("B4_DOOR_HINGE_MISMATCH" in f and "hinge_side='end'" in f for f in res["failures"])


def test_b3_b4_detects_localized_revit_door_via_top_level_ost_category(tmp_path: Path) -> None:
    # German Revit locale ("Türen") without extensions.bimcraft_category must still be
    # recognized via language-invariant top-level category="OST_Doors" and catch both B3 & B4.
    ir_door = {
        "sync_key": "inst/entry_01",
        "kind": "family_instance",
        "category": "OST_Doors",
        "revit": {"category": "Türen"},
        "parameters": {
            "Width": {"value": 900.0, "unit": "mm"},
            "Height": {"value": 2100.0, "unit": "mm"},
        },
        "extensions": {
            "hinge_side": "end",
        },
    }
    ir_win = {
        "sync_key": "inst/fen_01",
        "kind": "family_instance",
        "category": "OST_Windows",
        "revit": {"category": "Fenster"},
    }
    assert oracle._is_ir_opening(ir_door, None) == "door"
    assert oracle._is_ir_opening(ir_win, None) == "window"

    ir_doc = {"schema_version": "0.4", "units": "mm", "elements": [ir_door]}
    bimc_proj = {
        "library": {
            "1": {"guid": "g-door-wrong", "kind": "type:door", "name": "Door 1000x2000"},
        },
        "types": {
            "door": {
                "Door 1000x2000": {"guid": "g-door-wrong", "width": 1000.0, "height": 2000.0, "sill": 0.0},
            },
        },
        "elements": {
            "el_door": {
                "category": "door",
                "type": "g-door-wrong",
                "flip_hand": False,
                "params": {"bimmux_sync_key": "inst/entry_01"},
            },
        },
    }
    bimc_path = _write_bimc_zip(tmp_path / "de_locale_door.bimc", bimc_proj)
    res = oracle.check_bimc_geometry_parity(ir_doc, bimc_path)
    assert not res["passed"]
    codes = {m["code"] for m in res["mismatches"]}
    assert "B3_OPENING_SIZE_MISMATCH" in codes
    assert "B4_DOOR_HINGE_MISMATCH" in codes


def test_negative_missing_view_png_fails_loudly_repro_n3(tmp_path: Path) -> None:
    missing_png = tmp_path / "does_not_exist.png"

    # Direct check_border_clipping must FAIL with MISSING_EXPECTED_PNG (never skip/crash)
    res_border = oracle.check_border_clipping(missing_png, label="drafting_view")
    assert not res_border["passed"]
    assert res_border.get("code") == "MISSING_EXPECTED_PNG"
    assert any("MISSING_EXPECTED_PNG" in f for f in res_border["failures"])

    # evaluate_sheet_pair with a missing border view PNG must FAIL
    revit = _make_sheet_png(tmp_path / "revit_n3.png")
    bimcraft = _make_sheet_png(tmp_path / "bimcraft_n3.png")
    rep = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=VIEWPORTS,
        revit_sheet_png=revit,
        bimcraft_sheet_png=bimcraft,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
        border_views=[("missing_draft", missing_png)],
    )
    assert not rep["passed"]
    assert any("MISSING_EXPECTED_PNG" in f for f in rep["failures"])

    # CLI runner with a missing PNG in views_json must exit 1 with MISSING_EXPECTED_PNG
    views_json = tmp_path / "missing_views.json"
    views_json.write_text(
        json.dumps({"border_views": [{"label": "missing_draft", "path": "does_not_exist.png"}]}),
        encoding="utf-8",
    )
    out_report = tmp_path / "missing_report.json"
    proc = subprocess.run(
        [
            sys.executable,
            str(ROOT / "tests" / "live_drawings_visual_qa.py"),
            "--views-json",
            str(views_json),
            "--out-report",
            str(out_report),
        ],
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode == 1
    cli_data = json.loads(out_report.read_text(encoding="utf-8"))
    assert not cli_data["passed"]
    assert any("MISSING_EXPECTED_PNG" in f for f in cli_data["failures"])


def test_accepted_unsupported_view_exception_vs_unlisted_missing_viewport(tmp_path: Path) -> None:
    vps_with_draft = [
        oracle.ViewportROI("vp/plan_l1", 10.0, 75.0, 80.0, 130.0, "view/plan_l1", "Level 1", view_kind="floor_plan"),
        oracle.ViewportROI("vp/draft_wall", 90.0, 75.0, 160.0, 130.0, "view/draft_wall", "Wall Drafting", view_kind="drafting"),
    ]
    revit = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    d_rev = ImageDraw.Draw(revit)
    for vp in vps_with_draft:
        _draw_box_geometry(d_rev, (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm))
    _draw_titleblock(d_rev, TITLEBLOCK_MM)
    rev_path = tmp_path / "revit_draft.png"
    revit.save(rev_path)

    # BIMCraft renders plan_l1 + titleblock, but omits draft_wall
    bimcraft = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    d_bc = ImageDraw.Draw(bimcraft)
    _draw_box_geometry(d_bc, (10.0, 75.0, 80.0, 130.0))
    _draw_titleblock(d_bc, TITLEBLOCK_MM)
    bc_path = tmp_path / "bimcraft_draft.png"
    bimcraft.save(bc_path)

    # 1. Without declaring 'drafting' accepted, missing viewport MUST FAIL
    rep_strict = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=vps_with_draft,
        revit_sheet_png=rev_path,
        bimcraft_sheet_png=bc_path,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
    )
    assert not rep_strict["passed"]
    assert any("vp/draft_wall" in f for f in rep_strict["failures"])

    # 2. Explicitly accepting 'drafting' passes AND records it transparently in accepted_exceptions[]
    rep_accepted = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=vps_with_draft,
        revit_sheet_png=rev_path,
        bimcraft_sheet_png=bc_path,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
        accepted_unsupported_view_kinds=("drafting",),
    )
    assert rep_accepted["passed"], f"Expected accepted drafting exception to pass, got {rep_accepted['failures']}"
    assert len(rep_accepted["accepted_exceptions"]) == 1
    exc = rep_accepted["accepted_exceptions"][0]
    assert exc["sync_key"] == "vp/draft_wall"
    assert exc["view_kind"] == "drafting"
    assert exc["revit_has_ink"] is True
    assert exc["revit_ink_mm2"] > 0.0

    # 3. Even when 'drafting' is accepted, if Revit itself has 0 ink for it, it MUST FAIL
    rev_blank_draft = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    d_rbd = ImageDraw.Draw(rev_blank_draft)
    _draw_box_geometry(d_rbd, (10.0, 75.0, 80.0, 130.0))
    _draw_titleblock(d_rbd, TITLEBLOCK_MM)
    rev_blank_path = tmp_path / "revit_blank_draft.png"
    rev_blank_draft.save(rev_blank_path)

    rep_rev_empty = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=vps_with_draft,
        revit_sheet_png=rev_blank_path,
        bimcraft_sheet_png=bc_path,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
        accepted_unsupported_view_kinds=("drafting",),
    )
    assert not rep_rev_empty["passed"]
    assert any("vp/draft_wall" in f and "0 Revit ink" in f for f in rep_rev_empty["failures"])


def test_edge_based_i1_passes_solid_grey_wall_fill_vs_white_outline_while_erased_fails(tmp_path: Path) -> None:
    vps = [
        oracle.ViewportROI("vp/detail_door", 10.0, 20.0, 90.0, 120.0, "view/detail", "Door Detail"),
        oracle.ViewportROI("vp/sec_aa", 105.0, 20.0, 185.0, 120.0, "view/sec", "Section A-A"),
    ]
    # Revit: hollow white-filled wall (2px dark outline only) in detail_door + normal lines in sec_aa
    rev_img = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    dr = ImageDraw.Draw(rev_img)
    x0, y0, x1, y1 = oracle.paper_mm_to_px_box((18.0, 30.0, 82.0, 110.0), SHEET_MM, IMG_SIZE)
    dr.rectangle([x0, y0, x1, y1], outline=(20, 20, 20), width=2)
    _draw_box_geometry(dr, (105.0, 20.0, 185.0, 120.0))
    rev_path = tmp_path / "rev_edge.png"
    rev_img.save(rev_path)

    # BIMCraft: solid grey-filled cut wall (huge raw ink > 6x Revit, identical perimeter!) in detail_door
    bc_img_ok = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    db = ImageDraw.Draw(bc_img_ok)
    db.rectangle([x0, y0, x1, y1], fill=(150, 150, 150), outline=(20, 20, 20), width=2)
    _draw_box_geometry(db, (105.0, 20.0, 185.0, 120.0))
    bc_ok_path = tmp_path / "bc_edge_ok.png"
    bc_img_ok.save(bc_ok_path)

    res_ok = oracle.check_viewport_ink(SHEET_MM, vps, rev_path, bc_ok_path, min_ink_mm2=50.0)
    assert res_ok["passed"], f"Solid grey fill vs white outline should PASS edge-based I1: {res_ok['failures']}"
    det_row = next(v for v in res_ok["viewports"] if v["sync_key"] == "vp/detail_door")
    # Confirm raw ratio would have tripped (> 3.5) while edge_ratio is near 1.0!
    assert det_row["raw_ratio"] > 5.0
    assert 0.3 <= det_row["edge_ratio"] <= 3.5

    # Erased viewport (sec_aa has only 1 tiny stray dot ~ 0.25 mm2 < 50 mm2) MUST still FAIL hard
    bc_img_erased = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    de = ImageDraw.Draw(bc_img_erased)
    de.rectangle([x0, y0, x1, y1], fill=(150, 150, 150), outline=(20, 20, 20), width=2)
    sx0, sy0, _, _ = oracle.paper_mm_to_px_box((105.0, 20.0, 185.0, 120.0), SHEET_MM, IMG_SIZE)
    de.point((sx0 + 10, sy0 + 10), fill=(0, 0, 0))
    bc_erased_path = tmp_path / "bc_edge_erased.png"
    bc_img_erased.save(bc_erased_path)

    res_erased = oracle.check_viewport_ink(SHEET_MM, vps, rev_path, bc_erased_path, min_ink_mm2=50.0)
    assert not res_erased["passed"]
    assert any("vp/sec_aa" in f for f in res_erased["failures"])


def test_negative_i3_pre_pad_inner_clipping_catches_masked_shaved_line(tmp_path: Path) -> None:
    # Simulate a shaved bottom line at y=119 of a 160x120 export, then post-padded with 24px white border
    pad = 24
    inner_w, inner_h = 160, 120
    full_img = Image.new("RGB", (inner_w + 2 * pad, inner_h + 2 * pad), (255, 255, 255))
    draw = ImageDraw.Draw(full_img)
    # Line sits right on the bottom edge of the pre-pad image (y = pad + inner_h - 1)
    draw.line([pad + 10, pad + inner_h - 1, pad + inner_w - 10, pad + inner_h - 1], fill=(0, 0, 0), width=2)
    masked_path = tmp_path / "masked_clip.png"
    full_img.save(masked_path)

    # Outer ring looks clean, but expected_pad_px=24 catches the pre-pad shaved bottom line!
    res = oracle.check_border_clipping(masked_path, margin_px=2, expected_pad_px=pad, label="drafting")
    assert not res["passed"]
    assert res["border_ink_px"] == 0
    assert res["inner_border_ink_px"] > 0
    assert res["inner_edges_px"]["bottom"] > 0
    assert any("pre-pad inner border clipping" in f for f in res["failures"])

    # Genuinely inset image (content inset 16px inside pre-pad area) passes BOTH outer & inner rings
    clean_img = Image.new("RGB", (inner_w + 2 * pad, inner_h + 2 * pad), (255, 255, 255))
    ImageDraw.Draw(clean_img).rectangle(
        [pad + 16, pad + 16, pad + inner_w - 16, pad + inner_h - 16], outline=(0, 0, 0), width=2
    )
    clean_path = tmp_path / "clean_inset.png"
    clean_img.save(clean_path)

    res_ok = oracle.check_border_clipping(clean_path, margin_px=2, expected_pad_px=pad, label="drafting")
    assert res_ok["passed"]
    assert res_ok["inner_border_ink_px"] == 0


def test_i6_default_registration_shift_threshold_fails_12mm_and_warns_4mm(tmp_path: Path) -> None:
    revit = _make_sheet_png(tmp_path / "revit_shift_def.png")
    bc_warn_4 = _make_sheet_png(tmp_path / "bc_shift_4mm.png", viewport_shifts={"vp/plan_l1": (4.0, 0.0)})
    bc_warn_9 = _make_sheet_png(tmp_path / "bc_shift_9mm.png", viewport_shifts={"vp/plan_l1": (9.0, 0.0)})
    bc_fail_12 = _make_sheet_png(tmp_path / "bc_shift_12mm.png", viewport_shifts={"vp/plan_l1": (12.0, 0.0)})

    # 4 mm shift under defaults: passes 10 mm error gate, surfaces > 2 mm warning
    rep_warn_4 = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=[VIEWPORTS[0]],
        revit_sheet_png=revit,
        bimcraft_sheet_png=bc_warn_4,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
    )
    assert rep_warn_4["passed"], f"4mm shift should pass default 10mm error gate, got {rep_warn_4['failures']}"
    assert any("I6 registration shift warning" in w and "vp/plan_l1" in w for w in rep_warn_4["warnings"])

    # 9 mm shift under defaults (no max_shift_mm override!): passes I5 recall & 10 mm gate, warns on I6
    rep_warn_9 = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=[VIEWPORTS[0]],
        revit_sheet_png=revit,
        bimcraft_sheet_png=bc_warn_9,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
    )
    assert rep_warn_9["passed"], f"9mm shift should pass default 10mm error gate, got {rep_warn_9['failures']}"
    assert any("I6 registration shift warning" in w and "vp/plan_l1" in w for w in rep_warn_9["warnings"])

    # 12 mm shift under defaults (no max_shift_mm override!): triggers I6 error (> 10 mm)
    rep_fail = oracle.evaluate_sheet_pair(
        sheet_size_mm=SHEET_MM,
        viewports=[VIEWPORTS[0]],
        revit_sheet_png=revit,
        bimcraft_sheet_png=bc_fail_12,
        titleblock_roi_mm=TITLEBLOCK_MM,
        min_px_per_mm=2.0,
        min_ink_mm2=20.0,
    )
    assert not rep_fail["passed"]
    assert any("I6 registration shift" in f and "vp/plan_l1" in f for f in rep_fail["failures"])


def test_drafting_bbox_expands_for_text_note_width_height_and_align() -> None:
    # Regression: a 200x600 mm detail box + long text_note ("Typ. 200mm Wall Assembly", 24 chars)
    # at 1:20 previously produced a clipped 14x30 mm paper ROI (anchor only, ignoring text width).
    ir_doc = {
        "schema_version": "0.4",
        "units": "mm",
        "elements": [],
        "annotation_types": [
            {"kind": "text", "name": "Note 3.5mm", "size_mm": 3.5},
        ],
        "drawings": {
            "complete": True,
            "views": [
                {"kind": "drafting", "sync_key": "view/draft_wall", "name": "Wall Detail", "scale": 20},
                {"kind": "drafting", "sync_key": "view/draft_right", "name": "Right Align", "scale": 10},
                {
                    "kind": "sheet",
                    "sync_key": "sheet/a1",
                    "number": "A-1",
                    "name": "Details",
                    "width_mm": 420.0,
                    "height_mm": 297.0,
                },
            ],
            "items": [
                {
                    "kind": "detail_line",
                    "sync_key": "dl/box",
                    "view_key": "view/draft_wall",
                    "curves": [
                        {"type": "line", "start": [0.0, 0.0], "end": [200.0, 0.0]},
                        {"type": "line", "start": [200.0, 0.0], "end": [200.0, 600.0]},
                        {"type": "line", "start": [200.0, 600.0], "end": [0.0, 600.0]},
                        {"type": "line", "start": [0.0, 600.0], "end": [0.0, 0.0]},
                    ],
                },
                {
                    "kind": "text_note",
                    "sync_key": "tn/wall_callout",
                    "view_key": "view/draft_wall",
                    "at": [280.0, 300.0],
                    "text": "Typ. 200mm Wall Assembly",
                },
                {
                    "kind": "viewport",
                    "sync_key": "vp/draft_wall",
                    "sheet_key": "sheet/a1",
                    "view_key": "view/draft_wall",
                    "center_mm": [150.0, 150.0],
                    "scale": 20,
                },
                # Second drafting view testing annotation_types size_mm lookup + right alignment + 2 lines
                {
                    "kind": "text_note",
                    "sync_key": "tn/right_note",
                    "view_key": "view/draft_right",
                    "at": [500.0, 200.0],
                    "text": "Line One\nLonger Line Two",
                    "type_name": "Note 3.5mm",
                    "align": "right",
                },
                {
                    "kind": "viewport",
                    "sync_key": "vp/draft_right",
                    "sheet_key": "sheet/a1",
                    "view_key": "view/draft_right",
                    "center_mm": [300.0, 150.0],
                    "scale": 10,
                },
            ],
        },
    }

    extracted = oracle.extract_sheet_viewports_from_ir(ir_doc)
    vps_by_key = {vp.sync_key: vp for vp in extracted["viewports"]}

    vp_wall = vps_by_key["vp/draft_wall"]
    # 24 chars * 0.65 * 2.5 mm * 20 = 780 mm model width -> [0..1060] mm = 53.0 mm paper width!
    expected_wall_paper_w = (280.0 + 24 * 0.65 * 2.5 * 20.0) / 20.0
    assert abs(vp_wall.width_mm() - expected_wall_paper_w) < 1e-6
    assert vp_wall.width_mm() > 50.0  # expanded well beyond old clipped 14.0 mm ROI
    assert abs(vp_wall.height_mm() - 30.0) < 1e-6

    vp_right = vps_by_key["vp/draft_right"]
    # 15 chars ("Longer Line Two") * 0.65 * 3.5 mm = 34.125 mm paper width; 2 lines * 1.4 * 3.5 mm = 9.8 mm paper height
    expected_right_w = 15 * 0.65 * 3.5
    expected_right_h = 2 * 1.4 * 3.5
    assert abs(vp_right.width_mm() - expected_right_w) < 1e-6
    assert abs(vp_right.height_mm() - expected_right_h) < 1e-6

    # Verify right alignment extends left of anchor [500, 200] (not right)
    dbb_right = oracle._collect_drafting_bbox_mm(
        "view/draft_right",
        ir_doc["drawings"]["items"],
        to_mm=1.0,
        scale=10.0,
        text_sizes_mm={"Note 3.5mm": 3.5},
    )
    assert dbb_right is not None
    assert abs(dbb_right[2] - 500.0) < 1e-6
    assert abs(dbb_right[0] - (500.0 - expected_right_w * 10.0)) < 1e-6


def test_live_drawings_qa_runner_revit_target_pass_and_fail(tmp_path: Path) -> None:
    """Verify --revit-target invokes `bimmux --target ... verify --drawings --json` cleanly."""
    import live_drawings_visual_qa as qa_runner  # type: ignore

    # Fake bimmux shim script emitting a controlled drawing_qa JSON payload.
    def _make_shim(name: str, payload: dict, exit_code: int) -> Path:
        py_script = tmp_path / f"{name}.py"
        py_script.write_text(
            "import json, sys\n"
            "args = sys.argv[1:]\n"
            "assert '--target' in args and 'verify' in args and '--drawings' in args and '--json' in args, args\n"
            f"print(json.dumps({payload!r}))\n"
            f"raise SystemExit({exit_code})\n",
            encoding="utf-8",
        )
        if sys.platform == "win32":
            shim = tmp_path / f"{name}.cmd"
            shim.write_text(f'@"{sys.executable}" "{py_script}" %*\n', encoding="utf-8")
        else:
            shim = tmp_path / f"{name}.sh"
            shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{py_script}" "$@"\n', encoding="utf-8")
            shim.chmod(0o755)
        return shim

    pass_shim = _make_shim(
        "bimmux_pass",
        {
            "ok": True,
            "performed": True,
            "passed": True,
            "document": "SampleModel",
            "summary": {"errors": 0, "warnings": 1, "sheets_checked": 2, "views_checked": 4},
            "findings": [
                {
                    "rule": "R4",
                    "severity": "warning",
                    "code": "DRAWING_QA_ANNOTATION_OVERLAP",
                    "message": "Minor overlap",
                }
            ],
            "door_hinges": [],
        },
        0,
    )
    out_pass = tmp_path / "pass_report.json"
    rc_pass = qa_runner.main(
        [
            "--bimmux-bin",
            str(pass_shim),
            "--revit-target",
            "2026",
            "--revit-doc",
            "SampleModel",
            "--out-report",
            str(out_pass),
        ]
    )
    assert rc_pass == 0
    rep_pass = json.loads(out_pass.read_text(encoding="utf-8"))
    assert rep_pass["passed"] is True
    assert rep_pass["checks"][0]["id"] == "R1_R7_REVIT_DRAWING_QA"
    assert len(rep_pass["warnings"]) == 1

    fail_shim = _make_shim(
        "bimmux_fail",
        {
            "ok": True,
            "performed": True,
            "passed": False,
            "document": "SampleModel",
            "summary": {"errors": 1, "warnings": 0, "sheets_checked": 1, "views_checked": 2},
            "findings": [
                {
                    "rule": "R1",
                    "severity": "error",
                    "code": "DRAWING_QA_VIEWPORT_OUT_OF_SHEET",
                    "message": "Viewport extends outside sheet",
                }
            ],
            "door_hinges": [],
        },
        2,
    )
    out_fail = tmp_path / "fail_report.json"
    rc_fail = qa_runner.main(
        [
            "--bimmux-bin",
            str(fail_shim),
            "--revit-target",
            "2026",
            "--out-report",
            str(out_fail),
        ]
    )
    assert rc_fail == 1
    rep_fail = json.loads(out_fail.read_text(encoding="utf-8"))
    assert rep_fail["passed"] is False
    assert any("DRAWING_QA_VIEWPORT_OUT_OF_SHEET" in f for f in rep_fail["failures"])


# ---------------------------------------------------------------------------
# Issue #62 Oracle Hardening Tests (shift cap, small-ROI I1 floor, CLI errors)
# ---------------------------------------------------------------------------


def test_i6_measures_22mm_shift_accurately_and_flags_search_boundary_saturation(tmp_path: Path) -> None:
    # Wide drafting viewport (120 x 80 mm) on 200 x 140 mm sheet at 2 px/mm so a 22 mm shift stays in-frame.
    wide_vp = oracle.ViewportROI("vp/draft_wide", 20.0, 30.0, 140.0, 110.0, "view/draft_wide", "Draft Wide")
    rev_img = Image.new("RGB", IMG_SIZE, (255, 255, 255))
    bc_img_22 = Image.new("RGB", IMG_SIZE, (255, 255, 255))

    def _draw_compact_detail(img: Image.Image, shift_x_mm: float) -> None:
        # 30 x 30 mm detail centered inside wide_vp so shifting by +22 mm still stays well inside [20..140].
        rect = (50.0 + shift_x_mm, 55.0, 80.0 + shift_x_mm, 85.0)
        x0, y0, x1, y1 = oracle.paper_mm_to_px_box(rect, SHEET_MM, IMG_SIZE)
        d = ImageDraw.Draw(img)
        d.rectangle([x0, y0, x1, y1], outline=(10, 10, 10), width=3)
        d.line([x0, y0, x1, y1], fill=(10, 10, 10), width=3)
        d.line([x0, y1, x1, y0], fill=(10, 10, 10), width=3)

    _draw_compact_detail(rev_img, 0.0)
    _draw_compact_detail(bc_img_22, 22.0)

    rev_path = tmp_path / "rev_22mm.png"
    bc_path = tmp_path / "bc_22mm.png"
    rev_img.save(rev_path)
    bc_img_22.save(bc_path)

    # 1. Default max_shift_mm (30.0 mm) measures the 22 mm shift accurately without hitting the boundary.
    assert oracle.DEFAULT_MAX_SHIFT_MM >= 30.0
    res_default = oracle.check_aligned_overlap(
        revit_png=rev_path,
        bimcraft_png=bc_path,
        roi_mm=(wide_vp.x0_mm, wide_vp.y0_mm, wide_vp.x1_mm, wide_vp.y1_mm),
        sheet_size_mm=SHEET_MM,
        max_registration_shift_mm=10.0,
        label=wide_vp.sync_key,
    )
    assert res_default["best_recall"] >= 0.85
    assert abs(res_default["best_shift_mm_x"] - 22.0) <= 1.0
    assert abs(res_default["shift_dist_mm"] - 22.0) <= 1.0
    assert res_default["hit_search_boundary"] is False
    assert not res_default["passed"]

    # 2. Capping max_shift_mm=15.0 on a 22 mm shift saturates at the boundary and sets hit_search_boundary=True.
    res_capped = oracle.check_aligned_overlap(
        revit_png=rev_path,
        bimcraft_png=bc_path,
        roi_mm=(wide_vp.x0_mm, wide_vp.y0_mm, wide_vp.x1_mm, wide_vp.y1_mm),
        sheet_size_mm=SHEET_MM,
        max_shift_mm=15.0,
        max_registration_shift_mm=10.0,
        label=wide_vp.sync_key,
    )
    assert res_capped["hit_search_boundary"] is True
    assert not res_capped["passed"]
    assert any("hit_search_boundary" in msg for msg in res_capped["failures"])


def test_i1_small_roi_adaptive_ink_floor_passes_38mm2_and_fails_empty_or_noise(tmp_path: Path) -> None:
    # 53 x 30 mm drafting ROI -> area = 1590 mm2 -> effective_min_ink_mm2 = min(50, max(10, 1590 * 0.015)) = 23.85 mm2.
    # Plus a large 120 x 80 mm ROI -> area = 9600 mm2 -> effective_min_ink_mm2 stays 50.0 mm2.
    small_vp = oracle.ViewportROI("vp/draft_small", 10.0, 10.0, 63.0, 40.0, "view/draft_small", "Small Drafting", view_kind="drafting")
    large_vp = oracle.ViewportROI("vp/plan_large", 70.0, 50.0, 190.0, 130.0, "view/plan_large", "Large Plan", view_kind="floor_plan")

    # 400x280 px on 200x140 mm -> 2 px/mm -> 0.25 mm2 per pixel -> 151 dark pixels = 37.75 mm2.
    def _make_ink_sheet(path: Path, small_ink_px: int, large_ink_px: int) -> Path:
        img = Image.new("RGB", IMG_SIZE, (255, 255, 255))
        px = img.load()
        assert px is not None
        sx0, sy0, sx1, sy1 = oracle.paper_mm_to_px_box((10.0, 10.0, 63.0, 40.0), SHEET_MM, IMG_SIZE)
        placed = 0
        # Draw a thin 1px-wide horizontal stroke pattern so edge_ratio stays ~1.0.
        for row in range(sy0 + 4, sy1 - 4, 4):
            for col in range(sx0 + 4, sx1 - 4):
                if placed >= small_ink_px:
                    break
                px[col, row] = (0, 0, 0)
                placed += 1
            if placed >= small_ink_px:
                break

        lx0, ly0, lx1, ly1 = oracle.paper_mm_to_px_box((70.0, 50.0, 190.0, 130.0), SHEET_MM, IMG_SIZE)
        placed_l = 0
        for row in range(ly0 + 4, ly1 - 4, 4):
            for col in range(lx0 + 4, lx1 - 4):
                if placed_l >= large_ink_px:
                    break
                px[col, row] = (0, 0, 0)
                placed_l += 1
            if placed_l >= large_ink_px:
                break
        img.save(path)
        return path

    # 151 px = 37.75 mm2 on small ROI; 300 px = 75.0 mm2 on large ROI -> BOTH pass with default min_ink_mm2=50.0.
    rev_ok = _make_ink_sheet(tmp_path / "rev_small_ok.png", small_ink_px=151, large_ink_px=300)
    bc_ok = _make_ink_sheet(tmp_path / "bc_small_ok.png", small_ink_px=151, large_ink_px=300)
    res_ok = oracle.check_viewport_ink(SHEET_MM, [small_vp, large_vp], rev_ok, bc_ok)
    assert res_ok["passed"], f"Expected 37.75 mm2 on 53x30 mm ROI to PASS adaptive I1, got {res_ok['failures']}"
    vp_rows = {row["sync_key"]: row for row in res_ok["viewports"]}
    assert vp_rows["vp/draft_small"]["effective_min_ink_mm2"] == 23.85
    assert abs(vp_rows["vp/draft_small"]["revit_ink_mm2"] - 37.75) < 0.1
    assert vp_rows["vp/plan_large"]["effective_min_ink_mm2"] == 50.0

    # Empty (0 mm2) and tiny noise (20 px = 5.0 mm2) on small ROI MUST STILL FAIL.
    for tag, noise_px in (("empty", 0), ("noise5mm2", 20)):
        bc_bad = _make_ink_sheet(tmp_path / f"bc_small_{tag}.png", small_ink_px=noise_px, large_ink_px=300)
        res_bad = oracle.check_viewport_ink(SHEET_MM, [small_vp, large_vp], rev_ok, bc_bad)
        assert not res_bad["passed"], f"Expected {tag} small ROI to FAIL I1"
        assert any("vp/draft_small" in msg and "23.85" in msg for msg in res_bad["failures"])


def test_extract_cli_error_summary_preserves_tail_error_after_long_warnings(tmp_path: Path) -> None:
    import live_drawings_visual_qa as qa_runner  # type: ignore

    warning_lines = [
        f"warning: line pattern 'DashPattern_{i:02d}' missing, falling back to Solid"
        for i in range(10)
    ]
    warnings_blob = "\n".join(warning_lines)
    assert len(warnings_blob) > 500

    real_error = "error: 'Drafting View 1' isn't a view in project"
    noisy_stderr = warnings_blob + "\n" + real_error + "\n"

    summary = oracle.extract_cli_error_summary(noisy_stderr, stdout='{"ok": true, "failed": 0}\n', max_chars=400)
    assert real_error in summary
    assert "DashPattern_00" not in summary
    assert len(summary) <= 400

    # Non-warning tail line without an explicit 'error:' prefix is also preserved over warnings.
    plain_tail = "view export aborted: target sheet missing"
    summary_plain = oracle.extract_cli_error_summary(warnings_blob + "\n" + plain_tail, "", max_chars=400)
    assert plain_tail in summary_plain
    assert "DashPattern_00" not in summary_plain

    # Verify run_bimmux_drawing_qa wires extract_cli_error_summary so long warnings never hide the tail error.
    py_script = tmp_path / "bimmux_warn_then_err.py"
    py_script.write_text(
        "import sys\n"
        f"sys.stderr.write({noisy_stderr!r})\n"
        "raise SystemExit(1)\n",
        encoding="utf-8",
    )
    if sys.platform == "win32":
        shim = tmp_path / "bimmux_warn_then_err.cmd"
        shim.write_text(f'@"{sys.executable}" "{py_script}" %*\n', encoding="utf-8")
    else:
        shim = tmp_path / "bimmux_warn_then_err.sh"
        shim.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{py_script}" "$@"\n', encoding="utf-8")
        shim.chmod(0o755)

    qa_res = qa_runner.run_bimmux_drawing_qa(shim, "2026")
    assert qa_res["passed"] is False
    assert any(real_error in f for f in qa_res["failures"]), f"Expected tail error in failures, got {qa_res['failures']}"
