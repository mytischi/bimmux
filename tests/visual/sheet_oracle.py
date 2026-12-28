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
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Mapping, Sequence

import numpy as np
from PIL import Image

DEFAULT_INK_THRESHOLD = 235
DEFAULT_MIN_PX_PER_MM = 4.0
DEFAULT_MIN_INK_MM2 = 50.0
DEFAULT_INK_RATIO_MIN = 0.3
DEFAULT_INK_RATIO_MAX = 3.5
DEFAULT_TITLEBLOCK_MIN_RATIO = 0.25
DEFAULT_BORDER_MARGIN_PX = 2
DEFAULT_GRID_PX_PER_MM = 2.0
DEFAULT_DILATE_RADIUS_MM = 1.0
DEFAULT_MAX_SHIFT_MM = 8.0
DEFAULT_MIN_RECALL = 0.50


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
) -> dict[str, Any]:
    """I1: Per-viewport ink density comparison between Revit and BIMCraft sheet renders."""
    _, revit_ink = load_flattened_grayscale(revit_png, ink_threshold=ink_threshold)
    _, bimcraft_ink = load_flattened_grayscale(bimcraft_png, ink_threshold=ink_threshold)

    sheet_w, sheet_h = sheet_size_mm
    rev_h, rev_w = revit_ink.shape
    bc_h, bc_w = bimcraft_ink.shape
    rev_px_area = (sheet_w / rev_w) * (sheet_h / rev_h)
    bc_px_area = (sheet_w / bc_w) * (sheet_h / bc_h)

    results: list[dict[str, Any]] = []
    failures: list[str] = []

    for raw_vp in viewports:
        vp = _normalize_viewport(raw_vp)
        rect_mm = (vp.x0_mm, vp.y0_mm, vp.x1_mm, vp.y1_mm)
        rx0, ry0, rx1, ry1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (rev_w, rev_h))
        bx0, by0, bx1, by1 = paper_mm_to_px_box(rect_mm, sheet_size_mm, (bc_w, bc_h))

        rev_px = int(revit_ink[ry0:ry1, rx0:rx1].sum())
        bc_px = int(bimcraft_ink[by0:by1, bx0:bx1].sum())
        rev_mm2 = rev_px * rev_px_area
        bc_mm2 = bc_px * bc_px_area
        ratio = (bc_mm2 / rev_mm2) if rev_mm2 > 0.0 else (math.inf if bc_mm2 > 0.0 else 0.0)

        vp_failures: list[str] = []
        if rev_mm2 < min_ink_mm2:
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': Revit ink {rev_mm2:.1f} mm2 < minimum {min_ink_mm2:.1f} mm2."
            )
        if bc_mm2 < min_ink_mm2:
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': BIMCraft ink {bc_mm2:.1f} mm2 < minimum {min_ink_mm2:.1f} mm2."
            )
        if rev_mm2 > 0.0 and (ratio < ratio_min or ratio > ratio_max):
            vp_failures.append(
                f"I1 viewport '{vp.sync_key}': BIMCraft/Revit ink ratio {ratio:.3f} outside [{ratio_min}, {ratio_max}] "
                f"(BIMCraft={bc_mm2:.1f} mm2, Revit={rev_mm2:.1f} mm2)."
            )

        failures.extend(vp_failures)
        results.append(
            {
                "sync_key": vp.sync_key,
                "view_key": vp.view_key,
                "view_name": vp.view_name,
                "uncropped": vp.uncropped,
                "rect_mm": [round(vp.x0_mm, 2), round(vp.y0_mm, 2), round(vp.x1_mm, 2), round(vp.y1_mm, 2)],
                "revit_ink_mm2": round(rev_mm2, 2),
                "bimcraft_ink_mm2": round(bc_mm2, 2),
                "ratio": round(ratio, 4) if math.isfinite(ratio) else None,
                "passed": len(vp_failures) == 0,
                "failures": vp_failures,
            }
        )

    return {
        "id": "I1_VIEWPORT_INK",
        "passed": len(failures) == 0,
        "min_ink_mm2": min_ink_mm2,
        "ratio_range": [ratio_min, ratio_max],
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


def check_border_clipping(
    image_path: str | Path,
    margin_px: int = DEFAULT_BORDER_MARGIN_PX,
    max_border_ink_px: int = 0,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
    label: str | None = None,
) -> dict[str, Any]:
    """I3: Detect shaved/clipped ink touching the outer `margin_px` border ring of a view PNG."""
    _, ink = load_flattened_grayscale(image_path, ink_threshold=ink_threshold)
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
    total_border_ink_px = int((ink & border_mask).sum())

    view_label = label or Path(image_path).name
    passed = total_border_ink_px <= int(max_border_ink_px)
    failures: list[str] = []
    if not passed:
        touched = [
            side
            for side, cnt in (
                ("top", top_px),
                ("bottom", bottom_px),
                ("left", left_px),
                ("right", right_px),
            )
            if cnt > 0
        ]
        failures.append(
            f"I3 border clipping on '{view_label}': {total_border_ink_px} dark ink px in outer {m}px border "
            f"(max allowed {max_border_ink_px}; touched edges: {', '.join(touched)})."
        )

    return {
        "id": "I3_BORDER_CLIPPING",
        "label": view_label,
        "image": str(image_path),
        "image_size_px": [w, h],
        "margin_px": m,
        "border_ink_px": total_border_ink_px,
        "edges_px": {
            "top": top_px,
            "bottom": bottom_px,
            "left": left_px,
            "right": right_px,
        },
        "max_border_ink_px": int(max_border_ink_px),
        "passed": passed,
        "failures": failures,
    }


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
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
    label: str | None = None,
) -> dict[str, Any]:
    """I5 & I6: Cross-engine aligned dilated edge overlap recall and registration shift."""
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

    target_label = label or "view"
    failures: list[str] = []
    if rev_px == 0:
        failures.append(f"I5 aligned overlap '{target_label}': Revit ROI contains 0 ink pixels.")
    if bc_px == 0:
        failures.append(f"I5 aligned overlap '{target_label}': BIMCraft ROI contains 0 ink pixels.")
    if rev_px > 0 and best_recall < min_recall:
        failures.append(
            f"I5 aligned overlap '{target_label}': best_recall {best_recall:.3f} < min_recall {min_recall:.3f} "
            f"(shift=({shift_mm_x:+.2f}, {shift_mm_y:+.2f}) mm)."
        )
    if (
        max_registration_shift_mm is not None
        and rev_px > 0
        and bc_px > 0
        and shift_dist_mm > max_registration_shift_mm + 1e-6
    ):
        failures.append(
            f"I6 registration shift '{target_label}': shift {shift_dist_mm:.2f} mm "
            f"(dx={shift_mm_x:+.2f}, dy={shift_mm_y:+.2f} mm) > max {max_registration_shift_mm:.2f} mm."
        )

    return {
        "id": "I5_I6_ALIGNED_OVERLAP",
        "label": target_label,
        "passed": len(failures) == 0,
        "best_recall": round(best_recall, 4),
        "best_shift_mm_x": round(shift_mm_x, 3),
        "best_shift_mm_y": round(shift_mm_y, 3),
        "shift_dist_mm": round(shift_dist_mm, 3),
        "revit_ink_px": rev_px,
        "bimcraft_ink_px": bc_px,
        "grid_size_px": [target_w, target_h],
        "grid_px_per_mm": grid_px_per_mm,
        "dilate_radius_mm": radius_mm,
        "min_recall": min_recall,
        "max_registration_shift_mm": max_registration_shift_mm,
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
    before = load_flattened_rgb(before_png)
    after = load_flattened_rgb(after_png)
    target_label = label or "color_diff"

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
    return {
        "id": "B7_BIMCRAFT_CLI_GATE",
        "label": label,
        "passed": len(failures) == 0,
        "findings": unique_findings,
        "allowlist": allow,
        "failures": failures,
    }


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


def _collect_drafting_bbox_mm(
    view_key: str,
    items: Sequence[Mapping[str, Any]],
    to_mm: float,
) -> tuple[float, float, float, float] | None:
    xs: list[float] = []
    ys: list[float] = []

    def add_p2(pt: Any) -> None:
        if isinstance(pt, list) and len(pt) == 2:
            try:
                x = float(pt[0]) * to_mm
                y = float(pt[1]) * to_mm
                if math.isfinite(x) and math.isfinite(y):
                    xs.append(x)
                    ys.append(y)
            except (TypeError, ValueError):
                pass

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
            dbb = _collect_drafting_bbox_mm(v_key, items, to_mm)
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
            )
        )

    return {
        "sheet_key": s_key,
        "sheet_number": str(sheet.get("number", "")),
        "sheet_name": str(sheet.get("name", "")),
        "sheet_size_mm": (sheet_w, sheet_h),
        "viewports": rois,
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
    max_registration_shift_mm: float | None = None,
    border_views: Sequence[tuple[str, str | Path]] = (),
    border_margin_px: int = DEFAULT_BORDER_MARGIN_PX,
    max_border_ink_px: int = 0,
    bimcraft_cli_outputs: Sequence[tuple[str, str]] = (),
    bimcraft_cli_allowlist: Sequence[str] | None = None,
    ink_threshold: int = DEFAULT_INK_THRESHOLD,
) -> dict[str, Any]:
    """Run the full suite of sheet/view/CLI visual oracle checks and return a structured report."""
    checks: list[dict[str, Any]] = []
    norm_vps = [_normalize_viewport(vp) for vp in viewports]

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
            viewports=norm_vps,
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

    for vp in norm_vps:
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
    for chk in checks:
        failures.extend(chk.get("failures") or [])

    return {
        "passed": len(failures) == 0,
        "sheet_size_mm": [round(sheet_size_mm[0], 2), round(sheet_size_mm[1], 2)],
        "checks_total": len(checks),
        "checks_failed": sum(1 for c in checks if not c.get("passed", False)),
        "checks": checks,
        "failures": failures,
    }


