param(
    [string]$TargetDir = (Join-Path $env:USERPROFILE '.agents\skills\bimpipe')
)
$ErrorActionPreference = 'Stop'
$Dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Src = Join-Path $Dir 'SKILL.md'

New-Item -ItemType Directory -Force -Path $TargetDir | Out-Null
Copy-Item -Force $Src (Join-Path $TargetDir 'SKILL.md')
Write-Host "Installed bimpipe Agent Skill -> $(Join-Path $TargetDir 'SKILL.md')"
