# Optional Python Extras for `bimmux`

Core `bimmux` commands (`targets`, `doctor`, `up`, `pull`, `plan`, `apply`, `clash`, `pack-scene`, `metrics`, `map`, `audit`, `mcp`), `bimmux-cockpit`, `bimmux-bimcraft`, and `bimmux-import` (OBJ/STL/GLB/glTF/IFC) are **100% native Rust with zero Python dependency**.

The domain-specific analysis, rendering, and regional compliance filters in this folder are strictly optional UNIX pipe plugins:

| Extra | Command | Purpose | Install Dependencies |
|---|---|---|---|
| [`agr/`](agr/) | `bimmux-agr` / `bimmux agr` *(opt-in)* | buildingSMART IDS 1.0 parameter checker over Scene/BIM IR (not installed by default) | Stdlib only (see `extras/agr/README.md`) |
| [`struct/`](struct/) | `bimmux-struct` / `bimmux struct` | 3D OpenSeesPy conceptual FEA filter | `pip install -r extras/struct/requirements.txt` |
| [`insolation/`](insolation/) | `bimmux-insolation` / `bimmux insolation` | SanPiN 3D solar shadow raycasting filter | `pip install -r extras/insolation/requirements.txt` |
| [`report/`](report/) | `bimmux-report` / `bimmux report` | 300 DPI PNG / SVG / HTML analysis slide generator | `pip install -r extras/report/requirements.txt` |
| [`inspect/`](inspect/) | `bimmux-inspect` / `bimmux inspect` | 6-view Set-of-Mark (SoM) matplotlib inspection sheet | `pip install -r extras/inspect/requirements.txt` |

If an optional dependency is not installed, each extra exits cleanly with code `2` and a structured `MISSING_DEPENDENCY` JSON error on `stderr`.
