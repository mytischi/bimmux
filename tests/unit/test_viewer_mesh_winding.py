"""Every closed solid compiled by Rust `bimmux pack-scene --scene-json` must have outward-facing triangles."""

from __future__ import annotations

import itertools
import json
import os
import shutil
import subprocess
from collections import Counter
from pathlib import Path
from typing import Any

import pytest

REPO_ROOT = Path(__file__).resolve().parent.parent.parent

DIRECTIONS = [
    (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1),
    (1, 2, 0.5), (-1, 1, -2), (0.1, 0, 5), (0, -0.1, -5),
]  # fmt: skip

CUBE_FACES = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [1, 2, 6, 5], [2, 3, 7, 6], [3, 0, 4, 7]]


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


def _v_sub(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, float, float]:
    return (a[0] - b[0], a[1] - b[1], a[2] - b[2])


def _v_dot(a: tuple[float, ...], b: tuple[float, ...]) -> float:
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2]


def _v_cross(a: tuple[float, ...], b: tuple[float, ...]) -> tuple[float, float, float]:
    return (
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    )


def _compile(el: dict[str, Any], **doc: Any) -> list[dict[str, Any]]:
    exe = _find_bimmux_exe()
    if exe is None:
        if os.environ.get("BIMMUX_REQUIRE_BIN") == "1":
            pytest.fail("BIMMUX_REQUIRE_BIN=1 but bimmux binary not found")
        pytest.skip("bimmux Rust binary not built in this environment")
    ir = {"schema_version": "0.2", "units": "mm", "elements": [{"sync_key": "t", **el}], **doc}
    proc = subprocess.run(
        [str(exe), "pack-scene", "-", "--scene-json"],
        input=json.dumps(ir),
        capture_output=True,
        text=True,
        encoding="utf-8",
        timeout=30,
        check=False,
    )
    assert proc.returncode == 0, f"bimmux pack-scene --scene-json failed: {proc.stderr}"
    scene = json.loads(proc.stdout)
    return scene["elements"][0]["meshes"]


def _tris(mesh: dict[str, Any]) -> list[list[tuple[float, ...]]]:
    v, idx = mesh["vertices"], mesh["indices"]
    return [[tuple(v[i * 3 : i * 3 + 3]) for i in idx[t : t + 3]] for t in range(0, len(idx), 3)]


def _assert_convex_outward(mesh: dict[str, Any]) -> None:
    tris = _tris(mesh)
    pts = {p for t in tris for p in t}
    c = tuple(sum(p[k] for p in pts) / len(pts) for k in range(3))
    for a, b, d in tris:
        n = _v_cross(_v_sub(b, a), _v_sub(d, a))
        assert _v_dot(_v_sub(a, c), n) > 0.0, (a, b, d)


def _assert_closed_with_volume(mesh: dict[str, Any], volume: float) -> None:
    directed: Counter = Counter()
    vol = 0.0
    for a, b, c in _tris(mesh):
        vol += _v_dot(a, _v_cross(b, c)) / 6.0
        directed.update([(a, b), (b, c), (c, a)])
    assert all(directed[(b, a)] == n for (a, b), n in list(directed.items())), "open or incoherent winding"
    assert vol == pytest.approx(volume, rel=1e-4)


@pytest.mark.parametrize("d", DIRECTIONS)
def test_linear_elements_face_outward_in_every_direction(d: tuple[float, float, float]) -> None:
    start = (500, -300, 1000)
    curve = {"type": "line", "start": list(start), "end": [s + 900 * k for s, k in zip(start, d)]}
    specs = [
        {"kind": "pipe", "diameter_mm": 150, "insulation_mm": 25},
        {"kind": "conduit", "diameter_mm": 32},
        {"kind": "duct", "shape": "round", "diameter_mm": 315, "insulation_mm": 20},
        {"kind": "duct", "width_mm": 400, "height_mm": 250, "insulation_mm": 20},
        {"kind": "cable_tray", "width_mm": 300, "height_mm": 100},
    ]
    if d[0] or d[1]:
        specs.append({"kind": "beam", "width_mm": 300, "height_mm": 500})
        specs.append({"kind": "wall", "thickness_mm": 200, "height": 3000})
    for spec in specs:
        meshes = _compile({**spec, "curve": curve})
        assert len(meshes) == (2 if "insulation_mm" in spec else 1)
        for mesh in meshes:
            _assert_convex_outward(mesh)


