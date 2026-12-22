<#
.SYNOPSIS
    Builds and packages a self-contained Windows x64 GitHub Release bundle for bimmux.
#>
param(
    [string]$Version = '',
    [string]$OutDir = '',
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
if (-not $Version) {
    $cargoToml = Get-Content (Join-Path $Root 'Cargo.toml') -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw 'Could not determine version from root Cargo.toml; pass -Version explicitly.'
    }
}
$Version = $Version.TrimStart('v', 'V')
if (-not $OutDir) { $OutDir = Join-Path $Root 'dist' }
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

if (-not $SkipBuild) {
    Write-Host '[1/5] Building Rust Core CLI & native plugins (release)...' -ForegroundColor Yellow
    Push-Location $Root
    try {
        cargo build --release -p bimmux -p bimmux-bimcraft -p bimmux-import-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release (bimmux, bimmux-bimcraft, bimmux-import) failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }

    Write-Host '[2/5] Building C# Revit Daemon (Revit 2024 net48, Revit 2025, Revit 2026 net8.0-windows Release)...' -ForegroundColor Yellow
    dotnet build (Join-Path $Root 'revit-daemon\Bimmux.RevitDaemon.csproj') -c Release "-p:Version=$Version"
    if ($LASTEXITCODE -ne 0) { throw "dotnet build (2024/2026) failed ($LASTEXITCODE)" }
    dotnet build (Join-Path $Root 'revit-daemon\Bimmux.RevitDaemon.csproj') -c Release -p:RevitVersion=2025 "-p:Version=$Version"
    if ($LASTEXITCODE -ne 0) { throw "dotnet build (Revit 2025) failed ($LASTEXITCODE)" }

    Write-Host '[3/5] Building WebGPU viewer bundle (ui/webgpu)...' -ForegroundColor Yellow
    Push-Location (Join-Path $Root 'ui\webgpu')
    try {
        npm run build
        if ($LASTEXITCODE -ne 0) { throw "npm run build (ui/webgpu) failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }

    Write-Host '[4/5] Building bimmux Cockpit (frontend + Tauri release)...' -ForegroundColor Yellow
    Push-Location (Join-Path $Root 'cockpit')
    try {
        npm run build
        if ($LASTEXITCODE -ne 0) { throw "npm run build (cockpit) failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
    Push-Location $Root
    try {
        cargo build --release -p bimmux-cockpit --features custom-protocol --bin bimmux-cockpit
        if ($LASTEXITCODE -ne 0) { throw "cargo build cockpit failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
}

$cliExe          = Join-Path $Root 'target\release\bimmux.exe'
$bimcraftExe     = Join-Path $Root 'target\release\bimmux-bimcraft.exe'
$importExe       = Join-Path $Root 'target\release\bimmux-import.exe'
$cockpitExe      = Join-Path $Root 'target\release\bimmux-cockpit.exe'
$cockpitDistIdx  = Join-Path $Root 'cockpit\dist\index.html'
$dllNet48        = Join-Path $Root 'revit-daemon\bin\Release\net48\Bimmux.RevitDaemon.dll'
$dllR25          = Join-Path $Root 'revit-daemon\bin\Release\revit2025\Bimmux.RevitDaemon.dll'
$dllNet8         = Join-Path $Root 'revit-daemon\bin\Release\net8.0-windows\Bimmux.RevitDaemon.dll'
$webgpuBundle    = Join-Path $Root 'ui\webgpu\dist\bimmux-webgpu.js'
$threeBundle     = Join-Path $Root 'ui\webgpu\dist\bimmux-three.js'
foreach ($req in @($cliExe, $bimcraftExe, $importExe, $cockpitExe, $cockpitDistIdx, $dllNet48, $dllR25, $dllNet8, $webgpuBundle, $threeBundle)) {
    if (-not (Test-Path $req)) { throw "Required release artifact missing: $req" }
}

# Validate BIMCraft PyAddin script filenames against BIMCraft's pyaddins naming rule:
# letters, digits, spaces, _ and -, max 64 chars, not starting with space or -, not ending with space.
$bcPyAddinDir = Join-Path $Root 'adapters\bimcraft\pyaddin'
$bcPyFiles = Get-ChildItem -Path $bcPyAddinDir -Filter '*.py' -File -ErrorAction Stop
if ($bcPyFiles.Count -eq 0) {
    throw "No BIMCraft PyAddin scripts found in $bcPyAddinDir"
}
foreach ($pyFile in $bcPyFiles) {
    $stem = [System.IO.Path]::GetFileNameWithoutExtension($pyFile.Name)
    $valid = (-not [string]::IsNullOrEmpty($stem)) -and ($stem.Length -le 64) -and (-not $stem.StartsWith(' ')) -and (-not $stem.StartsWith('-')) -and (-not $stem.EndsWith(' '))
    if ($valid) {
        foreach ($ch in $stem.ToCharArray()) {
            if (-not ([char]::IsLetterOrDigit($ch) -or $ch -eq ' ' -or $ch -eq '_' -or $ch -eq '-')) {
                $valid = $false
                break
            }
        }
    }
    if (-not $valid) {
        throw "Invalid BIMCraft PyAddin script name '$($pyFile.Name)': stem must use only letters, digits, spaces, _ and -, max 64 chars, not starting with space/- or ending with space."
    }
}

Write-Host "[5/5] Staging bimmux v$Version release bundle..." -ForegroundColor Yellow
$stageName = "bimmux-v$Version-windows-x64"
$stageRoot = Join-Path $OutDir $stageName
if (Test-Path $stageRoot) { Remove-Item -Recurse -Force $stageRoot }
New-Item -ItemType Directory -Force -Path (Join-Path $stageRoot 'bin'), (Join-Path $stageRoot 'cockpit\dist'), (Join-Path $stageRoot 'revit-daemon\net48'), (Join-Path $stageRoot 'revit-daemon\revit2025'), (Join-Path $stageRoot 'revit-daemon\net8.0-windows') | Out-Null

[System.IO.File]::WriteAllText((Join-Path $stageRoot 'VERSION'), "$Version`n", [System.Text.UTF8Encoding]::new($false))
foreach ($f in @('LICENSE', 'README.md', 'install.ps1', 'uninstall.ps1')) {
    Copy-Item -Force (Join-Path $Root $f) (Join-Path $stageRoot $f)
}
Copy-Item -Force $cliExe        (Join-Path $stageRoot 'bin\bimmux.exe')
Copy-Item -Force $bimcraftExe   (Join-Path $stageRoot 'bin\bimmux-bimcraft.exe')
Copy-Item -Force $importExe     (Join-Path $stageRoot 'bin\bimmux-import.exe')
Copy-Item -Force $cockpitExe    (Join-Path $stageRoot 'bin\bimmux-cockpit.exe')
Copy-Item -Recurse -Force (Join-Path $Root 'cockpit\dist\*') (Join-Path $stageRoot 'cockpit\dist')
Copy-Item -Force $dllNet48 (Join-Path $stageRoot 'revit-daemon\net48\Bimmux.RevitDaemon.dll')
Copy-Item -Force $dllR25   (Join-Path $stageRoot 'revit-daemon\revit2025\Bimmux.RevitDaemon.dll')
Copy-Item -Force $dllNet8  (Join-Path $stageRoot 'revit-daemon\net8.0-windows\Bimmux.RevitDaemon.dll')

foreach ($folder in @('adapters', 'extras', 'ui', 'schema', 'docs', 'examples', 'skill')) {
    $src = Join-Path $Root $folder
    $dst = Join-Path $stageRoot $folder
    robocopy $src $dst /E /XD __pycache__ .bimmux target bin obj node_modules src /XF *.pyc *.pyo *.rvt *.3dm *.blend *.skp /NFL /NDL /NJH /NJS | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy failed for $folder ($LASTEXITCODE)" }
    $global:LASTEXITCODE = 0
}

$versionedZip = Join-Path $OutDir "$stageName.zip"
$latestZip    = Join-Path $OutDir 'bimmux-windows-x64.zip'
foreach ($z in @($versionedZip, $latestZip)) {
    if (Test-Path $z) { Remove-Item -Force $z }
}
Compress-Archive -Path $stageRoot -DestinationPath $versionedZip -CompressionLevel Optimal
Copy-Item -Force $versionedZip $latestZip

$hash = (Get-FileHash -Path $latestZip -Algorithm SHA256).Hash.ToLowerInvariant()
[System.IO.File]::WriteAllText("$versionedZip.sha256", "$hash  $stageName.zip`n", [System.Text.UTF8Encoding]::new($false))
[System.IO.File]::WriteAllText("$latestZip.sha256",    "$hash  bimmux-windows-x64.zip`n", [System.Text.UTF8Encoding]::new($false))

Remove-Item -Recurse -Force $stageRoot
Write-Host "Packed: $versionedZip ($([math]::Round((Get-Item $versionedZip).Length / 1MB, 2)) MB, sha256=$($hash.Substring(0,12))...)" -ForegroundColor Green
Write-Host "Latest: $latestZip" -ForegroundColor Green
