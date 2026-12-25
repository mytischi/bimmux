# `bimmux-agr` (Optional Regional Plugin)

Optional UNIX filter that checks Scene/BIM IR against official buildingSMART IDS 1.0 (`.ids`) files.

This plugin is **not** compiled into core `bimmux.exe` and is **not** installed automatically by `install.ps1`. It uses only the Python 3 standard library.

Official IDS files are not bundled in this repository. Download the current official `.ids` file for your submission and pass it with `--ids`.

## Opt-In Plugin Installation

Create a shim in `%LOCALAPPDATA%\bimmux\bin\bimmux-agr.cmd` (or anywhere on `PATH`) so `bimmux agr ...` discovers it via git-style plugin dispatch:

```powershell
$binDir = Join-Path $env:LOCALAPPDATA 'bimmux\bin'
$script = Join-Path $env:LOCALAPPDATA 'bimmux\app\extras\agr\bimmux_agr.py'
Set-Content -Path (Join-Path $binDir 'bimmux-agr.cmd') -Value "@echo off`r`npython `"$script`" %*" -Encoding Ascii
```

## Usage

```powershell
# Check an IR file against one or more official IDS 1.0 files
bimmux agr model.ir.json --ids requirements.ids --report agr_report.json --fail-on fail -o checked.ir.json

# Pipe mode with repeatable --ids and constant --set defaults (fills only empty parameters)
bimmux import read model.ifc | python extras/agr/bimmux_agr.py - --ids part1.ids --ids part2.ids --set RUS_Stage=1 --fail-on fail
```

### Options

- `--ids <file.ids>` — official buildingSMART IDS 1.0 XML file (required, repeatable). Without `--ids`, the command exits with code `2`.
- `-o`, `--out <file>` — write annotated IR JSON to a file instead of stdout.
- `--report <file.json>` — write a structured per-specification JSON report.
- `--set KEY=VALUE` — fill missing or empty parameters with a constant typed value (`true`/`false`, number, or text; repeatable). Existing non-empty values are kept. Also fills `curtain.mullion_parameters` and `curtain.panel_parameters` when those objects exist on a curtain wall, and `curtain.panel_parameters_by_type` entries when the common `panel_parameters` map does not already give the value.
- `--fail-on {none,fail,warn}` — exit with code `2` on failed specifications (`fail`) or on failed and not-checked specifications (`warn`).

> Legacy options `--rules`, `--enrich`, `--stage`, and the bundled `agr-rules.json` were removed because the old hardcoded rules are outdated.

## Mapping and Limits

- **IFC classes:** `extensions.ifc.class` / `ifc_class` (and `parameters["bip:IFC_EXPORT_ELEMENT_AS"]`) are used first. Otherwise each IR `kind` maps to its default IFC class (`wall` -> `IfcWall`, curtain wall -> `IfcCurtainWall`, `floor` -> `IfcSlab`, `ceiling` -> `IfcCovering`, `roof` -> `IfcRoof`, `column` -> `IfcColumn`, `beam` -> `IfcBeam`, `stair` -> `IfcStair`, `ramp` -> `IfcRamp`, `railing` -> `IfcRailing`, `door` -> `IfcDoor`, `window` -> `IfcWindow`, `level` -> `IfcBuildingStorey`, `room`/`area` -> `IfcSpace`; `family_instance`/`direct_shape` use Revit category or fall back to `IfcBuildingElementProxy`). Entity names match exactly (for example, `IFCWALL` and `IFCWALLSTANDARDCASE` are distinct).
- **Curtain wall parts (`IfcMember` / `IfcPlate`):** when a curtain wall defines `curtain.mullion_parameters`, `curtain.panel_parameters`, or `curtain.panel_parameters_by_type`, or when `system_types` / `curtain.panels` shows the wall has mullions or panels, `bimmux-agr` checks them as virtual elements (`<sync_key>#mullions` as `IfcMember`, `<sync_key>#panels/<type>` per occurring panel type when types are known from the IR, or `<sync_key>#panels` otherwise, as `IfcPlate`). Missing parameter objects on walls known to have mullions or panels fail with the ordinary missing-property message. When the IR cannot tell whether a curtain wall has any mullions or panels, that wall stays `not checked`.
- **Properties:** reads `parameters`, `curtain.mullion_parameters`, `curtain.panel_parameters` (overlaid by `curtain.panel_parameters_by_type`), and `extensions.ifc.psets`. A prefixed key (`SetName.PropName`) must match the required property set. An unprefixed key (`PropName`) matches any property set. Project, site, and building requirements read top-level `project_info.parameters`.
- **Not checked:** facets or entities that IR cannot answer are reported as `not checked`, never as `passed`. This includes `partOf`, `classification`, `material` when absent, project/site/building specs without `project_info.parameters`, curtain wall parts when the IR does not tell whether the wall has mullions or panels, and container entities omitted by `bimmux import read`.
