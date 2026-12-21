param(
    [switch]$SkipDaemon,
    [switch]$SkipCli,
    [switch]$SkipCockpit,
    [switch]$SkipSketchUp,
    [switch]$SkipPython,
    [switch]$SkipSkill,
    [string]$PythonExe = 'python'
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

Write-Host "=== {arch++} bimmux — Developer Source Installer ===" -ForegroundColor Cyan

if (-not $SkipCli) {
    Write-Host "[1/6] Building & installing Rust Core CLI (bimmux.exe)..." -ForegroundColor Yellow
    Push-Location $Root
    try {
        cargo build --release -p bimmux
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release -p bimmux failed ($LASTEXITCODE)" }
        $cliExe = Join-Path $Root 'target\release\bimmux.exe'
        $dstCli = Join-Path $BinDir 'bimmux.exe'
        Copy-Item -Force $cliExe $dstCli
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-view.cmd'), "@echo off`r`n`"$dstCli`" view %*`r`n", [System.Text.ASCIIEncoding]::new())
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-mcp.cmd'), "@echo off`r`n`"$dstCli`" mcp %*`r`n", [System.Text.ASCIIEncoding]::new())
    } finally {
        Pop-Location
    }
}

if (-not $SkipCockpit) {
    Write-Host "[2/6] Building & installing bimmux Cockpit (optional desktop/LAN shell)..." -ForegroundColor Yellow
    Push-Location (Join-Path $Root 'cockpit')
    try {
        if (Test-Path 'package.json') {
            npm run build
            if ($LASTEXITCODE -ne 0) { throw "cockpit frontend build failed ($LASTEXITCODE)" }
        }
    } finally {
        Pop-Location
    }
    Push-Location (Join-Path $Root 'ui\webgpu')
    try {
        if (Test-Path 'package.json') {
            npm run build
            if ($LASTEXITCODE -ne 0) { throw "ui/webgpu bundle build failed ($LASTEXITCODE)" }
        }
    } finally {
        Pop-Location
    }
    Push-Location $Root
    try {
        cargo build --release -p bimmux-cockpit --features custom-protocol --bin bimmux-cockpit
        if ($LASTEXITCODE -ne 0) { throw "cargo build bimmux-cockpit failed ($LASTEXITCODE)" }
        $dstCockpit = Join-Path $BinDir 'bimmux-cockpit.exe'
        Copy-Item -Force (Join-Path $Root 'target\release\bimmux-cockpit.exe') $dstCockpit
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-cockpit-server.cmd'), "@echo off`r`n`"$dstCockpit`" --headless %*`r`n", [System.Text.ASCIIEncoding]::new())
    } finally {
        Pop-Location
    }
}

if (-not $SkipDaemon) {
    Write-Host "[3/6] Building & installing C# Revit Daemon (net48 + net8.0-windows)..." -ForegroundColor Yellow
    powershell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $Root 'revit-daemon\install.ps1')
    if ($LASTEXITCODE -ne 0) { throw "Revit daemon install failed ($LASTEXITCODE)" }
}

if (-not $SkipSketchUp) {
    Write-Host "[4/6] Installing SketchUp live Ruby bridge (if SketchUp detected)..." -ForegroundColor Yellow
    $srcLoader = Join-Path $Root 'adapters\sketchup\ruby_bridge\bimmux_bridge.rb'
    $srcMain   = Join-Path $Root 'adapters\sketchup\ruby_bridge\bimmux_bridge\main.rb'
    $suRoot    = Join-Path $env:APPDATA 'SketchUp'
    if (Test-Path $suRoot) {
        Get-ChildItem -Path $suRoot -Directory -Filter 'SketchUp *' | ForEach-Object {
            $plugins = Join-Path $_.FullName 'SketchUp\Plugins'
            if (Test-Path $plugins) {
                $dstSub = Join-Path $plugins 'bimmux_bridge'
                New-Item -ItemType Directory -Force -Path $dstSub | Out-Null
                Copy-Item -Force $srcLoader (Join-Path $plugins 'bimmux_bridge.rb')
                Copy-Item -Force $srcMain   (Join-Path $dstSub 'main.rb')
                Write-Host "      Installed bimmux_bridge.rb -> $plugins"
            }
        }
    }
}

if (-not $SkipPython) {
    Write-Host "[5/6] Installing Python CLI shims & bimmux_py SDK..." -ForegroundColor Yellow
    $shims = @(
        @{ Name = 'bimmux-rhino';      Rel = 'adapters\rhino\bimmux_rhino.py' },
        @{ Name = 'bimmux-blender';    Rel = 'adapters\blender\bimmux_blender.py' },
        @{ Name = 'bimmux-sketchup';   Rel = 'adapters\sketchup\bimmux_sketchup.py' },
        @{ Name = 'bimmux-import';     Rel = 'adapters\mesh\bimmux_import.py' },
        @{ Name = 'bimmux-struct';     Rel = 'filters\bimmux_struct.py' },
        @{ Name = 'bimmux-insolation'; Rel = 'filters\bimmux_insolation.py' },
        @{ Name = 'bimmux-agr';        Rel = 'filters\bimmux_agr.py' },
        @{ Name = 'bimmux-report';     Rel = 'filters\bimmux_report.py' },
        @{ Name = 'bimmux-audit';      Rel = 'filters\bimmux_audit.py' },
        @{ Name = 'bimmux-inspect';    Rel = 'filters\bimmux_inspect.py' }
    )
    foreach ($s in $shims) {
        $scriptPath = Join-Path $Root $s.Rel
        if (Test-Path $scriptPath) {
            $wrapper = Join-Path $BinDir ($s.Name + '.cmd')
            $body = "@echo off`r`n`"$PythonExe`" `"$scriptPath`" %*`r`n"
            [System.IO.File]::WriteAllText($wrapper, $body, [System.Text.ASCIIEncoding]::new())
        }
    }
    $pyDir = Join-Path $Root 'adapters\py'
    $userSite = (& $PythonExe -c "import site; print(site.getusersitepackages())").Trim()
    if ($userSite) {
        New-Item -ItemType Directory -Force -Path $userSite | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $userSite 'bimmux_py.pth'), "$pyDir`r`n", [System.Text.UTF8Encoding]::new($false))
        Write-Host "      Installed bimmux_py.pth -> $userSite"
    }
    Write-Host "      Installed $($shims.Count) Python CLI shims (python=$PythonExe)"
}

if (-not $SkipSkill) {
    Write-Host "[6/6] Installing Agent Skill (SKILL.md)..." -ForegroundColor Yellow
    $skillDir = Join-Path $env:USERPROFILE '.agents\skills\bimmux'
    New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
    Copy-Item -Force (Join-Path $Root 'skill\SKILL.md') (Join-Path $skillDir 'SKILL.md')
    Write-Host "      SKILL.md -> $(Join-Path $skillDir 'SKILL.md')"
}

Write-Host "`nRunning bimmux doctor..." -ForegroundColor Green
& bimmux doctor
