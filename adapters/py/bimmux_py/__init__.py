"""bimmux-py: Thin Python / CadQuery / build123d parametric SDK for Scene/BIM IR v0.1 / v0.2."""

from .scene import (
    BIMMUX_VERSION,
    GuardrailError,
    GuardrailFinding,
    GuardrailReport,
    Scene,
    arc,
    box_mesh,
    curtain_door_family,
    extract_mesh,
    line,
    load_geometry_defaults,
    mep_connector,
    nurbs,
    poly_loop,
    rect_loop,
    sanitize_sync_key,
)

__all__ = [
    "GuardrailError",
    "GuardrailFinding",
    "GuardrailReport",
    "Scene",
    "arc",
    "box_mesh",
    "curtain_door_family",
    "extract_mesh",
    "line",
    "load_geometry_defaults",
    "mep_connector",
    "nurbs",
    "poly_loop",
    "rect_loop",
    "sanitize_sync_key",
]
__version__ = BIMMUX_VERSION
