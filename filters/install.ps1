$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

# Prefer CAD/FEA Python 3.11 venv (has OpenSeesPy, Trimesh, Shapely, NumPy, rhino3dm)
$CadPy = Join-Path $env:USERPROFILE '.gemini\antigravity\plugin_data\cad\venv\Scripts\python.exe'
$PyExe = if (Test-Path $CadPy) { $CadPy } else { 'python' }

$Filters = @(
    @{ Name = 'bimpipe-struct';     Script = (Join-Path $Dir 'bimpipe_struct.py') },
    @{ Name = 'bimpipe-insolation'; Script = (Join-Path $Dir 'bimpipe_insolation.py') },
    @{ Name = 'bimpipe-agr';        Script = (Join-Path $Dir 'bimpipe_agr.py') },
    @{ Name = 'bimpipe-report';     Script = (Join-Path $Dir 'bimpipe_report.py') },
    @{ Name = 'bimpipe-audit';      Script = (Join-Path $Dir 'bimpipe_audit.py') },
    @{ Name = 'bimpipe-inspect';    Script = (Join-Path $Dir 'bimpipe_inspect.py') }
)

foreach ($f in $Filters) {
    $wrapper = Join-Path $BinDir ($f.Name + '.cmd')
    $content = "@echo off`r`n`"$PyExe`" `"$($f.Script)`" %*`r`n"
    [System.IO.File]::WriteAllText($wrapper, $content, [System.Text.ASCIIEncoding]::new())
    Write-Host "Installed $($f.Name) -> $wrapper (python=$PyExe)"
}
