param(
    [Parameter(Mandatory = $true)][string]$AppDir
)
$ErrorActionPreference = 'Stop'

$wgDir = 'C:\Program Files\WireGuard'
$wgExe = Join-Path $wgDir 'wg.exe'
$wgUi = Join-Path $wgDir 'wireguard.exe'

$logDir = Join-Path $AppDir 'wireguard'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$log = Join-Path $logDir 'setup.log'

function Write-Log([string]$msg) {
    try {
        Add-Content -Path $log -Value ("{0} {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $msg) -Encoding UTF8
    } catch { }
}

try {
    $cfg = Get-Content (Join-Path $AppDir 'cloud.json') -Raw -Encoding UTF8 | ConvertFrom-Json
    $serverUrl = $cfg.server_url.TrimEnd('/')
    $key = $cfg.enrollment_key
    $caPem = $cfg.ca_certificate_pem
    if (-not $serverUrl -or -not $key -or -not $caPem) { throw 'cloud.json is incomplete' }

    $tmpCa = Join-Path $env:TEMP 'ddremote-ca.pem'
    [IO.File]::WriteAllText($tmpCa, $caPem, (New-Object System.Text.UTF8Encoding($false)))

    if (-not (Test-Path $wgExe)) { throw "wg.exe not found at $wgExe (WireGuard install failed?)" }
    if (-not (Test-Path $wgUi)) { throw "wireguard.exe not found at $wgUi" }
    if (-not (Get-Command curl.exe -ErrorAction SilentlyContinue)) { throw 'curl.exe not found' }

    # Make sure the WireGuard manager service is running before installing a tunnel service.
    try { Start-Service -Name 'WireGuardManager' -ErrorAction SilentlyContinue } catch { }

    $priv = (& $wgExe genkey).Trim()
    $pub = ($priv | & $wgExe pubkey).Trim()
    if (-not $pub) { throw 'failed to generate WireGuard keypair' }
    Write-Log "generated keypair pub=$pub"

    $name = $env:COMPUTERNAME
    if (-not $name) { $name = 'pc' }
    $body = @{ public_key = $pub; name = $name } | ConvertTo-Json -Compress
    $bodyPath = Join-Path $env:TEMP 'ddremote-wg-body.json'
    [IO.File]::WriteAllText($bodyPath, $body, (New-Object System.Text.UTF8Encoding($false)))
    $resp = & curl.exe -sS --fail --ssl-no-revoke --max-time 20 --cacert $tmpCa -H "Authorization: Bearer $key" -H 'Content-Type: application/json' --data-binary "@$bodyPath" "$serverUrl/v1/wg/register" 2>$null
    if ($LASTEXITCODE -ne 0) { throw "register request failed (curl exit $LASTEXITCODE)" }
    $r = ($resp | Out-String) | ConvertFrom-Json
    if (-not $r.address -or -not $r.server_public_key -or -not $r.endpoint) { throw 'unexpected register response' }
    Write-Log "registered address=$($r.address) endpoint=$($r.endpoint)"

    $conf = "[Interface]`nPrivateKey = $priv`nAddress = $($r.address)`n`n[Peer]`nPublicKey = $($r.server_public_key)`nEndpoint = $($r.endpoint)`nAllowedIPs = 10.88.88.0/24`nPersistentKeepalive = 25`n"
    $confPath = Join-Path $logDir 'ddremote.conf'
    [IO.File]::WriteAllText($confPath, $conf, (New-Object System.Text.UTF8Encoding($false)))
    Write-Log "wrote $confPath"

    $null = & $wgUi /uninstalltunnelservice ddremote 2>&1
    Start-Sleep -Milliseconds 700
    $installOut = & $wgUi /installtunnelservice $confPath 2>&1
    $installCode = $LASTEXITCODE
    Write-Log "installtunnelservice exit=$installCode out=$($installOut -join ' ')"
    if ($installCode -ne 0) { throw "installtunnelservice failed (exit $installCode)" }

    Start-Sleep -Seconds 2
    $svc = Get-Service -Name 'WireGuardTunnel$ddremote' -ErrorAction SilentlyContinue
    if (-not $svc) { throw 'tunnel service WireGuardTunnel$ddremote not found after install' }
    if ($svc.Status -ne 'Running') {
        try { Start-Service -Name 'WireGuardTunnel$ddremote' -ErrorAction Stop } catch { Write-Log "Start-Service error: $($_.Exception.Message)" }
        Start-Sleep -Seconds 1
        $svc = Get-Service -Name 'WireGuardTunnel$ddremote' -ErrorAction SilentlyContinue
    }
    Write-Log "tunnel service status=$($svc.Status)"
    if ($svc.Status -ne 'Running') { throw "tunnel service is $($svc.Status)" }

    try {
        $wgShow = (& $wgExe show 2>&1 | Out-String)
        Write-Log ("wg show: " + ($wgShow -replace '\s+', ' '))
    } catch { }

    # Close the WireGuard tray UI window (session != 0) if it was opened; the tunnel runs as a service.
    try {
        Get-Process -Name wireguard -ErrorAction SilentlyContinue | Where-Object { $_.SessionId -ne 0 } | Stop-Process -Force -ErrorAction SilentlyContinue
    } catch { }
    exit 0
}
catch {
    Write-Log ("ERROR: " + $_.Exception.Message)
    Write-Error $_.Exception.Message
    exit 1
}
