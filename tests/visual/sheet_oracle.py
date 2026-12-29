#!/usr/bin/env python3
"""Deterministic Cross-Engine Pixel & CLI Visual Oracle for bimmux drawings QA (I1-I7, B7).

Uses only Python stdlib + Pillow + NumPy (zero OpenCV/SciPy dependencies).
Can be imported as a library or executed as a standalone CLI:

    python tests/visual/sheet_oracle.py --ir pulled.json \
        --revit-sheet revit_a101.png --bimcraft-sheet bimcraft_a101.png \
        --out-json report.json
"""

from __future__ import annotations

import argparse
import json
import math
import re
import sys
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Mapping, Sequence

import numpy as np
from PIL import Image

DEFAULT_INK_THRESHOLD = 235
DEFAULT_MIN_PX_PER_MM = 4.0
DEFAULT_MIN_INK_MM2 = 50.0
DEFAULT_MIN_INK_FLOOR_MM2 = 10.0
DEFAULT_SMALL_ROI_INK_DENSITY = 0.015
DEFAULT_INK_RATIO_MIN = 0.3
DEFAULT_INK_RATIO_MAX = 3.5
DEFAULT_TITLEBLOCK_MIN_RATIO = 0.25
DEFAULT_BORDER_MARGIN_PX = 2
DEFAULT_GRID_PX_PER_MM = 2.0
DEFAULT_DILATE_RADIUS_MM = 1.0
DEFAULT_MAX_SHIFT_MM = 30.0
DEFAULT_SEARCH_BOUNDARY_TOL_MM = 0.5
DEFAULT_MIN_RECALL = 0.50
DEFAULT_MAX_REGISTRATION_SHIFT_MM = 10.0
DEFAULT_WARN_REGISTRATION_SHIFT_MM = 2.0
DEFAULT_THICKNESS_TOL_MM = 1.0
DEFAULT_OPENING_TOL_MM = 1.0


@dataclass(frozen=True)
class ViewportROI:
    """Viewport paper-space ROI in IR/BIMCraft bottom-up millimeters."""

    sync_key: str
    x0_mm: float
    y0_mm: float
    x1_mm: float
    y1_mm: float
    view_key: str = ""
    view_name: str = ""
    uncropped: bool = False
    view_kind: str = ""

    def width_mm(self) -> float:
        return max(0.0, self.x1_mm - self.x0_mm)

    def height_mm(self) -> float:
        return max(0.0, self.y1_mm - self.y0_mm)


def _normalize_viewport(vp: ViewportROI | Mapping[str, Any] | Sequence[Any]) -> ViewportROI:
    if isinstance(vp, ViewportROI):
        return vp
    if isinstance(vp, Mapping):
        return ViewportROI(
            sync_key=str(vp["sync_key"]),
            x0_mm=float(vp["x0_mm"]),
            y0_mm=float(vp["y0_mm"]),
            x1_mm=float(vp["x1_mm"]),
            y1_mm=float(vp["y1_mm"]),
            view_key=str(vp.get("view_key", "")),
            view_name=str(vp.get("view_name", "")),
            uncropped=bool(vp.get("uncropped", False)),
            view_kind=str(vp.get("view_kind", "")),
        )
    if len(vp) >= 5:
        return ViewportROI(
            sync_key=str(vp[0]),
            x0_mm=float(vp[1]),
            y0_mm=float(vp[2]),
            x1_mm=float(vp[3]),
            y1_mm=float(vp[4]),
        )
    raise ValueError(f"Unsupported viewport ROI specification: {vp!r}")


def _missing_png_failures(context: str, named_paths: Sequence[tuple[str, str | Path]]) -> list[str]:
    failures: list[str] = []
    for role, raw_path in named_paths:
        p = Path(raw_path)
        if not p.is_file():
            failures.append(f"MISSING_EXPECTED_PNG ({context}, {role}): file not found: {p}")
    return failures


def extract_ink_edges(mask: np.ndarray) -> np.ndarray:
    """Pure-NumPy 1-pixel internal morphological gradient: ink ^ erode4(ink).

    Extracts 1px outlines of solid fills while preserving thin 1px/2px CAD strokes so
    cut-wall solid fills vs hollow outlines compare fairly on linework.
    """
    m = mask.astype(bool, copy=False)
    if m.size == 0 or not m.any():
        return np.zeros_like(m, dtype=bool)
    padded = np.pad(m, pad_width=1, mode="constant", constant_values=False)
    eroded = (
        padded[1:-1, 1:-1]
        & padded[:-2, 1:-1]
        & padded[2:, 1:-1]
        & padded[1:-1, :-2]
        & padded[1:-1, 2:]
    )
    return m ^ eroded


def load_flattened_rgb(path: str | Path) -> np.ndarray:
    """Load an image and composite any alpha/transparency onto solid white (255, 255, 255)."""
    with Image.open(path) as img:
        has_alpha = (
            img.mode in ("RGBA", "LA")
            or (img.mode == "P" and "transparency" in img.info)
            or "A" in img.getbands()
        )
        if has_alpha:
            rgba = img.convert("RGBA")
            white_bg = Image.new("RGBA", rgba.size, (255, 255, 255, 255))
            composited = Image.alpha_composite(white_bg, rgba).convert("RGB")
        else:
            composited = img.convert("RGB")
        return np.asarray(composited, dtype=np.uint8)


def load_flattened_grayscale(
    path: str | Path,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
) -> tuple[np.ndarray, np.ndarray]:
    """Flatten any alpha onto white and return (grayscale_u8, dark_ink_mask)."""
    rgb = load_flattened_rgb(path)
    gray_img = Image.fromarray(rgb, mode="RGB").convert("L")
    gray = np.asarray(gray_img, dtype=np.uint8)
    ink_mask = gray < int(ink_threshold)
    return gray, ink_mask


def paper_mm_to_px_box(
    rect_mm: tuple[float, float, float, float],
    sheet_size_mm: tuple[float, float],
    img_size_px: tuple[int, int],
) -> tuple[int, int, int, int]:
    """Convert bottom-up paper mm rect (x0, y0, x1, y1) to top-down PNG pixel box (px_x0, px_y0, px_x1, px_y1)."""
    x0_mm, y0_mm, x1_mm, y1_mm = rect_mm
    sheet_w, sheet_h = sheet_size_mm
    img_w, img_h = img_size_px
    if sheet_w <= 0.0 or sheet_h <= 0.0 or img_w <= 0 or img_h <= 0:
        return (0, 0, 0, 0)

    lo_x = min(x0_mm, x1_mm)
    hi_x = max(x0_mm, x1_mm)
    lo_y = min(y0_mm, y1_mm)
    hi_y = max(y0_mm, y1_mm)

    px_x0 = int(round((lo_x / sheet_w) * img_w))
    px_x1 = int(round((hi_x / sheet_w) * img_w))
    # IR/BIMCraft Y is bottom-up; PNG Y=0 is the top row.
    px_y0 = int(round(((sheet_h - hi_y) / sheet_h) * img_h))
    px_y1 = int(round(((sheet_h - lo_y) / sheet_h) * img_h))

    px_x0 = max(0, min(img_w, px_x0))
    px_x1 = max(px_x0, min(img_w, px_x1))
    px_y0 = max(0, min(img_h, px_y0))
    px_y1 = max(px_y0, min(img_h, px_y1))
    return (px_x0, px_y0, px_x1, px_y1)


def check_min_px_per_mm(
    image_path: str | Path,
    sheet_size_mm: tuple[float, float],
    min_px_per_mm: float = DEFAULT_MIN_PX_PER_MM,
    label: str = "sheet",
) -> dict[str, Any]:
    """Resolution precondition: verify PNG meets minimum px/mm along both sheet axes."""
    sheet_w, sheet_h = sheet_size_mm
    missing = _missing_png_failures(f"PRECONDITION_RESOLUTION:{label}", [(label, image_path)])
    if missing:
        return {
            "id": "PRECONDITION_RESOLUTION",
            "code": "MISSING_EXPECTED_PNG",
            "label": label,
            "passed": False,
            "image_size_px": [0, 0],
            "sheet_size_mm": [round(sheet_w, 2), round(sheet_h, 2)],
            "px_per_mm_x": 0.0,
            "px_per_mm_y": 0.0,
            "min_px_per_mm": min_px_per_mm,
            "failures": missing,
        }
    with Image.open(image_path) as img:
        img_w, img_h = img.size
    px_per_mm_x = img_w / sheet_w if sheet_w > 0 else 0.0
    px_per_mm_y = img_h / sheet_h if sheet_h > 0 else 0.0
    actual_min = min(px_per_mm_x, px_per_mm_y)
    passed = actual_min + 1e-6 >= min_px_per_mm
    failures: list[str] = []
    if not passed:
        failures.append(
            f"Resolution precondition failed for '{label}': {px_per_mm_x:.2f} x {px_per_mm_y:.2f} px/mm "
            f"(img {img_w}x{img_h} for {sheet_w:.1f}x{sheet_h:.1f} mm) < min {min_px_per_mm:.2f} px/mm."
        )
    return {
        "id": "PRECONDITION_RESOLUTION",
        "label": label,
        "passed": passed,
        "image_size_px": [img_w, img_h],
        "sheet_size_mm": [round(sheet_w, 2), round(sheet_h, 2)],
        "px_per_mm_x": round(px_per_mm_x, 3),
        "px_per_mm_y": round(px_per_mm_y, 3),
        "min_px_per_mm": min_px_per_mm,
        "failures": failures,
    }


