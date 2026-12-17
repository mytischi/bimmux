<#
.SYNOPSIS
    One-line installer for bimpipe (Windows x64) — zero Rust, .NET SDK, or Git required.

.DESCRIPTION
    Run directly from PowerShell:
        irm https://raw.githubusercontent.com/mytischi/bimpipe/main/install.ps1 | iex

    Or run offline inside an extracted bimpipe-windows-x64.zip folder:
        .\install.ps1

    Installs:
      - bimpipe.exe (Rust Core CLI + parry3d-f64 clash engine + batch export) -> %LOCALAPPDATA%\bimpipe\bin
      - Bimpipe.RevitDaemon.dll + .addin manifest for detected Revit 2024 (net48) and Revit 2025-2026 (net8.0)
      - bimpipe_bridge.rb live Ruby daemon for detected SketchUp 2021-2026
      - Python CLI wrappers (bimpipe-rhino, bimpipe-blender, bimpipe-sketchup, bimpipe-import,
        bimpipe-struct, bimpipe-insolation, bimpipe-agr, bimpipe-report, bimpipe-audit,
        bimpipe-inspect, bimpipe-ui, bimpipe-view, bimpipe-mcp) + bimpipe_py SDK (if Python 3 is found)
      - Agent SKILL.md -> %USERPROFILE%\.agents\skills\bimpipe\SKILL.md
      - Adds %LOCALAPPDATA%\bimpipe\bin to User PATH (no administrator privileges required).
