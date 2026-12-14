$ErrorActionPreference = 'Stop'
$PkgDir = Split-Path -Parent $MyInvocation.MyCommand.Path

# Install a zero-overhead .pth pointer into system Python user site-packages
$userSite = python -c "import site; print(site.getusersitepackages())"
New-Item -ItemType Directory -Force -Path $userSite | Out-Null
$pth = Join-Path $userSite 'bimpipe_py.pth'
[System.IO.File]::WriteAllText($pth, $PkgDir + "`r`n", [System.Text.UTF8Encoding]::new($false))
Write-Host "Installed bimpipe_py.pth -> $pth"

# Also link into CAD venv if present (gives immediate access to build123d + trimesh)
$cadSite = Join-Path $env:USERPROFILE '.gemini\antigravity\plugin_data\cad\venv\Lib\site-packages'
if (Test-Path $cadSite) {
    $cadPth = Join-Path $cadSite 'bimpipe_py.pth'
    [System.IO.File]::WriteAllText($cadPth, $PkgDir + "`r`n", [System.Text.UTF8Encoding]::new($false))
    Write-Host "Installed bimpipe_py.pth (CAD venv) -> $cadPth"
}

python -c "import bimpipe_py; print('bimpipe_py OK:', bimpipe_py.__version__, bimpipe_py.__file__)"
