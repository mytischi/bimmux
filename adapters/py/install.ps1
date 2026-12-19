$ErrorActionPreference = 'Stop'
$PkgDir = Split-Path -Parent $MyInvocation.MyCommand.Path

# Install a zero-overhead .pth pointer into system Python user site-packages
$userSite = python -c "import site; print(site.getusersitepackages())"
New-Item -ItemType Directory -Force -Path $userSite | Out-Null
$pth = Join-Path $userSite 'bimmux_py.pth'
[System.IO.File]::WriteAllText($pth, $PkgDir + "`r`n", [System.Text.UTF8Encoding]::new($false))
Write-Host "Installed bimmux_py.pth -> $pth"

# Also link into CAD venv if present (gives immediate access to build123d + trimesh)
$cadSite = Join-Path $env:USERPROFILE '.gemini\antigravity\plugin_data\cad\venv\Lib\site-packages'
if (Test-Path $cadSite) {
    $cadPth = Join-Path $cadSite 'bimmux_py.pth'
    [System.IO.File]::WriteAllText($cadPth, $PkgDir + "`r`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "Installed bimmux_py.pth (CAD venv) -> $cadPth"
}

python -c "import bimmux_py; print('bimmux_py OK:', bimmux_py.__version__, bimmux_py.__file__)"
