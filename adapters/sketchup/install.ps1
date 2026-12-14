param(
    [switch]$SkipPlugin
)
$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Script = Join-Path $Dir 'bimpipe_sketchup.py'
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

# 1. Install bimpipe-sketchup.cmd CLI wrapper into ~/.cargo/bin
$WrapperPath = Join-Path $BinDir 'bimpipe-sketchup.cmd'
$Wrapper = "@echo off`r`npython `"$Script`" %*`r`n"
[System.IO.File]::WriteAllText($WrapperPath, $Wrapper, [System.Text.ASCIIEncoding]::new())
Write-Host "Installed bimpipe-sketchup CLI wrapper -> $WrapperPath"

# 2. Install auto-starting Ruby bridge extension into all detected SketchUp Plugins folders
if (-not $SkipPlugin) {
    $SrcLoader = Join-Path $Dir 'ruby_bridge\bimpipe_bridge.rb'
    $SrcMain = Join-Path $Dir 'ruby_bridge\bimpipe_bridge\main.rb'
    $SuRoot = Join-Path $env:APPDATA 'SketchUp'
    $installedCount = 0
    if (Test-Path $SuRoot) {
        Get-ChildItem -Path $SuRoot -Directory -Filter 'SketchUp *' | ForEach-Object {
            $plugins = Join-Path $_.FullName 'SketchUp\Plugins'
            if (Test-Path $plugins) {
                $dstSub = Join-Path $plugins 'bimpipe_bridge'
                New-Item -ItemType Directory -Force -Path $dstSub | Out-Null
                Copy-Item -Force $SrcLoader (Join-Path $plugins 'bimpipe_bridge.rb')
                Copy-Item -Force $SrcMain (Join-Path $dstSub 'main.rb')
                Write-Host "Installed bimpipe_bridge.rb -> $plugins"
                $installedCount++
            }
        }
    }
    if ($installedCount -eq 0) {
        Write-Warning "No SketchUp Plugins folders found under $SuRoot (headless .skp C API still works if SketchUpAPI.dll is present)."
    }
}

& bimpipe-sketchup status
