#!/usr/bin/env python3
"""bimpipe-rhino: Headless (.3dm via rhino3dm) & crash-isolated Live Rhino 8/9 UNIX adapter for bimpipe.

This entrypoint delegates implementation to the modular `rhino_adapter` package
(`paths`, `geometry`, `ir_export`, `ir_import`, `live_bridge`) while re-exporting
all public symbols for backwards compatibility.
"""

from __future__ import annotations

import argparse
import sys
from pathlib import Path

_HERE = Path(__file__).resolve().parent
if str(_HERE) not in sys.path:
    sys.path.insert(0, str(_HERE))

from rhino_adapter import (  # noqa: E402, F401
    GEOMETRY_DEFAULTS,
    KIND_LAYER_MAP,
    LAYER_COLORS,
    MEP_KIND_COLORS,
    MEP_LINEAR_KINDS,
    UNIT_TO_MM,
    bbox_contains,
    box_mesh_rhino,
    brep_to_blob_and_fallback,
    cmd_init_map,
    cmd_live,
    cmd_read,
    cmd_write,
    curve_to_ir_segments,
    discover_rhino_installs,
    extract_user_text,
    find_rhino_exe,
    find_rhinocode_exe,
    geom_category_tag,
    infer_default_rule,
    ir_curve_to_rhino,
    load_geometry_defaults,
    loop_bbox_xy,
    match_rule,
    mesh_to_ir,
    nearest_level_name,
    pick_rhino_id,
    pt3,
    resolve_live_transport,
    rhino_http_get,
    rhino_http_post_script,
    rhinocode_list_instances,
    rhinocode_run_python,
    slugify,
    unit_scale_factor,
    write_ir_to_3dm,
)

__all__ = [
    "GEOMETRY_DEFAULTS",
    "KIND_LAYER_MAP",
    "LAYER_COLORS",
    "MEP_KIND_COLORS",
    "MEP_LINEAR_KINDS",
    "UNIT_TO_MM",
    "bbox_contains",
    "box_mesh_rhino",
    "brep_to_blob_and_fallback",
    "build_parser",
    "cmd_init_map",
    "cmd_live",
    "cmd_read",
    "cmd_write",
    "curve_to_ir_segments",
    "discover_rhino_installs",
    "extract_user_text",
    "find_rhino_exe",
    "find_rhinocode_exe",
    "geom_category_tag",
    "infer_default_rule",
    "ir_curve_to_rhino",
    "load_geometry_defaults",
    "loop_bbox_xy",
    "main",
    "match_rule",
    "mesh_to_ir",
    "nearest_level_name",
    "pick_rhino_id",
    "pt3",
    "resolve_live_transport",
    "rhino_http_get",
    "rhino_http_post_script",
    "rhinocode_list_instances",
    "rhinocode_run_python",
    "slugify",
    "unit_scale_factor",
    "write_ir_to_3dm",
]


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        prog="bimpipe-rhino",
        description="Headless .3dm & live Rhino 8/9 adapter for bimpipe.",
    )
    sub = p.add_subparsers(dest="command", required=True)

    p_read = sub.add_parser("read", help="Read a .3dm file headlessly into Scene/BIM IR JSON.")
    p_read.add_argument("file", help="Path to input .3dm file")
    p_read.add_argument("--map", help="Optional mapping.yaml file")
    p_read.add_argument("--units", choices=["mm", "m"], help="Target linear units (default: mm)")
    p_read.add_argument("--source-id", help="Override source.id namespace for Element Tracking")
    p_read.add_argument("--blobs-dir", help="Directory for out-of-band .3dm Brep blobs")
    p_read.add_argument("--include-hidden", action="store_true", help="Include objects on hidden Rhino layers")
    p_read.add_argument("-o", "--out", help="Write IR JSON to file instead of stdout")

    p_write = sub.add_parser("write", help="Write Scene/BIM IR v0.1/v0.2 (from stdin or file) into a .3dm file.")
    p_write.add_argument("out", help="Output .3dm file path")
    p_write.add_argument("input", nargs="?", default="-", help="Input IR JSON file or '-' for stdin")
    p_write.add_argument("--no-analysis", action="store_true", help="Skip 3D analysis overlays (deformed curves, sun rays, TextDots)")

    p_init = sub.add_parser("init-map", help="Generate starter mapping.yaml from live Revit catalog.")
    p_init.add_argument("--target", help="Revit target selector (2024, 2026, pid:<n>)")
    p_init.add_argument("--from-catalog", help="Read catalog JSON from file instead of calling bimpipe")
    p_init.add_argument("-o", "--out", help="Write mapping.yaml to file instead of stdout")

    p_live = sub.add_parser(
        "live",
        help="Crash-isolated live Rhino 8/9 connector (official rhinocode.exe CLI + RhinoAiMCP HTTP fallback).",
    )
    p_live.add_argument(
        "--transport",
        choices=["auto", "rhinocode", "http"],
        default="auto",
        help="Live transport (default: auto prefers rhinocode.exe)",
    )
    p_live.add_argument("--rhino", help="Target Rhino PID, rhinocode ID, or document substring")
    p_live.add_argument("--endpoint", help="Rhino HTTP bridge fallback URL (default: http://localhost:9000)")
    live_sub = p_live.add_subparsers(dest="live_cmd", required=True)

    live_sub.add_parser("status", help="Check live Rhino 8/9 instances (rhinocode.exe + HTTP fallback)")

    p_lexec = live_sub.add_parser("exec", help="Execute a Python/C# RhinoCommon script inside live Rhino via rhinocode.exe")
    p_lexec.add_argument("script", help="Path to .py or .cs script to execute in Rhino")

    p_lp = live_sub.add_parser("pull", help="Export live Rhino model/selection into Scene/BIM IR")
    p_lp.add_argument("--selected", action="store_true", help="Export only selected objects")
    p_lp.add_argument("--map", help="Optional mapping.yaml")
    p_lp.add_argument("--units", choices=["mm", "m"])
    p_lp.add_argument("--source-id")
    p_lp.add_argument("--blobs-dir")
    p_lp.add_argument("-o", "--out")

    p_lpush = live_sub.add_parser("push", help="Push Scene/BIM IR v0.1/v0.2 from stdin/file into live Rhino")
    p_lpush.add_argument("input", nargs="?", default="-")
    p_lpush.add_argument("--layer-prefix", default="BIMPIPE")
    p_lpush.add_argument("--replace", action="store_true", help="Clear existing BIMPIPE:: context objects first")
    p_lpush.add_argument("--no-analysis", action="store_true", help="Skip 3D analysis overlays")

    return p


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    if args.command == "read":
        return cmd_read(args)
    if args.command == "write":
        return cmd_write(args)
    if args.command == "init-map":
        return cmd_init_map(args)
    if args.command == "live":
        return cmd_live(args)
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