def _parse_args(argv: Sequence[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        description="Deterministic cross-engine pixel & CLI visual oracle for bimmux drawings QA."
    )
    p.add_argument("--ir", type=Path, help="IR v0.4 JSON file to extract sheet size and viewport ROIs.")
    p.add_argument("--sheet-key", help="Optional sheet sync_key or number (defaults to first sheet in IR).")
    p.add_argument("--revit-sheet", type=Path, help="Path to Revit exported sheet PNG.")
    p.add_argument("--bimcraft-sheet", type=Path, help="Path to BIMCraft exported sheet PNG.")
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
    p.add_argument("--max-registration-shift-mm", type=float, default=None)
    p.add_argument("--border-margin-px", type=int, default=DEFAULT_BORDER_MARGIN_PX)
    p.add_argument("--out-json", type=Path, help="Optional path to write JSON report.")
    return p.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    args = _parse_args(argv)
    checks: list[dict[str, Any]] = []

    if args.revit_sheet and args.bimcraft_sheet:
        if not args.ir:
            print("ERROR: --ir is required when comparing --revit-sheet and --bimcraft-sheet.", file=sys.stderr)
            return 2
        ir_doc = json.loads(args.ir.read_text(encoding="utf-8"))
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
        )
        checks.extend(sheet_rep["checks"])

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
                label=lbl,
            )
        )

    for log_path_str in args.bimcraft_log:
        log_path = Path(log_path_str)
        checks.append(
            check_bimcraft_cli_output(
                log_path.read_text(encoding="utf-8", errors="replace"),
                allowlist=args.allowlist,
                label=log_path.name,
            )
        )

    failures: list[str] = []
    for chk in checks:
        failures.extend(chk.get("failures") or [])

    report = {
        "passed": len(failures) == 0,
        "checks_total": len(checks),
        "checks_failed": sum(1 for c in checks if not c.get("passed", False)),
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
