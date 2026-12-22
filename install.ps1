<#
.SYNOPSIS
    One-line installer for bimmux (Windows x64) — zero Rust, .NET SDK, or Git required.

.DESCRIPTION
    Run directly from PowerShell:
        irm https://raw.githubusercontent.com/mytischi/bimmux/main/install.ps1 | iex

    Or run offline inside an extracted bimmux-windows-x64.zip folder:
        .\install.ps1

    Installs:
      - bimmux.exe (Rust Core CLI + MCP + audit + parry3d-f64 clash engine + batch export) -> %LOCALAPPDATA%\bimmux\bin
      - bimmux-bimcraft.exe (native Rust BIMCraft .bimc plugin) -> %LOCALAPPDATA%\bimmux\bin
      - bimmux-import.exe (native Rust OBJ/STL/GLB/glTF + pure-Rust IFC2x3/4/4X3 plugin) -> %LOCALAPPDATA%\bimmux\bin
      - bimmux-cockpit.exe (Tauri 2 desktop + --headless LAN review server) -> %LOCALAPPDATA%\bimmux\bin
      - Bimmux.RevitDaemon.dll + .addin manifest for detected Revit 2024 (net48) and Revit 2025-2026 (net8.0)
      - bimmux_bridge.rb live Ruby daemon for detected SketchUp 2021-2026
      - Zero-Python native shims (bimmux-mcp, bimmux-audit, bimmux-cockpit-server)
      - Optional Python CLI wrappers (bimmux-rhino, bimmux-blender, bimmux-sketchup, and extras:
        bimmux-struct, bimmux-insolation, bimmux-report, bimmux-inspect) + bimmux_py SDK (if Python 3 is found)
      - Agent SKILL.md + referenced docs -> %USERPROFILE%\.agents\skills\bimmux (and %USERPROFILE%\.claude\skills\bimmux if %USERPROFILE%\.claude exists)
      - Adds %LOCALAPPDATA%\bimmux\bin to User PATH (no administrator privileges required).
