param(
    [switch]$SkipDaemon,
    [switch]$SkipCli,
    [switch]$SkipCockpit,
    [switch]$SkipSketchUp,
    [switch]$SkipBimCraft,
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
    Write-Host "[1/6] Building & installing Rust Core CLI & native plugins (bimmux, bimmux-bimcraft, bimmux-import)..." -ForegroundColor Yellow
    Push-Location $Root
    try {
        cargo build --release -p bimmux -p bimmux-bimcraft -p bimmux-import-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release (bimmux, bimmux-bimcraft, bimmux-import) failed ($LASTEXITCODE)" }
        $dstCli = Join-Path $BinDir 'bimmux.exe'
        foreach ($binName in @('bimmux.exe', 'bimmux-bimcraft.exe', 'bimmux-import.exe')) {
            Copy-Item -Force (Join-Path $Root "target\release\$binName") (Join-Path $BinDir $binName)
        }
        foreach ($obsoleteShim in @('bimmux-import.cmd', 'bimmux-bimcraft.cmd', 'bimmux-ui.cmd', 'bimmux-agr.cmd', 'bimmux-view.cmd')) {
            $obsPath = Join-Path $BinDir $obsoleteShim
            if (Test-Path $obsPath) { Remove-Item -Force $obsPath -ErrorAction SilentlyContinue }
        }
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-mcp.cmd'), "@echo off`r`n`"$dstCli`" mcp %*`r`n", [System.Text.ASCIIEncoding]::new())
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-audit.cmd'), "@echo off`r`n`"$dstCli`" audit %*`r`n", [System.Text.ASCIIEncoding]::new())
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

if (-not $SkipBimCraft) {
    $bcAppData = Join-Path $env:APPDATA 'BIMCraft'
    $bcSrcDir = Join-Path $Root 'adapters\bimcraft\pyaddin'
    if ((Test-Path $bcAppData) -and (Test-Path $bcSrcDir)) {
        $bcScripts = Join-Path $bcAppData 'pyaddins\scripts'
        New-Item -ItemType Directory -Force -Path $bcScripts | Out-Null
        foreach ($pyAddin in @('Sync to Revit - bimmux.py', 'Pull from Revit - bimmux.py')) {
            $src = Join-Path $bcSrcDir $pyAddin
            if (Test-Path $src) {
                Copy-Item -Force $src (Join-Path $bcScripts $pyAddin)
                Write-Host "      BIMCraft PyAddin -> $bcScripts\$pyAddin"
            }
        }
        foreach ($legacyBcAddinName in @(
            'Sync to Revit (bimmux).py',
            'Pull from Revit (bimmux).py',
            'Sync to Revit (bimpipe).py'
        )) {
            $legacyBcAddin = Join-Path $bcScripts $legacyBcAddinName
            if (Test-Path $legacyBcAddin) {
                Remove-Item -Force $legacyBcAddin -ErrorAction SilentlyContinue
                Write-Host "      Removed legacy BIMCraft PyAddin -> $legacyBcAddin" -ForegroundColor DarkGray
            }
        }
    }
}

if (-not $SkipPython) {
    Write-Host "[5/6] Installing optional Python host adapters, extras shims & bimmux_py SDK..." -ForegroundColor Yellow
    $shims = @(
        @{ Name = 'bimmux-rhino';      Rel = 'adapters\rhino\bimmux_rhino.py' },
        @{ Name = 'bimmux-blender';    Rel = 'adapters\blender\bimmux_blender.py' },
        @{ Name = 'bimmux-sketchup';   Rel = 'adapters\sketchup\bimmux_sketchup.py' },
        @{ Name = 'bimmux-struct';     Rel = 'extras\struct\bimmux_struct.py' },
        @{ Name = 'bimmux-insolation'; Rel = 'extras\insolation\bimmux_insolation.py' },
        @{ Name = 'bimmux-report';     Rel = 'extras\report\bimmux_report.py' },
        @{ Name = 'bimmux-inspect';    Rel = 'extras\inspect\bimmux_inspect.py' }
    )
    $installedShims = 0
    foreach ($s in $shims) {
        $scriptPath = Join-Path $Root $s.Rel
        if (Test-Path $scriptPath) {
            $wrapper = Join-Path $BinDir ($s.Name + '.cmd')
            $body = "@echo off`r`n`"$PythonExe`" `"$scriptPath`" %*`r`n"
            [System.IO.File]::WriteAllText($wrapper, $body, [System.Text.ASCIIEncoding]::new())
            $installedShims++
        }
    }
    $pyDir = Join-Path $Root 'adapters\py'
    $userSite = (& $PythonExe -c "import site; print(site.getusersitepackages())").Trim()
    if ($userSite) {
        New-Item -ItemType Directory -Force -Path $userSite | Out-Null
        [System.IO.File]::WriteAllText((Join-Path $userSite 'bimmux_py.pth'), "$pyDir`r`n", [System.Text.UTF8Encoding]::new($false))
        Write-Host "      Installed bimmux_py.pth -> $userSite"
    }
    Write-Host "      Installed $installedShims Python CLI shims (python=$PythonExe)"
}

if (-not $SkipSkill) {
    Write-Host "[6/6] Installing Agent Skill (SKILL.md)..." -ForegroundColor Yellow

    function Test-BimmuxReparsePoint {
        param([string]$Path)
        $it = Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue
        if (-not $it) { return $false }
        return (($it.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
    }

    function Install-BimmuxSkillTarget {
        param(
            [string]$TargetDir,
            [string]$SrcSkillPath,
            [string]$SrcDocsDir,
            [string]$InstalledVer,
            [bool]$AllowLegacyUnmarked
        )

        $existingDir = Get-Item -LiteralPath $TargetDir -Force -ErrorAction SilentlyContinue
        if ($existingDir) {
            if (($existingDir.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
                $linkTarget = if ($existingDir.Target) { ($existingDir.Target | Select-Object -First 1) } else { '' }
                Write-Host "      Leaving existing skill link untouched: $TargetDir -> $linkTarget" -ForegroundColor DarkGray
                return
            }
            if (-not $existingDir.PSIsContainer) {
                Write-Warning "      Skipping skill install: '$TargetDir' exists as a file, not a directory."
                return
            }
        }

        $destSkill = Join-Path $TargetDir 'SKILL.md'
        $markerPath = Join-Path $TargetDir '.bimmux-managed'
        if (Test-BimmuxReparsePoint -Path $destSkill) {
            Write-Host "      Leaving existing SKILL.md link untouched: $destSkill" -ForegroundColor DarkGray
            return
        }

        if ((Test-Path -LiteralPath $destSkill) -and (-not (Test-Path -LiteralPath $markerPath))) {
            $canAdopt = $false
            if ($AllowLegacyUnmarked) {
                $curText = Get-Content -LiteralPath $destSkill -Raw -Encoding UTF8 -ErrorAction SilentlyContinue
                if ($curText -and ($curText -match '(?m)^name:\s*bimmux\s*$') -and ($curText -like '*# `bimmux`*')) {
                    $canAdopt = $true
                }
            }
            if (-not $canAdopt) {
                Write-Host "      Leaving user-managed skill untouched: $destSkill" -ForegroundColor DarkGray
                return
            }
        }

        New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
        $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
        $skillText = [System.IO.File]::ReadAllText($SrcSkillPath, [System.Text.Encoding]::UTF8)
        $installedSkillText = $skillText.Replace('](../docs/', '](docs/')
        [System.IO.File]::WriteAllText($destSkill, $installedSkillText, $utf8NoBom)

        $destDocsDir = Join-Path $TargetDir 'docs'
        if (-not (Test-BimmuxReparsePoint -Path $destDocsDir)) {
            New-Item -ItemType Directory -Force -Path $destDocsDir | Out-Null
            foreach ($docName in @('building-modeling-workflow.md', 'agent-cad-guideline.md')) {
                $srcDoc = Join-Path $SrcDocsDir $docName
                $dstDoc = Join-Path $destDocsDir $docName
                if ((Test-Path -LiteralPath $srcDoc) -and (-not (Test-BimmuxReparsePoint -Path $dstDoc))) {
                    Copy-Item -Force -LiteralPath $srcDoc -Destination $dstDoc
                }
            }
        }

        [System.IO.File]::WriteAllText($markerPath, "managed_by=bimmux`nversion=$InstalledVer`n", $utf8NoBom)
        Write-Host "      SKILL.md -> $destSkill"
    }

    $installedVer = 'dev'
    $cargoTomlPath = Join-Path $Root 'Cargo.toml'
    if (Test-Path -LiteralPath $cargoTomlPath) {
        $cargoRaw = Get-Content -LiteralPath $cargoTomlPath -Raw -Encoding UTF8 -ErrorAction SilentlyContinue
        if ($cargoRaw -match '(?m)^version\s*=\s*"([^"]+)"') { $installedVer = $Matches[1] }
    }

    $srcSkill = Join-Path $Root 'skill\SKILL.md'
    $srcDocsDir = Join-Path $Root 'docs'
    if (Test-Path -LiteralPath $srcSkill) {
        $agentsSkillDir = Join-Path $env:USERPROFILE '.agents\skills\bimmux'
        Install-BimmuxSkillTarget -TargetDir $agentsSkillDir -SrcSkillPath $srcSkill -SrcDocsDir $srcDocsDir -InstalledVer $installedVer -AllowLegacyUnmarked $true

        $claudeRoot = Join-Path $env:USERPROFILE '.claude'
        if (Test-Path -LiteralPath $claudeRoot -PathType Container) {
            $claudeSkillDir = Join-Path $claudeRoot 'skills\bimmux'
            Install-BimmuxSkillTarget -TargetDir $claudeSkillDir -SrcSkillPath $srcSkill -SrcDocsDir $srcDocsDir -InstalledVer $installedVer -AllowLegacyUnmarked $false
        }
    }
}

Write-Host "`nRunning bimmux doctor..." -ForegroundColor Green
& bimmux doctor
