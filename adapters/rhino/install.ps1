$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Script = Join-Path $Dir 'bimpipe_rhino.py'
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$WrapperPath = Join-Path $BinDir 'bimpipe-rhino.cmd'
$Wrapper = "@echo off`r`npython `"$Script`" %*`r`n"
[System.IO.File]::WriteAllText($WrapperPath, $Wrapper, [System.Text.ASCIIEncoding]::new())

Write-Host "Installed bimpipe-rhino CLI wrapper -> $WrapperPath"
& bimpipe-rhino --help
