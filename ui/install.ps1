$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$Tools = @(
    @{ Name = 'bimpipe-ui';   Script = (Join-Path $Dir 'bimpipe_ui.py') },
    @{ Name = 'bimpipe-view'; Script = (Join-Path $Dir 'bimpipe_view.py') }
)

foreach ($t in $Tools) {
    $WrapperPath = Join-Path $BinDir ($t.Name + '.cmd')
    $Wrapper = "@echo off`r`npython `"$($t.Script)`" %*`r`n"
    [System.IO.File]::WriteAllText($WrapperPath, $Wrapper, [System.Text.ASCIIEncoding]::new())
    Write-Host "Installed $($t.Name) CLI wrapper -> $WrapperPath"
}

& bimpipe-ui --help
if (Test-Path (Join-Path $Dir 'bimpipe_view.py')) {
    & bimpipe-view --help
}
