param(
    [switch]$SkipDaemon,
    [switch]$SkipCli,
    [switch]$SkipSkill
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

Write-Host "=== {arch++} bimpipe — Full Suite Installer ===" -ForegroundColor Cyan

if (-not $SkipCli) {
    Write-Host "[1/6] Building & installing Rust Core CLI (bimpipe.exe)..." -ForegroundColor Yellow
    Push-Location (Join-Path $Root 'cli')
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed ($LASTEXITCODE)" }
        Copy-Item -Force (Join-Path $Root 'cli\target\release\bimpipe.exe') (Join-Path $BinDir 'bimpipe.exe')
    } finally {
        Pop-Location
    }
}

if (-not $SkipDaemon) {
    Write-Host "[2/6] Building & installing C# Revit Daemon (net48 + net8.0-windows)..." -ForegroundColor Yellow
    powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'revit-daemon\install.ps1')
    if ($LASTEXITCODE -ne 0) { throw "Revit daemon install failed ($LASTEXITCODE)" }
}

Write-Host "[3/6] Installing Multi-3D Adapters (rhino, py, blender, sketchup, import)..." -ForegroundColor Yellow
foreach ($ad in @('rhino', 'py', 'blender', 'sketchup', 'mesh')) {
    powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root "adapters\$ad\install.ps1")
    if ($LASTEXITCODE -ne 0) { throw "Adapter '$ad' install failed ($LASTEXITCODE)" }
}

Write-Host "[4/6] Installing UNIX Analysis, Self-Check & Presentation Filters..." -ForegroundColor Yellow
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'filters\install.ps1')
if ($LASTEXITCODE -ne 0) { throw "Filters install failed ($LASTEXITCODE)" }

Write-Host "[5/6] Installing Ephemeral Micro-UI (bimpipe-ui) & Thin MCP Facade (bimpipe-mcp)..." -ForegroundColor Yellow
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'ui\install.ps1')
if ($LASTEXITCODE -ne 0) { throw "bimpipe-ui install failed ($LASTEXITCODE)" }
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'mcp\install.ps1')
if ($LASTEXITCODE -ne 0) { throw "bimpipe-mcp install failed ($LASTEXITCODE)" }

if (-not $SkipSkill) {
    Write-Host "[6/6] Installing Agent Skill (SKILL.md)..." -ForegroundColor Yellow
    powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'skill\install.ps1')
    if ($LASTEXITCODE -ne 0) { throw "SKILL.md install failed ($LASTEXITCODE)" }
}

Write-Host "`nRunning bimpipe doctor..." -ForegroundColor Green
& bimpipe doctor
