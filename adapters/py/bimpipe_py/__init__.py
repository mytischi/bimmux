"""bimpipe-py: Thin Python / CadQuery / build123d parametric SDK for Scene/BIM IR v0.1."""

from .scene import (
    Scene,
    arc,
    box_mesh,
    extract_mesh,
    line,
    nurbs,
    poly_loop,
    rect_loop,
    sanitize_sync_key,
)

__all__ = [
    "Scene",
    "arc",
    "box_mesh",
    "extract_mesh",
    "line",
    "nurbs",
    "poly_loop",
    "rect_loop",
    "sanitize_sync_key",
]
__version__ = "0.1.0"
