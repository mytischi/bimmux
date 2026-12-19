$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

# Prefer CAD/FEA Python 3.11 venv (has OpenSeesPy, Trimesh, Shapely, NumPy, rhino3dm)
$CadPy = Join-Path $env:USERPROFILE '.gemini\antigravity\plugin_data\cad\venv\Scripts\python.exe'
$PyExe = if (Test-Path $CadPy) { $CadPy } else { 'python' }

$Filters = @(
    @{ Name = 'bimmux-struct';     Script = (Join-Path $Dir 'bimmux_struct.py') },
    @{ Name = 'bimmux-insolation'; Script = (Join-Path $Dir 'bimmux_insolation.py') },
    @{ Name = 'bimmux-agr';        Script = (Join-Path $Dir 'bimmux_agr.py') },
    @{ Name = 'bimmux-report';     Script = (Join-Path $Dir 'bimmux_report.py') },
    @{ Name = 'bimmux-audit';      Script = (Join-Path $Dir 'bimmux_audit.py') },
    @{ Name = 'bimmux-inspect';    Script = (Join-Path $Dir 'bimmux_inspect.py') }
)

foreach ($f in $Filters) {
    $wrapper = Join-Path $BinDir ($f.Name + '.cmd')
    $content = "@echo off`r`n`"$PyExe`" `"$($f.Script)`" %*`r`n"
    [System.IO.File]::WriteAllText($wrapper, $content, [System.Text.ASCIIEncoding]::new())
    Write-Host "Installed $($f.Name) -> $wrapper (python=$PyExe)"
}
