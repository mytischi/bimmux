"""Modular Rhino 8/9 headless (.3dm) and live bridge adapter package for bimpipe."""

from __future__ import annotations

from .geometry import (
    GEOMETRY_DEFAULTS,
    LAYER_COLORS,
    MEP_KIND_COLORS,
    UNIT_TO_MM,
    bbox_contains,
    box_mesh_rhino,
    brep_to_blob_and_fallback,
    curve_to_ir_segments,
    extract_user_text,
    geom_category_tag,
    ir_curve_to_rhino,
    load_geometry_defaults,
    loop_bbox_xy,
    mesh_to_ir,
    pt3,
    slugify,
    unit_scale_factor,
)
from .ir_export import (
    MEP_LINEAR_KINDS,
    cmd_init_map,
    cmd_read,
    infer_default_rule,
    match_rule,
    nearest_level_name,
)
from .ir_import import (
    KIND_LAYER_MAP,
    cmd_write,
    write_ir_to_3dm,
)
from .live_bridge import (
    cmd_live,
    pick_rhino_id,
    resolve_live_transport,
    rhino_http_get,
    rhino_http_post_script,
    rhinocode_list_instances,
    rhinocode_run_python,
)
from .paths import (
    discover_rhino_installs,
    find_rhino_exe,
    find_rhinocode_exe,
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
