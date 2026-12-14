param(
    [int]$PidFilter = 0,
    [string]$Method = 'ping',
    [int]$TimeoutMs = 3000,
    [switch]$WithInfo,
    [switch]$WithCatalog
)

$ErrorActionPreference = 'Stop'

function Invoke-PipeRpc {
    param(
        [string]$PipeName,
        [string]$RpcMethod,
        [hashtable]$RpcParams = @{},
        [int]$ConnectTimeoutMs = 2000
    )

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $client = New-Object System.IO.Pipes.NamedPipeClientStream('.', $PipeName, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect($ConnectTimeoutMs)
        $utf8 = New-Object System.Text.UTF8Encoding($false)
        $writer = New-Object System.IO.StreamWriter($client, $utf8, 65536, $true)
        $writer.NewLine = "`n"
        $writer.AutoFlush = $true
        $reader = New-Object System.IO.StreamReader($client, $utf8, $false, 65536, $true)

        $req = @{
            id     = [guid]::NewGuid().ToString('N').Substring(0, 8)
            method = $RpcMethod
            params = $RpcParams
        } | ConvertTo-Json -Compress -Depth 6

        $writer.WriteLine($req)
        $respLine = $reader.ReadLine()
        $sw.Stop()

        return [PSCustomObject]@{
            RoundTripMs = [Math]::Round($sw.Elapsed.TotalMilliseconds, 2)
            RawJson     = $respLine
            Parsed      = if ($respLine) { $respLine | ConvertFrom-Json } else { $null }
        }
    } finally {
        $client.Dispose()
    }
}

$instancesDir = Join-Path $env:LOCALAPPDATA 'bimpipe\instances'
if (-not (Test-Path $instancesDir)) {
    Write-Error "No bimpipe instances directory found at $instancesDir. Start Revit 2024 or 2026 first."
    exit 3
}

$files = Get-ChildItem $instancesDir -Filter '*.json' -ErrorAction SilentlyContinue
if (-not $files) {
    Write-Error "No active bimpipe Revit daemon instances discovered in $instancesDir."
    exit 3
}

$aliveCount = 0
foreach ($f in $files) {
    $meta = Get-Content $f.FullName -Raw -Encoding UTF8 | ConvertFrom-Json
    if ($PidFilter -gt 0 -and $meta.pid -ne $PidFilter) { continue }

    $proc = Get-Process -Id $meta.pid -ErrorAction SilentlyContinue
    if (-not $proc) {
        Write-Warning "Stale discovery file for dead PID $($meta.pid) ($($f.Name)) - skipping"
        continue
    }

    $aliveCount++
    Write-Host "=== Target PID $($meta.pid) | $($meta.revit_name) ($($meta.revit_build)) | pipe=$($meta.pipe_name) ==="

    $res = Invoke-PipeRpc -PipeName $meta.pipe_name -RpcMethod $Method -ConnectTimeoutMs $TimeoutMs
    Write-Host "[$Method] RTT=$($res.RoundTripMs) ms | $($res.RawJson)"

    if ($WithInfo -and $Method -ne 'info') {
        $infoRes = Invoke-PipeRpc -PipeName $meta.pipe_name -RpcMethod 'info' -RpcParams @{ timeout_ms = $TimeoutMs } -ConnectTimeoutMs $TimeoutMs
        Write-Host "[info] RTT=$($infoRes.RoundTripMs) ms | $($infoRes.RawJson)"
    }

    if ($WithCatalog) {
        $catRes = Invoke-PipeRpc -PipeName $meta.pipe_name -RpcMethod 'catalog' -RpcParams @{ timeout_ms = $TimeoutMs; limit = 10 } -ConnectTimeoutMs $TimeoutMs
        Write-Host "[catalog] RTT=$($catRes.RoundTripMs) ms | $($catRes.RawJson)"
    }
}

if ($aliveCount -eq 0) {
    Write-Error "No live bimpipe Revit daemon processes matched."
    exit 3
}