#>
param(
    [string]$Version = '',
    [string]$InstallDir = '',
    [string]$Repo = 'mytischi/bimmux',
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

if (-not $Version -and $env:BIMMUX_VERSION) { $Version = $env:BIMMUX_VERSION }
if (-not $InstallDir) {
    $InstallDir = if ($env:BIMMUX_HOME) { $env:BIMMUX_HOME } else { Join-Path $env:LOCALAPPDATA 'bimmux' }
}

$BinDir = Join-Path $InstallDir 'bin'
$AppDir = Join-Path $InstallDir 'app'
New-Item -ItemType Directory -Force -Path $BinDir, $AppDir | Out-Null

Write-Host ''
Write-Host '=== {arch++} bimmux installer ===' -ForegroundColor Cyan
Write-Host "Target directory: $InstallDir"

# 1. Detect offline bundle vs online download
$ScriptDir = if ($PSScriptRoot) { $PSScriptRoot } else { '' }
$LocalExe = if ($ScriptDir) { Join-Path $ScriptDir 'bin\bimmux.exe' } else { '' }
$StageDir = ''
$TempRoot = ''

try {
    if ($LocalExe -and (Test-Path $LocalExe)) {
        Write-Host '[1/6] Using local unpacked release bundle...' -ForegroundColor Yellow
        $StageDir = $ScriptDir
    } else {
        Write-Host '[1/6] Downloading bimmux release from GitHub...' -ForegroundColor Yellow
        $TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("bimmux_install_" + [guid]::NewGuid().ToString('N').Substring(0, 8))
        New-Item -ItemType Directory -Force -Path $TempRoot | Out-Null

        if ($Version) {
            $tag = if ($Version.StartsWith('v')) { $Version } else { "v$Version" }
            $zipUrl = "https://github.com/$Repo/releases/download/$tag/bimmux-windows-x64.zip"
            $shaUrl = "https://github.com/$Repo/releases/download/$tag/bimmux-windows-x64.zip.sha256"
        } else {
            $zipUrl = "https://github.com/$Repo/releases/latest/download/bimmux-windows-x64.zip"
            $shaUrl = "https://github.com/$Repo/releases/latest/download/bimmux-windows-x64.zip.sha256"
        }

        $zipPath = Join-Path $TempRoot 'bimmux-windows-x64.zip'
        $shaPath = Join-Path $TempRoot 'bimmux-windows-x64.zip.sha256'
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
        if (Test-Path (Join-Path $extractDir 'bin\bimmux.exe')) {
            $StageDir = $extractDir
        } else {
            $sub = Get-ChildItem -Path $extractDir -Directory | Select-Object -First 1
            if ($sub -and (Test-Path (Join-Path $sub.FullName 'bin\bimmux.exe'))) {
                $StageDir = $sub.FullName
            } else {
                throw "Invalid release archive: bin\bimmux.exe not found."
            }
        }
    }

    # 2. Copy payload into %LOCALAPPDATA%\bimmux\app & bin
    Write-Host '[2/6] Installing bimmux.exe and runtime scripts...' -ForegroundColor Yellow
    if ((Resolve-Path $StageDir).Path.TrimEnd('\') -ne (Resolve-Path $AppDir).Path.TrimEnd('\')) {
        foreach ($folder in @('adapters', 'extras', 'ui', 'cockpit', 'schema', 'skill', 'docs', 'examples', 'revit-daemon')) {
            $srcF = Join-Path $StageDir $folder
            $dstF = Join-Path $AppDir $folder
            if (Test-Path $srcF) {
                if (Test-Path $dstF) { Remove-Item -Recurse -Force $dstF }
                Copy-Item -Recurse -Force $srcF $dstF
            }
        }
        $legacyFiltersDir = Join-Path $AppDir 'filters'
        if (Test-Path $legacyFiltersDir) { Remove-Item -Recurse -Force $legacyFiltersDir -ErrorAction SilentlyContinue }
        foreach ($f in @('VERSION', 'LICENSE', 'README.md', 'install.ps1', 'uninstall.ps1')) {
            $srcFile = Join-Path $StageDir $f
            if (Test-Path $srcFile) { Copy-Item -Force $srcFile (Join-Path $AppDir $f) }
        }
    }
    $destExe = Join-Path $BinDir 'bimmux.exe'
    if (-not $SkipSelfExe) {
        $srcExe = Join-Path $StageDir 'bin\bimmux.exe'
        try {
            Copy-Item -Force $srcExe $destExe
        } catch {
            # Safe Windows in-place swap if bimmux.exe is currently executing
            $oldExe = "$destExe.old"
            if (Test-Path $oldExe) { Remove-Item -Force $oldExe -ErrorAction SilentlyContinue }
            Move-Item -Force $destExe $oldExe
            Copy-Item -Force $srcExe $destExe
        }
    }
    foreach ($extraBin in @('bimmux-bimcraft.exe', 'bimmux-import.exe', 'bimmux-cockpit.exe')) {
        $srcExtra = Join-Path $StageDir "bin\$extraBin"
        if (Test-Path $srcExtra) {
            $dstExtra = Join-Path $BinDir $extraBin
            try {
                Copy-Item -Force $srcExtra $dstExtra
            } catch {
                $oldExtra = "$dstExtra.old"
                if (Test-Path $oldExtra) { Remove-Item -Force $oldExtra -ErrorAction SilentlyContinue }
                Move-Item -Force $dstExtra $oldExtra
                Copy-Item -Force $srcExtra $dstExtra
            }
        }
    }
    # Clean up obsolete shims replaced by native Rust binaries or moved to opt-in extras/
    foreach ($obsoleteShim in @('bimmux-import.cmd', 'bimmux-bimcraft.cmd', 'bimmux-ui.cmd', 'bimmux-agr.cmd', 'bimmux-view.cmd')) {
        $obsPath = Join-Path $BinDir $obsoleteShim
        if (Test-Path $obsPath) { Remove-Item -Force $obsPath -ErrorAction SilentlyContinue }
    }
    # Native zero-Python command shims for bimmux-mcp, bimmux-audit, and bimmux-cockpit-server
    [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-mcp.cmd'), "@echo off`r`n`"$destExe`" mcp %*`r`n", [System.Text.ASCIIEncoding]::new())
    [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-audit.cmd'), "@echo off`r`n`"$destExe`" audit %*`r`n", [System.Text.ASCIIEncoding]::new())
    $cockpitInstalledExe = Join-Path $BinDir 'bimmux-cockpit.exe'
    if (Test-Path $cockpitInstalledExe) {
        [System.IO.File]::WriteAllText((Join-Path $BinDir 'bimmux-cockpit-server.cmd'), "@echo off`r`n`"$cockpitInstalledExe`" --headless %*`r`n", [System.Text.ASCIIEncoding]::new())
    }
    $installedVer = if (Test-Path (Join-Path $AppDir 'VERSION')) { (Get-Content (Join-Path $AppDir 'VERSION') -Raw).Trim() } else { '0.1.0' }
    Write-Host "      bimmux v$installedVer -> $destExe"

    # 3. Add %LOCALAPPDATA%\bimmux\bin to User PATH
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

            $envYear = [Environment]::GetEnvironmentVariable("BIMMUX_REVIT_${Year}_EXE")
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
            @{ Year = '2024'; Tfm = 'net48';          AddInId = '{8B7E1C4A-2024-4F9A-9D1C-6F3A8E2B0101}'; File = 'Bimmux.R24.addin' },
            @{ Year = '2025'; Tfm = 'net8.0-windows'; AddInId = '{8B7E1C4A-2025-4F9A-9D1C-6F3A8E2B0103}'; File = 'Bimmux.R25.addin' },
            @{ Year = '2026'; Tfm = 'net8.0-windows'; AddInId = '{8B7E1C4A-2026-4F9A-9D1C-6F3A8E2B0102}'; File = 'Bimmux.R26.addin' }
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
                    $r25Dll = Join-Path $AppDir 'revit-daemon\revit2025\Bimmux.RevitDaemon.dll'
                    if (Test-Path $r25Dll) {
                        $srcDll = $r25Dll
                        $dllLabel = 'revit2025'
                    }
                }
                if (-not $srcDll) {
                    $srcDll = Join-Path $AppDir ("revit-daemon\" + $rv.Tfm + '\Bimmux.RevitDaemon.dll')
                }
                if (-not (Test-Path $srcDll)) { continue }
                $destSub = Join-Path $addinsRoot 'Bimmux'
                New-Item -ItemType Directory -Force -Path $destSub | Out-Null
                $destDll = Join-Path $destSub 'Bimmux.RevitDaemon.dll'
                $pendingDll = "$destDll.pending"
                $revitStaged = $false
                try {
                    Copy-Item -Force $srcDll $destDll
                    if (Test-Path $pendingDll) { Remove-Item -Force $pendingDll -ErrorAction SilentlyContinue }
                } catch {
                    Copy-Item -Force $srcDll $pendingDll
                    $revitStaged = $true
                    Write-Warning "      Revit $yr is running and locking $destDll -> staged $pendingDll (will auto-activate on next 'bimmux up', 'bimmux doctor', or 'bimmux update --apply-pending' after closing Revit $yr)."
                }
                $manifestPath = Join-Path $addinsRoot $rv.File
                $manifest = @"
<?xml version="1.0" encoding="utf-8"?>
<RevitAddIns>
  <AddIn Type="Application">
    <Name>Bimmux Revit Daemon</Name>
    <Assembly>Bimmux\Bimmux.RevitDaemon.dll</Assembly>
    <FullClassName>Bimmux.RevitDaemon.App</FullClassName>
    <AddInId>$($rv.AddInId)</AddInId>
    <VendorId>archplusplus</VendorId>
    <VendorDescription>{arch++} bimmux out-of-process UNIX CLI bridge</VendorDescription>
  </AddIn>
</RevitAddIns>
"@
                [System.IO.File]::WriteAllText($manifestPath, $manifest, [System.Text.UTF8Encoding]::new($false))
                # Clean up legacy bimpipe addin so Revit never loads duplicate daemons
                $legacyManifest = Join-Path $addinsRoot ("Bimpipe.R" + $yr.Substring(2) + ".addin")
                if (Test-Path $legacyManifest) {
                    Remove-Item -Force $legacyManifest -ErrorAction SilentlyContinue
                    Write-Host "      Removed legacy $legacyManifest" -ForegroundColor DarkGray
                }
                $legacySub = Join-Path $addinsRoot 'Bimpipe'
                if (Test-Path $legacySub) {
                    Remove-Item -Recurse -Force $legacySub -ErrorAction SilentlyContinue
                }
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
        $suLoader = Join-Path $AppDir 'adapters\sketchup\ruby_bridge\bimmux_bridge.rb'
        $suMain   = Join-Path $AppDir 'adapters\sketchup\ruby_bridge\bimmux_bridge\main.rb'
        $suRoot   = Join-Path $env:APPDATA 'SketchUp'
        $suCount  = 0
        if ((Test-Path $suLoader) -and (Test-Path $suRoot)) {
            Get-ChildItem -Path $suRoot -Directory -Filter 'SketchUp *' -ErrorAction SilentlyContinue | ForEach-Object {
                $plugins = Join-Path $_.FullName 'SketchUp\Plugins'
                if (Test-Path $plugins) {
                    $dstSub = Join-Path $plugins 'bimmux_bridge'
                    New-Item -ItemType Directory -Force -Path $dstSub | Out-Null
                    Copy-Item -Force $suLoader (Join-Path $plugins 'bimmux_bridge.rb')
                    Copy-Item -Force $suMain (Join-Path $dstSub 'main.rb')
                    # Clean up legacy bimpipe SketchUp bridge
                    $legacySuFile = Join-Path $plugins 'bimpipe_bridge.rb'
                    $legacySuDir  = Join-Path $plugins 'bimpipe_bridge'
                    if (Test-Path $legacySuFile) { Remove-Item -Force $legacySuFile -ErrorAction SilentlyContinue }
                    if (Test-Path $legacySuDir)  { Remove-Item -Recurse -Force $legacySuDir -ErrorAction SilentlyContinue }
                    Write-Host "      $($_.Name) bridge -> $plugins"
                    $suCount++
                }
            }
        }
        if ($suCount -eq 0) {
            Write-Host '      No SketchUp Plugins folder detected (skipped).' -ForegroundColor DarkGray
        }
    }

    # 5b. Auto-install BIMCraft PyAddins if BIMCraft profile is present
    $bcAppData = Join-Path $env:APPDATA 'BIMCraft'
    $bcSrcDir = Join-Path $AppDir 'adapters\bimcraft\pyaddin'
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

    # 6. Install optional Python CLI shims & optional venv for host adapters and extras
    if (-not $SkipPython) {
        Write-Host '[5/6] Configuring optional Python host adapters & extras shims...' -ForegroundColor Yellow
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
                $targetScript = Join-Path $AppDir $s.Rel
                if (Test-Path $targetScript) {
                    $cmdPath = Join-Path $BinDir ($s.Name + '.cmd')
                    $body = "@echo off`r`n`"$runtimePy`" `"$targetScript`" %*`r`n"
                    [System.IO.File]::WriteAllText($cmdPath, $body, [System.Text.ASCIIEncoding]::new())
                    $installedShims++
                }
            }
            # Install bimmux_py.pth into user site-packages (when not using -NoModifyPath sandbox)
            if (-not $NoModifyPath) {
                try {
                    $pyAdapterDir = Join-Path $AppDir 'adapters\py'
                    $userSite = (& $runtimePy -c "import site; print(site.getusersitepackages())").Trim()
                    if ($userSite) {
                        New-Item -ItemType Directory -Force -Path $userSite | Out-Null
                        [System.IO.File]::WriteAllText((Join-Path $userSite 'bimmux_py.pth'), "$pyAdapterDir`r`n", [System.Text.UTF8Encoding]::new($false))
                    }
                } catch {}
            }
            Write-Host "      Installed $installedShims Python CLI shims (python=$runtimePy)"
        } else {
            Write-Host '      Python 3 not found in PATH — bimmux.exe + Revit/SketchUp plugins are ready!' -ForegroundColor DarkGray
            Write-Host '      Tip: Install Python 3.11+ (winget install Python.Python.3.12) and re-run to enable Python adapters & filters.' -ForegroundColor DarkGray
        }
    }

    # 7. Install Agent SKILL.md (with bundled docs/ so relative links open from every installed copy)
    if (-not $SkipSkill) {
        Write-Host '[6/6] Installing AI Agent Skill (SKILL.md)...' -ForegroundColor Yellow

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

        $srcSkill = Join-Path $AppDir 'skill\SKILL.md'
        $srcDocsDir = Join-Path $AppDir 'docs'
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

    Write-Host ''
    Write-Host "bimmux v$installedVer installed successfully!" -ForegroundColor Green
    Write-Host 'Quick start:' -ForegroundColor Cyan
    Write-Host '  bimmux doctor'
    Write-Host '  bimmux targets'
    Write-Host '  bimmux update --check'
    Write-Host '  bimmux clash --help'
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
