$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Script = Join-Path $Dir 'bimpipe_blender.py'
$BinDir = Join-Path $env:USERPROFILE '.cargo\bin'
New-Item -ItemType Directory -Force -Path $BinDir | Out-Null

$WrapperPath = Join-Path $BinDir 'bimpipe-blender.cmd'
$Wrapper = "@echo off`r`npython `"$Script`" %*`r`n"
[System.IO.File]::WriteAllText($WrapperPath, $Wrapper, [System.Text.ASCIIEncoding]::new())

Write-Host "Installed bimpipe-blender CLI wrapper -> $WrapperPath"
& bimpipe-blender status
