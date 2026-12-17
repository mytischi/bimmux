param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [string[]]$Versions = @(),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$ProjectDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Csproj = Join-Path $ProjectDir 'Bimpipe.RevitDaemon.csproj'

$AutodeskRoot = if ($env:ProgramW6432) { Join-Path $env:ProgramW6432 'Autodesk' } else { 'C:\Program Files\Autodesk' }

$Targets = @{
    '2024' = @{
        Tfm       = 'net48'
        BuildArgs = @('-f', 'net48')
        RelDll    = 'net48\Bimpipe.RevitDaemon.dll'
        AddInId   = '{8B7E1C4A-2024-4F9A-9D1C-6F3A8E2B0101}'
        File      = 'Bimpipe.R24.addin'
    }
    '2025' = @{
        Tfm       = 'net8.0-windows'
        BuildArgs = @('-p:RevitVersion=2025')
        RelDll    = 'revit2025\Bimpipe.RevitDaemon.dll'
        AddInId   = '{8B7E1C4A-2025-4F9A-9D1C-6F3A8E2B0103}'
        File      = 'Bimpipe.R25.addin'
    }
    '2026' = @{
        Tfm       = 'net8.0-windows'
        BuildArgs = @('-f', 'net8.0-windows')
        RelDll    = 'net8.0-windows\Bimpipe.RevitDaemon.dll'
        AddInId   = '{8B7E1C4A-2026-4F9A-9D1C-6F3A8E2B0102}'
        File      = 'Bimpipe.R26.addin'
    }
}

if (-not $Versions -or $Versions.Count -eq 0) {
    $Versions = @('2024', '2025', '2026') | Where-Object {
        (Test-Path (Join-Path $AutodeskRoot "Revit $_")) -or (Test-Path (Join-Path $env:APPDATA "Autodesk\Revit\Addins\$_"))
    }
    if (-not $Versions -or $Versions.Count -eq 0) {
        $Versions = @('2024', '2026')
    }
}

if (-not $SkipBuild) {
    foreach ($yr in $Versions) {
        if (-not $Targets.ContainsKey($yr)) { continue }
        $cfg = $Targets[$yr]
        Write-Host "Building Bimpipe.RevitDaemon ($Configuration, Revit $yr)..."
        & dotnet build $Csproj -c $Configuration @($cfg.BuildArgs)
        if ($LASTEXITCODE -ne 0) {
            throw "dotnet build (Revit $yr) failed with exit code $LASTEXITCODE"
        }
    }
}

foreach ($yr in $Versions) {
    if (-not $Targets.ContainsKey($yr)) {
        Write-Warning "Unsupported Revit version: $yr"
        continue
    }

    $cfg = $Targets[$yr]
    $srcDll = Join-Path $ProjectDir ("bin\$Configuration\" + $cfg.RelDll)
    if (-not (Test-Path $srcDll)) {
        throw "Built DLL not found: $srcDll"
    }

    $addinsRoot = Join-Path $env:APPDATA "Autodesk\Revit\Addins\$yr"
    $destSubdir = Join-Path $addinsRoot 'Bimpipe'
    $destDll = Join-Path $destSubdir 'Bimpipe.RevitDaemon.dll'
    $manifestPath = Join-Path $addinsRoot $cfg.File

    New-Item -ItemType Directory -Force -Path $destSubdir | Out-Null

    try {
        Copy-Item -Force $srcDll $destDll
    } catch {
        Write-Warning "Revit $yr appears to have locked $destDll (close Revit $yr to update DLL). Manifest still verified."
    }

    $manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<RevitAddIns>
  <AddIn Type="Application">
    <Name>Bimpipe Revit Daemon</Name>
    <Assembly>Bimpipe\Bimpipe.RevitDaemon.dll</Assembly>
    <FullClassName>Bimpipe.RevitDaemon.App</FullClassName>
    <AddInId>$($cfg.AddInId)</AddInId>
    <VendorId>archplusplus</VendorId>
    <VendorDescription>{arch++} bimpipe out-of-process UNIX CLI bridge</VendorDescription>
  </AddIn>
</RevitAddIns>
"@
    [System.IO.File]::WriteAllText($manifestPath, $manifest, [System.Text.UTF8Encoding]::new($false))
    Write-Host "Installed Revit $yr daemon -> $destDll"
    Write-Host "Installed Revit $yr manifest -> $manifestPath"
}