#>
param(
    [string]$Version = '',
    [string]$InstallDir = '',
    [string]$Repo = 'mytischi/bimpipe',
    [switch]$SkipRevit,
    [switch]$SkipSketchUp,
    [switch]$SkipPython,
    [switch]$SkipSkill,
    [switch]$NoModifyPath,
    [switch]$CreateVenv,
    [switch]$SkipSelfExe,
    [switch]$SkipDoctor
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if (-not $Version -and $env:BIMPIPE_VERSION) { $Version = $env:BIMPIPE_VERSION }
if (-not $InstallDir) {
    $InstallDir = if ($env:BIMPIPE_HOME) { $env:BIMPIPE_HOME } else { Join-Path $env:LOCALAPPDATA 'bimpipe' }
}

$BinDir = Join-Path $InstallDir 'bin'
$AppDir = Join-Path $InstallDir 'app'
New-Item -ItemType Directory -Force -Path $BinDir, $AppDir | Out-Null

Write-Host ''
Write-Host '=== {arch++} bimpipe installer ===' -ForegroundColor Cyan
Write-Host "Target directory: $InstallDir"

# 1. Detect offline bundle vs online download
$ScriptDir = if ($PSScriptRoot) { $PSScriptRoot } else { '' }
$LocalExe = if ($ScriptDir) { Join-Path $ScriptDir 'bin\bimpipe.exe' } else { '' }
$StageDir = ''
$TempRoot = ''

try {
    if ($LocalExe -and (Test-Path $LocalExe)) {
        Write-Host '[1/6] Using local unpacked release bundle...' -ForegroundColor Yellow
        $StageDir = $ScriptDir
    } else {
        Write-Host '[1/6] Downloading bimpipe release from GitHub...' -ForegroundColor Yellow
        $TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("bimpipe_install_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
        New-Item -ItemType Directory -Force -Path $TempRoot | Out-Null

        if ($Version) {
            $tag = if ($Version.StartsWith('v')) { $Version } else { "v$Version" }
            $zipUrl = "https://github.com/$Repo/releases/download/$tag/bimpipe-windows-x64.zip"
            $shaUrl = "https://github.com/$Repo/releases/download/$tag/bimpipe-windows-x64.zip.sha256"
        } else {
            $zipUrl = "https://github.com/$Repo/releases/latest/download/bimpipe-windows-x64.zip"
            $shaUrl = "https://github.com/$Repo/releases/latest/download/bimpipe-windows-x64.zip.sha256"
        }

        $zipPath = Join-Path $TempRoot 'bimpipe-windows-x64.zip'
        $shaPath = Join-Path $TempRoot 'bimpipe-windows-x64.zip.sha256'
        Write-Host "      GET $zipUrl"
        Invoke-WebRequest -Uri $zipUrl -OutFile $zipPath -UseBasicParsing

        try {
            Invoke-WebRequest -Uri $shaUrl -OutFile $shaPath -UseBasicParsing
            $expected = ((Get-Content $shaPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
            $actual = (Get-FileHash -Path $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
            if ($expected -and $expected -ne $actual) {
                throw "SHA-256 mismatch! Expected $expected, got $actual."
            }
            Write-Host "      SHA-256 verified ($($actual.Substring(0, 12))...)" -ForegroundColor DarkGray
        } catch {
            if ($_.Exception.Message -like 'SHA-256 mismatch*') { throw }
            Write-Warning "Checksum file not verified: $($_.Exception.Message)"
        }

        $extractDir = Join-Path $TempRoot 'extracted'
        Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force
        # Handle either root-level or single top-level folder inside zip
        if (Test-Path (Join-Path $extractDir 'bin\bimpipe.exe')) {
            $StageDir = $extractDir
        } else {
            $sub = Get-ChildItem -Path $extractDir -Directory | Select-Object -First 1
            if ($sub -and (Test-Path (Join-Path $sub.FullName 'bin\bimpipe.exe'))) {
                $StageDir = $sub.FullName
            } else {
                throw "Invalid release archive: bin\bimpipe.exe not found."
            }
        }
    }

    # 2. Copy payload into %LOCALAPPDATA%\bimpipe\app & bin
    Write-Host '[2/6] Installing bimpipe.exe and runtime scripts...' -ForegroundColor Yellow
    if ((Resolve-Path $StageDir).Path.TrimEnd('\') -ne (Resolve-Path $AppDir).Path.TrimEnd('\')) {
        foreach ($folder in @('adapters', 'filters', 'ui', 'mcp', 'schema', 'skill', 'docs', 'examples', 'revit-daemon')) {
            $srcF = Join-Path $StageDir $folder
            $dstF = Join-Path $AppDir $folder
            if (Test-Path $srcF) {
                if (Test-Path $dstF) { Remove-Item -Recurse -Force $dstF }
                Copy-Item -Recurse -Force $srcF $dstF
            }
        }
        foreach ($f in @('VERSION', 'LICENSE', 'README.md', 'install.ps1', 'uninstall.ps1')) {
            $srcFile = Join-Path $StageDir $f
            if (Test-Path $srcFile) { Copy-Item -Force $srcFile (Join-Path $AppDir $f) }
        }
    }
    $destExe = Join-Path $BinDir 'bimpipe.exe'
    if (-not $SkipSelfExe) {
        $srcExe = Join-Path $StageDir 'bin\bimpipe.exe'
        try {
            Copy-Item -Force $srcExe $destExe
        } catch {
            # Safe Windows in-place swap if bimpipe.exe is currently executing
            $oldExe = "$destExe.old"
            if (Test-Path $oldExe) { Remove-Item -Force $oldExe -ErrorAction SilentlyContinue }
            Move-Item -Force $destExe $oldExe
            Copy-Item -Force $srcExe $destExe
        }
    }
    $installedVer = if (Test-Path (Join-Path $AppDir 'VERSION')) { (Get-Content (Join-Path $AppDir 'VERSION') -Raw).Trim() } else { '0.1.0' }
    Write-Host "      bimpipe v$installedVer -> $destExe"

    # 3. Add %LOCALAPPDATA%\bimpipe\bin to User PATH
    if (-not $NoModifyPath) {
        $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
        $parts = @()
        if ($userPath) { $parts = $userPath -split ';' | Where-Object { $_ -and $_.Trim() -ne '' } }
        $already = $parts | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $BinDir.TrimEnd('\').ToLowerInvariant() }
        if (-not $already) {
            $newPath = ($parts + $BinDir) -join ';'
            [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
            Write-Host "      Added $BinDir to User PATH" -ForegroundColor Green
        }
        if (-not (($env:PATH -split ';') | Where-Object { $_.TrimEnd('\').ToLowerInvariant() -eq $BinDir.TrimEnd('\').ToLowerInvariant() })) {
            $env:PATH = "$BinDir;$env:PATH"
        }
    }

    # 4. Auto-detect and install Revit Daemon (Revit 2024 -> net48, Revit 2025 -> revit2025|net8.0-windows, Revit 2026 -> net8.0-windows)
    if (-not $SkipRevit) {
        Write-Host '[3/6] Detecting Autodesk Revit installations...' -ForegroundColor Yellow

        function Find-RevitInstallDir {
            param([string]$Year)

            $envYear = [Environment]::GetEnvironmentVariable("BIMPIPE_REVIT_${Year}_EXE")
            if ($envYear -and (Test-Path $envYear)) {
                return (Split-Path -Parent $envYear)
            }

            $regKeys = @(
                "HKLM:\SOFTWARE\Autodesk\Revit\$Year",
                "HKLM:\SOFTWARE\Autodesk\Revit\Autodesk Revit $Year"
            )
            foreach ($rk in $regKeys) {
                if (Test-Path $rk) {
                    $props = Get-ItemProperty -Path $rk -ErrorAction SilentlyContinue
                    foreach ($propName in @('InstallLocation', 'Path')) {
                        $val = if ($props) { $props.$propName } else { $null }
                        if ($val) {
                            $cands = @(
                                (Join-Path $val 'Revit.exe'),
                                (Join-Path (Join-Path $val "Revit $Year") 'Revit.exe')
                            )
                            foreach ($c in $cands) {
                                if (Test-Path $c) { return (Split-Path -Parent $c) }
                            }
                        }
                    }
                }
            }

            $uninstRoot = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall'
            if (Test-Path $uninstRoot) {
                $needle = "Autodesk Revit $Year"
                $entries = Get-ChildItem -Path $uninstRoot -ErrorAction SilentlyContinue |
                    Get-ItemProperty -ErrorAction SilentlyContinue |
                    Where-Object {
                        $_.DisplayName -and (
                            $_.DisplayName -eq $needle -or
                            ($_.DisplayName -like "$needle *" -and $_.DisplayName -notmatch 'Update|Hotfix|SDK')
                        )
                    }
                foreach ($entry in $entries) {
                    if ($entry.InstallLocation) {
                        $cands = @(
                            (Join-Path $entry.InstallLocation 'Revit.exe'),
                            (Join-Path (Join-Path $entry.InstallLocation "Revit $Year") 'Revit.exe')
                        )
                        foreach ($c in $cands) {
                            if (Test-Path $c) { return (Split-Path -Parent $c) }
                        }
                    }
                }
            }

            $pf = if ($env:ProgramFiles) { $env:ProgramFiles } else { 'C:\Program Files' }
            $fallback = Join-Path $pf "Autodesk\Revit $Year"
            if (Test-Path $fallback) { return $fallback }

            return $null
        }

        $revitMatrix = @(
            @{ Year = '2024'; Tfm = 'net48';          AddInId = '{8B7E1C4A-2024-4F9A-9D1C-6F3A8E2B0101}'; File = 'Bimpipe.R24.addin' },
            @{ Year = '2025'; Tfm = 'net8.0-windows'; AddInId = '{8B7E1C4A-2025-4F9A-9D1C-6F3A8E2B0103}'; File = 'Bimpipe.R25.addin' },
            @{ Year = '2026'; Tfm = 'net8.0-windows'; AddInId = '{8B7E1C4A-2026-4F9A-9D1C-6F3A8E2B0102}'; File = 'Bimpipe.R26.addin' }
        )
        $revitInstalled = 0
        foreach ($rv in $revitMatrix) {
            $yr = $rv.Year
            $progDir = Find-RevitInstallDir -Year $yr
            $addinsRoot = Join-Path $env:APPDATA "Autodesk\Revit\Addins\$yr"
            if ($progDir -or (Test-Path $addinsRoot)) {
                $srcDll = ''
                $dllLabel = $rv.Tfm
                if ($yr -eq '2025') {
                    $r25Dll = Join-Path $AppDir 'revit-daemon\revit2025\Bimpipe.RevitDaemon.dll'
                    if (Test-Path $r25Dll) {
                        $srcDll = $r25Dll
                        $dllLabel = 'revit2025'
                    }
                }
                if (-not $srcDll) {
                    $srcDll = Join-Path $AppDir ("revit-daemon\" + $rv.Tfm + '\Bimpipe.RevitDaemon.dll')
                }
                if (-not (Test-Path $srcDll)) { continue }
                $destSub = Join-Path $addinsRoot 'Bimpipe'
                New-Item -ItemType Directory -Force -Path $destSub | Out-Null
                $destDll = Join-Path $destSub 'Bimpipe.RevitDaemon.dll'
                $pendingDll = "$destDll.pending"
                $revitStaged = $false
                try {
                    Copy-Item -Force $srcDll $destDll
                    if (Test-Path $pendingDll) { Remove-Item -Force $pendingDll -ErrorAction SilentlyContinue }
                } catch {
                    Copy-Item -Force $srcDll $pendingDll
                    $revitStaged = $true
                    Write-Warning "      Revit $yr is running and locking $destDll -> staged $pendingDll (will auto-activate on next 'bimpipe up', 'bimpipe doctor', or 'bimpipe update --apply-pending' after closing Revit $yr)."
                }
                $manifestPath = Join-Path $addinsRoot $rv.File
                $manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<RevitAddIns>
  <AddIn Type="Application">
    <Name>Bimpipe Revit Daemon</Name>
    <Assembly>Bimpipe\Bimpipe.RevitDaemon.dll</Assembly>
    <FullClassName>Bimpipe.RevitDaemon.App</FullClassName>
    <AddInId>$($rv.AddInId)</AddInId>
    <VendorId>archplusplus</VendorId>
    <VendorDescription>{arch++} bimpipe out-of-process UNIX CLI bridge</VendorDescription>
  </AddIn>
</RevitAddIns>
"@
                [System.IO.File]::WriteAllText($manifestPath, $manifest, [System.Text.UTF8Encoding]::new($false))
                if ($revitStaged) {
                    Write-Host "      Revit $yr daemon ($dllLabel) -> staged at $pendingDll"
                } else {
                    Write-Host "      Revit $yr daemon ($dllLabel) -> $destDll"
                }
                $revitInstalled++
            }
        }
        if ($revitInstalled -eq 0) {
            Write-Host '      No Revit 2024/2025/2026 installation detected (offline CLI, clash, and adapters still work).' -ForegroundColor DarkGray
        }
    }

    # 5. Auto-detect and install SketchUp 2021-2026 Live Ruby Bridge
    if (-not $SkipSketchUp) {
        Write-Host '[4/6] Detecting SketchUp installations...' -ForegroundColor Yellow
        $suLoader = Join-Path $AppDir 'adapters\sketchup\ruby_bridge\bimpipe_bridge.rb'
        $suMain   = Join-Path $AppDir 'adapters\sketchup\ruby_bridge\bimpipe_bridge\main.rb'
        $suRoot   = Join-Path $env:APPDATA 'SketchUp'
        $suCount  = 0
        if ((Test-Path $suLoader) -and (Test-Path $suRoot)) {
            Get-ChildItem -Path $suRoot -Directory -Filter 'SketchUp *' -ErrorAction SilentlyContinue | ForEach-Object {
                $plugins = Join-Path $_.FullName 'SketchUp\Plugins'
                if (Test-Path $plugins) {
                    $dstSub = Join-Path $plugins 'bimpipe_bridge'
                    New-Item -ItemType Directory -Force -Path $dstSub | Out-Null
                    Copy-Item -Force $suLoader (Join-Path $plugins 'bimpipe_bridge.rb')
                    Copy-Item -Force $suMain (Join-Path $dstSub 'main.rb')
                    Write-Host "      $($_.Name) bridge -> $plugins"
                    $suCount++
                }
            }
        }
        if ($suCount -eq 0) {
            Write-Host '      No SketchUp Plugins folder detected (skipped).' -ForegroundColor DarkGray
        }
    }

    # 6. Install Python CLI shims & optional venv for adapters/filters/UI/MCP
    if (-not $SkipPython) {
        Write-Host '[5/6] Configuring Python adapters, filters, UI & MCP shims...' -ForegroundColor Yellow
        $pyExe = ''
        $cmdPy = Get-Command python -ErrorAction SilentlyContinue
        if ($cmdPy) {
            try {
                $verOut = & $cmdPy.Source -c "import sys; print(f'{sys.version_info.major}.{sys.version_info.minor}')" 2>$null
                if ($LASTEXITCODE -eq 0 -and $verOut) { $pyExe = $cmdPy.Source }
            } catch {}
        }

        if ($pyExe) {
            $runtimePy = $pyExe
            if ($CreateVenv) {
                $venvDir = Join-Path $InstallDir 'venv'
                Write-Host "      Creating isolated Python venv -> $venvDir"
                & $pyExe -m venv $venvDir
                $venvPy = Join-Path $venvDir 'Scripts\python.exe'
                if (Test-Path $venvPy) {
                    $runtimePy = $venvPy
                    & $runtimePy -m pip install --quiet --upgrade pyyaml jsonschema
                }
            }

            $shims = @(
                @{ Name = 'bimpipe-rhino';      Rel = 'adapters\rhino\bimpipe_rhino.py' },
                @{ Name = 'bimpipe-blender';    Rel = 'adapters\blender\bimpipe_blender.py' },
                @{ Name = 'bimpipe-sketchup';   Rel = 'adapters\sketchup\bimpipe_sketchup.py' },
                @{ Name = 'bimpipe-import';     Rel = 'adapters\mesh\bimpipe_import.py' },
                @{ Name = 'bimpipe-struct';     Rel = 'filters\bimpipe_struct.py' },
                @{ Name = 'bimpipe-insolation'; Rel = 'filters\bimpipe_insolation.py' },
                @{ Name = 'bimpipe-agr';        Rel = 'filters\bimpipe_agr.py' },
                @{ Name = 'bimpipe-report';     Rel = 'filters\bimpipe_report.py' },
                @{ Name = 'bimpipe-audit';      Rel = 'filters\bimpipe_audit.py' },
                @{ Name = 'bimpipe-inspect';    Rel = 'filters\bimpipe_inspect.py' },
                @{ Name = 'bimpipe-ui';         Rel = 'ui\bimpipe_ui.py' },
                @{ Name = 'bimpipe-view';       Rel = 'ui\bimpipe_view.py' },
                @{ Name = 'bimpipe-mcp';        Rel = 'mcp\bimpipe_mcp.py' }
            )
            foreach ($s in $shims) {
                $targetScript = Join-Path $AppDir $s.Rel
                if (Test-Path $targetScript) {
                    $cmdPath = Join-Path $BinDir ($s.Name + '.cmd')
                    $body = "@echo off`r`n`"$runtimePy`" `"$targetScript`" %*`r`n"
                    [System.IO.File]::WriteAllText($cmdPath, $body, [System.Text.ASCIIEncoding]::new())
                }
            }
            # Install bimpipe_py.pth into user site-packages (when not using -NoModifyPath sandbox)
            if (-not $NoModifyPath) {
                try {
                    $pyAdapterDir = Join-Path $AppDir 'adapters\py'
                    $userSite = (& $runtimePy -c "import site; print(site.getusersitepackages())").Trim()
                    if ($userSite) {
                        New-Item -ItemType Directory -Force -Path $userSite | Out-Null
                        [System.IO.File]::WriteAllText((Join-Path $userSite 'bimpipe_py.pth'), "$pyAdapterDir`r`n", [System.Text.UTF8Encoding]::new($false))
                    }
                } catch {}
            }
            Write-Host "      Installed 13 Python CLI shims (python=$runtimePy)"
        } else {
            Write-Host '      Python 3 not found in PATH — bimpipe.exe + Revit/SketchUp plugins are ready!' -ForegroundColor DarkGray
            Write-Host '      Tip: Install Python 3.11+ (winget install Python.Python.3.12) and re-run to enable adapters & bimpipe-ui.' -ForegroundColor DarkGray
        }
    }

    # 7. Install Agent SKILL.md
    if (-not $SkipSkill) {
        Write-Host '[6/6] Installing AI Agent Skill (SKILL.md)...' -ForegroundColor Yellow
        $srcSkill = Join-Path $AppDir 'skill\SKILL.md'
        if (Test-Path $srcSkill) {
            $skillDir = Join-Path $env:USERPROFILE '.agents\skills\bimpipe'
            New-Item -ItemType Directory -Force -Path $skillDir | Out-Null
            Copy-Item -Force $srcSkill (Join-Path $skillDir 'SKILL.md')
            Write-Host "      SKILL.md -> $(Join-Path $skillDir 'SKILL.md')"
        }
    }

    Write-Host ''
    Write-Host "bimpipe v$installedVer installed successfully!" -ForegroundColor Green
    Write-Host 'Quick start:' -ForegroundColor Cyan
    Write-Host '  bimpipe doctor'
    Write-Host '  bimpipe targets'
    Write-Host '  bimpipe update --check'
    Write-Host '  bimpipe clash --help'
    Write-Host '  (Restart Revit / SketchUp once to load newly installed plugins; open a new terminal if PATH was updated.)' -ForegroundColor DarkGray
    Write-Host ''
    if (-not $SkipDoctor) {
        & $destExe doctor
    }
} finally {
    if ($TempRoot -and (Test-Path $TempRoot)) {
        Remove-Item -Recurse -Force $TempRoot -ErrorAction SilentlyContinue
    }
}