@pytest.mark.parametrize(
    "spec",
    [
        {"kind": "pipe", "diameter_mm": 150},
        {"kind": "duct", "width_mm": 400, "height_mm": 250},
        {"kind": "duct", "shape": "round", "diameter_mm": 315},
    ],
)
def test_insulation_end_caps_are_not_coplanar_with_the_solid(spec: dict[str, Any]) -> None:
    curve = {"type": "line", "start": [0, 0, 0], "end": [0, 4600, 0]}
    solid, sleeve = _compile({**spec, "insulation_mm": 25, "curve": curve})
    assert (min(solid["vertices"][1::3]), max(solid["vertices"][1::3])) == (0.0, 4.6)
    assert (min(sleeve["vertices"][1::3]), max(sleeve["vertices"][1::3])) == (0.002, 4.598)


@pytest.mark.parametrize("height", [3000, -3000])
@pytest.mark.parametrize("rot", [0, 30])
def test_columns_face_outward_even_when_authored_downward(height: float, rot: float) -> None:
    (mesh,) = _compile({"kind": "column", "base_point": [10, 20, 100], "height": height, "rotation_deg": rot})
    _assert_convex_outward(mesh)


@pytest.mark.parametrize("kind", ["floor", "roof", "ceiling"])
def test_slabs_face_outward_for_cw_and_ccw_loops(kind: str) -> None:
    outer = [(0, 0), (6000, 0), (6000, 3000), (3000, 3000), (3000, 6000), (0, 6000)]
    hole = [(1000, 1000), (2000, 1000), (2000, 2000), (1000, 2000)]

    def lines(p: list[tuple[int, int]]) -> list[dict[str, Any]]:
        return [{"type": "line", "start": [*a, 0], "end": [*b, 0]} for a, b in zip(p, p[1:] + p[:1])]

    for o, h in itertools.product((outer, outer[::-1]), (hole, hole[::-1])):
        (mesh,) = _compile({"kind": kind, "thickness_mm": 200, "boundary": lines(o), "openings": [lines(h)]})
        _assert_closed_with_volume(mesh, 26.0 * 0.2)


def _cube(lo: float, hi: float, invert: bool = False, base: int = 0) -> tuple[list[list[float]], list[list[int]]]:
    v = [[x, y, z] for z in (lo, hi) for x, y in ((lo, lo), (hi, lo), (hi, hi), (lo, hi))]
    return v, [[i + base for i in (f[::-1] if invert else f)] for f in CUBE_FACES]


def _inline(*parts: tuple[list[list[float]], list[list[int]]]) -> dict[str, Any]:
    mesh = {"vertices": [p for v, _ in parts for p in v], "faces": [f for _, fs in parts for f in fs]}
    (out,) = _compile({"kind": "direct_shape", "mesh": mesh})
    return out


def test_inline_meshes_are_rewound_outward() -> None:
    _assert_closed_with_volume(_inline(_cube(0, 100, invert=True)), 1e-3)
    v, faces = _cube(0, 100)
    faces[2] = faces[2][::-1]
    _assert_closed_with_volume(_inline((v, faces)), 1e-3)
    _assert_closed_with_volume(_inline(_cube(0, 100), _cube(500, 600, invert=True, base=8)), 2e-3)


@pytest.mark.parametrize("inverted", [False, True])
def test_inline_mesh_cavities_stay_hollow(inverted: bool) -> None:
    mesh = _inline(_cube(0, 100, invert=inverted), _cube(25, 75, invert=not inverted, base=8))
    _assert_closed_with_volume(mesh, 1e-3 - 1.25e-4)


def test_open_inline_shells_keep_authored_winding() -> None:
    v, faces = _cube(0, 100, invert=True)
    mesh = _inline((v, faces[:5]))
    assert mesh["indices"] == [i for f in faces[:5] for i in (f[0], f[1], f[2], f[0], f[2], f[3])]


@pytest.mark.parametrize("step", [1, -1])
def test_adaptive_slab_faces_outward_for_cw_and_ccw_points(step: int) -> None:
    pts = [[0, 0, 0], [2000, 0, 0], [2000, 1000, 0], [0, 1000, 0]][::step]
    meshes = _compile(
        {"kind": "family_instance", "family_ref": "fam/panel", "adaptive_points": pts},
        family_definitions=[{"key": "fam/panel", "name": "Panel", "adaptive": {"forms": []}}],
    )
    _assert_convex_outward(meshes[0])
