param(
    [switch]$SkipDaemon,
    [switch]$SkipCli,
    [switch]$SkipSkill
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

Write-Host "=== {arch++} bimmux — Full Suite Installer ===" -ForegroundColor Cyan

if (-not $SkipCli) {
    Write-Host "[1/6] Building & installing Rust Core CLI (bimmux.exe)..." -ForegroundColor Yellow
    Push-Location (Join-Path $Root 'cli')
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed ($LASTEXITCODE)" }
        Copy-Item -Force (Join-Path $Root 'cli\target\release\bimmux.exe') (Join-Path $BinDir 'bimmux.exe')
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

Write-Host "[5/6] Installing Ephemeral Micro-UI (bimmux-ui) & Thin MCP Facade (bimmux-mcp)..." -ForegroundColor Yellow
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'ui\install.ps1')
if ($LASTEXITCODE -ne 0) { throw "bimmux-ui install failed ($LASTEXITCODE)" }
powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'mcp\install.ps1')
if ($LASTEXITCODE -ne 0) { throw "bimmux-mcp install failed ($LASTEXITCODE)" }

if (-not $SkipSkill) {
    Write-Host "[6/6] Installing Agent Skill (SKILL.md)..." -ForegroundColor Yellow
    powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'skill\install.ps1')
    if ($LASTEXITCODE -ne 0) { throw "SKILL.md install failed ($LASTEXITCODE)" }
}

Write-Host "`nRunning bimmux doctor..." -ForegroundColor Green
& bimmux doctor
