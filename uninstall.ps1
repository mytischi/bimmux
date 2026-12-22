<#
.SYNOPSIS
    Cleanly uninstalls bimmux binaries, User PATH entry, Revit/SketchUp plugins, and SKILL.md.
#>
param(
    [string]$InstallDir = '',
    [switch]$PurgeData
)

$ErrorActionPreference = 'Stop'
if (-not $InstallDir) {
    $InstallDir = if ($env:BIMMUX_HOME) { $env:BIMMUX_HOME } else { Join-Path $env:LOCALAPPDATA 'bimmux' }
}
$BinDir = Join-Path $InstallDir 'bin'
$AppDir = Join-Path $InstallDir 'app'
$VenvDir = Join-Path $InstallDir 'venv'

Write-Host '=== {arch++} bimmux uninstaller ===' -ForegroundColor Cyan

# 1. Remove User PATH entry
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath) {
    $filtered = ($userPath -split ';') | Where-Object {
        $_ -and $_.Trim() -ne '' -and ($_.TrimEnd('\').ToLowerInvariant() -ne $BinDir.TrimEnd('\').ToLowerInvariant())
    }
    [Environment]::SetEnvironmentVariable('Path', ($filtered -join ';'), 'User')
    Write-Host "Removed $BinDir from User PATH"
}

# 2. Remove Revit add-ins
foreach ($entry in @(
    @{ Year = '2024'; File = 'Bimmux.R24.addin' },
    @{ Year = '2025'; File = 'Bimmux.R25.addin' },
    @{ Year = '2026'; File = 'Bimmux.R26.addin' }
)) {
    $addins = Join-Path $env:APPDATA "Autodesk\Revit\Addins\$($entry.Year)"
    $manifest = Join-Path $addins $entry.File
    $dllDir = Join-Path $addins 'Bimmux'
    if (Test-Path $manifest) { Remove-Item -Force $manifest -ErrorAction SilentlyContinue; Write-Host "Removed $manifest" }
    if (Test-Path $dllDir)   { Remove-Item -Recurse -Force $dllDir -ErrorAction SilentlyContinue; Write-Host "Removed $dllDir" }
}

# 3. Remove SketchUp Ruby bridge
$suRoot = Join-Path $env:APPDATA 'SketchUp'
if (Test-Path $suRoot) {
    Get-ChildItem -Path $suRoot -Directory -Filter 'SketchUp *' -ErrorAction SilentlyContinue | ForEach-Object {
        $plugins = Join-Path $_.FullName 'SketchUp\Plugins'
        $loader = Join-Path $plugins 'bimmux_bridge.rb'
        $dir = Join-Path $plugins 'bimmux_bridge'
        if (Test-Path $loader) { Remove-Item -Force $loader -ErrorAction SilentlyContinue; Write-Host "Removed $loader" }
        if (Test-Path $dir)    { Remove-Item -Recurse -Force $dir -ErrorAction SilentlyContinue; Write-Host "Removed $dir" }
    }
}

# 3b. Remove BIMCraft PyAddins (only exact bimmux scripts)
$bcScripts = Join-Path $env:APPDATA 'BIMCraft\pyaddins\scripts'
if (Test-Path $bcScripts) {
    foreach ($pyAddin in @(
        'Sync to Revit - bimmux.py',
        'Pull from Revit - bimmux.py',
        'Sync to Revit (bimmux).py',
        'Pull from Revit (bimmux).py'
    )) {
        $p = Join-Path $bcScripts $pyAddin
        if (Test-Path $p) {
            Remove-Item -Force $p -ErrorAction SilentlyContinue
            Write-Host "Removed $p"
        }
    }
}

# 4. Remove Agent Skill
$skillDir = Join-Path $env:USERPROFILE '.agents\skills\bimmux'
if (Test-Path $skillDir) { Remove-Item -Recurse -Force $skillDir -ErrorAction SilentlyContinue; Write-Host "Removed $skillDir" }

# 5. Remove installed app/bin/venv (keep logs/guards unless -PurgeData)
foreach ($d in @($BinDir, $AppDir, $VenvDir)) {
    if (Test-Path $d) { Remove-Item -Recurse -Force $d -ErrorAction SilentlyContinue; Write-Host "Removed $d" }
}
if ($PurgeData -and (Test-Path $InstallDir)) {
    Remove-Item -Recurse -Force $InstallDir -ErrorAction SilentlyContinue
    Write-Host "Purged $InstallDir (including logs & guards)"
}

Write-Host 'bimmux uninstalled.' -ForegroundColor Green
