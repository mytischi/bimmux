# `bimmux-agr` (Optional Regional Plugin)

Regional Moscow AGR (`RUS_Stage`, `RUS_MSSK_Code`) parameter pre-check and enrichment filter over Scene/BIM IR.

This plugin is **not** compiled into core `bimmux.exe` and is **not** installed automatically by `install.ps1`. It has zero external Python dependencies (Python 3 stdlib only).

## Opt-In Plugin Installation

Create a shim in `%LOCALAPPDATA%\bimmux\bin\bimmux-agr.cmd` (or anywhere on `PATH`) so `bimmux agr ...` discovers it automatically via git-style plugin dispatch:

```powershell
$binDir = Join-Path $env:LOCALAPPDATA 'bimmux\bin'
$script = Join-Path $env:LOCALAPPDATA 'bimmux\app\extras\agr\bimmux_agr.py'
Set-Content -Path (Join-Path $binDir 'bimmux-agr.cmd') -Value "@echo off`r`npython `"$script`" %*" -Encoding Ascii
```

## Usage & Custom Rules

```powershell
# Default Moscow AGR rules (extras/agr/agr-rules.json)
bimmux agr model.ir.json --enrich --fail-on warn

# Custom studio or regional ruleset
bimmux agr model.ir.json --rules .\my-rules.json --enrich
```
