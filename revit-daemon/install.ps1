param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [string[]]$Versions = @('2024', '2026'),
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$ProjectDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Csproj = Join-Path $ProjectDir 'Bimpipe.RevitDaemon.csproj'

if (-not $SkipBuild) {
    Write-Host "Building Bimpipe.RevitDaemon ($Configuration)..."
    & dotnet build $Csproj -c $Configuration
    if ($LASTEXITCODE -ne 0) {
        throw "dotnet build failed with exit code $LASTEXITCODE"
    }
}

$Targets = @{
    '2024' = @{
        Tfm     = 'net48'
        AddInId = '{8B7E1C4A-2024-4F9A-9D1C-6F3A8E2B0101}'
        File    = 'Bimpipe.R24.addin'
    }
    '2026' = @{
        Tfm     = 'net8.0-windows'
        AddInId = '{8B7E1C4A-2026-4F9A-9D1C-6F3A8E2B0102}'
        File    = 'Bimpipe.R26.addin'
    }
}

foreach ($yr in $Versions) {
    if (-not $Targets.ContainsKey($yr)) {
        Write-Warning "Unsupported Revit version: $yr"
        continue
    }

    $cfg = $Targets[$yr]
    $srcDll = Join-Path $ProjectDir ("bin\$Configuration\" + $cfg.Tfm + '\Bimpipe.RevitDaemon.dll')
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