def check_viewport_ink(
    sheet_size_mm: tuple[float, float],
    viewports: Sequence[ViewportROI | Mapping[str, Any] | Sequence[Any]],
    revit_png: str | Path,
    bimcraft_png: str | Path,
    min_ink_mm2: float = DEFAULT_MIN_INK_MM2,
    ratio_min: float = DEFAULT_INK_RATIO_MIN,
    ratio_max: float = DEFAULT_INK_RATIO_MAX,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
    adaptive_small_roi: bool = True,
) -> dict[str, Any]:
    """I1: Per-viewport raw ink floor + edge-based ink ratio comparison between Revit and BIMCraft."""
    missing = _missing_png_failures(
        "I1_VIEWPORT_INK", [("revit_png", revit_png), ("bimcraft_png", bimcraft_png)]
    )
    if missing:
        return {
            "id": "I1_VIEWPORT_INK",
            "code": "MISSING_EXPECTED_PNG",
            "passed": False,
            "min_ink_mm2": min_ink_mm2,
            "adaptive_small_roi": adaptive_small_roi,
            "ratio_range": [ratio_min, ratio_max],
            "viewports": [],
            "failures": missing,
        }

    _, revit_ink = load_flattened_grayscale(revit_png, ink_threshold=ink_threshold)
    _, bimcraft_ink = load_flattened_grayscale(bimcraft_png, ink_threshold=ink_threshold)

    sheet_w, sheet_h = sheet_size_mm
    rev_h, rev_w = revit_ink.shape
    bc_h, bc_w = bimcraft_ink.shape
    rev_px_area = (sheet_w / rev_w) * (sheet_h / rev_h)
    bc_px_area = (sheet_w / bc_w) * (sheet_h / bc_h)
    rev_px_step = math.sqrt(rev_px_area)
    bc_px_step = math.sqrt(bc_px_area)

    results: list[dict[str, Any]] = []
    failures: list[str] = []

    for raw_vp in viewports:
        vp = _normalize_viewport(raw_vp)
        rect_mm = (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm)
        roi_area_mm2 = vp.width_mm() * vp.height_mm()
        if adaptive_small_roi:
            eff_min_ink_mm2 = min(
                float(min_ink_mm2),
                max(DEFAULT_MIN_INK_FLOOR_MM2, roi_area_mm2 * DEFAULT_SMALL_ROI_INK_DENSITY),
            )
        else:
            eff_min_ink_mm2 = float(min_ink_mm2)

        rx0, ry0, rx1, ry1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (rev_w, rev_h))
        bx0, by0, bx1, by1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (bc_w, bc_h))

        rev_roi = revit_ink[ry0:ry1, rx0:rx1]
        bc_roi = bimcraft_ink[by0:by1, bx0:bx1]

        rev_px = int(rev_roi.sum())
        bc_px = int(bc_roi.sum())
        rev_mm2 = rev_px * rev_px_area
        bc_mm2 = bc_px * bc_px_area
        raw_ratio = (bc_mm2 / rev_mm2) if rev_mm2 > 0.0 else (math.inf if bc_mm2 > 0.0 else 0.0)

        rev_edge_px = int(extract_ink_edges(rev_roi).sum())
        bc_edge_px = int(extract_ink_edges(bc_roi).sum())
        rev_edge_mm = rev_edge_px * rev_px_step
        bc_edge_mm = bc_edge_px * bc_px_step
        edge_ratio = (
            (bc_edge_mm / rev_edge_mm)
            if rev_edge_mm > 0.0
            else (math.inf if bc_edge_mm > 0.0 else 0.0)
        )

        vp_failures: list[str] = []
        if rev_mm2 < eff_min_ink_mm2:
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': Revit ink {rev_mm2:.1f} mm2 < effective minimum "
                f"{eff_min_ink_mm2:.2f} mm2 (base {min_ink_mm2:.1f} mm2, ROI {roi_area_mm2:.0f} mm2)."
            )
        if bc_mm2 < eff_min_ink_mm2:
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': BIMCraft ink {bc_mm2:.1f} mm2 < effective minimum "
                f"{eff_min_ink_mm2:.2f} mm2 (base {min_ink_mm2:.1f} mm2, ROI {roi_area_mm2:.0f} mm2)."
            )
        if rev_edge_mm > 0.0 and (edge_ratio < ratio_min or edge_ratio > ratio_max):
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': BIMCraft/Revit edge-ink ratio {edge_ratio:.3f} outside "
                f"[{ratio_min}, {ratio_max}] (BIMCraft edge={bc_edge_mm:.1f} mm, Revit edge={rev_edge_mm:.1f} mm; "
                f"raw ink BIMCraft={bc_mm2:.1f} mm2, Revit={rev_mm2:.1f} mm2)."
            )

        failures.extend(vp_failures)
        results.append(
            {
                "sync_key": vp.sync_key,
                "view_key": vp.view_key,
                "view_name": vp.view_name,
                "view_kind": vp.view_kind,
                "uncropped": vp.uncropped,
                "rect_mm": [round(vp.x0_mm, 2), round(vp.y0_mm, 2), round(vp.x1_mm, 2), round(vp.y1_mm, 2)],
                "roi_area_mm2": round(roi_area_mm2, 2),
                "effective_min_ink_mm2": round(eff_min_ink_mm2, 2),
                "revit_ink_mm2": round(rev_mm2, 2),
                "bimcraft_ink_mm2": round(bc_mm2, 2),
                "raw_ratio": round(raw_ratio, 4) if math.isfinite(raw_ratio) else None,
                "revit_edge_mm": round(rev_edge_mm, 2),
                "bimcraft_edge_mm": round(bc_edge_mm, 2),
                "edge_ratio": round(edge_ratio, 4) if math.isfinite(edge_ratio) else None,
                "ratio": round(edge_ratio, 4) if math.isfinite(edge_ratio) else None,
                "passed": len(vp_failures) == 0,
                "failures": vp_failures,
            }
        )

    return {
        "id": "I1_VIEWPORT_INK",
        "passed": len(failures) == 0,
        "min_ink_mm2": min_ink_mm2,
        "adaptive_small_roi": adaptive_small_roi,
        "ratio_range": [ratio_min, ratio_max],
        "ratio_metric": "edge_ink",
        "viewports": results,
        "failures": failures,
    }


def _build_union_roi_mask(
    rois_mm: Sequence[tuple[float, float, float, float]],
    sheet_size_mm: tuple[float, float],
    img_shape_hw: tuple[int, int],
) -> np.ndarray:
    img_h, img_w = img_shape_hw
    mask = np.zeros((img_h, img_w), dtype=bool)
    for rect in rois_mm:
        x0, y0, x1, y1 = paper_mm_to_px_box(rect, sheet_size_mm, (img_w, img_h))
        if x1 > x0 and y1 > y0:
            mask[y0:y1, x0:x1] = True
    return mask


def check_titleblock_ink(
    sheet_size_mm: tuple[float, float],
    revit_png: str | Path,
    bimcraft_png: str | Path,
    titleblock_roi_mm: tuple[float, float, float, float]
    | Sequence[tuple[float, float, float, float]]
    | None = None,
    min_ratio: float = DEFAULT_TITLEBLOCK_MIN_RATIO,
    min_revit_ink_mm2: float = 1.0,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
) -> dict[str, Any]:
    """I2: Title-block ink presence check (verifies BIMCraft renders >= 25% of Revit titleblock ink)."""
    missing = _missing_png_failures(
        "I2_TITLEBLOCK_INK", [("revit_png", revit_png), ("bimcraft_png", bimcraft_png)]
    )
    if missing:
        return {
            "id": "I2_TITLEBLOCK_INK",
            "code": "MISSING_EXPECTED_PNG",
            "passed": False,
            "rois_mm": [],
            "revit_ink_mm2": 0.0,
            "bimcraft_ink_mm2": 0.0,
            "ratio": 0.0,
            "min_ratio": min_ratio,
            "failures": missing,
        }
    _, revit_ink = load_flattened_grayscale(revit_png, ink_threshold=ink_threshold)
    _, bimcraft_ink = load_flattened_grayscale(bimcraft_png, ink_threshold=ink_threshold)

    sheet_w, sheet_h = sheet_size_mm
    if titleblock_roi_mm is None:
        rois_mm: list[tuple[float, float, float, float]] = [
            (max(0.0, sheet_w - 200.0), 0.0, sheet_w, min(sheet_h, 180.0))
        ]
    elif (
        isinstance(titleblock_roi_mm, Sequence)
        and len(titleblock_roi_mm) == 4
        and all(isinstance(v, (int, float)) for v in titleblock_roi_mm)
    ):
        rois_mm = [
            (
                float(titleblock_roi_mm[0]),
                float(titleblock_roi_mm[1]),
                float(titleblock_roi_mm[2]),
                float(titleblock_roi_mm[3]),
            )
        ]
    else:
        rois_mm = [
            (float(r[0]), float(r[1]), float(r[2]), float(r[3]))  # type: ignore[index]
            for r in titleblock_roi_mm
        ]

    rev_h, rev_w = revit_ink.shape
    bc_h, bc_w = bimcraft_ink.shape
    rev_px_area = (sheet_w / rev_w) * (sheet_h / rev_h)
    bc_px_area = (sheet_w / bc_w) * (sheet_h / bc_h)

    rev_roi_mask = _build_union_roi_mask(rois_mm, sheet_size_mm, (rev_h, rev_w))
    bc_roi_mask = _build_union_roi_mask(rois_mm, sheet_size_mm, (bc_h, bc_w))

    rev_mm2 = float((revit_ink & rev_roi_mask).sum()) * rev_px_area
    bc_mm2 = float((bimcraft_ink & bc_roi_mask).sum()) * bc_px_area
    ratio = (bc_mm2 / rev_mm2) if rev_mm2 > 0.0 else 0.0

    failures: list[str] = []
    if rev_mm2 <= 0.0 or rev_mm2 < min_revit_ink_mm2:
        failures.append(
            f"I2 title block: Revit reference ink {rev_mm2:.2f} mm2 < minimum {min_revit_ink_mm2:.2f} mm2."
        )
    if rev_mm2 > 0.0 and bc_mm2 < min_ratio * rev_mm2:
        failures.append(
            f"I2 title block: BIMCraft ink {bc_mm2:.2f} mm2 < {min_ratio:.2f} * Revit ink {rev_mm2:.2f} mm2 "
            f"(ratio={ratio:.4f})."
        )

    return {
        "id": "I2_TITLEBLOCK_INK",
        "passed": len(failures) == 0,
        "rois_mm": [[round(c, 2) for c in r] for r in rois_mm],
        "revit_ink_mm2": round(rev_mm2, 2),
        "bimcraft_ink_mm2": round(bc_mm2, 2),
        "ratio": round(ratio, 4),
        "min_ratio": min_ratio,
        "failures": failures,
    }


