"""Unit & negative tests for tests/visual/sheet_oracle.py and tests/live_drawings_visual_qa.py."""

from __future__ import annotations

import json
import subprocess
import sys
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