def _ring_ink_counts(ink: np.ndarray, margin_px: int) -> tuple[int, dict[str, int], int]:
    h, w = ink.shape
    m = max(1, min(int(margin_px), h // 2, w // 2))
    top_px = int(ink[:m, :].sum())
    bottom_px = int(ink[h - m :, :].sum())
    left_px = int(ink[:, :m].sum())
    right_px = int(ink[:, w - m :].sum())

    border_mask = np.zeros_like(ink, dtype=bool)
    border_mask[:m, :] = True
    border_mask[h - m :, :] = True
    border_mask[:, :m] = True
    border_mask[:, w - m :] = True
    total_px = int((ink & border_mask).sum())
    return (
        total_px,
        {"top": top_px, "bottom": bottom_px, "left": left_px, "right": right_px},
        m,
    )


def check_border_clipping(
    image_path: str | Path,
    margin_px: int = DEFAULT_BORDER_MARGIN_PX,
    max_border_ink_px: int = 0,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
    label: str | None = None,
    expected_pad_px: int = 0,
) -> dict[str, Any]:
    """I3: Detect shaved/clipped ink touching the outer `margin_px` border ring (and optional pre-pad inner ring)."""
    view_label = label or Path(image_path).name
    missing = _missing_png_failures(f"I3_BORDER_CLIPPING:{view_label}", [(view_label, image_path)])
    if missing:
        return {
            "id": "I3_BORDER_CLIPPING",
            "code": "MISSING_EXPECTED_PNG",
            "label": view_label,
            "image": str(image_path),
            "image_size_px": [0, 0],
            "margin_px": int(margin_px),
            "expected_pad_px": int(expected_pad_px),
            "border_ink_px": 0,
            "edges_px": {"top": 0, "bottom": 0, "left": 0, "right": 0},
            "max_border_ink_px": int(max_border_ink_px),
            "passed": False,
            "failures": missing,
        }

    _, ink = load_flattened_grayscale(image_path, ink_threshold=ink_threshold)
    h, w = ink.shape
    total_border_ink_px, edges_px, m = _ring_ink_counts(ink, margin_px)

    failures: list[str] = []
    if total_border_ink_px > int(max_border_ink_px):
        touched = [side for side, cnt in edges_px.items() if cnt > 0]
        failures.append(
            f"I3 border clipping on '{view_label}': {total_border_ink_px} dark ink px in outer {m}px border "
            f"(max allowed {max_border_ink_px}; touched edges: {', '.join(touched)})."
        )

    inner_border_ink_px: int | None = None
    inner_edges_px: dict[str, int] | None = None
    pad = max(0, int(expected_pad_px))
    if pad > 0:
        if 2 * pad >= h or 2 * pad >= w:
            failures.append(
                f"I3 pre-pad check on '{view_label}': expected_pad_px={pad} exceeds image size {w}x{h}."
            )
        else:
            inner_ink = ink[pad : h - pad, pad : w - pad]
            inner_border_ink_px, inner_edges_px, im = _ring_ink_counts(inner_ink, margin_px)
            if inner_border_ink_px > int(max_border_ink_px):
                touched_inner = [side for side, cnt in inner_edges_px.items() if cnt > 0]
                failures.append(
                    f"I3 pre-pad inner border clipping on '{view_label}': {inner_border_ink_px} dark ink px in "
                    f"{im}px ring inside expected_pad_px={pad} (max allowed {max_border_ink_px}; "
                    f"touched edges: {', '.join(touched_inner)})."
                )

    result: dict[str, Any] = {
        "id": "I3_BORDER_CLIPPING",
        "label": view_label,
        "image": str(image_path),
        "image_size_px": [w, h],
        "margin_px": m,
        "expected_pad_px": pad,
        "border_ink_px": total_border_ink_px,
        "edges_px": edges_px,
        "max_border_ink_px": int(max_border_ink_px),
        "passed": len(failures) == 0,
        "failures": failures,
    }
    if inner_border_ink_px is not None:
        result["inner_border_ink_px"] = inner_border_ink_px
        result["inner_edges_px"] = inner_edges_px
    return result


def binary_dilate_disk(mask: np.ndarray, radius_px: int) -> np.ndarray:
    """Pure-NumPy binary dilation with a circular disk structuring element (no SciPy/OpenCV)."""
    r = int(radius_px)
    if r <= 0 or mask.size == 0 or not mask.any():
        return mask.astype(bool, copy=True)
    h, w = mask.shape
    padded = np.pad(mask.astype(bool, copy=False), pad_width=r, mode="constant", constant_values=False)
    out = np.zeros((h, w), dtype=bool)
    r2 = r * r
    for dy in range(-r, r + 1):
        y0 = r + dy
        y1 = y0 + h
        for dx in range(-r, r + 1):
            if dx * dx + dy * dy <= r2:
                x0 = r + dx
                out |= padded[y0:y1, x0 : x0 + w]
    return out


def resample_ink_mask(mask: np.ndarray, target_w: int, target_h: int) -> np.ndarray:
    """Resample a binary ink mask to (target_w, target_h) without losing thin 1px CAD lines."""
    src_h, src_w = mask.shape
    if src_w == target_w and src_h == target_h:
        return mask.astype(bool, copy=True)
    if src_w == 0 or src_h == 0 or target_w <= 0 or target_h <= 0:
        return np.zeros((max(1, target_h), max(1, target_w)), dtype=bool)
    img = Image.fromarray(mask.astype(np.uint8) * 255, mode="L")
    if target_w < src_w or target_h < src_h:
        # BOX computes exact area coverage so thin 1px lines stay well above threshold.
        resized = img.resize((target_w, target_h), resample=Image.Resampling.BOX)
        return np.asarray(resized, dtype=np.uint8) > 16
    resized = img.resize((target_w, target_h), resample=Image.Resampling.NEAREST)
    return np.asarray(resized, dtype=np.uint8) >= 128


def _fft_shift_overlap_search(
    revit_grid: np.ndarray,
    dilated_bimcraft: np.ndarray,
    max_shift_px: int,
) -> tuple[float, int, int]:
    """Find integer (dx, dy) in [-max_shift_px, +max_shift_px] maximizing Revit-in-BIMCraft recall.

    Sign convention:
      `dx > 0` means BIMCraft content is shifted +X (right) relative to Revit.
      `dy > 0` means BIMCraft content is shifted +Y (down in image rows) relative to Revit.
    """
    rev_total = int(revit_grid.sum())
    if rev_total == 0:
        return (0.0, 0, 0)
    h, w = revit_grid.shape
    s = max(0, min(int(max_shift_px), max(h, w)))
    fh = h + 2 * s + 1
    fw = w + 2 * s + 1

    ap = np.zeros((fh, fw), dtype=np.float64)
    bp = np.zeros((fh, fw), dtype=np.float64)
    ap[:h, :w] = revit_grid.astype(np.float64)
    bp[:h, :w] = dilated_bimcraft.astype(np.float64)

    corr = np.fft.irfft2(np.conj(np.fft.rfft2(ap)) * np.fft.rfft2(bp), s=(fh, fw))

    best_hits = -1
    best_dist2 = 1 << 60
    best_dx = 0
    best_dy = 0
    for dy in range(-s, s + 1):
        ky = dy % fh
        row = corr[ky]
        for dx in range(-s, s + 1):
            kx = dx % fw
            hits = int(round(float(row[kx])))
            d2 = dx * dx + dy * dy
            if hits > best_hits or (hits == best_hits and d2 < best_dist2):
                best_hits = hits
                best_dist2 = d2
                best_dx = dx
                best_dy = dy

    recall = max(0.0, min(1.0, best_hits / float(rev_total)))
    return (recall, best_dx, best_dy)


def check_aligned_overlap(
    revit_png: str | Path,
    bimcraft_png: str | Path,
    physical_size_mm: tuple[float, float] | None = None,
    roi_mm: tuple[float, float, float, float] | None = None,
    sheet_size_mm: tuple[float, float] | None = None,
    grid_px_per_mm: float = DEFAULT_GRID_PX_PER_MM,
    radius_mm: float = DEFAULT_DILATE_RADIUS_MM,
    max_shift_mm: float = DEFAULT_MAX_SHIFT_MM,
    min_recall: float = DEFAULT_MIN_RECALL,
    max_registration_shift_mm: float | None = None,
    warn_registration_shift_mm: float | None = DEFAULT_WARN_REGISTRATION_SHIFT_MM,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
    label: str | None = None,
) -> dict[str, Any]:
    """I5 & I6: Cross-engine aligned dilated edge overlap recall and registration shift."""
    target_label = label or "view"
    missing = _missing_png_failures(
        f"I5_I6_ALIGNED_OVERLAP:{target_label}",
        [("revit_png", revit_png), ("bimcraft_png", bimcraft_png)],
    )
    if missing:
        return {
            "id": "I5_I6_ALIGNED_OVERLAP",
            "code": "MISSING_EXPECTED_PNG",
            "label": target_label,
            "passed": False,
            "best_recall": 0.0,
            "best_shift_mm_x": 0.0,
            "best_shift_mm_y": 0.0,
            "shift_dist_mm": 0.0,
            "max_shift_mm": max_shift_mm,
            "hit_search_boundary": False,
            "revit_ink_px": 0,
            "bimcraft_ink_px": 0,
            "grid_size_px": [0, 0],
            "grid_px_per_mm": grid_px_per_mm,
            "dilate_radius_mm": radius_mm,
            "min_recall": min_recall,
            "max_registration_shift_mm": max_registration_shift_mm,
            "warn_registration_shift_mm": warn_registration_shift_mm,
            "warnings": [],
            "failures": missing,
        }

    _, revit_full = load_flattened_grayscale(revit_png, ink_threshold=ink_threshold)
    _, bimcraft_full = load_flattened_grayscale(bimcraft_png, ink_threshold=ink_threshold)

    if roi_mm is not None:
        if sheet_size_mm is None:
            raise ValueError("sheet_size_mm is required when roi_mm is provided.")
        rev_h, rev_w = revit_full.shape
        bc_h, bc_w = bimcraft_full.shape
        rx0, ry0, rx1, ry1 = paper_mm_to_px_box(roi_mm, sheet_size_mm, (rev_w, rev_h))
        bx0, by0, bx1, by1 = paper_mm_to_px_box(roi_mm, sheet_size_mm, (bc_w, bc_h))
        rev_crop = revit_full[ry0:ry1, rx0:rx1]
        bc_crop = bimcraft_full[by0:by1, bx0:bx1]
        w_mm = abs(roi_mm[2] - roi_mm[0])
        h_mm = abs(roi_mm[3] - roi_mm[1])
    else:
        if physical_size_mm is None:
            raise ValueError("physical_size_mm is required when roi_mm is None.")
        rev_crop = revit_full
        bc_crop = bimcraft_full
        w_mm, h_mm = physical_size_mm

    target_w = max(1, int(round(w_mm * grid_px_per_mm)))
    target_h = max(1, int(round(h_mm * grid_px_per_mm)))

    rev_grid = resample_ink_mask(rev_crop, target_w, target_h)
    bc_grid = resample_ink_mask(bc_crop, target_w, target_h)

    rev_px = int(rev_grid.sum())
    bc_px = int(bc_grid.sum())

    radius_px = max(1, int(round(radius_mm * grid_px_per_mm)))
    max_shift_px = max(0, int(round(max_shift_mm * grid_px_per_mm)))
    effective_max_shift_px = max(0, min(max_shift_px, max(target_h, target_w)))
    effective_max_shift_mm = effective_max_shift_px / grid_px_per_mm if grid_px_per_mm > 0.0 else 0.0
    dilated_bc = binary_dilate_disk(bc_grid, radius_px)

    if rev_px > 0 and bc_px > 0:
        best_recall, best_dx_px, best_dy_px = _fft_shift_overlap_search(
            rev_grid, dilated_bc, max_shift_px
        )
    else:
        best_recall, best_dx_px, best_dy_px = (0.0, 0, 0)

    shift_mm_x = best_dx_px / grid_px_per_mm
    # Convert image-row shift (+down) to paper-Y shift (+up).
    shift_mm_y = -best_dy_px / grid_px_per_mm
    shift_dist_mm = math.hypot(shift_mm_x, shift_mm_y)
    hit_search_boundary = bool(
        rev_px > 0
        and bc_px > 0
        and effective_max_shift_mm > 0.0
        and (
            abs(shift_mm_x) >= max(0.0, effective_max_shift_mm - DEFAULT_SEARCH_BOUNDARY_TOL_MM) - 1e-6
            or abs(shift_mm_y) >= max(0.0, effective_max_shift_mm - DEFAULT_SEARCH_BOUNDARY_TOL_MM) - 1e-6
        )
    )
    boundary_note = (
        f" [hit_search_boundary=True: optimal shift reached ±{effective_max_shift_mm:.1f} mm search cap; "
        f"true shift may be larger]"
        if hit_search_boundary
        else ""
    )

    failures: list[str] = []
    warnings: list[str] = []
    if rev_px == 0:
        failures.append(f"I5 aligned overlap '{target_label}': Revit ROI contains 0 ink pixels.")
    if bc_px == 0:
        failures.append(f"I5 aligned overlap '{target_label}': BIMCraft ROI contains 0 ink pixels.")
    if rev_px > 0 and best_recall < min_recall:
        failures.append(
            f"I5 aligned overlap '{target_label}': best_recall {best_recall:.3f} < min_recall {min_recall:.3f} "
            f"(shift=({shift_mm_x:+.2f}, {shift_mm_y:+.2f}) mm).{boundary_note}"
        )
    if (
        max_registration_shift_mm is not None
        and rev_px > 0
        and bc_px > 0
        and shift_dist_mm > max_registration_shift_mm + 1e-6
    ):
        failures.append(
            f"I6 registration shift '{target_label}': shift {shift_dist_mm:.2f} mm "
            f"(dx={shift_mm_x:+.2f}, dy={shift_mm_y:+.2f} mm) > max {max_registration_shift_mm:.2f} mm.{boundary_note}"
        )
    elif (
        warn_registration_shift_mm is not None
        and rev_px > 0
        and bc_px > 0
        and shift_dist_mm > warn_registration_shift_mm + 1e-6
    ):
        warnings.append(
            f"I6 registration shift warning '{target_label}': shift {shift_dist_mm:.2f} mm "
            f"(dx={shift_mm_x:+.2f}, dy={shift_mm_y:+.2f} mm) > warn {warn_registration_shift_mm:.2f} mm.{boundary_note}"
        )
    elif hit_search_boundary and not failures:
        warnings.append(
            f"I6 search boundary saturated '{target_label}': shift ({shift_mm_x:+.2f}, {shift_mm_y:+.2f}) mm "
            f"touched ±{effective_max_shift_mm:.1f} mm search cap (hit_search_boundary=True)."
        )

    return {
        "id": "I5_I6_ALIGNED_OVERLAP",
        "label": target_label,
        "passed": len(failures) == 0,
        "best_recall": round(best_recall, 4),
        "best_shift_mm_x": round(shift_mm_x, 3),
        "best_shift_mm_y": round(shift_mm_y, 3),
        "shift_dist_mm": round(shift_dist_mm, 3),
        "max_shift_mm": max_shift_mm,
        "hit_search_boundary": hit_search_boundary,
        "revit_ink_px": rev_px,
        "bimcraft_ink_px": bc_px,
        "grid_size_px": [target_w, target_h],
        "grid_px_per_mm": grid_px_per_mm,
        "dilate_radius_mm": radius_mm,
        "min_recall": min_recall,
        "max_registration_shift_mm": max_registration_shift_mm,
        "warn_registration_shift_mm": warn_registration_shift_mm,
        "warnings": warnings,
        "failures": failures,
    }


def check_color_change_isolation(
    before_png: str | Path,
    after_png: str | Path,
    expected_roi: tuple[float, float, float, float],
    normalized: bool = True,
    min_changed_px: int = 10,
    max_outside_changed_px: int = 0,
    color_delta_threshold: int = 15,
    label: str | None = None,
) -> dict[str, Any]:
    """I7: Verify color override changes appear inside expected_roi and do not bleed outside."""
    target_label = label or "color_diff"
    missing = _missing_png_failures(
        f"I7_COLOR_ISOLATION:{target_label}",
        [("before_png", before_png), ("after_png", after_png)],
    )
    if missing:
        return {
            "id": "I7_COLOR_ISOLATION",
            "code": "MISSING_EXPECTED_PNG",
            "label": target_label,
            "passed": False,
            "inside_changed_px": 0,
            "outside_changed_px": 0,
            "failures": missing,
        }
    before = load_flattened_rgb(before_png)
    after = load_flattened_rgb(after_png)

    if before.shape != after.shape:
        msg = (
            f"I7 color isolation '{target_label}': image dimensions differ "
            f"({before.shape[1]}x{before.shape[0]} vs {after.shape[1]}x{after.shape[0]})."
        )
        return {
            "id": "I7_COLOR_ISOLATION",
            "label": target_label,
            "passed": False,
            "inside_changed_px": 0,
            "outside_changed_px": 0,
            "failures": [msg],
        }

    h, w, _ = before.shape
    x0, y0, x1, y1 = expected_roi
    if normalized:
        px_x0 = max(0, min(w, int(round(min(x0, x1) * w))))
        px_x1 = max(px_x0, min(w, int(round(max(x0, x1) * w))))
        px_y0 = max(0, min(h, int(round(min(y0, y1) * h))))
        px_y1 = max(px_y0, min(h, int(round(max(y0, y1) * h))))
    else:
        px_x0 = max(0, min(w, int(round(min(x0, x1)))))
        px_x1 = max(px_x0, min(w, int(round(max(x0, x1)))))
        px_y0 = max(0, min(h, int(round(min(y0, y1)))))
        px_y1 = max(px_y0, min(h, int(round(max(y0, y1)))))

    diff = np.max(np.abs(after.astype(np.int16) - before.astype(np.int16)), axis=2)
    changed = diff >= int(color_delta_threshold)

    roi_mask = np.zeros((h, w), dtype=bool)
    roi_mask[px_y0:px_y1, px_x0:px_x1] = True

    inside_changed = int((changed & roi_mask).sum())
    outside_changed = int((changed & ~roi_mask).sum())

    failures: list[str] = []
    if inside_changed < int(min_changed_px):
        failures.append(
            f"I7 color isolation '{target_label}': only {inside_changed} changed px inside ROI "
            f"(< min {min_changed_px})."
        )
    if outside_changed > int(max_outside_changed_px):
        failures.append(
            f"I7 color isolation '{target_label}': {outside_changed} stray changed px outside ROI "
            f"(> max {max_outside_changed_px})."
        )

    return {
        "id": "I7_COLOR_ISOLATION",
        "label": target_label,
        "passed": len(failures) == 0,
        "roi_px": [px_x0, px_y0, px_x1, px_y1],
        "inside_changed_px": inside_changed,
        "outside_changed_px": outside_changed,
        "min_changed_px": int(min_changed_px),
        "max_outside_changed_px": int(max_outside_changed_px),
        "failures": failures,
    }


_CLI_FAILED_COUNT_RE = re.compile(
    r"(?i)\b(?:failed\s*[:=]\s*(\d+)|(\d+)\s+failed\b)"
)
_CLI_WARNING_LINE_RE = re.compile(
    r"(?i)(?:replaced with solid|\bwarn(?:ing)?\s*:|\berror\s*:|\bfatal\s*:)"
)
_CLI_WARNING_PREFIX_RE = re.compile(
    r"(?i)^(?:\[?\s*warn(?:ing)?\s*\]?\s*[:\-]|note\s*:|info\s*:|.*\breplaced with solid\b|.*\bline pattern\b.*\b(?:missing|fallback|falling back)\b)"
)
_CLI_ERROR_PRIORITY_RE = re.compile(
    r"(?i)(?:\berror\b\s*[:\[]|^error\b|\bfatal\b\s*[:\[]|\bpanic(?:ked)?\b|\bexception\b|\btraceback\b|\bisn't a view\b|\bis not a view\b|\bnot found\b|\bunknown view\b|\bcannot\b|\bunable to\b|\binvalid\b|\brejected\b)"
)
_CLI_BENIGN_ZERO_FAILED_RE = re.compile(r'(?i)(?:"failed"\s*:\s*0|\bfailed\s*[:=]\s*0\b|\b0\s+failed\b)')


def _is_cli_error_line(line: str) -> bool:
    if _CLI_WARNING_PREFIX_RE.search(line):
        return False
    if _CLI_ERROR_PRIORITY_RE.search(line):
        return True
    if re.search(r"(?i)\bfailed\b", line) and not _CLI_BENIGN_ZERO_FAILED_RE.search(line):
        return True
    return False


def _is_cli_warning_line(line: str) -> bool:
    return bool(_CLI_WARNING_PREFIX_RE.search(line))


def _tail_fit_lines(lines: Sequence[str], max_chars: int) -> str:
    if max_chars <= 0 or not lines:
        return ""
    chosen: list[str] = []
    used = 0
    sep = " | "
    for line in reversed(lines):
        add_len = len(line) + (len(sep) if chosen else 0)
        if chosen and used + add_len > max_chars:
            break
        if not chosen and len(line) > max_chars:
            if max_chars <= 3:
                return line[-max_chars:]
            return "..." + line[-(max_chars - 3) :]
        chosen.append(line)
        used += add_len
    chosen.reverse()
    return sep.join(chosen)


def extract_cli_error_summary(
    stderr: str = "",
    stdout: str = "",
    max_chars: int = 400,
) -> str:
    """Extract a tail-preserving error summary from CLI stderr/stdout.

    Prioritizes actual error lines (`error:`, `failed`, `isn't a view`, etc.) and
    non-warning tail lines so preceding line-pattern warnings never truncate the
    real failure reason.
    """
    err_lines = [ln.strip() for ln in (stderr or "").splitlines() if ln.strip()]
    out_lines = [ln.strip() for ln in (stdout or "").splitlines() if ln.strip()]

    # Tier 1: explicit error lines (stderr first, plus any error lines on stdout)
    tier1: list[str] = []
    first_err_idx: int | None = None
    for idx, ln in enumerate(err_lines):
        if _is_cli_error_line(ln):
            if first_err_idx is None:
                first_err_idx = idx
            tier1.append(ln)
    # Include non-warning trailing context lines that follow the first stderr error
    if first_err_idx is not None:
        for ln in err_lines[first_err_idx + 1 :]:
            if ln not in tier1 and not _is_cli_warning_line(ln):
                tier1.append(ln)
    for ln in out_lines:
        if _is_cli_error_line(ln) and ln not in tier1:
            tier1.append(ln)

    if tier1:
        return _tail_fit_lines(tier1, max_chars)

    # Tier 2: non-warning tail lines (prefer stderr, fall back to stdout)
    err_non_warn = [ln for ln in err_lines if not _is_cli_warning_line(ln)]
    if err_non_warn:
        return _tail_fit_lines(err_non_warn, max_chars)
    out_non_warn = [ln for ln in out_lines if not _is_cli_warning_line(ln)]
    if out_non_warn:
        return _tail_fit_lines(out_non_warn, max_chars)

    # Tier 3: all output was warnings; return the tail of warnings
    if err_lines:
        return _tail_fit_lines(err_lines, max_chars)
    return _tail_fit_lines(out_lines, max_chars)


def _is_allowlisted(text: str, allowlist: Sequence[str]) -> bool:
    low = text.lower()
    for pat in allowlist:
        if not pat:
            continue
        if pat.lower() in low:
            return True
    return False


def _scan_json_payload(obj: Any, findings: list[str], allowlist: Sequence[str]) -> None:
    if isinstance(obj, dict):
        for key, val in obj.items():
            klow = str(key).lower()
            if klow == "failed" and isinstance(val, (int, float)) and not isinstance(val, bool) and val > 0:
                msg = f"bimcraft-cli reported failed={int(val)}"
                if not _is_allowlisted(msg, allowlist):
                    findings.append(msg)
            elif klow in ("errors", "warnings") and isinstance(val, list):
                for entry in val:
                    s = entry if isinstance(entry, str) else json.dumps(entry, ensure_ascii=False)
                    if s.strip() and not _is_allowlisted(s, allowlist):
                        findings.append(f"bimcraft-cli {klow[:-1]}: {s.strip()}")
            else:
                _scan_json_payload(val, findings, allowlist)
    elif isinstance(obj, list):
        for item in obj:
            _scan_json_payload(item, findings, allowlist)


def check_bimcraft_cli_output(
    output_text: str,
    allowlist: Sequence[str] | None = None,
    label: str = "bimcraft-cli",
) -> dict[str, Any]:
    """B7: Gate bimcraft-cli stdout/stderr/JSON on failed > 0 or un-allowlisted warnings."""
    allow = list(allowlist or [])
    findings: list[str] = []

    stripped = output_text.strip()
    parsed_whole = False
    if stripped.startswith("{") or stripped.startswith("["):
        try:
            payload = json.loads(stripped)
            _scan_json_payload(payload, findings, allow)
            parsed_whole = True
        except json.JSONDecodeError:
            parsed_whole = False

    if not parsed_whole:
        for line in output_text.splitlines():
            s = line.strip()
            if not s:
                continue
            if s.startswith("{") and s.endswith("}"):
                try:
                    payload = json.loads(s)
                    _scan_json_payload(payload, findings, allow)
                    continue
                except json.JSONDecodeError:
                    pass
            m_fail = _CLI_FAILED_COUNT_RE.search(s)
            if m_fail:
                cnt = int(m_fail.group(1) or m_fail.group(2))
                if cnt > 0 and not _is_allowlisted(s, allow):
                    findings.append(f"bimcraft-cli failure count ({cnt}): {s}")
                    continue
            if _CLI_WARNING_LINE_RE.search(s) and not _is_allowlisted(s, allow):
                findings.append(f"bimcraft-cli warning/error: {s}")

    # Preserve order while deduplicating exact repeats.
    unique_findings = list(dict.fromkeys(findings))
    failures = [f"B7 '{label}': {f}" for f in unique_findings]
    result: dict[str, Any] = {
        "id": "B7_BIMCRAFT_CLI_GATE",
        "label": label,
        "passed": len(failures) == 0,
        "findings": unique_findings,
        "allowlist": allow,
        "failures": failures,
    }
    if failures:
        result["error_summary"] = extract_cli_error_summary(output_text)
    return result


def _collect_elements_xy_bbox_mm(ir_doc: Mapping[str, Any], to_mm: float) -> tuple[float, float, float, float] | None:
    xs: list[float] = []
    ys: list[float] = []

    def add_pt(pt: Any) -> None:
        if isinstance(pt, list) and len(pt) >= 2:
            try:
                x = float(pt[0]) * to_mm
                y = float(pt[1]) * to_mm
                if math.isfinite(x) and math.isfinite(y):
                    xs.append(x)
                    ys.append(y)
            except (TypeError, ValueError):
                pass

    def add_curve(c: Any) -> None:
        if not isinstance(c, dict):
            return
        for k in ("start", "mid", "end", "center", "centre"):
            add_pt(c.get(k))
        for cp in c.get("control_points") or []:
            add_pt(cp)

    for el in ir_doc.get("elements") or []:
        if not isinstance(el, dict):
            continue
        for k in ("start", "end", "location", "base_point", "base"):
            add_pt(el.get(k))
        add_curve(el.get("curve"))
        for seg in el.get("boundary") or []:
            add_curve(seg)

    if not xs or not ys:
        return None
    return (min(xs), min(ys), max(xs), max(ys))


DEFAULT_TEXT_NOTE_SIZE_MM = 2.5


def _collect_drafting_bbox_mm(
    view_key: str,
    items: Sequence[Mapping[str, Any]],
    to_mm: float,
    scale: float = 1.0,
    text_sizes_mm: Mapping[str, float] | None = None,
) -> tuple[float, float, float, float] | None:
    xs: list[float] = []
    ys: list[float] = []

    def add_mm(x_mm: float, y_mm: float) -> None:
        if math.isfinite(x_mm) and math.isfinite(y_mm):
            xs.append(x_mm)
            ys.append(y_mm)

    def add_p2(pt: Any) -> None:
        if isinstance(pt, list) and len(pt) == 2:
            try:
                x = float(pt[0]) * to_mm
                y = float(pt[1]) * to_mm
                add_mm(x, y)
            except (TypeError, ValueError):
                pass

    def add_text_note_extent(item: Mapping[str, Any]) -> None:
        at = item.get("at")
        if not (isinstance(at, list) and len(at) == 2):
            return
        try:
            ax = float(at[0]) * to_mm
            ay = float(at[1]) * to_mm
        except (TypeError, ValueError):
            return
        if not (math.isfinite(ax) and math.isfinite(ay)):
            return

        raw_text = item.get("text")
        if not isinstance(raw_text, str) or not raw_text.strip():
            return
        lines = raw_text.replace("\r\n", "\n").replace("\r", "\n").split("\n")
        line_count = max(1, len(lines))
        char_count = max((len(line) for line in lines), default=0)
        if char_count <= 0:
            return

        size_mm = _to_positive_float(item.get("size_mm"))
        if size_mm is None and text_sizes_mm:
            type_name = str(item.get("type_name") or "").strip()
            if type_name:
                size_mm = _to_positive_float(text_sizes_mm.get(type_name))
        if size_mm is None:
            size_mm = DEFAULT_TEXT_NOTE_SIZE_MM

        eff_scale = (
            float(scale)
            if isinstance(scale, (int, float)) and not isinstance(scale, bool) and math.isfinite(scale) and scale > 0.0
            else 1.0
        )
        text_w_mm = char_count * 0.65 * size_mm * eff_scale
        text_h_mm = line_count * 1.4 * size_mm * eff_scale

        align_raw = str(item.get("align") or "").strip().lower()
        if "center" in align_raw or "centre" in align_raw:
            lx0, lx1 = -0.5 * text_w_mm, 0.5 * text_w_mm
        elif "right" in align_raw:
            lx0, lx1 = -text_w_mm, 0.0
        else:
            lx0, lx1 = 0.0, text_w_mm

        if "bottom" in align_raw:
            ly0, ly1 = 0.0, text_h_mm
        elif "top" in align_raw:
            ly0, ly1 = -text_h_mm, 0.0
        else:
            ly0, ly1 = -0.5 * text_h_mm, 0.5 * text_h_mm

        raw_angle = item.get("angle_deg", 0.0)
        try:
            angle_deg = float(raw_angle) if raw_angle is not None else 0.0
        except (TypeError, ValueError):
            angle_deg = 0.0
        if not math.isfinite(angle_deg):
            angle_deg = 0.0
        rad = math.radians(angle_deg)
        cos_a, sin_a = math.cos(rad), math.sin(rad)

        for dx, dy in ((lx0, ly0), (lx1, ly0), (lx1, ly1), (lx0, ly1)):
            rx = ax + dx * cos_a - dy * sin_a
            ry = ay + dx * sin_a + dy * cos_a
            add_mm(rx, ry)

    def add_c2(c: Any) -> None:
        if not isinstance(c, dict):
            return
        ct = str(c.get("type", "")).lower()
        if ct == "circle":
            centre = c.get("centre")
            radius = c.get("radius")
            if isinstance(centre, list) and len(centre) == 2 and isinstance(radius, (int, float)):
                try:
                    cx, cy, r = float(centre[0]), float(centre[1]), abs(float(radius))
                    add_p2([cx - r, cy - r])
                    add_p2([cx + r, cy + r])
                    return
                except (TypeError, ValueError):
                    pass
        elif ct == "ellipse":
            centre = c.get("centre")
            radii = c.get("radii")
            if (
                isinstance(centre, list)
                and len(centre) == 2
                and isinstance(radii, list)
                and len(radii) == 2
            ):
                try:
                    cx, cy = float(centre[0]), float(centre[1])
                    rm = max(abs(float(radii[0])), abs(float(radii[1])))
                    add_p2([cx - rm, cy - rm])
                    add_p2([cx + rm, cy + rm])
                    return
                except (TypeError, ValueError):
                    pass
        for k in ("start", "mid", "end", "centre"):
            add_p2(c.get(k))
        for cp in c.get("control_points") or []:
            add_p2(cp)

    for item in items:
        if item.get("view_key") != view_key:
            continue
        add_p2(item.get("at"))
        add_p2(item.get("end"))
        add_p2(item.get("line_at"))
        leader = item.get("leader")
        if isinstance(leader, Mapping):
            add_p2(leader.get("to"))
        if str(item.get("kind", "")).lower() == "text_note":
            add_text_note_extent(item)
        for c in item.get("curves") or []:
            add_c2(c)
        for lp in item.get("loops") or []:
            if isinstance(lp, list):
                for c in lp:
                    add_c2(c)

    if not xs or not ys:
        return None
    return (min(xs), min(ys), max(xs), max(ys))


def extract_sheet_viewports_from_ir(
    ir_doc: Mapping[str, Any],
    sheet_key: str | None = None,
) -> dict[str, Any]:
    """Extract sheet size and placed viewport paper ROIs from an IR v0.4 document."""
    drawings = ir_doc.get("drawings")
    if not isinstance(drawings, Mapping):
        raise ValueError("IR document has no 'drawings' object.")

    units = str(ir_doc.get("units", "mm")).lower()
    to_mm = 1000.0 if units == "m" else 1.0

    views = [v for v in drawings.get("views") or [] if isinstance(v, Mapping)]
    items = [i for i in drawings.get("items") or [] if isinstance(i, Mapping)]
    views_by_key = {str(v.get("sync_key", "")): v for v in views}

    sheets = [v for v in views if v.get("kind") == "sheet"]
    if not sheets:
        raise ValueError("IR drawings.views contains no 'sheet' view.")

    sheet = None
    if sheet_key:
        for s in sheets:
            if s.get("sync_key") == sheet_key or s.get("number") == sheet_key:
                sheet = s
                break
        if sheet is None:
            raise ValueError(f"Sheet '{sheet_key}' not found in IR drawings.views.")
    else:
        sheet = sheets[0]

    s_key = str(sheet["sync_key"])
    sheet_w = float(sheet["width_mm"])
    sheet_h = float(sheet["height_mm"])
    model_fallback_bb = _collect_elements_xy_bbox_mm(ir_doc, to_mm)
    text_sizes_mm: dict[str, float] = {}
    for ann_type in ir_doc.get("annotation_types") or []:
        if isinstance(ann_type, Mapping) and str(ann_type.get("kind", "")).lower() == "text":
            t_name = str(ann_type.get("name") or "").strip()
            t_size = _to_positive_float(ann_type.get("size_mm"))
            if t_name and t_size is not None:
                text_sizes_mm[t_name] = t_size

    rois: list[ViewportROI] = []
    for item in items:
        if item.get("kind") != "viewport" or item.get("sheet_key") != s_key:
            continue
        vp_key = str(item.get("sync_key", ""))
        v_key = str(item.get("view_key", ""))
        target = views_by_key.get(v_key)
        if target is None:
            continue
        center = item.get("center_mm")
        if not isinstance(center, list) or len(center) != 2:
            continue
        cx, cy = float(center[0]), float(center[1])
        scale = item.get("scale") or target.get("scale")
        if not isinstance(scale, (int, float)) or scale <= 0:
            continue
        scale_f = float(scale)
        kind = str(target.get("kind", ""))
        v_name = str(target.get("name", v_key))
        uncropped = False
        model_w_mm = 0.0
        model_h_mm = 0.0

        if kind in ("floor_plan", "ceiling_plan"):
            crop = target.get("crop")
            if isinstance(crop, list) and len(crop) == 2:
                model_w_mm = abs(float(crop[1][0]) - float(crop[0][0])) * to_mm
                model_h_mm = abs(float(crop[1][1]) - float(crop[0][1])) * to_mm
            else:
                uncropped = True
                if model_fallback_bb is not None:
                    model_w_mm = max(1000.0, model_fallback_bb[2] - model_fallback_bb[0])
                    model_h_mm = max(1000.0, model_fallback_bb[3] - model_fallback_bb[1])
                else:
                    model_w_mm, model_h_mm = 6000.0, 6000.0
        elif kind == "detail":
            reg = target.get("region") or target.get("crop")
            if isinstance(reg, list) and len(reg) == 2:
                model_w_mm = abs(float(reg[1][0]) - float(reg[0][0])) * to_mm
                model_h_mm = abs(float(reg[1][1]) - float(reg[0][1])) * to_mm
        elif kind in ("section", "elevation"):
            line = target.get("line") or {}
            start = line.get("start")
            end = line.get("end")
            z_range = target.get("z_range")
            if (
                isinstance(start, list)
                and isinstance(end, list)
                and isinstance(z_range, list)
                and len(z_range) == 2
            ):
                model_w_mm = math.hypot(float(end[0]) - float(start[0]), float(end[1]) - float(start[1])) * to_mm
                model_h_mm = abs(float(z_range[1]) - float(z_range[0])) * to_mm
        elif kind == "drafting":
            dbb = _collect_drafting_bbox_mm(
                v_key,
                items,
                to_mm,
                scale=scale_f,
                text_sizes_mm=text_sizes_mm,
            )
            if dbb is not None:
                model_w_mm = max(1.0, dbb[2] - dbb[0])
                model_h_mm = max(1.0, dbb[3] - dbb[1])

        if model_w_mm <= 0.0 or model_h_mm <= 0.0:
            continue

        paper_w = model_w_mm / scale_f
        paper_h = model_h_mm / scale_f
        rot_rad = math.radians(float(item.get("rotation_deg", 0.0) or 0.0))
        sin_r, cos_r = math.sin(rot_rad), math.cos(rot_rad)
        bb_w = abs(paper_w * cos_r) + abs(paper_h * sin_r)
        bb_h = abs(paper_w * sin_r) + abs(paper_h * cos_r)

        rois.append(
            ViewportROI(
                sync_key=vp_key,
                x0_mm=max(0.0, cx - 0.5 * bb_w),
                y0_mm=max(0.0, cy - 0.5 * bb_h),
                x1_mm=min(sheet_w, cx + 0.5 * bb_w),
                y1_mm=min(sheet_h, cy + 0.5 * bb_h),
                view_key=v_key,
                view_name=v_name,
                uncropped=uncropped,
                view_kind=kind,
            )
        )

    return {
        "sheet_key": s_key,
        "sheet_number": str(sheet.get("number", "")),
        "sheet_name": str(sheet.get("name", "")),
        "sheet_size_mm": (sheet_w, sheet_h),
        "viewports": rois,
    }


def _to_positive_float(val: Any) -> float | None:
    if isinstance(val, bool) or val is None:
        return None
    if isinstance(val, (int, float)):
        f = float(val)
        return f if math.isfinite(f) and f > 0.0 else None
    return None


def _read_length_mm(val: Any, default_unit: str = "mm") -> float | None:
    if isinstance(val, Mapping):
        raw = val.get("value")
        if raw is None:
            raw = val.get("default")
        unit = str(val.get("unit", default_unit)).strip().lower()
    else:
        raw = val
        unit = default_unit.strip().lower()
    num = _to_positive_float(raw)
    if num is None:
        return None
    if unit in ("m", "meter", "meters"):
        return num * 1000.0
    if unit in ("cm",):
        return num * 10.0
    if unit in ("ft", "feet", "foot"):
        return num * 304.8
    if unit in ("in", "inch", "inches"):
        return num * 25.4
    return num


def load_bimc_project(bimc_path: str | Path) -> dict[str, Any]:
    """Load a BIMCraft `.bimc` project (ZIP container with `project.json` OR plain UTF-8 JSON)."""
    p = Path(bimc_path)
    if zipfile.is_zipfile(p):
        with zipfile.ZipFile(p, "r") as zf:
            with zf.open("project.json") as fh:
                data = json.loads(fh.read().decode("utf-8"))
    else:
        data = json.loads(p.read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError(f"Expected JSON object in '{p}', got {type(data).__name__}.")
    return data


def _build_bimc_guid_map(project: Mapping[str, Any]) -> dict[str, str]:
    guid_to_name: dict[str, str] = {}
    library = project.get("library")
    if isinstance(library, Mapping):
        for k, v in library.items():
            if isinstance(v, Mapping):
                g = v.get("guid")
                n = v.get("name")
                if isinstance(g, str) and isinstance(n, str) and g and n:
                    guid_to_name[g] = n
            elif isinstance(v, str) and isinstance(k, str) and k and v:
                guid_to_name[k] = v
    types_root = project.get("types")
    if isinstance(types_root, Mapping):
        for bucket in types_root.values():
            if not isinstance(bucket, Mapping):
                continue
            for t_name, t_val in bucket.items():
                if isinstance(t_val, Mapping):
                    g = t_val.get("guid")
                    if isinstance(g, str) and g:
                        guid_to_name[g] = str(t_name)
    families_root = project.get("families")
    if isinstance(families_root, Mapping):
        for f_name, f_val in families_root.items():
            if not isinstance(f_val, Mapping):
                continue
            g = f_val.get("guid")
            if isinstance(g, str) and g:
                guid_to_name[g] = str(f_name)
            f_types = f_val.get("types")
            if isinstance(f_types, Mapping):
                for t_name, t_val in f_types.items():
                    if isinstance(t_val, Mapping) and isinstance(t_val.get("guid"), str):
                        guid_to_name[t_val["guid"]] = str(t_name)
            elif isinstance(f_types, list):
                for entry in f_types:
                    if isinstance(entry, Mapping):
                        g_t = entry.get("guid")
                        n_t = entry.get("name") or entry.get("key")
                        if isinstance(g_t, str) and isinstance(n_t, str) and g_t and n_t:
                            guid_to_name[g_t] = n_t
    return guid_to_name


def _lookup_named_mapping(
    bucket: Mapping[str, Any] | None,
    resolved_name: str | None,
    raw_ref: str | None,
) -> Any:
    if not isinstance(bucket, Mapping):
        return None
    for cand in (resolved_name, raw_ref):
        if cand and cand in bucket:
            return bucket[cand]
    low_cands = {c.lower() for c in (resolved_name, raw_ref) if c}
    for k, v in bucket.items():
        if str(k).lower() in low_cands:
            return v
        if isinstance(v, Mapping) and raw_ref and v.get("guid") == raw_ref:
            return v
    return None


def _extract_bimc_type_thickness_mm(type_entry: Any) -> float | None:
    if not isinstance(type_entry, Mapping):
        return None
    for key in ("thickness", "thickness_mm"):
        val = _to_positive_float(type_entry.get(key))
        if val is not None:
            return val
    layers = type_entry.get("layers")
    if isinstance(layers, list) and layers:
        total = 0.0
        for layer in layers:
            if not isinstance(layer, Mapping):
                continue
            lt = _to_positive_float(layer.get("thickness")) or _to_positive_float(layer.get("thickness_mm"))
            if lt is not None:
                total += lt
        if total > 0.0:
            return total
    return None


def _extract_wh_from_dict(d: Mapping[str, Any] | None) -> tuple[float | None, float | None]:
    if not isinstance(d, Mapping):
        return (None, None)
    w: float | None = None
    h: float | None = None
    for k, v in d.items():
        kl = str(k).strip().lower()
        if kl == "width" and w is None:
            w = _read_length_mm(v, "mm")
        elif kl == "height" and h is None:
            h = _read_length_mm(v, "mm")
    return (w, h)


def _strip_fam_prefix(fam_name: str, type_key: str) -> str:
    if fam_name:
        prefix = fam_name + ":"
        if type_key.lower().startswith(prefix.lower()):
            return type_key[len(prefix) :].strip()
    return type_key.strip()


def _resolve_bimc_opening_dims_mm(
    bimc_el: Mapping[str, Any],
    cat: str,
    project: Mapping[str, Any],
    guid_to_name: Mapping[str, str],
) -> tuple[float | None, float | None]:
    raw_type = str(bimc_el.get("type", "") or "").strip()
    resolved_type = guid_to_name.get(raw_type, raw_type)
    raw_fam = str(bimc_el.get("family", "") or "").strip()
    resolved_fam = guid_to_name.get(raw_fam, raw_fam)

    # Project opening type (no `family` field): BIMCraft sizes strictly from `types[cat]`
    # (and direct element width/height fields if present), NOT from stamped `bimc_el["params"]`.
    if not raw_fam:
        types_root = project.get("types")
        bucket = types_root.get(cat) if isinstance(types_root, Mapping) else None
        t_entry = _lookup_named_mapping(bucket, resolved_type, raw_type)
        w, h = _extract_wh_from_dict(t_entry if isinstance(t_entry, Mapping) else None)
        ew, eh = _extract_wh_from_dict(bimc_el)
        w = w if w is not None else ew
        h = h if h is not None else eh
        return (w, h)

    # Family-based opening: match BIMCraft `resolve_opening_width_height` precedence:
    # family `parameters` defaults -> family `types[type_name]` -> instance `params` overrides.
    w: float | None = None
    h: float | None = None

    stripped_type = _strip_fam_prefix(resolved_fam, resolved_type)
    if stripped_type == resolved_type and raw_fam and raw_fam != resolved_fam:
        stripped_type = _strip_fam_prefix(raw_fam, resolved_type)

    families_root = project.get("families")
    fam_val = _lookup_named_mapping(families_root, resolved_fam, raw_fam)
    if isinstance(fam_val, Mapping):
        # 1. Family parameter defaults (`value` preferred, falling back to `default`)
        f_params = fam_val.get("parameters")
        if isinstance(f_params, list):
            for p in f_params:
                if not isinstance(p, Mapping):
                    continue
                pn = str(p.get("name", "")).strip().lower()
                dv = p.get("value")
                if dv is None:
                    dv = p.get("default")
                if pn == "width":
                    val = _read_length_mm(dv, "mm")
                    if val is not None:
                        w = val
                elif pn == "height":
                    val = _read_length_mm(dv, "mm")
                    if val is not None:
                        h = val
        elif isinstance(f_params, Mapping):
            pw, ph = _extract_wh_from_dict(f_params)
            if pw is not None:
                w = pw
            if ph is not None:
                h = ph

        # 2. Family type overrides (`families[fam_name].types[type_name]`)
        f_types = fam_val.get("types")
        type_vals: Mapping[str, Any] | None = None
        if isinstance(f_types, Mapping):
            type_vals = _lookup_named_mapping(f_types, stripped_type, raw_type)
            if type_vals is None and resolved_type != stripped_type:
                type_vals = _lookup_named_mapping(f_types, resolved_type, raw_type)
            if type_vals is None:
                target_lows = {t.lower() for t in (stripped_type, resolved_type, raw_type) if t}
                for tk, tv in f_types.items():
                    tk_stripped = _strip_fam_prefix(resolved_fam, str(tk)).lower()
                    if tk_stripped in target_lows or str(tk).strip().lower() in target_lows:
                        type_vals = tv if isinstance(tv, Mapping) else None
                        break
        elif isinstance(f_types, list):
            low_targets = {t.lower() for t in (stripped_type, resolved_type, raw_type) if t}
            for entry in f_types:
                if not isinstance(entry, Mapping):
                    continue
                cands: set[str] = set()
                for k in ("name", "key", "guid"):
                    v = entry.get(k)
                    if v:
                        sv = str(v).strip()
                        cands.add(sv.lower())
                        cands.add(_strip_fam_prefix(resolved_fam, sv).lower())
                if cands & low_targets:
                    vals = entry.get("values")
                    type_vals = vals if isinstance(vals, Mapping) else entry
                    break
        if isinstance(type_vals, Mapping):
            tw, th = _extract_wh_from_dict(type_vals)
            if tw is not None:
                w = tw
            if th is not None:
                h = th

    # 3. Instance-level overrides on family instances (`bimc_el["params"]` / direct fields)
    for p_field in ("params", "parameters"):
        p_map = bimc_el.get(p_field)
        if isinstance(p_map, Mapping):
            named_params = {guid_to_name.get(str(k), str(k)): v for k, v in p_map.items()}
            pw, ph = _extract_wh_from_dict(named_params)
            if pw is not None:
                w = pw
            if ph is not None:
                h = ph
    ew, eh = _extract_wh_from_dict(bimc_el)
    if ew is not None:
        w = ew
    if eh is not None:
        h = eh

    # 4. Fallback to project opening types if family lookup did not yield dims
    if w is None or h is None:
        types_root = project.get("types")
        bucket = types_root.get(cat) if isinstance(types_root, Mapping) else None
        t_entry = _lookup_named_mapping(bucket, stripped_type, raw_type)
        if t_entry is None and resolved_type != stripped_type:
            t_entry = _lookup_named_mapping(bucket, resolved_type, raw_type)
        tw, th = _extract_wh_from_dict(t_entry if isinstance(t_entry, Mapping) else None)
        w = w if w is not None else tw
        h = h if h is not None else th

    return (w, h)


def _is_ir_opening(ir_el: Mapping[str, Any], bimc_el: Mapping[str, Any] | None) -> str | None:
    kind = str(ir_el.get("kind", "")).strip().lower()
    if kind in ("door", "window"):
        return kind
    top_cat = str(ir_el.get("category", "")).strip().lower()
    if top_cat in ("ost_doors", "doors", "door"):
        return "door"
    if top_cat in ("ost_windows", "windows", "window"):
        return "window"
    ext = ir_el.get("extensions")
    if isinstance(ext, Mapping):
        bc_cat = str(ext.get("bimcraft_category", "")).strip().lower()
        if bc_cat in ("door", "window"):
            return bc_cat
    if bimc_el is not None:
        bcat = str(bimc_el.get("category", "")).strip().lower()
        if bcat in ("door", "window"):
            return bcat
    rev = ir_el.get("revit")
    if isinstance(rev, Mapping):
        rcat = str(rev.get("category", "")).strip().lower()
        if rcat in ("doors", "door", "двери"):
            return "door"
        if rcat in ("windows", "window", "окна"):
            return "window"
    if isinstance(ext, Mapping):
        ifc = ext.get("ifc")
        if isinstance(ifc, Mapping):
            cls = str(ifc.get("class", "")).strip().lower()
            if cls == "ifcdoor":
                return "door"
            if cls == "ifcwindow":
                return "window"
        if ext.get("hinge_side") is not None:
            return "door"
        if ext.get("opening_dims_mm") is not None:
            sk = str(ir_el.get("sync_key", "")).lower()
            if "window" in sk or "/win" in sk:
                return "window"
            return "door"
    return None


def _extract_ir_opening_dims_mm(ir_el: Mapping[str, Any], ir_units: str) -> tuple[float | None, float | None]:
    ext = ir_el.get("extensions")
    if isinstance(ext, Mapping):
        dims = ext.get("opening_dims_mm")
        if isinstance(dims, list) and len(dims) >= 2:
            ew = _to_positive_float(dims[0])
            eh = _to_positive_float(dims[1])
            if ew is not None and eh is not None:
                return (ew, eh)
    params = ir_el.get("parameters")
    w: float | None = None
    h: float | None = None
    if isinstance(params, Mapping):
        for k, v in params.items():
            kl = str(k).strip().lower()
            if kl == "width" and w is None:
                w = _read_length_mm(v, ir_units)
            elif kl == "height" and h is None:
                h = _read_length_mm(v, ir_units)
    return (w, h)


def check_bimc_geometry_parity(
    ir_doc: Mapping[str, Any],
    bimc_path: str | Path,
    *,
    thickness_tol_mm: float = DEFAULT_THICKNESS_TOL_MM,
    opening_tol_mm: float = DEFAULT_OPENING_TOL_MM,
    label: str | None = None,
) -> dict[str, Any]:
    """B3/B4: Deterministic `.bimc` wall/floor thickness, door/window size, and door hinge parity check."""
    target_label = label or Path(bimc_path).name
    p = Path(bimc_path)
    if not p.is_file():
        msg = f"MISSING_BIMC_FILE ({target_label}): file not found: {p}"
        return {
            "id": "B3_B4_BIMC_GEOMETRY_PARITY",
            "code": "MISSING_BIMC_FILE",
            "label": target_label,
            "bimc_path": str(p),
            "passed": False,
            "checked_thickness": 0,
            "checked_openings": 0,
            "checked_hinges": 0,
            "mismatches": [{"code": "MISSING_BIMC_FILE", "message": msg}],
            "failures": [msg],
        }

    try:
        project = load_bimc_project(p)
    except Exception as exc:
        msg = f"B3_BIMC_PARSE_ERROR ({target_label}): failed reading '{p}': {exc}"
        return {
            "id": "B3_B4_BIMC_GEOMETRY_PARITY",
            "code": "B3_BIMC_PARSE_ERROR",
            "label": target_label,
            "bimc_path": str(p),
            "passed": False,
            "checked_thickness": 0,
            "checked_openings": 0,
            "checked_hinges": 0,
            "mismatches": [{"code": "B3_BIMC_PARSE_ERROR", "message": msg}],
            "failures": [msg],
        }

    guid_to_name = _build_bimc_guid_map(project)
    ir_units = str(ir_doc.get("units", "mm")).strip().lower()

    # Index IR system_types[] by (kind, name) -> thickness_mm
    ir_sys_thickness: dict[tuple[str, str], float] = {}
    for st in ir_doc.get("system_types") or []:
        if not isinstance(st, Mapping):
            continue
        skind = str(st.get("kind", "")).strip().lower()
        sname = str(st.get("name", "")).strip().lower()
        if not skind or not sname:
            continue
        th = _extract_bimc_type_thickness_mm(st)
        if th is not None:
            ir_sys_thickness[(skind, sname)] = th

    # Index `.bimc` elements by sync_key and revit_unique_id
    bimc_by_sync_key: dict[str, Mapping[str, Any]] = {}
    bimc_by_uid: dict[str, Mapping[str, Any]] = {}
    raw_elements = project.get("elements")
    if isinstance(raw_elements, Mapping):
        el_entries = list(raw_elements.items())
    elif isinstance(raw_elements, list):
        el_entries = [(str(i), el) for i, el in enumerate(raw_elements)]
    else:
        el_entries = []

    for el_id, bimc_el in el_entries:
        if not isinstance(bimc_el, Mapping):
            continue
        sk: str | None = None
        uid: str | None = None
        if isinstance(bimc_el.get("sync_key"), str) and bimc_el["sync_key"].strip():
            sk = bimc_el["sync_key"].strip()
        if isinstance(bimc_el.get("revit_unique_id"), str) and bimc_el["revit_unique_id"].strip():
            uid = bimc_el["revit_unique_id"].strip()
        for p_field in ("params", "parameters"):
            p_map = bimc_el.get(p_field)
            if not isinstance(p_map, Mapping):
                continue
            for pk, pv in p_map.items():
                pname = guid_to_name.get(str(pk), str(pk)).strip().lower()
                if not isinstance(pv, str) or not pv.strip():
                    continue
                if pname in ("bimmux_sync_key", "bimpipe_sync_key", "sync_key") and sk is None:
                    sk = pv.strip()
                elif pname in ("revit_unique_id", "bimmux_revit_unique_id") and uid is None:
                    uid = pv.strip()
        if sk:
            bimc_by_sync_key[sk] = bimc_el
        if isinstance(el_id, str) and el_id and el_id not in bimc_by_sync_key:
            bimc_by_sync_key[el_id] = bimc_el
        if uid:
            bimc_by_uid[uid] = bimc_el

    types_root = project.get("types") if isinstance(project.get("types"), Mapping) else {}
    mismatches: list[dict[str, Any]] = []
    failures: list[str] = []
    checked_thickness = 0
    checked_openings = 0
    checked_hinges = 0

    for ir_el in ir_doc.get("elements") or []:
        if not isinstance(ir_el, Mapping):
            continue
        sync_key = str(ir_el.get("sync_key", "")).strip()
        kind = str(ir_el.get("kind", "")).strip().lower()
        rev_meta = ir_el.get("revit") if isinstance(ir_el.get("revit"), Mapping) else {}
        rev_uid = str(rev_meta.get("unique_id", "") or "").strip()

        bimc_el = bimc_by_sync_key.get(sync_key)
        if bimc_el is None and rev_uid:
            bimc_el = bimc_by_uid.get(rev_uid)

        # 1. Wall / Floor / Roof / Ceiling thickness parity (B3)
        if kind in ("wall", "floor", "roof", "ceiling"):
            type_name = str(ir_el.get("type_name", "") or "").strip()
            expected_th = _to_positive_float(ir_el.get("thickness_mm"))
            if expected_th is None and type_name:
                expected_th = ir_sys_thickness.get((kind, type_name.lower()))

            if expected_th is not None:
                checked_thickness += 1
                if bimc_el is None:
                    msg = (
                        f"B3_MISSING_ELEMENT ({kind} '{sync_key}'): expected thickness {expected_th:.2f} mm "
                        f"not found in '{target_label}'."
                    )
                    mismatches.append({"code": "B3_MISSING_ELEMENT", "sync_key": sync_key, "kind": kind, "message": msg})
                    failures.append(msg)
                    continue

                bcat = str(bimc_el.get("category", kind) or kind).strip().lower()
                raw_type = str(bimc_el.get("type", "") or "").strip()
                resolved_type = guid_to_name.get(raw_type, raw_type)
                cat_bucket = types_root.get(bcat) or types_root.get(kind)
                type_entry = _lookup_named_mapping(cat_bucket, resolved_type, raw_type)
                actual_th = _extract_bimc_type_thickness_mm(type_entry)
                if actual_th is None:
                    actual_th = _extract_bimc_type_thickness_mm(bimc_el)

                if actual_th is None or abs(actual_th - expected_th) > thickness_tol_mm + 1e-6:
                    delta = None if actual_th is None else round(actual_th - expected_th, 2)
                    msg = (
                        f"B3_THICKNESS_MISMATCH ({kind} '{sync_key}', type '{resolved_type or type_name}'): "
                        f"IR expected {expected_th:.2f} mm vs .bimc actual "
                        f"{'MISSING' if actual_th is None else f'{actual_th:.2f} mm'} "
                        f"(tol +/-{thickness_tol_mm:.2f} mm)."
                    )
                    mismatches.append(
                        {
                            "code": "B3_THICKNESS_MISMATCH",
                            "sync_key": sync_key,
                            "kind": kind,
                            "type_name": resolved_type or type_name,
                            "expected_mm": round(expected_th, 2),
                            "actual_mm": None if actual_th is None else round(actual_th, 2),
                            "delta_mm": delta,
                            "message": msg,
                        }
                    )
                    failures.append(msg)
            continue

        # 2. Door / Window opening size (B3) & door hinge flip_hand parity (B4)
        opening_cat = _is_ir_opening(ir_el, bimc_el)
        if opening_cat is None:
            continue

        exp_w, exp_h = _extract_ir_opening_dims_mm(ir_el, ir_units)
        ext = ir_el.get("extensions") if isinstance(ir_el.get("extensions"), Mapping) else {}
        hinge_raw = ext.get("hinge_side")
        hinge_side = str(hinge_raw).strip().lower() if isinstance(hinge_raw, str) else ""
        has_hinge = opening_cat == "door" and hinge_side in ("start", "end")

        if exp_w is None and exp_h is None and not has_hinge:
            continue

        if bimc_el is None:
            msg = f"B3_MISSING_ELEMENT ({opening_cat} '{sync_key}'): opening not found in '{target_label}'."
            mismatches.append({"code": "B3_MISSING_ELEMENT", "sync_key": sync_key, "kind": opening_cat, "message": msg})
            failures.append(msg)
            continue

        if exp_w is not None or exp_h is not None:
            checked_openings += 1
            act_w, act_h = _resolve_bimc_opening_dims_mm(bimc_el, opening_cat, project, guid_to_name)
            bad_w = exp_w is not None and (act_w is None or abs(act_w - exp_w) > opening_tol_mm + 1e-6)
            bad_h = exp_h is not None and (act_h is None or abs(act_h - exp_h) > opening_tol_mm + 1e-6)
            if bad_w or bad_h:
                msg = (
                    f"B3_OPENING_SIZE_MISMATCH ({opening_cat} '{sync_key}'): "
                    f"IR expected ({exp_w} x {exp_h}) mm vs .bimc actual ({act_w} x {act_h}) mm "
                    f"(tol +/-{opening_tol_mm:.2f} mm)."
                )
                mismatches.append(
                    {
                        "code": "B3_OPENING_SIZE_MISMATCH",
                        "sync_key": sync_key,
                        "kind": opening_cat,
                        "expected_width_mm": None if exp_w is None else round(exp_w, 2),
                        "expected_height_mm": None if exp_h is None else round(exp_h, 2),
                        "actual_width_mm": None if act_w is None else round(act_w, 2),
                        "actual_height_mm": None if act_h is None else round(act_h, 2),
                        "message": msg,
                    }
                )
                failures.append(msg)

        if has_hinge:
            checked_hinges += 1
            expected_flip_hand = hinge_side == "end"
            actual_flip_hand = bool(bimc_el.get("flip_hand", False))
            if actual_flip_hand != expected_flip_hand:
                msg = (
                    f"B4_DOOR_HINGE_MISMATCH (door '{sync_key}'): IR hinge_side='{hinge_side}' "
                    f"expects flip_hand={expected_flip_hand}, but .bimc has flip_hand={actual_flip_hand}."
                )
                mismatches.append(
                    {
                        "code": "B4_DOOR_HINGE_MISMATCH",
                        "sync_key": sync_key,
                        "kind": "door",
                        "hinge_side": hinge_side,
                        "expected_flip_hand": expected_flip_hand,
                        "actual_flip_hand": actual_flip_hand,
                        "message": msg,
                    }
                )
                failures.append(msg)

    return {
        "id": "B3_B4_BIMC_GEOMETRY_PARITY",
        "label": target_label,
        "bimc_path": str(p),
        "passed": len(failures) == 0,
        "thickness_tol_mm": thickness_tol_mm,
        "opening_tol_mm": opening_tol_mm,
        "checked_thickness": checked_thickness,
        "checked_openings": checked_openings,
        "checked_hinges": checked_hinges,
        "mismatches": mismatches,
        "failures": failures,
    }


def evaluate_sheet_pair(
    sheet_size_mm: tuple[float, float],
    viewports: Sequence[ViewportROI | Mapping[str, Any] | Sequence[Any]],
    revit_sheet_png: str | Path,
    bimcraft_sheet_png: str | Path,
    *,
    titleblock_roi_mm: tuple[float, float, float, float]
    | Sequence[tuple[float, float, float, float]]
    | None = None,
    min_px_per_mm: float = DEFAULT_MIN_PX_PER_MM,
    min_ink_mm2: float = DEFAULT_MIN_INK_MM2,
    ink_ratio_min: float = DEFAULT_INK_RATIO_MIN,
    ink_ratio_max: float = DEFAULT_INK_RATIO_MAX,
    titleblock_min_ratio: float = DEFAULT_TITLEBLOCK_MIN_RATIO,
    grid_px_per_mm: float = DEFAULT_GRID_PX_PER_MM,
    dilate_radius_mm: float = DEFAULT_DILATE_RADIUS_MM,
    max_shift_mm: float = DEFAULT_MAX_SHIFT_MM,
    min_recall: float = DEFAULT_MIN_RECALL,
    max_registration_shift_mm: float | None = DEFAULT_MAX_REGISTRATION_SHIFT_MM,
    warn_registration_shift_mm: float | None = DEFAULT_WARN_REGISTRATION_SHIFT_MM,
    accepted_unsupported_view_kinds: Sequence[str] = (),
    border_views: Sequence[tuple[str, str | Path]] = (),
    border_margin_px: int = DEFAULT_BORDER_MARGIN_PX,
    border_expected_pad_px: int = 0,
    max_border_ink_px: int = 0,
    bimcraft_cli_outputs: Sequence[tuple[str, str]] = (),
    bimcraft_cli_allowlist: Sequence[str] | None = None,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
) -> dict[str, Any]:
    """Run the full suite of sheet/view/CLI visual oracle checks and return a structured report."""
    checks: list[dict[str, Any]] = []
    norm_vps = [_normalize_viewport(vp) for vp in viewports]
    accepted_kinds = {k.strip().lower() for k in accepted_unsupported_view_kinds if k and k.strip()}

    checked_vps: list[ViewportROI] = []
    accepted_vps: list[ViewportROI] = []
    for vp in norm_vps:
        if vp.view_kind and vp.view_kind.strip().lower() in accepted_kinds:
            accepted_vps.append(vp)
        else:
            checked_vps.append(vp)

    checks.append(
        check_min_px_per_mm(
            revit_sheet_png, sheet_size_mm, min_px_per_mm=min_px_per_mm, label="revit_sheet"
        )
    )
    checks.append(
        check_min_px_per_mm(
            bimcraft_sheet_png, sheet_size_mm, min_px_per_mm=min_px_per_mm, label="bimcraft_sheet"
        )
    )
    checks.append(
        check_viewport_ink(
            sheet_size_mm=sheet_size_mm,
            viewports=checked_vps,
            revit_png=revit_sheet_png,
            bimcraft_png=bimcraft_sheet_png,
            min_ink_mm2=min_ink_mm2,
            ratio_min=ink_ratio_min,
            ratio_max=ink_ratio_max,
            ink_threshold=ink_threshold,
        )
    )
    checks.append(
        check_titleblock_ink(
            sheet_size_mm=sheet_size_mm,
            revit_png=revit_sheet_png,
            bimcraft_png=bimcraft_sheet_png,
            titleblock_roi_mm=titleblock_roi_mm,
            min_ratio=titleblock_min_ratio,
            ink_threshold=ink_threshold,
        )
    )

    accepted_exceptions: list[dict[str, Any]] = []
    if accepted_vps:
        rev_exists = Path(revit_sheet_png).is_file()
        bc_exists = Path(bimcraft_sheet_png).is_file()
        rev_ink = load_flattened_grayscale(revit_sheet_png, ink_threshold=ink_threshold)[1] if rev_exists else None
        bc_ink = load_flattened_grayscale(bimcraft_sheet_png, ink_threshold=ink_threshold)[1] if bc_exists else None
        sheet_w, sheet_h = sheet_size_mm
        exc_failures: list[str] = []
        if not rev_exists:
            exc_failures.append(
                f"MISSING_EXPECTED_PNG (accepted_exceptions, revit_sheet): file not found: {revit_sheet_png}"
            )
        for vp in accepted_vps:
            rect_mm = (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm)
            rev_mm2 = 0.0
            bc_mm2 = 0.0
            if rev_ink is not None:
                rh, rw = rev_ink.shape
                rx0, ry0, rx1, ry1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (rw, rh))
                rev_mm2 = float(rev_ink[ry0:ry1, rx0:rx1].sum()) * (sheet_w / rw) * (sheet_h / rh)
            if bc_ink is not None:
                bh, bw = bc_ink.shape
                bx0, by0, bx1, by1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (bw, bh))
                bc_mm2 = float(bc_ink[by0:by1, bx0:bx1].sum()) * (sheet_w / bw) * (sheet_h / bh)
            rev_has_ink = rev_mm2 > 0.0
            if rev_exists and not rev_has_ink:
                exc_failures.append(
                    f"Accepted unsupported viewport '{vp.sync_key}' (kind='{vp.view_kind}') has 0 Revit ink "
                    f"(expected Revit ink > 0 mm2)."
                )
            accepted_exceptions.append(
                {
                    "sync_key": vp.sync_key,
                    "view_key": vp.view_key,
                    "view_name": vp.view_name,
                    "view_kind": vp.view_kind,
                    "rect_mm": [round(c, 2) for c in rect_mm],
                    "revit_ink_mm2": round(rev_mm2, 2),
                    "bimcraft_ink_mm2": round(bc_mm2, 2),
                    "revit_has_ink": rev_has_ink,
                    "reason": f"Explicitly accepted unsupported view kind '{vp.view_kind}'",
                }
            )
        if exc_failures:
            checks.append(
                {
                    "id": "ACCEPTED_UNSUPPORTED_VIEW_REVIT_INK",
                    "label": "accepted_exceptions",
                    "passed": False,
                    "accepted_exceptions": accepted_exceptions,
                    "failures": exc_failures,
                }
            )

    for vp in checked_vps:
        checks.append(
            check_aligned_overlap(
                revit_png=revit_sheet_png,
                bimcraft_png=bimcraft_sheet_png,
                roi_mm=(vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm),
                sheet_size_mm=sheet_size_mm,
                grid_px_per_mm=grid_px_per_mm,
                radius_mm=dilate_radius_mm,
                max_shift_mm=max_shift_mm,
                min_recall=min_recall,
                max_registration_shift_mm=max_registration_shift_mm,
                warn_registration_shift_mm=warn_registration_shift_mm,
                ink_threshold=ink_threshold,
                label=vp.sync_key,
            )
        )

    for v_label, v_path in border_views:
        checks.append(
            check_border_clipping(
                v_path,
                margin_px=border_margin_px,
                max_border_ink_px=max_border_ink_px,
                ink_threshold=ink_threshold,
                label=v_label,
                expected_pad_px=border_expected_pad_px,
            )
        )

    for log_label, log_text in bimcraft_cli_outputs:
        checks.append(
            check_bimcraft_cli_output(
                log_text,
                allowlist=bimcraft_cli_allowlist,
                label=log_label,
            )
        )

    failures: list[str] = []
    warnings: list[str] = []
    for chk in checks:
        failures.extend(chk.get("failures") or [])
        warnings.extend(chk.get("warnings") or [])

    return {
        "passed": len(failures) == 0,
        "sheet_size_mm": [round(sheet_size_mm[0], 2), round(sheet_size_mm[1], 2)],
        "checks_total": len(checks),
        "checks_failed": sum(1 for c in checks if not c.get("passed", False)),
        "accepted_exceptions": accepted_exceptions,
        "warnings": warnings,
        "checks": checks,
        "failures": failures,
    }


def _parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Deterministic cross-engine pixel & CLI visual oracle for bimmux drawings QA."
    )
    p.add_argument("--ir", type=Path, help="IR v0.4 JSON file to extract sheet size and viewport ROIs.")
    p.add_argument("--bimc", type=Path, help="Optional `.bimc` project path for B3/B4 geometry parity check.")
    p.add_argument("--sheet-key", help="Optional sheet sync_key or number (defaults to first sheet in IR).")
    p.add_argument("--revit-sheet", type=Path, help="Path to Revit exported sheet PNG.")
    p.add_argument("--bimcraft-sheet", type=Path, help="Path to BIMCraft exported sheet PNG.")
    p.add_argument(
        "--accept-unsupported-view-kind",
        action="append",
        default=[],
        help="Explicitly accepted unsupported view kind (e.g. 'drafting') reported under accepted_exceptions[].",
    )
    p.add_argument(
        "--border-view",
        action="append",
        default=[],
        help="Standalone view PNG to check for I3 border clipping (repeatable; optional 'label=path').",
    )
    p.add_argument(
        "--bimcraft-log",
        action="append",
        default=[],
        help="Path to bimcraft-cli stdout/stderr/JSON log file for B7 check (repeatable).",
    )
    p.add_argument(
        "--allowlist",
        action="append",
        default=[],
        help="Substring to allowlist in B7 bimcraft-cli log check (repeatable).",
    )
    p.add_argument("--min-px-per-mm", type=float, default=DEFAULT_MIN_PX_PER_MM)
    p.add_argument("--min-ink-mm2", type=float, default=DEFAULT_MIN_INK_MM2)
    p.add_argument("--min-recall", type=float, default=DEFAULT_MIN_RECALL)
    p.add_argument("--max-shift-mm", type=float, default=DEFAULT_MAX_SHIFT_MM)
    p.add_argument(
        "--max-registration-shift-mm",
        type=float,
        default=DEFAULT_MAX_REGISTRATION_SHIFT_MM,
    )
    p.add_argument(
        "--warn-registration-shift-mm",
        type=float,
        default=DEFAULT_WARN_REGISTRATION_SHIFT_MM,
    )
    p.add_argument("--border-margin-px", type=int, default=DEFAULT_BORDER_MARGIN_PX)
    p.add_argument("--border-expected-pad-px", type=int, default=0)
    p.add_argument("--out-json", type=Path, help="Optional path to write JSON report.")
    return p.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = _parse_args(argv)
    checks: list[dict[str, Any]] = []
    accepted_exceptions: list[dict[str, Any]] = []
    ir_doc: dict[str, Any] | None = None

    if args.ir:
        ir_doc = json.loads(args.ir.read_text(encoding="utf-8"))

    if args.bimc:
        if ir_doc is None:
            print("ERROR: --ir is required when running --bimc parity check.", file=sys.stderr)
            return 2
        checks.append(check_bimc_geometry_parity(ir_doc, args.bimc))

    if args.revit_sheet and args.bimcraft_sheet:
        if ir_doc is None:
            print("ERROR: --ir is required when comparing --revit-sheet and --bimcraft-sheet.", file=sys.stderr)
            return 2
        extracted = extract_sheet_viewports_from_ir(ir_doc, sheet_key=args.sheet_key)
        sheet_rep = evaluate_sheet_pair(
            sheet_size_mm=extracted["sheet_size_mm"],
            viewports=extracted["viewports"],
            revit_sheet_png=args.revit_sheet,
            bimcraft_sheet_png=args.bimcraft_sheet,
            min_px_per_mm=args.min_px_per_mm,
            min_ink_mm2=args.min_ink_mm2,
            min_recall=args.min_recall,
            max_shift_mm=args.max_shift_mm,
            max_registration_shift_mm=args.max_registration_shift_mm,
            warn_registration_shift_mm=args.warn_registration_shift_mm,
            accepted_unsupported_view_kinds=args.accept_unsupported_view_kind,
        )
        checks.extend(sheet_rep["checks"])
        accepted_exceptions.extend(sheet_rep.get("accepted_exceptions") or [])

    for entry in args.border_view:
        if "=" in entry and not Path(entry).exists():
            lbl, raw_path = entry.split("=", 1)
        else:
            raw_path = entry
            lbl = Path(raw_path).name
        checks.append(
            check_border_clipping(
                Path(raw_path),
                margin_px=args.border_margin_px,
                expected_pad_px=args.border_expected_pad_px,
                label=lbl,
            )
        )

    for log_path_str in args.bimcraft_log:
        log_path = Path(log_path_str)
        if not log_path.is_file():
            checks.append(
                {
                    "id": "B7_BIMCRAFT_CLI_GATE",
                    "code": "MISSING_LOG_FILE",
                    "label": log_path.name,
                    "passed": False,
                    "findings": [],
                    "allowlist": list(args.allowlist),
                    "failures": [f"MISSING_LOG_FILE (B7 '{log_path.name}'): file not found: {log_path}"],
                }
            )
            continue
        checks.append(
            check_bimcraft_cli_output(
                log_path.read_text(encoding="utf-8", errors="replace"),
                allowlist=args.allowlist,
                label=log_path.name,
            )
        )

    failures: list[str] = []
    warnings: list[str] = []
    for chk in checks:
        failures.extend(chk.get("failures") or [])
        warnings.extend(chk.get("warnings") or [])

    report = {
        "passed": len(failures) == 0,
        "checks_total": len(checks),
        "checks_failed": sum(1 for c in checks if not c.get("passed", False)),
        "accepted_exceptions": accepted_exceptions,
        "warnings": warnings,
        "checks": checks,
        "failures": failures,
    }
    encoded = json.dumps(report, indent=2, ensure_ascii=False)
    if args.out_json:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        args.out_json.write_text(encoded + "\n", encoding="utf-8")
    print(encoded)
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
